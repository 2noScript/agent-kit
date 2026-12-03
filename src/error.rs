use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::providers::types::looks_like_quota_exhaustion;

/// Machine-readable error category returned by all `agent-kit` requests and stream events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentErrorCode {
    InvalidRequest,
    Authentication,
    NotInstalled,
    QuotaExhausted,
    NotFound,
    Timeout,
    Network,
    ToolExecution,
    Cancelled,
    #[default]
    Upstream,
}

impl AgentErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::Authentication => "authentication",
            Self::NotInstalled => "not_installed",
            Self::QuotaExhausted => "quota_exhausted",
            Self::NotFound => "not_found",
            Self::Timeout => "timeout",
            Self::Network => "network",
            Self::ToolExecution => "tool_execution",
            Self::Cancelled => "cancelled",
            Self::Upstream => "upstream",
        }
    }
}

/// Structured error returned by every `AgentClient` and `AgentProvider` operation so clients
/// always receive both a machine-readable `code` and a clean human-readable `message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentError {
    pub code: AgentErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub retryable: bool,
}

impl AgentError {
    pub fn new(code: AgentErrorCode, message: impl Into<String>) -> Self {
        let raw = message.into();
        let trimmed = raw.trim();
        Self {
            code,
            message: if trimmed.is_empty() {
                format!("Agent request failed ({})", code.as_str())
            } else {
                trimmed.to_string()
            },
            provider: None,
            status_code: None,
            detail: None,
            retryable: matches!(
                code,
                AgentErrorCode::QuotaExhausted | AgentErrorCode::Timeout | AgentErrorCode::Network
            ),
        }
    }

    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        let p = provider.into();
        let trimmed = p.trim();
        self.provider = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        self
    }

    pub fn with_status_code(mut self, status_code: u16) -> Self {
        self.status_code = Some(status_code);
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        let d = detail.into();
        let trimmed = d.trim();
        self.detail = if trimmed.is_empty() {
            None
        } else {
            Some(truncate_chars(trimmed, 1024))
        };
        self
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::InvalidRequest, message)
    }

    pub fn authentication(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::Authentication, message).with_provider(provider)
    }

    pub fn not_installed(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::NotInstalled, message).with_provider(provider)
    }

    pub fn quota_exhausted(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::QuotaExhausted, message).with_provider(provider)
    }

    pub fn not_found(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::NotFound, message).with_provider(provider)
    }

    pub fn timeout(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::Timeout, message).with_provider(provider)
    }

    pub fn network(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::Network, message).with_provider(provider)
    }

    pub fn tool_execution(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::ToolExecution, message).with_provider(provider)
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::Cancelled, message)
    }

    pub fn upstream(provider: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(AgentErrorCode::Upstream, message).with_provider(provider)
    }

    /// Parses an HTTP error response body (JSON or plain text) into a structured `AgentError`
    /// with a clean client-facing `message`, HTTP `status_code`, and optional raw `detail`.
    pub fn from_http_response(provider: &str, label: &str, status: u16, body: &str) -> Self {
        let trimmed = body.trim();
        let extracted = extract_http_error_message(trimmed);
        let message = match extracted {
            Some(ref clean) => format!("{label} HTTP {status}: {clean}"),
            None => format!("{label} returned HTTP {status}"),
        };

        let (code, retryable) = if status == 429
            || looks_like_quota_exhaustion(&message)
            || looks_like_quota_exhaustion(trimmed)
        {
            (AgentErrorCode::QuotaExhausted, true)
        } else {
            match status {
                401 | 403 => (AgentErrorCode::Authentication, false),
                404 => (AgentErrorCode::NotFound, false),
                408 | 504 => (AgentErrorCode::Timeout, true),
                400 | 422 => (AgentErrorCode::InvalidRequest, false),
                502 | 503 => (AgentErrorCode::Upstream, true),
                _ => (AgentErrorCode::Upstream, false),
            }
        };

        let mut err = Self::new(code, message)
            .with_provider(provider)
            .with_status_code(status)
            .with_retryable(retryable);
        if !trimmed.is_empty() {
            err = err.with_detail(trimmed);
        }
        err
    }

    /// Maps a `reqwest` transport or JSON decode error into `Timeout`, `Network`, or `Upstream`.
    pub fn from_reqwest(provider: &str, action: &str, err: &reqwest::Error) -> Self {
        if err.is_timeout() {
            Self::timeout(provider, format!("{action} timed out: {err}"))
        } else if err.is_connect() {
            Self::network(provider, format!("{action} connection failed: {err}"))
        } else if err.is_decode() {
            Self::upstream(provider, format!("{action} returned invalid response: {err}"))
        } else {
            Self::network(provider, format!("{action} request failed: {err}"))
        }
    }

    /// Classifies a CLI stream or stderr failure string without discarding the message.
    pub fn from_cli_message(provider: &str, raw_err: &str) -> Self {
        let trimmed = raw_err.trim();
        let lower = trimmed.to_lowercase();
        let code = if lower.contains("cancelled") || lower.contains("stopped by user") {
            AgentErrorCode::Cancelled
        } else if looks_like_quota_exhaustion(trimmed) {
            AgentErrorCode::QuotaExhausted
        } else if lower.contains("timed out") || lower.contains("timeout") {
            AgentErrorCode::Timeout
        } else if lower.contains("not logged in")
            || lower.contains("auth login")
            || lower.contains("unauthorized")
            || lower.contains("authentication")
            || lower.contains("api key")
        {
            AgentErrorCode::Authentication
        } else {
            AgentErrorCode::Upstream
        };
        Self::new(code, trimmed).with_provider(provider)
    }
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AgentError {}

