use std::collections::HashMap;
use std::path::PathBuf;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use crate::mcp_agents::{install_mcp_server, list_mcp_agents, uninstall_mcp_server, McpAgentInfo};
use crate::console::AgentConsole;
use crate::providers;
use crate::providers::adapters::http::{complete_json, stream_llm_with_tools};
use crate::providers::provider::AgentProvider;
use crate::providers::types::{
    detect_quota_exhaustion_snapshot, next_generated_session_id, AgentLlmRequest, AgentModelOption,
    AgentProviderConfig, AgentProviderDescriptor, AgentQuotaSnapshot, AgentStreamEvent,
    AgentToolCall, AgentTurnRequest, AgentTurnResult,
};

/// Host-supplied tool executor invoked automatically by `AgentClient::stream_chat` / `run_chat`
/// when an HTTP LLM provider emits native function/tool calls.
pub trait AgentToolExecutor: Send + Sync {
    fn execute_tool<'a>(&'a self, call: &'a AgentToolCall) -> BoxFuture<'a, Result<String, String>>;
}

/// Observation captured by an application host (Browser, Editor, etc.) before each HTTP LLM step.
#[derive(Debug, Clone)]
pub struct HostObservation {
    pub url: Option<String>,
    pub prompt_context: String,
    pub immediate_pause: Option<(String, String)>,
}

/// Normalized step outcome returned by an `AgentToolHost` after executing one LLM plan.
#[derive(Debug, Clone)]
pub enum HostStepOutcome {
    Continue {
        action: String,
        text: String,
        url: Option<String>,
        log_entry: String,
    },
    PauseForHuman {
        action: String,
        text: String,
        url: Option<String>,
        reason: String,
        question: String,
    },
    Finished {
        action: String,
        text: String,
        url: Option<String>,
        answer: String,
        structured_output: HashMap<String, String>,
        memory_updates: Vec<String>,
    },
}

/// Optional host interface allowing any app (Editor, Browser, CLI) to reuse the built-in
/// multi-step HTTP JSON agent loop through `AgentClient::run_host_loop`.
pub trait AgentToolHost: Send + Sync {
    fn observe<'a>(&'a self, step_idx: usize) -> BoxFuture<'a, Result<HostObservation, String>>;

    fn build_prompts(
        &self,
        goal: &str,
        history: &[String],
        observation: &HostObservation,
    ) -> (String, String);

    fn execute_plan<'a>(
        &'a self,
        step_idx: usize,
        observation: &'a HostObservation,
        plan: Value,
    ) -> BoxFuture<'a, Result<HostStepOutcome, String>>;
}

/// Execution options for `AgentClient::run_host_loop`.
#[derive(Debug, Clone)]
pub struct AgentHostLoopConfig {
    pub goal: String,
    pub max_steps: usize,
    pub initial_history: Vec<String>,
}

/// Terminal outcome returned by `AgentClient::run_host_loop`.
#[derive(Debug, Clone)]
pub enum HostLoopOutcome {
    Finished {
        answer: String,
        structured_output: HashMap<String, String>,
        memory_updates: Vec<String>,
    },
    PausedForHuman {
        reason: String,
        question: String,
    },
    ReachedMaxSteps,
    Cancelled,
}

