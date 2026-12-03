use std::path::PathBuf;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use crate::mcp_agents::{
    has_mcp_server, install_mcp_server, list_mcp_agents, uninstall_mcp_server, McpAgentInfo,
    McpInstallResult,
};
use crate::console::AgentConsole;
use crate::error::{AgentError, AgentErrorCode};
use crate::providers;
use crate::providers::adapters::http::{
    complete_json, stream_llm_with_tools, stream_llm_with_tools_steerable,
};
use crate::providers::provider::AgentProvider;
use crate::providers::types::{
    next_generated_session_id, AgentLlmRequest, AgentModelOption, AgentProviderConfig,
    AgentProviderDescriptor, AgentQuotaSnapshot, AgentStreamEvent, AgentToolCall, AgentTurnRequest,
    AgentTurnResult,
};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn map_mcp_error(agent_id: &str, msg: String) -> AgentError {
    let lower = msg.to_lowercase();
    let code = if lower.contains("unknown") {
        AgentErrorCode::NotFound
    } else if lower.contains("empty")
        || lower.contains("invalid")
        || lower.contains("missing")
        || lower.contains("must ")
        || lower.contains("required")
    {
        AgentErrorCode::InvalidRequest
    } else {
        AgentErrorCode::Upstream
    };
    AgentError::new(code, msg).with_provider(agent_id)
}

/// Host-supplied tool executor invoked automatically by `AgentClient::stream_llm` / `run_llm`
/// when an HTTP LLM provider emits native function/tool calls.
pub trait AgentToolExecutor: Send + Sync {
    fn execute_tool<'a>(&'a self, call: &'a AgentToolCall) -> BoxFuture<'a, Result<String, String>>;
}

/// Single unified entry-point interface for consuming `agent-kit` in any application
/// (Unlimited Browser, Editor, CLI, desktop apps).
#[derive(Debug, Clone)]
pub struct AgentClient {
    mcp_server_name: String,
    http: reqwest::Client,
    console: AgentConsole,
}

impl AgentClient {
    /// Creates a new `AgentClient` scoped to the host application's MCP server name
    /// with its own isolated `AgentConsole` store.
    pub fn new(mcp_server_name: impl Into<String>) -> Self {
        Self {
            mcp_server_name: mcp_server_name.into(),
            http: reqwest::Client::new(),
            console: AgentConsole::new(),
        }
    }

    /// Creates a new `AgentClient` using a caller-supplied `reqwest::Client` (e.g. custom proxy/timeout).
    pub fn with_http_client(mcp_server_name: impl Into<String>, http: reqwest::Client) -> Self {
        Self {
            mcp_server_name: mcp_server_name.into(),
            http,
            console: AgentConsole::new(),
        }
    }

    /// Creates a new `AgentClient` bound to a specific `AgentConsole` (e.g. `AgentConsoleService::global()` or per-session console).
    pub fn with_console(mcp_server_name: impl Into<String>, console: AgentConsole) -> Self {
        Self {
            mcp_server_name: mcp_server_name.into(),
            http: reqwest::Client::new(),
            console,
        }
    }

    pub fn mcp_server_name(&self) -> &str {
        &self.mcp_server_name
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    /// Returns the human-in-the-loop `AgentConsole` scoped to this client instance.
    pub fn console(&self) -> &AgentConsole {
        &self.console
    }

    /// Resolves a registered provider strictly by canonical ID (no cross-provider fallback).
    pub fn provider(&self, provider_id: &str) -> Result<&'static dyn AgentProvider, AgentError> {
        providers::get_provider(provider_id)
    }

    /// Inspects live readiness and MCP attachment for a single registered provider.
    pub async fn inspect_provider(
        &self,
        provider_id: &str,
        cfg: &AgentProviderConfig,
    ) -> Result<AgentProviderDescriptor, AgentError> {
        providers::inspect_provider(provider_id, cfg, &self.mcp_server_name).await
    }

    /// Lists live status descriptors across all registered HTTP and CLI providers.
    pub async fn list_providers(
        &self,
        cfg: &AgentProviderConfig,
    ) -> Vec<AgentProviderDescriptor> {
        providers::list_providers(cfg, &self.mcp_server_name).await
    }

    /// Lists available models for the requested provider.
    pub async fn list_models(
        &self,
        provider_id: &str,
        cfg: &AgentProviderConfig,
    ) -> Result<Vec<AgentModelOption>, AgentError> {
        providers::list_provider_models(provider_id, cfg).await
    }

    /// Inspects unified quota/usage telemetry for the requested provider.
    pub async fn inspect_quota(
        &self,
        provider_id: &str,
        cfg: &AgentProviderConfig,
        cached: Option<&AgentQuotaSnapshot>,
    ) -> Result<AgentQuotaSnapshot, AgentError> {
        providers::inspect_provider_quota(provider_id, cfg, cached).await
    }

