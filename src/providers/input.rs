use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

use super::types::AgentError;

pub type InputAnswers = BTreeMap<String, Vec<String>>;

// Reserved for Codex adapter-generated approvals. Native user questions cannot use this prefix.
pub(crate) const MCP_APPROVAL_PREFIX: &str = "agkit:mcp:";
pub(crate) const ALLOW_MCP_SESSION: &str = "allowSession";

#[derive(Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct InputQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<InputOption>,
    pub allow_other: bool,
    pub multiple: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_selections: Option<u32>,
}

#[derive(Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "uniffi-bindings", derive(uniffi::Record))]
pub struct InputOption {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
}

pub struct InputRequest {
    pub questions: Vec<InputQuestion>,
    pub reply: oneshot::Sender<InputAnswers>,
}

pub async fn request(
    input: &mpsc::Sender<InputRequest>,
    questions: Vec<InputQuestion>,
) -> Result<InputAnswers, AgentError> {
    let (reply, answer) = oneshot::channel();
    input
        .send(InputRequest { questions, reply })
        .await
        .map_err(|_| AgentError::cancelled("The user input channel closed"))?;
    answer
        .await
        .map_err(|_| AgentError::cancelled("The user input channel closed"))
}
