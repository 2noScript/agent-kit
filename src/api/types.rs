use chrono::{DateTime, Utc};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::{
    managed::{ChatProvider, ChatRequest},
    providers::{
        input::InputAnswers,
        types::{AgentQuotaReading, ProviderAuthState},
    },
};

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

    pub fn managed(self) -> ChatProvider {
        match self {
            Self::Codex => ChatProvider::Codex,
            Self::Opencode => ChatProvider::Opencode,
            Self::Agy => ChatProvider::Antigravity,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatInput {
    pub session_id: Option<String>,
    pub provider_id: Provider,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub interactive: bool,
    #[serde(default)]
    pub stream: bool,
    #[serde(default)]
    pub steerable: bool,
}

impl From<ChatInput> for ChatRequest {
    fn from(input: ChatInput) -> Self {
        Self {
            session_id: input.session_id,
            provider_id: input.provider_id.managed(),
            model: input.model,
            effort: input.effort,
            prompt: input.prompt,
            interactive: input.interactive,
            stream: input.stream,
            steerable: input.steerable,
        }
    }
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDeletion {
    pub session_id: String,
    pub deleted: bool,
}
