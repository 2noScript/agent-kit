//! Managed conversations backed by the shared Agent Kit session store.

mod chat;
mod input;
mod sessions;
mod steering;
mod storage;
mod types;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use tokio::{
    runtime::{Builder, Handle},
    sync::{mpsc, watch, Mutex},
    task::LocalSet,
};
use uuid::Uuid;

pub use crate::providers::input::{InputOption, InputQuestion};
pub use input::{submit, valid_answer};
pub use sessions::delete as delete_session;
pub use steering::send as steer;
pub use storage::queries::{has_session, list_sessions, session_history};
pub use types::{
    parse_session_id, supported_effort, ChatEvent, ChatProvider, ChatRequest, Failure,
    FinishedTurn, HistoryPage, InputReply, InputResult, ManagedError, SessionPage, SessionSummary,
    SteerResult, TurnError,
};

#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Object))]
pub struct ManagedClient {
    data_dir: PathBuf,
}

#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Object))]
pub struct ChatTurn {
    events: Mutex<mpsc::UnboundedReceiver<ChatEvent>>,
    cancel: watch::Sender<bool>,
}

#[cfg_attr(feature = "uniffi-bindings", uniffi::export)]
impl ManagedClient {
    #[cfg_attr(feature = "uniffi-bindings", uniffi::constructor)]
    pub fn new(data_dir: String) -> Result<Arc<Self>, ManagedError> {
        Ok(Arc::new(Self::from_path(PathBuf::from(data_dir))?))
    }

    pub fn start_chat(&self, request: ChatRequest) -> Result<Arc<ChatTurn>, ManagedError> {
        let (send, events) = mpsc::unbounded_channel();
        let (cancel, cancellation) = watch::channel(false);
        runtime()?
            .turns
            .send(StartTurn {
                data_dir: self.data_dir.clone(),
                request,
                events: send,
                cancel: cancellation,
            })
            .map_err(|_| runtime_error())?;
        Ok(Arc::new(ChatTurn {
            events: Mutex::new(events),
            cancel,
        }))
    }

    pub async fn answer(
        &self,
        request_id: String,
        answers: HashMap<String, Vec<String>>,
    ) -> Result<InputResult, ManagedError> {
        let id = Uuid::parse_str(&request_id).map_err(|_| {
            Failure::new(
                "invalid_request",
                "Expected a request ID from input_required",
            )
        })?;
        let data_dir = self.data_dir.clone();
        let answers = answers.into_iter().collect();
        let result = runtime()?
            .handle
            .spawn_blocking(move || input::submit(&data_dir, id, InputReply::Answers(answers)))
            .await
            .map_err(|_| runtime_error())?;
        result.map_err(Into::into)
    }
}

impl ManagedClient {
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
    events: mpsc::UnboundedSender<ChatEvent>,
    cancel: watch::Receiver<bool>,
}

struct Runtime {
    turns: mpsc::UnboundedSender<StartTurn>,
    handle: Handle,
}

fn runtime() -> Result<&'static Runtime, Failure> {
    static RUNTIME: OnceLock<Result<Runtime, std::io::Error>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            let runtime = Builder::new_current_thread().enable_all().build()?;
            let handle = runtime.handle().clone();
            let (turns, mut pending) = mpsc::unbounded_channel::<StartTurn>();
            // SQLite connections stay on this thread while foreign runtimes await events.
            std::thread::Builder::new()
                .name("agent-kit".into())
                .spawn(move || {
                    LocalSet::new().block_on(&runtime, async move {
                        while let Some(turn) = pending.recv().await {
                            tokio::task::spawn_local(async move {
                                if let Err(error) = chat::run(
                                    &turn.data_dir,
                                    turn.request,
                                    &turn.events,
                                    turn.cancel,
                                )
                                .await
                                {
                                    let _ = turn.events.send(ChatEvent::Failed {
                                        code: error.code,
                                        message: error.message,
                                    });
                                }
                            });
                        }
                    });
                })?;
            Ok(Runtime { turns, handle })
        })
        .as_ref()
        .map_err(|_| runtime_error())
}

fn runtime_error() -> Failure {
    Failure::new(
        "runtime_unavailable",
        "The Agent Kit runtime is unavailable",
    )
}
