use std::io;

use serde::Serialize;
use uuid::Uuid;

use crate::{
    providers::{
        input::{InputAnswers, InputQuestion},
        types::REASONING_EFFORTS,
    },
    AgentError, AgentErrorCode,
};

#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Enum))]
pub enum ChatProvider {
    Codex,
    Opencode,
    Antigravity,
}

impl ChatProvider {
    pub fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Antigravity => "antigravity",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        [Self::Codex, Self::Opencode, Self::Antigravity]
            .into_iter()
            .find(|provider| provider.id() == id)
    }

    #[doc(hidden)]
    pub fn cli_id(self) -> &'static str {
        match self {
            Self::Antigravity => "agy",
            provider => provider.id(),
        }
    }
}

#[derive(Clone)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Record))]
pub struct ChatRequest {
    pub session_id: Option<String>,
    pub provider_id: ChatProvider,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub prompt: String,
    pub stream: bool,
    pub steerable: bool,
    pub interactive: bool,
}

/// Configuration supplied by the embedding application. System context is not stored in history.
#[derive(Default)]
pub struct ChatSetup {
    pub system_context: String,
    pub auto_approve_tools: bool,
    /// Stable UUID for the application's submission. An existing UUID is never executed twice.
    pub turn_id: Option<Uuid>,
}

pub struct ImportedTurn {
    pub turn_id: String,
    pub steering: Vec<String>,
    pub provider_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub prompt: String,
    pub answer: Option<String>,
    pub status: String,
    pub error: Option<TurnError>,
    pub started_at_ms: i64,
    pub finished_at_ms: i64,
}

pub struct TurnOutcome {
    pub session_id: String,
    pub status: String,
    pub answer: Option<String>,
    pub error: Option<TurnError>,
}

pub enum InputReply {
    Text(String),
    Answers(InputAnswers),
}

#[derive(Debug)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Error))]
pub enum ManagedError {
    Failed { code: String, message: String },
}

impl std::fmt::Display for ManagedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed { code, message } => write!(f, "{code}: {message}"),
        }
    }
}

impl std::error::Error for ManagedError {}

impl From<Failure> for ManagedError {
    fn from(error: Failure) -> Self {
        Self::Failed {
            code: error.code,
            message: error.message,
        }
    }
}

impl From<ManagedError> for Failure {
    fn from(error: ManagedError) -> Self {
        let ManagedError::Failed { code, message } = error;
        Self { code, message }
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPage {
    pub sessions: Vec<SessionSummary>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub session_id: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    pub session_id: String,
    pub turns: Vec<FinishedTurn>,
    pub next_before_sequence: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedTurn {
    pub sequence: i64,
    #[serde(skip)]
    pub turn_id: String,
    pub provider_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub status: String,
    pub prompt: String,
    pub answer: Option<String>,
    pub error: Option<TurnError>,
    pub started_at_ms: i64,
    pub finished_at_ms: i64,
}

#[derive(Serialize)]
pub struct TurnError {
    pub code: String,
    pub message: String,
}

pub fn parse_session_id(id: &str) -> Result<Uuid, Failure> {
    Uuid::parse_str(id).map_err(|_| Failure::new("unknown_session", "Expected an agkit sessionId"))
}

pub fn supported_effort(effort: &str) -> bool {
    effort == "default" || REASONING_EFFORTS.contains(&effort)
}

#[derive(Debug, Serialize)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl Failure {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn storage(err: impl std::fmt::Display) -> Self {
        eprintln!("agkit storage: {err}");
        Self::new(
            "storage_error",
            "Could not read or write the agkit session store",
        )
    }

    pub fn output(_: io::Error) -> Self {
        Self::new("output_closed", "The client closed the CLI output")
    }

    pub fn unknown_session() -> Self {
        Self::new(
            "unknown_session",
            "This sessionId does not exist in the selected agkit data directory",
        )
    }

    pub fn login(error: AgentError) -> Self {
        match error.code {
            AgentErrorCode::Authentication => Self::new("authentication", "Provider login failed"),
            AgentErrorCode::Cancelled => Self::new("cancelled", "Login was cancelled"),
            _ => Self::provider(error, false),
        }
    }

    pub fn provider(error: AgentError, resuming: bool) -> Self {
        let message = error.message.to_ascii_lowercase();
        let mentions_session = ["session", "thread", "conversation", "rollout"]
            .iter()
            .any(|word| message.contains(word));
        let not_found = [
            "not found",
            "does not exist",
            "no conversation",
            "no session",
            "no thread",
            "no rollout",
            "unknown session",
        ]
        .iter()
        .any(|word| message.contains(word));
        if resuming && mentions_session && not_found {
            return Self::new(
                "session_not_found",
                "The provider's saved session does not exist",
            );
        }
        if message.contains("different thread id")
            || message.contains("different conversation id")
            || message.contains("different session than requested")
        {
            return Self::new(
                "session_id_mismatch",
                "The provider returned a different session ID",
            );
        }
        if message.contains("without returning") && mentions_session {
            return Self::new("session_id_missing", "The provider returned no session ID");
        }
        if message.contains("eperm")
            || message.contains("operation not permitted")
            || message.contains("permission denied")
        {
            return Self::new(
                "permission_denied",
                "The provider CLI was denied an operation by its environment",
            );
        }
        if [
            "model not found",
            "unknown model",
            "invalid model",
            "model unavailable",
            "model is not supported",
            "model not supported",
        ]
        .iter()
        .any(|phrase| message.contains(phrase))
        {
            return Self::new(
                "model_unavailable",
                "The provider rejected the selected model",
            );
        }
        let safe = match error.code {
            AgentErrorCode::InvalidRequest => "The provider rejected the request",
            AgentErrorCode::Authentication => "The provider CLI requires authentication",
            AgentErrorCode::NotInstalled => "The provider CLI is not installed",
            AgentErrorCode::QuotaExhausted => "The provider quota was exhausted",
            AgentErrorCode::NotFound => "The provider did not find the requested resource",
            AgentErrorCode::Timeout => "The provider CLI timed out",
            AgentErrorCode::Network => "The provider CLI could not connect",
            AgentErrorCode::ToolExecution => "A provider tool failed",
            AgentErrorCode::Cancelled => "The turn was cancelled",
            AgentErrorCode::Upstream => "The provider CLI failed; inspect its local diagnostics",
        };
        Self::new(error.code.as_str(), safe)
    }
}

#[derive(Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Enum))]
pub enum ChatEvent {
    Started {
        session_id: String,
        turn_id: String,
    },
    AnswerDelta {
        text: String,
    },
    InputRequired {
        session_id: String,
        turn_id: String,
        request_id: String,
        questions: Vec<InputQuestion>,
        expires_at_ms: i64,
    },
    Completed {
        session_id: String,
        answer: String,
    },
    Failed {
        code: String,
        message: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerResult {
    pub session_id: String,
    pub turn_id: String,
    pub accepted: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Record))]
pub struct InputResult {
    pub request_id: String,
    pub submitted: bool,
}
