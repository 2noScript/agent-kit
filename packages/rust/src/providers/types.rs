use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Generates a unique monotonic session identifier guaranteed non-empty across callers.
pub(crate) fn next_generated_session_id(prefix: &str) -> String {
    let seq = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
    let ts = chrono::Utc::now().timestamp_millis();
    format!("{prefix}-{ts:x}-{seq}")
}

/// Distinguishes direct HTTP LLM loops from local external agent CLIs connected over MCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    BuiltinHttp,
    ExternalCli,
}

/// Runtime availability and authentication status reported to the UI without guessing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAuthState {
    Ready,
    NotInstalled,
    NotAuthenticated,
    NeedsApiKey,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProviderCapabilities {
    pub supports_resume: bool,
    pub supports_mcp: bool,
    pub supports_model_override: bool,
    pub supports_streaming: bool,
    pub requires_api_key: bool,
}

/// Individual rate-limit or quota window (e.g. 5-hour session, 7-day weekly, RPM, TPM).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentQuotaWindow {
    pub id: String,
    pub label: String,
    pub remaining_percent: Option<f64>,
    /// "ok" | "warning" | "exhausted"
    pub status: String,
    pub reset_at: Option<String>,
    pub detail: Option<String>,
}

/// Model option returned by an `AgentProvider` for selection in Chat / Settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub is_default: bool,
    #[serde(default)]
    pub effort_levels: Vec<String>,
    #[serde(default)]
    pub quota: Option<AgentQuotaSnapshot>,
}

/// Real quota / rate-limit / token telemetry observed from a provider CLI or HTTP headers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentQuotaSnapshot {
    pub provider_id: String,
    pub model_id: Option<String>,
    /// "provider_api" | "cli_stream" | "local_usage" | "unsupported"
    pub source: String,
    /// "ok" | "warning" | "exhausted"
    #[serde(default = "default_quota_status")]
    pub status: String,
    /// Remaining capacity percentage (0..=100) only when genuinely reported by provider headers/CLI.
    pub remaining_percent: Option<f64>,
    #[serde(default)]
    pub windows: Vec<AgentQuotaWindow>,
    #[serde(default)]
    pub tokens_per_sec: Option<f64>,
    pub summary: String,
    pub used_tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_cost_usd: Option<f64>,
    pub requests_remaining: Option<u64>,
    pub requests_limit: Option<u64>,
    pub tokens_remaining: Option<u64>,
    pub tokens_limit: Option<u64>,
    pub reset_at: Option<String>,
    pub updated_at: i64,
}

fn default_quota_status() -> String {
    "ok".to_string()
}

pub fn quota_status_for_percent(pct: Option<f64>, explicit: Option<&str>) -> String {
    if let Some(s) = explicit {
        match s {
            "rejected" | "exhausted" => return "exhausted".to_string(),
            "allowed_warning" | "warning" => return "warning".to_string(),
            _ => {}
        }
    }
    match pct {
        Some(v) if v <= 0.0 => "exhausted".to_string(),
        Some(v) if v <= 20.0 => "warning".to_string(),
        _ => "ok".to_string(),
    }
}

pub fn compute_tokens_per_sec(
    output_tokens: Option<u64>,
    started: std::time::Instant,
) -> Option<f64> {
    let out = output_tokens?;
    if out == 0 {
        return None;
    }
    let secs = started.elapsed().as_secs_f64();
    if secs < 0.05 {
        return None;
    }
    Some((out as f64 / secs * 10.0).round() / 10.0)
}

pub fn detect_quota_exhaustion_snapshot(
    provider_id: &str,
    model_id: Option<&str>,
    source: &str,
    err_text: &str,
) -> Option<AgentQuotaSnapshot> {
    let lower = err_text.to_lowercase();
    let looks_exhausted = lower.contains("quota")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("usage_limit")
        || lower.contains("resource_exhausted")
        || lower.contains("429")
        || lower.contains("credit balance")
        || lower.contains("limit reached");
    if !looks_exhausted {
        return None;
    }
    let now = chrono::Utc::now().timestamp();
    Some(AgentQuotaSnapshot {
        provider_id: provider_id.to_string(),
        model_id: model_id.map(ToOwned::to_owned),
        source: source.to_string(),
        status: "exhausted".to_string(),
        remaining_percent: Some(0.0),
        windows: vec![AgentQuotaWindow {
            id: "limit".to_string(),
            label: "Limit".to_string(),
            remaining_percent: Some(0.0),
            status: "exhausted".to_string(),
            reset_at: None,
            detail: Some(err_text.chars().take(120).collect()),
        }],
        tokens_per_sec: None,
        summary: err_text.chars().take(160).collect(),
        used_tokens: None,
        input_tokens: None,
        output_tokens: None,
        total_cost_usd: None,
        requests_remaining: None,
        requests_limit: None,
        tokens_remaining: None,
        tokens_limit: None,
        reset_at: None,
        updated_at: now,
    })
}