/// Progress events emitted by `AgentClient::run_host_loop`.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum HostLoopEvent {
    Step {
        index: usize,
        action: String,
        text: String,
        url: Option<String>,
    },
    QuotaUpdated(AgentQuotaSnapshot),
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
    pub fn provider(&self, provider_id: &str) -> Result<&'static dyn AgentProvider, String> {
        providers::get_provider(provider_id)
    }

    /// Inspects live readiness and MCP attachment for a single registered provider.
    pub async fn inspect_provider(
        &self,
        provider_id: &str,
        cfg: &AgentProviderConfig,
    ) -> Result<AgentProviderDescriptor, String> {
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
    ) -> Result<Vec<AgentModelOption>, String> {
        providers::list_provider_models(provider_id, cfg).await
    }

    /// Inspects real quota telemetry for the requested provider.
    pub async fn inspect_quota(
        &self,
        provider_id: &str,
        cfg: &AgentProviderConfig,
        cached: Option<&AgentQuotaSnapshot>,
    ) -> Result<Option<AgentQuotaSnapshot>, String> {
        providers::inspect_provider_quota(provider_id, cfg, cached).await
    }

    /// Attaches the host application's MCP endpoint to an external CLI provider.
    pub fn attach_mcp(&self, provider_id: &str, mcp_url: &str) -> Result<(), String> {
        providers::attach_provider_mcp(provider_id, &self.mcp_server_name, mcp_url)
    }

    /// Removes the host application's MCP endpoint from an external CLI provider.
    pub fn detach_mcp(&self, provider_id: &str) -> Result<(), String> {
        providers::detach_provider_mcp(provider_id, &self.mcp_server_name)
    }

    /// Lists detected external MCP agent clients and whether this app's server is connected.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn list_mcp_agents(&self) -> Vec<McpAgentInfo> {
        list_mcp_agents(&self.mcp_server_name)
    }

    /// Installs this app's MCP server into the specified external MCP client config.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn install_mcp_server(&self, agent_id: &str, mcp_url: &str) -> Result<(), String> {
        install_mcp_server(agent_id, &self.mcp_server_name, mcp_url)
    }

    /// Removes this app's MCP server from the specified external MCP client config.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn uninstall_mcp_server(&self, agent_id: &str) -> Result<(), String> {
        uninstall_mcp_server(agent_id, &self.mcp_server_name)
    }

    /// Executes a single JSON-mode HTTP completion using the configured HTTP provider.
    pub async fn complete_json(
        &self,
        cfg: &AgentProviderConfig,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<(Value, AgentQuotaSnapshot), String> {
        complete_json(&self.http, cfg, system_prompt, user_prompt).await
    }

    /// Streams a multi-turn OpenAI-compatible HTTP LLM conversation, running native tool calls when supplied.
    pub async fn stream_llm(
        &self,
        cfg: &AgentProviderConfig,
        req: AgentLlmRequest,
        executor: Option<&dyn AgentToolExecutor>,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> Result<AgentTurnResult, String> {
        stream_llm_with_tools(&self.http, cfg, req, executor, events, cancel).await
    }

    /// Runs a multi-turn OpenAI-compatible HTTP LLM conversation to completion and returns its unified `AgentTurnResult`.
    pub async fn run_llm(
        &self,
        cfg: &AgentProviderConfig,
        req: AgentLlmRequest,
        executor: Option<&dyn AgentToolExecutor>,
    ) -> Result<AgentTurnResult, String> {
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        self.stream_llm(cfg, req, executor, tx, cancel_rx).await
    }

    /// Runs a streaming turn on any external CLI provider.
    pub async fn execute_turn(
        &self,
        provider_id: &str,
        mut req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> Result<(), String> {
        if req.mcp_server_name.trim().is_empty() {
            req.mcp_server_name = self.mcp_server_name.clone();
        }
        if req.working_dir.as_os_str().is_empty() {
            req.working_dir = PathBuf::from(".");
        }
        let provider = self.provider(provider_id)?;
        provider.execute_turn(req, events, cancel).await
    }

    /// Runs a single external CLI turn to completion and returns its unified `AgentTurnResult`.
    pub async fn run_turn(
        &self,
        provider_id: &str,
        req: AgentTurnRequest,
    ) -> Result<AgentTurnResult, String> {
        let fallback_sid = req
            .external_session_id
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
                AgentStreamEvent::Failed { error } => return Err(error),
                AgentStreamEvent::Step { .. } | AgentStreamEvent::AnswerDelta { .. } => {}
            }
        }
        let (answer, sid) =
            completed.ok_or_else(|| "Provider turn finished without completion event".to_string())?;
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

    /// Runs a built-in HTTP JSON action loop driven by a host-supplied `AgentToolHost`.
    pub async fn run_host_loop(
        &self,
        cfg: &AgentProviderConfig,
        host: &dyn AgentToolHost,
        loop_cfg: AgentHostLoopConfig,
        events: mpsc::UnboundedSender<HostLoopEvent>,
        cancel: watch::Receiver<bool>,
    ) -> Result<HostLoopOutcome, String> {
        let mut history = loop_cfg.initial_history;
        let max_steps = loop_cfg.max_steps.clamp(1, 50);

        for step_idx in 1..=max_steps {
            if *cancel.borrow() {
                return Ok(HostLoopOutcome::Cancelled);
            }
            let obs = host.observe(step_idx).await?;
            if let Some((reason, question)) = obs.immediate_pause.clone() {
                let _ = events.send(HostLoopEvent::Step {
                    index: step_idx,
                    action: "ask_human".to_string(),
                    text: question.clone(),
                    url: obs.url.clone(),
                });
                return Ok(HostLoopOutcome::PausedForHuman { reason, question });
            }

            let (system_prompt, user_prompt) =
                host.build_prompts(&loop_cfg.goal, &history, &obs);
            let (plan, quota) = match self
                .complete_json(cfg, &system_prompt, &user_prompt)
                .await
            {
                Ok(res) => res,
                Err(err) => {
                    if let Some(snap) = detect_quota_exhaustion_snapshot(
                        &cfg.provider,
                        Some(&cfg.model),
                        "provider_api",
                        &err,
                    ) {
                        let _ = events.send(HostLoopEvent::QuotaUpdated(snap));
                    }
                    return Err(err);
                }
            };
            let _ = events.send(HostLoopEvent::QuotaUpdated(quota));

            match host.execute_plan(step_idx, &obs, plan).await? {
                HostStepOutcome::Continue {
                    action,
                    text,
                    url,
                    log_entry,
                } => {
                    history.push(log_entry);
                    let _ = events.send(HostLoopEvent::Step {
                        index: step_idx,
                        action,
                        text,
                        url,
                    });
                }
                HostStepOutcome::PauseForHuman {
                    action,
                    text,
                    url,
                    reason,
                    question,
                } => {
                    let _ = events.send(HostLoopEvent::Step {
                        index: step_idx,
                        action,
                        text,
                        url,
                    });
                    return Ok(HostLoopOutcome::PausedForHuman { reason, question });
                }
                HostStepOutcome::Finished {
                    action,
                    text,
                    url,
                    answer,
                    structured_output,
                    memory_updates,
                } => {
                    let _ = events.send(HostLoopEvent::Step {
                        index: step_idx,
                        action,
                        text,
                        url,
                    });
                    return Ok(HostLoopOutcome::Finished {
                        answer,
                        structured_output,
                        memory_updates,
                    });
                }
            }
        }

        Ok(HostLoopOutcome::ReachedMaxSteps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockHost {
        pause: Option<(String, String)>,
    }

    impl AgentToolHost for MockHost {
        fn observe<'a>(
            &'a self,
            _step_idx: usize,
        ) -> BoxFuture<'a, Result<HostObservation, String>> {
            let pause = self.pause.clone();
            Box::pin(async move {
                Ok(HostObservation {
                    url: Some("editor://project/1".to_string()),
                    prompt_context: "Timeline ready".to_string(),
                    immediate_pause: pause,
                })
            })
        }

        fn build_prompts(
            &self,
            goal: &str,
            _history: &[String],
            obs: &HostObservation,
        ) -> (String, String) {
            ("sys".to_string(), format!("{goal}: {}", obs.prompt_context))
        }

        fn execute_plan<'a>(
            &'a self,
            _step_idx: usize,
            _observation: &'a HostObservation,
            _plan: Value,
        ) -> BoxFuture<'a, Result<HostStepOutcome, String>> {
            Box::pin(async move {
                Ok(HostStepOutcome::Finished {
                    action: "finish".to_string(),
                    text: "done".to_string(),
                    url: None,
                    answer: "ok".to_string(),
                    structured_output: HashMap::new(),
                    memory_updates: Vec::new(),
                })
            })
        }
    }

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

    #[tokio::test]
    async fn run_host_loop_handles_pause_and_cancellation() {
        let client = AgentClient::new("test-editor");
        let cfg = AgentProviderConfig {
            provider: "custom".to_string(),
            max_steps: 3,
            ..Default::default()
        };

        let host_pause = MockHost {
            pause: Some(("approval".to_string(), "Confirm cut?".to_string())),
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let outcome = client
            .run_host_loop(
                &cfg,
                &host_pause,
                AgentHostLoopConfig {
                    goal: "Cut intro".to_string(),
                    max_steps: 3,
                    initial_history: Vec::new(),
                },
                tx,
                cancel_rx,
            )
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            HostLoopOutcome::PausedForHuman { reason, question }
            if reason == "approval" && question == "Confirm cut?"
        ));
        assert!(matches!(
            rx.recv().await,
            Some(HostLoopEvent::Step { action, .. }) if action == "ask_human"
        ));

        let host_idle = MockHost { pause: None };
        let (tx2, _rx2) = mpsc::unbounded_channel();
        let (_cancel_tx2, cancel_rx2) = watch::channel(true);
        let cancelled = client
            .run_host_loop(
                &cfg,
                &host_idle,
                AgentHostLoopConfig {
                    goal: "Noop".to_string(),
                    max_steps: 2,
                    initial_history: Vec::new(),
                },
                tx2,
                cancel_rx2,
            )
            .await
            .unwrap();
        assert!(matches!(cancelled, HostLoopOutcome::Cancelled));
    }
}