    /// Lists detected external MCP agent clients and whether this app's server is connected.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn list_mcp_agents(&self) -> Vec<McpAgentInfo> {
        list_mcp_agents(&self.mcp_server_name)
    }

    /// Checks whether `server_name` (or this client's `mcp_server_name` when `None`) is configured for `agent_id`.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn has_mcp_server(
        &self,
        agent_id: &str,
        server_name: Option<&str>,
    ) -> Result<bool, AgentError> {
        let name = server_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.mcp_server_name);
        has_mcp_server(agent_id, name).map_err(|msg| map_mcp_error(agent_id, msg))
    }

    /// Installs or overwrites MCP server(s) in `agent_id` from a standard `.mcp.json` `{ "mcpServers": { ... } }` payload.
    /// When any key already exists, it is overwritten and reported in `overwritten` / `warning`.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn install_mcp_server(
        &self,
        agent_id: &str,
        mcp_config: &Value,
    ) -> Result<McpInstallResult, AgentError> {
        install_mcp_server(agent_id, mcp_config).map_err(|msg| map_mcp_error(agent_id, msg))
    }

    /// Removes `server_name` (or this client's `mcp_server_name` when `None`) from `agent_id` config.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn uninstall_mcp_server(
        &self,
        agent_id: &str,
        server_name: Option<&str>,
    ) -> Result<(), AgentError> {
        let name = server_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.mcp_server_name);
        uninstall_mcp_server(agent_id, name).map_err(|msg| map_mcp_error(agent_id, msg))
    }

    /// Executes a single JSON-mode HTTP completion using the configured HTTP provider.
    pub async fn complete_json(
        &self,
        cfg: &AgentProviderConfig,
        system_prompt: &str,
        user_prompt: &str,
        session_id: Option<&str>,
    ) -> Result<(Value, AgentQuotaSnapshot), AgentError> {
        complete_json(&self.http, cfg, system_prompt, user_prompt, session_id).await
    }

    /// Streams a multi-turn OpenAI-compatible HTTP LLM conversation, running native tool calls when supplied.
    pub async fn stream_llm(
        &self,
        cfg: &AgentProviderConfig,
        req: AgentLlmRequest,
        executor: Option<&dyn AgentToolExecutor>,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> Result<AgentTurnResult, AgentError> {
        stream_llm_with_tools(&self.http, cfg, req, executor, events, cancel).await
    }

    /// Streams a multi-turn OpenAI-compatible HTTP LLM conversation with optional mid-run steer injection.
    pub async fn stream_llm_steerable(
        &self,
        cfg: &AgentProviderConfig,
        req: AgentLlmRequest,
        executor: Option<&dyn AgentToolExecutor>,
        steer_rx: Option<mpsc::UnboundedReceiver<String>>,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> Result<AgentTurnResult, AgentError> {
        stream_llm_with_tools_steerable(&self.http, cfg, req, executor, steer_rx, events, cancel)
            .await
    }

    /// Runs a multi-turn OpenAI-compatible HTTP LLM conversation to completion and returns its unified `AgentTurnResult`.
    pub async fn run_llm(
        &self,
        cfg: &AgentProviderConfig,
        req: AgentLlmRequest,
        executor: Option<&dyn AgentToolExecutor>,
    ) -> Result<AgentTurnResult, AgentError> {
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        self.stream_llm(cfg, req, executor, tx, cancel_rx).await
    }

    /// Verify that OpenCode can resume an existing session in this working directory.
    pub async fn verify_opencode_session(
        &self,
        session_id: &str,
        working_dir: &std::path::Path,
    ) -> Result<(), AgentError> {
        providers::adapters::opencode::verify_session(session_id, working_dir).await
    }

    /// Runs a streaming turn on any external CLI provider.
    pub async fn execute_turn(
        &self,
        provider_id: &str,
        mut req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> Result<(), AgentError> {
        if req.working_dir.as_os_str().is_empty() {
            req.working_dir = PathBuf::from(".");
        }
        let provider = match self.provider(provider_id) {
            Ok(p) => p,
            Err(err) => {
                let _ = events.send(AgentStreamEvent::failed(&err));
                return Err(err);
            }
        };
        provider.execute_turn(req, events, cancel).await
    }

    /// Runs a single external CLI turn to completion and returns its unified `AgentTurnResult`.
    pub async fn run_turn(
        &self,
        provider_id: &str,
        req: AgentTurnRequest,
    ) -> Result<AgentTurnResult, AgentError> {
        let fallback_sid = req
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                let c = req.chat_id.trim();
                if c.is_empty() {
                    None
                } else {
                    Some(c.to_string())
                }
            });
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        self.execute_turn(provider_id, req, tx, cancel_rx).await?;

        let mut session_id: Option<String> = None;
        let mut quota: Option<AgentQuotaSnapshot> = None;
        let mut completed: Option<(String, Option<String>)> = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentStreamEvent::SessionStarted { session_id: sid } => {
                    session_id = Some(sid);
                }
                AgentStreamEvent::QuotaUpdated { quota: q } => {
                    quota = Some(q);
                }
                AgentStreamEvent::Completed {
                    answer,
                    session_id: sid,
                } => {
                    completed = Some((answer, sid.or(session_id.take())));
                }
                AgentStreamEvent::Failed { .. } => {
                    return Err(ev.into_agent_error().unwrap_or_else(|| {
                        AgentError::upstream(provider_id, "Provider turn failed")
                    }));
                }
                AgentStreamEvent::Step { .. } | AgentStreamEvent::AnswerDelta { .. } => {}
            }
        }
        let (answer, sid) = completed.ok_or_else(|| {
            AgentError::upstream(provider_id, "Provider turn finished without completion event")
        })?;
        let final_sid = sid
            .or(session_id)
            .or(fallback_sid)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| next_generated_session_id("turn"));
        Ok(AgentTurnResult {
            session_id: final_sid,
            answer,
            messages: Vec::new(),
            quota,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_resolves_providers_and_rejects_unknown() {
        let client = AgentClient::new("test-editor");
        assert_eq!(client.mcp_server_name(), "test-editor");
        assert_eq!(client.provider("custom").unwrap().id(), "custom");
        assert_eq!(client.provider("claude-code").unwrap().id(), "claude-code");
        assert!(client.provider("openai").is_err());
        assert!(client.provider("grok").is_err());
        assert!(client.provider("nonexistent").is_err());
    }
}
