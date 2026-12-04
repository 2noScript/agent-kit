//! Managed conversations backed by the shared Agent Kit session store.

mod chat;
mod input;
mod sessions;
mod steering;
mod storage;
mod types;

use std::{
    collections::HashMap,
    env,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use tokio::{
    runtime::{Builder, Handle},
    sync::{mpsc, oneshot, watch, Mutex},
    task::LocalSet,
};

use crate::api::{self, JsonValue};

pub use crate::providers::input::{InputOption, InputQuestion};
pub use input::{parse_request_id, submit, valid_answer};
pub use sessions::delete as delete_session;
pub use steering::send as steer;
pub use storage::queries::{has_session, list_sessions, session_history};
pub use types::{
    parse_session_id, supported_effort, ChatEvent, ChatProvider, ChatRequest, ChatSetup, Failure,
    FinishedTurn, HistoryPage, ImportedTurn, InputReply, InputResult, ManagedError, SessionPage,
    SessionSummary, SteerResult, TurnError, TurnOutcome,
};

#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Object))]
pub struct AgkitClient {
    data_dir: PathBuf,
}

#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Object))]
pub struct ChatTurn {
    events: Mutex<mpsc::UnboundedReceiver<ChatEvent>>,
    cancel: watch::Sender<bool>,
}

#[cfg(feature = "uniffi-bindings")]
#[uniffi::export]
impl AgkitClient {
    #[uniffi::constructor(name = "new", default(data_dir = None))]
    fn new_for_bindings(data_dir: Option<String>) -> Result<Arc<Self>, ManagedError> {
        Self::open(data_dir)
    }
}

#[cfg_attr(feature = "uniffi-bindings", uniffi::export)]
impl AgkitClient {
    pub fn start_chat(&self, request: ChatRequest) -> Result<Arc<ChatTurn>, ManagedError> {
        self.start_chat_with_setup(request, ChatSetup::default())
    }

    pub async fn answer(
        &self,
        request_id: String,
        answers: HashMap<String, Vec<String>>,
    ) -> Result<InputResult, ManagedError> {
        let id = parse_request_id(&request_id)?;
        let data_dir = self.data_dir.clone();
        let answers = answers.into_iter().collect();
        let result = runtime()?
            .handle
            .spawn_blocking(move || input::submit(&data_dir, id, InputReply::Answers(answers)))
            .await
            .map_err(|_| runtime_error())?;
        result.map_err(Into::into)
    }

    /// Execute a command object and return the same result object as the CLI.
    pub async fn run(&self, input: JsonValue) -> JsonValue {
        let result = async {
            let request = api::decode(input)?;
            let (reply, response) = oneshot::channel();
            runtime()?
                .jobs
                .send(Job::Json {
                    data_dir: self.data_dir.clone(),
                    request,
                    reply,
                })
                .map_err(|_| runtime_error())?;
            response.await.map_err(|_| runtime_error())?
        }
        .await;
        api::response_json(result)
    }

    /// Start a chat from the request object accepted by the CLI.
    pub fn chat(&self, request: JsonValue) -> Arc<ChatTurn> {
        let result = api::decode::<api::types::ChatInput>(request)
            .and_then(|input| self.start_chat(input.into()).map_err(Into::into));
        match result {
            Ok(turn) => turn,
            Err(error) => {
                let (send, events) = mpsc::unbounded_channel();
                let (cancel, _) = watch::channel(false);
                let _ = send.send(api::failure_event(error));
                Arc::new(ChatTurn {
                    events: Mutex::new(events),
                    cancel,
                })
            }
        }
    }
}

impl AgkitClient {
    pub fn start_chat_with_setup(
        &self,
        request: ChatRequest,
        setup: ChatSetup,
    ) -> Result<Arc<ChatTurn>, ManagedError> {
        let (send, events) = mpsc::unbounded_channel();
        let (cancel, cancellation) = watch::channel(false);
        runtime()?
            .jobs
            .send(Job::Chat(StartTurn {
                data_dir: self.data_dir.clone(),
                request,
                setup,
                events: send,
                cancel: cancellation,
            }))
            .map_err(|_| runtime_error())?;
        Ok(Arc::new(ChatTurn {
            events: Mutex::new(events),
            cancel,
        }))
    }

    pub async fn import_history(
        &self,
        source_id: String,
        turns: Vec<ImportedTurn>,
    ) -> Result<String, ManagedError> {
        let directory = self.data_dir.clone();
        tokio::task::spawn_blocking(move || {
            storage::Store::open(&directory)?.import_history(source_id, turns)
        })
        .await
        .map_err(|_| runtime_error())?
        .map_err(Into::into)
    }

    pub async fn read_turn(
        &self,
        turn_id: uuid::Uuid,
    ) -> Result<Option<TurnOutcome>, ManagedError> {
        let directory = self.data_dir.clone();
        tokio::task::spawn_blocking(move || storage::queries::read_turn(&directory, turn_id))
            .await
            .map_err(|_| runtime_error())?
            .map_err(Into::into)
    }

    pub async fn history(
        &self,
        session_id: String,
        limit: u16,
        before_sequence: Option<i64>,
    ) -> Result<HistoryPage, ManagedError> {
        let directory = self.data_dir.clone();
        tokio::task::spawn_blocking(move || {
            session_history(&directory, &session_id, limit, before_sequence)
        })
        .await
        .map_err(|_| runtime_error())?
        .map_err(Into::into)
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub async fn install_mcp_if_current(
        &self,
        target: String,
        config: JsonValue,
        previous: Option<JsonValue>,
        replace: bool,
    ) -> Result<crate::mcp_agents::McpInstallChanges, ManagedError> {
        tokio::task::spawn_blocking(move || {
            let target = api::mcp::target(&target)?;
            target
                .install_if_current(&config, replace, previous.as_ref())
                .map_err(|error| Failure::new(error.code(), error.to_string()))
        })
        .await
        .map_err(|_| runtime_error())?
        .map_err(Into::into)
    }

    /// Desktop readiness and MCP attachment for a provider exposed by this client.
    pub async fn provider_descriptor(
        &self,
        provider: api::types::Provider,
        mcp_name: &str,
    ) -> Result<crate::providers::types::AgentProviderDescriptor, ManagedError> {
        let mut descriptor = crate::providers::inspect_provider(
            provider.adapter_id(),
            &crate::providers::types::AgentProviderConfig::default(),
            mcp_name,
        )
        .await
        .map_err(|error| Failure::provider(error, false))?;
        descriptor.id = provider.id().to_owned();
        Ok(descriptor)
    }

    /// Model-aware quota snapshot for an embedding application's existing quota UI.
    pub async fn quota_snapshot(
        &self,
        provider: api::types::Provider,
        model: Option<&str>,
    ) -> Result<crate::providers::types::AgentQuotaSnapshot, ManagedError> {
        use crate::providers::types::AgentProviderConfig;
        let config = AgentProviderConfig {
            provider: provider.adapter_id().into(),
            model: model.unwrap_or_default().into(),
            ..Default::default()
        };
        let mut snapshot =
            crate::providers::inspect_provider_quota(provider.adapter_id(), &config, None)
                .await
                .map_err(|error| Failure::provider(error, false))?;
        snapshot.provider_id = provider.id().to_owned();
        Ok(snapshot)
    }

    pub fn new(data_dir: String) -> Result<Arc<Self>, ManagedError> {
        Ok(Arc::new(Self::from_path(PathBuf::from(data_dir))?))
    }

    /// Open the same data directory as the CLI, or use an explicit override.
    pub fn open(data_dir: Option<String>) -> Result<Arc<Self>, ManagedError> {
        let data_dir = resolve_data_dir(data_dir.map(PathBuf::from))?;
        Ok(Arc::new(Self::from_path(data_dir)?))
    }

    pub fn from_path(data_dir: PathBuf) -> Result<Self, Failure> {
        if data_dir.as_os_str().is_empty() {
            return Err(Failure::new(
                "invalid_request",
                "Expected an agkit data directory",
            ));
        }
        let data_dir = std::path::absolute(data_dir).map_err(Failure::storage)?;
        Ok(Self { data_dir })
    }
}

#[cfg_attr(feature = "uniffi-bindings", uniffi::export)]
impl ChatTurn {
    /// Read the next event. The stream ends after Completed or Failed.
    pub async fn next_event(&self) -> Option<ChatEvent> {
        self.events.lock().await.recv().await
    }

    /// Read one event as JSON. Returns None after the terminal event.
    pub async fn read_event(&self) -> Option<JsonValue> {
        self.next_event().await.map(api::event_json)
    }

    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }
}

impl Drop for ChatTurn {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct StartTurn {
    data_dir: PathBuf,
    request: ChatRequest,
    setup: ChatSetup,
    events: mpsc::UnboundedSender<ChatEvent>,
    cancel: watch::Receiver<bool>,
}

struct Runtime {
    jobs: mpsc::UnboundedSender<Job>,
    handle: Handle,
}

enum Job {
    Chat(StartTurn),
    Json {
        data_dir: PathBuf,
        request: api::Request,
        reply: oneshot::Sender<Result<JsonValue, Failure>>,
    },
}

fn runtime() -> Result<&'static Runtime, Failure> {
    static RUNTIME: OnceLock<Result<Runtime, std::io::Error>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            let runtime = Builder::new_current_thread().enable_all().build()?;
            let handle = runtime.handle().clone();
            let (jobs, mut pending) = mpsc::unbounded_channel::<Job>();
            // SQLite connections stay on this thread while foreign runtimes await events.
            std::thread::Builder::new()
                .name("agent-kit".into())
                .spawn(move || {
                    LocalSet::new().block_on(&runtime, async move {
                        while let Some(job) = pending.recv().await {
                            tokio::task::spawn_local(async move {
                                match job {
                                    Job::Chat(turn) => {
                                        if let Err(error) = chat::run(
                                            &turn.data_dir,
                                            turn.request,
                                            turn.setup,
                                            &turn.events,
                                            turn.cancel,
                                        )
                                        .await
                                        {
                                            let _ =
                                                turn.events.send(crate::api::failure_event(error));
                                        }
                                    }
                                    Job::Json {
                                        data_dir,
                                        request,
                                        mut reply,
                                    } => {
                                        tokio::select! {
                                            _ = reply.closed() => {},
                                            result = api::dispatch(&data_dir, request) => {
                                                let _ = reply.send(result);
                                            }
                                        }
                                    }
                                }
                            });
                        }
                    });
                })?;
            Ok(Runtime { jobs, handle })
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
