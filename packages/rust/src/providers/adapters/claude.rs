use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::catalog::cli_provider;
use crate::mcp_agents;
use crate::providers::cli_common::{
    compact_summary, resolve_cli_binary, run_probe_command, run_streaming_cli,
};
use crate::providers::provider::AgentProvider;
use crate::providers::types::{
    compute_tokens_per_sec, detect_quota_exhaustion_snapshot, quota_snapshot_from_rate_limit_info,
    AgentModelOption, AgentProviderCapabilities, AgentProviderConfig, AgentProviderDescriptor,
    AgentQuotaSnapshot, AgentStreamEvent, AgentTurnRequest, ProviderAuthState, ProviderKind,
};

#[derive(Default)]
pub struct ClaudeCodeProvider;

impl ClaudeCodeProvider {
    pub const fn new() -> Self {
        Self
    }
}

struct EphemeralMcpFile {
    path: PathBuf,
}

impl EphemeralMcpFile {
    fn create(req: &AgentTurnRequest) -> Result<Self, String> {
        fs::create_dir_all(&req.working_dir).map_err(|e| e.to_string())?;
        let path = req
            .working_dir
            .join(format!("claude-mcp-{}.json", req.turn_id));
        let payload = json!({
            "mcpServers": {
                req.mcp_server_name.clone(): {
                    "type": "http",
                    "url": req.mcp_url.clone()
                }
            }
        });
        let text = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
        fs::write(&path, text).map_err(|e| e.to_string())?;
        Ok(Self { path })
    }
}

impl Drop for EphemeralMcpFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Default)]
struct ClaudeParseState {
    session_id: Option<String>,
    latest_text: String,
    result_text: Option<String>,
    result_error: Option<String>,
    model_id: Option<String>,
    started_at: Option<std::time::Instant>,
}