pub(crate) fn quota_snapshot_from_rate_limit_info(
    provider_id: &str,
    model_id: Option<&str>,
    source: &str,
    info: &serde_json::Value,
) -> AgentQuotaSnapshot {
    let utilization = info.get("utilization").and_then(|v| v.as_f64());
    let remaining_percent = utilization.map(|u| ((1.0 - u) * 100.0).clamp(0.0, 100.0));
    let raw_status = info
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("allowed");
    let kind_label = info
        .get("rateLimitType")
        .and_then(|v| v.as_str())
        .unwrap_or("window");
    let window_id = if kind_label.contains("five_hour") || kind_label == "5h" {
        "five_hour"
    } else if kind_label.contains("seven_day") || kind_label == "7d" {
        "seven_day"
    } else if kind_label.contains("daily") || kind_label == "1d" {
        "daily"
    } else {
        kind_label
    };
    let short_label = match window_id {
        "five_hour" => "5h",
        "seven_day" => "7d",
        "daily" => "1d",
        _ => kind_label,
    };
    let resets_at = info.get("resetsAt").and_then(|v| {
        v.as_str()
            .map(ToOwned::to_owned)
            .or_else(|| v.as_i64().map(|ts| ts.to_string()))
    });
    let win_status = quota_status_for_percent(remaining_percent, Some(raw_status));
    let summary = match remaining_percent {
        Some(pct) => format!("{short_label} {pct:.0}% ({raw_status})"),
        None => format!("Rate limit {short_label}: {raw_status}"),
    };
    let window = AgentQuotaWindow {
        id: window_id.to_string(),
        label: short_label.to_string(),
        remaining_percent,
        status: win_status.clone(),
        reset_at: resets_at.clone(),
        detail: Some(summary.clone()),
    };
    AgentQuotaSnapshot {
        provider_id: provider_id.to_string(),
        model_id: model_id.map(ToOwned::to_owned),
        source: source.to_string(),
        status: win_status,
        remaining_percent,
        windows: vec![window],
        tokens_per_sec: None,
        summary,
        used_tokens: None,
        input_tokens: None,
        output_tokens: None,
        total_cost_usd: None,
        requests_remaining: None,
        requests_limit: None,
        tokens_remaining: None,
        tokens_limit: None,
        reset_at: resets_at,
        updated_at: chrono::Utc::now().timestamp(),
    }
}

/// Public status card returned to Tauri & React for every registered provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProviderDescriptor {
    pub id: String,
    pub display_name: String,
    pub kind: ProviderKind,
    pub auth_state: ProviderAuthState,
    pub binary_path: Option<String>,
    pub mcp_attached: bool,
    pub status_detail: String,
    pub default_model: String,
    pub install_command: Option<String>,
    pub login_command: Option<String>,
    pub capabilities: AgentProviderCapabilities,
}

/// Unified turn input passed through the single `AgentProvider` trait boundary.
#[derive(Debug, Clone, Default)]
pub struct AgentTurnRequest {
    pub chat_id: String,
    pub turn_id: String,
    pub context_id: String,
    pub context_name: String,
    pub prompt: String,
    pub system_context: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub external_session_id: Option<String>,
    pub mcp_url: String,
    pub mcp_server_name: String,
    pub working_dir: PathBuf,
    pub auto_approve_tools: bool,
}

impl AgentTurnRequest {
    /// Creates a minimal turn request with only a prompt; unset fields use safe defaults.
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            ..Default::default()
        }
    }
}

/// Aggregated result returned by `AgentClient::run_turn`, `AgentClient::stream_llm`, and `AgentClient::run_llm`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurnResult {
    pub session_id: String,
    pub answer: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<AgentLlmMessage>,
    pub quota: Option<AgentQuotaSnapshot>,
}

/// Role of a message in a multi-turn OpenAI-compatible HTTP LLM request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentLlmRole {
    System,
    User,
    Assistant,
    Tool,
}

/// JSON-Schema definition of a native function/tool exposed to an LLM provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// Normalized tool invocation emitted by an HTTP LLM provider.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Single message inside a multi-turn HTTP LLM conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLlmMessage {
    pub role: AgentLlmRole,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<AgentToolCall>,
}

impl AgentLlmMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: AgentLlmRole::System,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: AgentLlmRole::User,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: AgentLlmRole::Assistant,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: AgentLlmRole::Tool,
            content: content.into(),
            tool_call_id: Some(tool_call_id.into()),
            tool_calls: Vec::new(),
        }
    }
}

/// Request payload for `AgentClient::stream_llm` / `AgentClient::run_llm`.
#[derive(Debug, Clone, Default)]
pub struct AgentLlmRequest {
    pub session_id: Option<String>,
    pub messages: Vec<AgentLlmMessage>,
    pub tools: Vec<AgentToolDefinition>,
    pub system_context: String,
    pub max_tool_rounds: Option<usize>,
}

impl AgentLlmRequest {
    /// Creates a minimal single-user-message LLM request.
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            messages: vec![AgentLlmMessage::user(prompt)],
            ..Default::default()
        }
    }
}

/// Normalized streaming event emitted by every external agent adapter back to `agent_runtime`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[allow(clippy::large_enum_variant)]
pub enum AgentStreamEvent {
    SessionStarted {
        session_id: String,
    },
    Step {
        action: String,
        text: String,
        url: Option<String>,
    },
    AnswerDelta {
        text: String,
    },
    QuotaUpdated {
        quota: AgentQuotaSnapshot,
    },
    Completed {
        answer: String,
        session_id: Option<String>,
    },
    Failed {
        error: String,
    },
}

/// Shared configuration for an agent provider (`openai`, `anthropic`, `gemini`, `custom`, or external CLI).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AgentProviderConfig {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_max_steps")]
    pub max_steps: usize,
    #[serde(default = "default_auto_approve")]
    pub auto_approve_tools: bool,
}

fn default_max_steps() -> usize {
    12
}

fn default_auto_approve() -> bool {
    true
}
