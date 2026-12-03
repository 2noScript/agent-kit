use std::io::{self, Write};

use agent_kit::{
    providers::input::InputAnswers,
    providers::types::{AgentQuotaReading, ProviderAuthState, REASONING_EFFORTS},
    AgentError, AgentErrorCode,
};
use chrono::{DateTime, Utc};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Opencode,
    Agy,
}

impl Provider {
    pub fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Agy => "agy",
        }
    }

    pub fn adapter_id(self) -> &'static str {
        match self {
            Self::Agy => "antigravity",
            provider => provider.id(),
        }
    }

    pub fn from_adapter_id(id: &str) -> Option<Self> {
        Self::value_variants()
            .iter()
            .copied()
            .find(|provider| provider.adapter_id() == id)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatRequest {
    pub session_id: Option<String>,
    pub provider_id: Provider,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub interactive: bool,
}

pub enum InputReply {
    Text(String),
    Answers(InputAnswers),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputAnswerRequest {
    pub request_id: Option<String>,
    pub answers: InputAnswers,
}

#[derive(Serialize)]
pub struct ProviderList {
    pub providers: Vec<ProviderEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntry {
    pub provider_id: Provider,
    pub name: &'static str,
}

#[derive(Serialize)]
pub struct ProviderStatuses {
    pub providers: Vec<ProviderStatus>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub provider_id: Provider,
    pub name: &'static str,
    pub installed: bool,
    pub auth_state: Option<ProviderAuthState>,
    pub binary_path: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginResult {
    pub provider_id: Provider,
    pub name: &'static str,
    pub completed: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaReport {
    pub provider_id: Provider,
    pub available: bool,
    pub checked_at: DateTime<Utc>,
    pub items: Vec<AgentQuotaReading>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelList {
    pub provider_id: Provider,
    pub models: Vec<ModelEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelEntry {
    pub id: String,
    #[serde(skip)]
    pub display_id: String,
    pub name: String,
    pub effort_levels: Vec<String>,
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
pub struct SessionDeletion {
    pub session_id: String,
    pub deleted: bool,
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
    pub provider_id: Provider,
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
    pub code: &'static str,
    pub message: String,
}

impl Failure {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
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
pub enum Event<'a> {
    Started {
        session_id: &'a str,
        turn_id: &'a str,
    },
    AnswerDelta {
        text: &'a str,
    },
    InputRequired {
        session_id: &'a str,
        turn_id: &'a str,
        request_id: &'a str,
        questions: &'a [agent_kit::providers::input::InputQuestion],
        expires_at_ms: i64,
    },
    Completed {
        session_id: &'a str,
        answer: &'a str,
    },
    Failed {
        code: &'a str,
        message: &'a str,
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
pub struct InputResult {
    pub request_id: String,
    pub submitted: bool,
}

pub fn write_json_line(output: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *output, value)?;
    output.write_all(b"\n")?;
    output.flush()
}