impl AgentProvider for ClaudeCodeProvider {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn display_name(&self) -> &'static str {
        &cli_provider("claude-code").display_name
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::ExternalCli
    }

    fn capabilities(&self) -> AgentProviderCapabilities {
        AgentProviderCapabilities {
            supports_resume: true,
            supports_mcp: true,
            supports_model_override: true,
            supports_streaming: true,
            requires_api_key: false,
        }
    }

    fn inspect_status<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
        mcp_server_name: &'a str,
    ) -> BoxFuture<'a, AgentProviderDescriptor> {
        let id = self.id().to_string();
        let display_name = self.display_name().to_string();
        let capabilities = self.capabilities();
        let mcp_attached = mcp_agents::is_agent_id_connected("claude-code", mcp_server_name);
        let spec = cli_provider("claude-code");

        Box::pin(async move {
            let Some(binary) = resolve_cli_binary("claude-code") else {
                return AgentProviderDescriptor {
                    id,
                    display_name,
                    kind: ProviderKind::ExternalCli,
                    auth_state: ProviderAuthState::NotInstalled,
                    binary_path: None,
                    mcp_attached,
                    status_detail: "Claude Code CLI not found on this machine".to_string(),
                    default_model: spec.default_model.clone(),
                    install_command: Some(spec.install_command.clone()),
                    login_command: Some(spec.login_command.clone()),
                    capabilities,
                };
            };

            let binary_path = Some(binary.to_string_lossy().into_owned());
            let (auth_state, status_detail) = match run_probe_command(
                &binary,
                &["auth", "status", "--json"],
                Duration::from_secs(4),
            )
            .await
            {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if let Ok(val) = serde_json::from_str::<Value>(&stdout) {
                        let logged_in = val
                            .get("loggedIn")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let method = val
                            .get("authMethod")
                            .and_then(|v| v.as_str())
                            .unwrap_or("none");
                        if logged_in {
                            (ProviderAuthState::Ready, format!("Signed in ({method})"))
                        } else if env::var("ANTHROPIC_API_KEY")
                            .map(|k| !k.trim().is_empty())
                            .unwrap_or(false)
                        {
                            (
                                ProviderAuthState::Ready,
                                "Using ANTHROPIC_API_KEY environment variable".to_string(),
                            )
                        } else {
                            (
                                ProviderAuthState::NotAuthenticated,
                                "Installed, sign in with `claude auth login`".to_string(),
                            )
                        }
                    } else if out.status.success() {
                        (ProviderAuthState::Ready, "Claude CLI detected".to_string())
                    } else {
                        (
                            ProviderAuthState::NotAuthenticated,
                            "Run `claude auth login` in terminal".to_string(),
                        )
                    }
                }
                Err(err) => (ProviderAuthState::Unavailable, err),
            };

            AgentProviderDescriptor {
                id,
                display_name,
                kind: ProviderKind::ExternalCli,
                auth_state,
                binary_path,
                mcp_attached,
                status_detail,
                default_model: spec.default_model.clone(),
                install_command: Some(spec.install_command.clone()),
                login_command: Some(spec.login_command.clone()),
                capabilities,
            }
        })
    }

    fn list_models<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, String>> {
        Box::pin(async move {
            let claude_efforts = || {
                vec![
                    "low".to_string(),
                    "medium".to_string(),
                    "high".to_string(),
                    "xhigh".to_string(),
                    "max".to_string(),
                ]
            };
            Ok(vec![
                AgentModelOption {
                    id: "sonnet".to_string(),
                    label: "Sonnet (Latest)".to_string(),
                    description: Some("Recommended everyday coding & browser model".to_string()),
                    is_default: true,
                    effort_levels: claude_efforts(),
                    quota: None,
                },
                AgentModelOption {
                    id: "opus".to_string(),
                    label: "Opus (Latest)".to_string(),
                    description: Some("Maximum reasoning capability".to_string()),
                    is_default: false,
                    effort_levels: claude_efforts(),
                    quota: None,
                },
                AgentModelOption {
                    id: "haiku".to_string(),
                    label: "Haiku (Latest)".to_string(),
                    description: Some("Fastest & lowest cost".to_string()),
                    is_default: false,
                    effort_levels: Vec::new(),
                    quota: None,
                },
                AgentModelOption {
                    id: "fable".to_string(),
                    label: "Fable".to_string(),
                    description: Some("Claude Code alias".to_string()),
                    is_default: false,
                    effort_levels: claude_efforts(),
                    quota: None,
                },
            ])
        })
    }

    fn inspect_quota<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
        cached: Option<&'a AgentQuotaSnapshot>,
    ) -> BoxFuture<'a, Option<AgentQuotaSnapshot>> {
        let cached_owned = cached.cloned();
        Box::pin(async move { cached_owned })
    }

    fn attach_mcp(&self, mcp_server_name: &str, mcp_url: &str) -> Result<(), String> {
        mcp_agents::install_mcp_server("claude-code", mcp_server_name, mcp_url)
    }

    fn detach_mcp(&self, mcp_server_name: &str) -> Result<(), String> {
        mcp_agents::uninstall_mcp_server("claude-code", mcp_server_name)
    }

    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let spec = cli_provider("claude-code");
            let binary = resolve_cli_binary("claude-code").ok_or_else(|| {
                format!(
                    "Claude Code CLI is not installed. Run `{}` first.",
                    spec.install_command
                )
            })?;

            let mcp_file = EphemeralMcpFile::create(&req)?;

            let mut cmd = Command::new(&binary);
            cmd.current_dir(&req.working_dir)
                .arg("-p")
                .arg("--verbose")
                .arg("--output-format")
                .arg("stream-json")
                .arg("--mcp-config")
                .arg(&mcp_file.path)
                .arg("--permission-mode")
                .arg(if req.auto_approve_tools {
                    "bypassPermissions"
                } else {
                    "acceptEdits"
                });

            if !req.system_context.trim().is_empty() {
                cmd.arg("--append-system-prompt").arg(&req.system_context);
            }
            if let Some(model) = req.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                cmd.arg("--model").arg(model);
            }
            if let Some(effort) = req
                .effort
                .as_deref()
                .map(str::trim)
                .filter(|e| !e.is_empty() && *e != "default")
            {
                cmd.arg("--effort").arg(effort);
            }
            if let Some(sess) = req
                .external_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                cmd.arg("--resume").arg(sess);
            }
            cmd.arg("--").arg(&req.prompt);

            let mut parse_state = ClaudeParseState {
                model_id: req.model.clone(),
                started_at: Some(std::time::Instant::now()),
                ..Default::default()
            };
            let cli_res = run_streaming_cli(cmd, cancel, |line| {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    handle_claude_json(&val, &mut parse_state, &events);
                }
            })
            .await;

            drop(mcp_file);

            if let Some(err) = parse_state.result_error {
                if let Some(snap) = detect_quota_exhaustion_snapshot(
                    "claude-code",
                    parse_state.model_id.as_deref(),
                    "cli_stream",
                    &err,
                ) {
                    let _ = events.send(AgentStreamEvent::QuotaUpdated { quota: snap });
                }
                let _ = events.send(AgentStreamEvent::Failed { error: err.clone() });
                return Err(err);
            }

            if let Err(err) = cli_res {
                if let Some(snap) = detect_quota_exhaustion_snapshot(
                    "claude-code",
                    parse_state.model_id.as_deref(),
                    "cli_stream",
                    &err,
                ) {
                    let _ = events.send(AgentStreamEvent::QuotaUpdated { quota: snap });
                }
                let _ = events.send(AgentStreamEvent::Failed { error: err.clone() });
                return Err(err);
            }

            let final_answer = parse_state
                .result_text
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(parse_state.latest_text);

            let _ = events.send(AgentStreamEvent::Completed {
                answer: final_answer,
                session_id: parse_state.session_id,
            });
            Ok(())
        })
    }
}