impl From<AgentError> for String {
    fn from(value: AgentError) -> Self {
        value.message
    }
}

/// Extracts a concise human-readable error message from JSON API bodies or plain text.
pub fn extract_http_error_message(raw_body: &str) -> Option<String> {
    let trimmed = raw_body.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        for ptr in [
            "/error/message",
            "/message",
            "/detail",
            "/error_description",
        ] {
            if let Some(s) = val
                .pointer(ptr)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(truncate_chars(&collapse_whitespace(s), 280));
            }
        }
        if let Some(s) = val
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(truncate_chars(&collapse_whitespace(s), 280));
        }
    }

    let collapsed = collapse_whitespace(trimmed);
    (!collapsed.is_empty()).then(|| truncate_chars(&collapsed, 280))
}

fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let count = raw.chars().count();
    if count <= max_chars {
        raw.to_string()
    } else {
        let prefix: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_json_error_and_maps_status_codes() {
        let err = AgentError::from_http_response(
            "custom",
            "custom",
            401,
            r#"{"error":{"message":"Incorrect API key provided","type":"invalid_request_error","code":"invalid_api_key"}}"#,
        );
        assert_eq!(err.code, AgentErrorCode::Authentication);
        assert_eq!(err.status_code, Some(401));
        assert_eq!(err.provider.as_deref(), Some("custom"));
        assert_eq!(err.message, "custom HTTP 401: Incorrect API key provided");
        assert!(!err.retryable);
        assert!(err.detail.as_deref().unwrap().contains("invalid_api_key"));

        let quota = AgentError::from_http_response(
            "custom",
            "custom",
            429,
            r#"{"error":{"message":"Rate limit reached for requests"}}"#,
        );
        assert_eq!(quota.code, AgentErrorCode::QuotaExhausted);
        assert!(quota.retryable);
        assert_eq!(quota.message, "custom HTTP 429: Rate limit reached for requests");

        let empty = AgentError::from_http_response("custom", "Custom /models", 503, "");
        assert_eq!(empty.code, AgentErrorCode::Upstream);
        assert!(empty.retryable);
        assert_eq!(empty.message, "Custom /models returned HTTP 503");
        assert_eq!(empty.detail, None);
    }
}
