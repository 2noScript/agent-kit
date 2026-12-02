mod protocols;
mod quota;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

use crate::providers::provider::AgentProvider;
use crate::providers::types::{
    AgentModelOption, AgentProviderCapabilities, AgentProviderConfig, AgentProviderDescriptor,
    AgentQuotaSnapshot, AgentStreamEvent, AgentTurnRequest, ProviderAuthState, ProviderKind,
};

use protocols::{effort_levels_for_http_model, resolve_protocol};
use quota::build_http_quota_snapshot;

/// Parameterized adapter for direct HTTP LLM endpoints (`openai`, `anthropic`, `gemini`, `grok`, `custom`).
pub struct HttpProvider {
    id: &'static str,
    display_name: &'static str,
    default_model: &'static str,
    requires_api_key: bool,
}

impl HttpProvider {
    pub const fn new(
        id: &'static str,
        display_name: &'static str,
        default_model: &'static str,
        requires_api_key: bool,
    ) -> Self {
        Self {
            id,
            display_name,
            default_model,
            requires_api_key,
        }
    }
}

async fn send_json_request(
    req: reqwest::RequestBuilder,
    label: &str,
) -> Result<(Value, reqwest::header::HeaderMap), String> {
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("{label} returned HTTP {}", resp.status()));
    }
    let headers = resp.headers().clone();
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok((val, headers))
}

impl AgentProvider for HttpProvider {
    fn id(&self) -> &'static str {
        self.id
    }

    fn display_name(&self) -> &'static str {
        self.display_name
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::BuiltinHttp
    }

    fn capabilities(&self) -> AgentProviderCapabilities {
        AgentProviderCapabilities {
            supports_resume: false,
            supports_mcp: false,
            supports_model_override: true,
            supports_streaming: false,
            requires_api_key: self.requires_api_key,
        }
    }

    fn inspect_status<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
        _mcp_server_name: &'a str,
    ) -> BoxFuture<'a, AgentProviderDescriptor> {
        let id = self.id.to_string();
        let display_name = self.display_name.to_string();
        let default_model = self.default_model.to_string();
        let capabilities = self.capabilities();
        let configured_for_self = cfg.provider == self.id;
        let has_key = configured_for_self && !cfg.api_key.trim().is_empty();
        let has_base = configured_for_self && !cfg.base_url.trim().is_empty();

        let (auth_state, status_detail) = if !self.requires_api_key {
            if configured_for_self && has_base {
                (ProviderAuthState::Ready, format!("Endpoint: {}", cfg.base_url))
            } else {
                (
                    ProviderAuthState::Ready,
                    "Set Base URL in AI Agent & Provider settings".to_string(),
                )
            }
        } else if has_key {
            let active_model = if cfg.model.trim().is_empty() {
                &default_model
            } else {
                &cfg.model
            };
            (
                ProviderAuthState::Ready,
                format!("API key configured ({active_model})"),
            )
        } else {
            (
                ProviderAuthState::NeedsApiKey,
                "Configure API key in AI Agent & Provider settings".to_string(),
            )
        };

        Box::pin(async move {
            AgentProviderDescriptor {
                id,
                display_name,
                kind: ProviderKind::BuiltinHttp,
                auth_state,
                binary_path: None,
                mcp_attached: false,
                status_detail,
                default_model,
                install_command: None,
                login_command: None,
                capabilities,
            }
        })
    }

    fn list_models<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, String>> {
        let id = self.id;
        let display_name = self.display_name;
        let default_model = self.default_model;
        let requires_key = self.requires_api_key;
        Box::pin(async move {
            if requires_key && (cfg.provider != id || cfg.api_key.trim().is_empty()) {
                return Err(format!(
                    "Configure your {display_name} API key to fetch available models"
                ));
            }
            let protocol = resolve_protocol(id)?;
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .map_err(|e| e.to_string())?;

            let req = protocol.models_request(&client, cfg);
            let (val, _) = send_json_request(req, &format!("{display_name} /models")).await?;
            let mut models = protocol.parse_models(&val, default_model, id);

            if models.is_empty() {
                models.push(AgentModelOption {
                    id: default_model.to_string(),
                    label: default_model.to_string(),
                    description: Some("Default".to_string()),
                    is_default: true,
                    effort_levels: effort_levels_for_http_model(id, default_model),
                    quota: None,
                });
            }
            Ok(models)
        })
    }

    fn inspect_quota<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
        cached: Option<&'a AgentQuotaSnapshot>,
    ) -> BoxFuture<'a, Option<AgentQuotaSnapshot>> {
        let id = self.id;
        let cached_owned = cached.cloned();

        Box::pin(async move {
            let snap = cached_owned?;
            // Custom OpenAI-compatible endpoints often do not emit rate-limit headers;
            // only surface a snapshot if real quota data was reported.
            if id == "custom"
                && snap.remaining_percent.is_none()
                && snap.requests_remaining.is_none()
                && snap.tokens_remaining.is_none()
            {
                return None;
            }
            Some(snap)
        })
    }

    fn attach_mcp(&self, _mcp_server_name: &str, _mcp_url: &str) -> Result<(), String> {
        Err(format!(
            "Provider '{}' uses direct HTTP completions and does not require external MCP setup",
            self.id
        ))
    }

    fn detach_mcp(&self, _mcp_server_name: &str) -> Result<(), String> {
        Err(format!(
            "Provider '{}' uses direct HTTP completions and does not require external MCP setup",
            self.id
        ))
    }

    fn execute_turn<'a>(
        &'a self,
        _req: AgentTurnRequest,
        _events: mpsc::UnboundedSender<AgentStreamEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), String>> {
        let id = self.id;
        Box::pin(async move {
            Err(format!(
                "Direct HTTP provider '{id}' executes via complete_json / run_host_loop"
            ))
        })
    }
}

/// Executes a single JSON-mode HTTP completion against Anthropic, Gemini, OpenAI, or compatible endpoints
/// and returns `(parsed_json, quota_snapshot)`.
pub async fn complete_json(
    client: &reqwest::Client,
    cfg: &AgentProviderConfig,
    system_prompt: &str,
    user_prompt: &str,
) -> Result<(Value, AgentQuotaSnapshot), String> {
    let protocol = resolve_protocol(&cfg.provider)?;
    if cfg.provider != "custom" && cfg.api_key.trim().is_empty() {
        return Err(format!(
            "API key is required for HTTP provider '{}'",
            cfg.provider
        ));
    }
    let started = std::time::Instant::now();
    let req = protocol.completion_request(client, cfg, system_prompt, user_prompt);
    let (val, headers) = send_json_request(req, &cfg.provider).await?;
    let quota_snap =
        build_http_quota_snapshot(&cfg.provider, &cfg.model, &headers, &val, started);
    let raw_text = protocol.extract_completion_text(&val);

    let cleaned = raw_text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let parsed = serde_json::from_str::<Value>(cleaned)
        .map_err(|e| format!("Invalid JSON response from model: {e}"))?;
    Ok((parsed, quota_snap))
}
