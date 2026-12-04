//! Managed conversations backed by the shared Agent Kit session store.

mod chat;
mod clients;
mod input;
mod sessions;
mod steering;
pub(crate) mod storage;
mod types;

use std::{
    env,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use tokio::{
    runtime::Builder,
    sync::{mpsc, watch, Mutex},
    task::LocalSet,
};

use crate::api::{self, JsonValue};

pub use crate::providers::input::{InputOption, InputQuestion};
pub(crate) use clients::validate_client_id;
pub use clients::{
    delete_client, register_client, require_client, ClientDeletion, ClientRegistration,
    LOCAL_CLIENT_ID,
};
pub use input::{parse_request_id, submit, valid_answer};
pub use sessions::delete as delete_session;
pub use steering::send as steer;
pub use storage::queries::{has_session, list_sessions, session_history};
pub use types::{
    parse_session_id, supported_effort, ChatEvent, ChatProvider, ChatRequest, Failure,
    FinishedTurn, HistoryPage, InputReply, InputResult, ManagedError, SessionPage, SessionSummary,
    SteerResult, TurnError,
};

#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Object))]
pub struct AgkitClient {
    data_dir: PathBuf,
    client_id: Option<String>,
}

#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Object))]
pub struct CommandRun {
    events: Mutex<mpsc::UnboundedReceiver<JsonValue>>,
    cancel: watch::Sender<bool>,
}

#[cfg(feature = "uniffi-bindings")]
#[uniffi::export]
impl AgkitClient {
    #[uniffi::constructor(name = "new", default(data_dir = None))]
    fn new_for_bindings(
        client_id: String,
        data_dir: Option<String>,
    ) -> Result<Arc<Self>, ManagedError> {
        Self::for_client(client_id, data_dir)
    }
}

#[cfg_attr(feature = "uniffi-bindings", uniffi::export)]
impl AgkitClient {
    /// Execute a CLI command. Read its JSON responses from the returned stream.
    pub fn run(&self, input: JsonValue) -> Arc<CommandRun> {
        let (send, events) = mpsc::unbounded_channel();
        let (cancel, cancellation) = watch::channel(false);
        let result = api::decode_command(input, self.client_id.as_deref()).and_then(
            |(client_id, request)| {
                runtime()?
                    .send(Job {
                        data_dir: self.data_dir.clone(),
                        client_id,
                        request,
                        events: send.clone(),
                        cancel: cancellation,
                    })
                    .map_err(|_| runtime_error())
            },
        );
        if let Err(error) = result {
            let _ = send.send(api::response_json(Err(error)));
        }
        Arc::new(CommandRun {
            events: Mutex::new(events),
            cancel,
        })
    }
}

impl AgkitClient {
    pub fn new(data_dir: String) -> Result<Arc<Self>, ManagedError> {
        Ok(Arc::new(Self::from_path(PathBuf::from(data_dir))?))
    }

    /// Open the same data directory as the CLI, or use an explicit override.
    pub fn open(data_dir: Option<String>) -> Result<Arc<Self>, ManagedError> {
        let data_dir = resolve_data_dir(data_dir.map(PathBuf::from))?;
        Ok(Arc::new(Self::from_path(data_dir)?))
    }

    /// Open an SDK client that attaches its identity to every command.
    pub fn for_client(
        client_id: String,
        data_dir: Option<String>,
    ) -> Result<Arc<Self>, ManagedError> {
        let path = resolve_data_dir(data_dir.map(PathBuf::from))?;
        Ok(Arc::new(Self::from_client_path(path, client_id)?))
    }

    pub fn from_client_path(data_dir: PathBuf, client_id: String) -> Result<Self, Failure> {
        validate_client_id(&client_id)?;
        let mut client = Self::from_path(data_dir)?;
        client.client_id = Some(client_id);
        Ok(client)
    }

    pub fn from_path(data_dir: PathBuf) -> Result<Self, Failure> {
        if data_dir.as_os_str().is_empty() {
            return Err(Failure::new(
                "invalid_request",
                "Expected an agkit data directory",
            ));
        }
        let data_dir = std::path::absolute(data_dir).map_err(Failure::storage)?;
        Ok(Self {
            data_dir,
            client_id: None,
        })
    }
}

#[cfg_attr(feature = "uniffi-bindings", uniffi::export)]
impl CommandRun {
    /// Read the next JSON response. Returns None when the command stream closes.
    pub async fn read_event(&self) -> Option<JsonValue> {
        self.events.lock().await.recv().await
    }

    /// Stop the current command or chat turn.
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }
}

impl Drop for CommandRun {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct Job {
    data_dir: PathBuf,
    client_id: String,
    request: api::Request,
    events: mpsc::UnboundedSender<JsonValue>,
    cancel: watch::Receiver<bool>,
}

impl Job {
    async fn execute(mut self) {
        if !matches!(self.request, api::Request::ClientsRegister {}) {
            if let Err(error) = require_client(&self.data_dir, &self.client_id) {
                let _ = self.events.send(api::response_json(Err(error)));
                return;
            }
        }
        if let api::Request::Chat(input) = self.request {
            if let Err(error) = chat::run(
                &self.data_dir,
                &self.client_id,
                input.into(),
                &self.events,
                self.cancel,
            )
            .await
            {
                let _ = self.events.send(api::response_json(Err(error)));
            }
            return;
        }
        let result = tokio::select! {
            biased;
            _ = self.cancel.wait_for(|cancelled| *cancelled) =>
                Err(Failure::new("cancelled", "The command was cancelled")),
            result = api::dispatch(&self.data_dir, &self.client_id, self.request) => result,
        };
        let _ = self.events.send(api::response_json(result));
    }
}

fn runtime() -> Result<&'static mpsc::UnboundedSender<Job>, Failure> {
    static RUNTIME: OnceLock<Result<mpsc::UnboundedSender<Job>, std::io::Error>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            let runtime = Builder::new_current_thread().enable_all().build()?;
            let (jobs, mut pending) = mpsc::unbounded_channel::<Job>();
            // SQLite connections stay on this thread while foreign runtimes await events.
            std::thread::Builder::new()
                .name("agent-kit".into())
                .spawn(move || {
                    LocalSet::new().block_on(&runtime, async move {
                        while let Some(job) = pending.recv().await {
                            tokio::task::spawn_local(job.execute());
                        }
                    });
                })?;
            Ok(jobs)
        })
        .as_ref()
        .map_err(|_| runtime_error())
}

pub fn resolve_data_dir(explicit: Option<PathBuf>) -> Result<PathBuf, Failure> {
    if let Some(path) = explicit {
        return if path.as_os_str().is_empty() {
            Err(Failure::new(
                "invalid_request",
                "The agkit data directory cannot be empty",
            ))
        } else {
            Ok(path)
        };
    }

    #[cfg(target_os = "windows")]
    let root = env_path("LOCALAPPDATA");
    #[cfg(target_os = "macos")]
    let root = env_path("HOME").map(|p| p.join("Library/Application Support"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let root =
        env_path("XDG_DATA_HOME").or_else(|| env_path("HOME").map(|p| p.join(".local/share")));
    root.map(|p| p.join("agkit")).ok_or_else(|| {
        Failure::new(
            "storage_error",
            "Cannot locate a default agkit data directory",
        )
    })
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn runtime_error() -> Failure {
    Failure::new(
        "runtime_unavailable",
        "The Agent Kit runtime is unavailable",
    )
}