fn handle_claude_json(
    val: &Value,
    state: &mut ClaudeParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "system" => {
            if let Some(m) = val.get("model").and_then(|v| v.as_str()) {
                state.model_id = Some(m.to_string());
            }
            if let Some(sid) = val.get("session_id").and_then(|v| v.as_str()) {
                let sid = sid.trim().to_string();
                if !sid.is_empty() && state.session_id.as_deref() != Some(sid.as_str()) {
                    state.session_id = Some(sid.clone());
                    let _ = events.send(AgentStreamEvent::SessionStarted { session_id: sid });
                }
            }
        }
        "assistant" => {
            if let Some(m) = val.pointer("/message/model").and_then(|v| v.as_str()) {
                state.model_id = Some(m.to_string());
            }
            if let Some(blocks) = val.pointer("/message/content").and_then(|v| v.as_array()) {
                let mut text_parts = Vec::new();
                for block in blocks {
                    let btype = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    match btype {
                        "text" => {
                            if let Some(txt) = block.get("text").and_then(|v| v.as_str()) {
                                if !txt.trim().is_empty() {
                                    text_parts.push(txt.to_string());
                                }
                            }
                        }
                        "tool_use" => {
                            let name = block
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("tool");
                            let input_summary = block
                                .get("input")
                                .map(|v| compact_summary(&v.to_string(), 140))
                                .unwrap_or_default();
                            let _ = events.send(AgentStreamEvent::Step {
                                action: name.to_string(),
                                text: input_summary,
                                url: extract_url_hint(block.get("input")),
                            });
                        }
                        "thinking" => {
                            if let Some(thinking) = block.get("thinking").and_then(|v| v.as_str()) {
                                let summary = compact_summary(thinking, 160);
                                if !summary.is_empty() {
                                    let _ = events.send(AgentStreamEvent::Step {
                                        action: "thinking".to_string(),
                                        text: summary,
                                        url: None,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !text_parts.is_empty() {
                    let combined = text_parts.join("\n");
                    state.latest_text = combined.clone();
                    let _ = events.send(AgentStreamEvent::AnswerDelta { text: combined });
                }
            }
        }
        "user" => {
            if let Some(blocks) = val.pointer("/message/content").and_then(|v| v.as_array()) {
                for block in blocks {
                    if block.get("type").and_then(|v| v.as_str()) == Some("tool_result") {
                        let content = match block.get("content") {
                            Some(Value::String(s)) => compact_summary(s, 140),
                            Some(other) => compact_summary(&other.to_string(), 140),
                            None => String::new(),
                        };
                        if !content.is_empty() {
                            let _ = events.send(AgentStreamEvent::Step {
                                action: "tool_result".to_string(),
                                text: content,
                                url: None,
                            });
                        }
                    }
                }
            }
        }
        "rate_limit_event" => {
            if let Some(info) = val.get("rate_limit_info") {
                let _ = events.send(AgentStreamEvent::QuotaUpdated {
                    quota: quota_snapshot_from_rate_limit_info(
                        "claude-code",
                        state.model_id.as_deref(),
                        "cli_stream",
                        info,
                    ),
                });
            }
        }
        "result" => {
            if let Some(sid) = val.get("session_id").and_then(|v| v.as_str()) {
                let sid = sid.trim().to_string();
                if !sid.is_empty() {
                    state.session_id = Some(sid);
                }
            }
            let input_tokens = val.pointer("/usage/input_tokens").and_then(|v| v.as_u64());
            let output_tokens = val.pointer("/usage/output_tokens").and_then(|v| v.as_u64());
            let cache_read = val
                .pointer("/usage/cache_read_input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let used_tokens = match (input_tokens, output_tokens) {
                (Some(i), Some(o)) => Some(i + o + cache_read),
                _ => None,
            };
            let total_cost_usd = val.get("total_cost_usd").and_then(|v| v.as_f64());
            if used_tokens.is_some() || total_cost_usd.is_some() {
                let mut parts = Vec::new();
                if let Some(tok) = used_tokens {
                    parts.push(format!("Last turn: {tok} tok"));
                }
                if let Some(cost) = total_cost_usd {
                    parts.push(format!("${cost:.4}"));
                }
                let _ = events.send(AgentStreamEvent::QuotaUpdated {
                    quota: AgentQuotaSnapshot {
                        provider_id: "claude-code".to_string(),
                        model_id: state.model_id.clone(),
                        source: "cli_stream".to_string(),
                        status: "ok".to_string(),
                        remaining_percent: None,
                        windows: Vec::new(),
                        tokens_per_sec: state
                            .started_at
                            .and_then(|s| compute_tokens_per_sec(output_tokens, s)),
                        summary: parts.join(" · "),
                        used_tokens,
                        input_tokens,
                        output_tokens,
                        total_cost_usd,
                        requests_remaining: None,
                        requests_limit: None,
                        tokens_remaining: None,
                        tokens_limit: None,
                        reset_at: None,
                        updated_at: Utc::now().timestamp(),
                    },
                });
            }
            let is_error = val
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let res_str = val
                .get("result")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if is_error {
                state.result_error =
                    Some(res_str.unwrap_or_else(|| "Claude Code returned an error".to_string()));
            } else if let Some(txt) = res_str {
                state.result_text = Some(txt);
            }
        }
        _ => {}
    }
}

fn extract_url_hint(val: Option<&Value>) -> Option<String> {
    let obj = val?.as_object()?;
    obj.get("url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_claude_stream_json_events() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut st = ClaudeParseState::default();

        handle_claude_json(
            &json!({"type":"system","subtype":"init","session_id":"sess-123"}),
            &mut st,
            &tx,
        );
        handle_claude_json(
            &json!({
                "type":"assistant",
                "message":{
                    "content":[
                        {"type":"tool_use","name":"mcp__unlimited-browser__navigate","input":{"url":"https://example.com"}},
                        {"type":"text","text":"Navigated to example.com"}
                    ]
                }
            }),
            &mut st,
            &tx,
        );
        handle_claude_json(
            &json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour","utilization":0.25}}),
            &mut st,
            &tx,
        );
        handle_claude_json(
            &json!({"type":"result","is_error":false,"session_id":"sess-123","result":"Done checking example.com","total_cost_usd":0.012,"usage":{"input_tokens":100,"output_tokens":50}}),
            &mut st,
            &tx,
        );

        assert_eq!(st.session_id.as_deref(), Some("sess-123"));
        assert_eq!(st.result_text.as_deref(), Some("Done checking example.com"));
        let mut collected = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            collected.push(ev);
        }
        assert!(matches!(collected[0], AgentStreamEvent::SessionStarted { .. }));
        assert!(matches!(collected[1], AgentStreamEvent::Step { .. }));
        assert!(matches!(collected[2], AgentStreamEvent::AnswerDelta { .. }));
        assert!(matches!(collected[3], AgentStreamEvent::QuotaUpdated { .. }));
        assert!(matches!(collected[4], AgentStreamEvent::QuotaUpdated { .. }));
    }
}
