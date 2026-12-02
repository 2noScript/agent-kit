use std::env;
use std::path::PathBuf;

use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::catalog::cli_provider;
use crate::mcp_agents;
use crate::providers::cli_common::{compact_summary, resolve_cli_binary, run_streaming_cli};
use crate::providers::provider::AgentProvider;
use crate::providers::types::{
    compute_tokens_per_sec, detect_quota_exhaustion_snapshot, AgentModelOption,
    AgentProviderCapabilities, AgentProviderConfig, AgentProviderDescriptor, AgentQuotaSnapshot,
    AgentStreamEvent, AgentTurnRequest, ProviderAuthState, ProviderKind,
};

#[derive(Default)]
pub struct GeminiCliProvider;

impl GeminiCliProvider {
    pub const fn new() -> Self {
        Self
    }
}

#[derive(Default)]
struct GeminiParseState {
    session_id: Option<String>,
    model_id: Option<String>,
    started_at: Option<std::time::Instant>,
    assistant_text: String,
    error_message: Option<String>,
}

fn gemini_oauth_exists() -> bool {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .is_some_and(|h| h.join(".gemini/oauth_creds.json").is_file())
}

impl AgentProvider for GeminiCliProvider {
    fn id(&self) -> &'static str {
        "gemini-cli"
    }

    fn display_name(&self) -> &'static str {
        &cli_provider("gemini-cli").display_name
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
        let mcp_attached = mcp_agents::is_agent_id_connected("gemini-cli", mcp_server_name);
        let spec = cli_provider("gemini-cli");

        Box::pin(async move {
            let Some(binary) = resolve_cli_binary("gemini-cli") else {
                return AgentProviderDescriptor {
                    id,
                    display_name,
                    kind: ProviderKind::ExternalCli,
                    auth_state: ProviderAuthState::NotInstalled,
                    binary_path: None,
                    mcp_attached,
                    status_detail: "Gemini CLI not found on this machine".to_string(),
                    default_model: "gemini-2.5-pro".to_string(),
                    install_command: Some(spec.install_command.clone()),
                    login_command: Some(spec.login_command.clone()),
                    capabilities,
                };
            };

            let has_key = env::var("GEMINI_API_KEY")
                .map(|k| !k.trim().is_empty())
                .unwrap_or(false)
                || env::var("GOOGLE_API_KEY")
                    .map(|k| !k.trim().is_empty())
                    .unwrap_or(false);
            let has_oauth = gemini_oauth_exists();

            let (auth_state, status_detail) = if has_oauth {
                (ProviderAuthState::Ready, "Google OAuth signed in".to_string())
            } else if has_key {
                (
                    ProviderAuthState::Ready,
                    "Using GEMINI_API_KEY environment variable".to_string(),
                )
            } else {
                (
                    ProviderAuthState::NotAuthenticated,
                    "Installed, sign in once via `gemini` in terminal".to_string(),
                )
            };

            AgentProviderDescriptor {
                id,
                display_name,
                kind: ProviderKind::ExternalCli,
                auth_state,
                binary_path: Some(binary.to_string_lossy().into_owned()),
                mcp_attached,
                status_detail,
                default_model: "gemini-2.5-pro".to_string(),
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
            Ok(vec![
                AgentModelOption {
                    id: "gemini-2.5-pro".to_string(),
                    label: "Gemini 2.5 Pro".to_string(),
                    description: Some("Default complex reasoning model".to_string()),
                    is_default: true,
                    effort_levels: Vec::new(),
                    quota: None,
                },
                AgentModelOption {
                    id: "gemini-2.5-flash".to_string(),
                    label: "Gemini 2.5 Flash".to_string(),
                    description: Some("Fast & higher rate quota".to_string()),
                    is_default: false,
                    effort_levels: Vec::new(),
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
        mcp_agents::install_mcp_server("gemini-cli", mcp_server_name, mcp_url)
    }

    fn detach_mcp(&self, mcp_server_name: &str) -> Result<(), String> {
        mcp_agents::uninstall_mcp_server("gemini-cli", mcp_server_name)
    }

    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let spec = cli_provider("gemini-cli");
            let binary = resolve_cli_binary("gemini-cli").ok_or_else(|| {
                format!(
                    "Gemini CLI is not installed. Run `{}` first.",
                    spec.install_command
                )
            })?;

            if !req.mcp_url.trim().is_empty() {
                self.attach_mcp(&req.mcp_server_name, &req.mcp_url)?;
            }

            let composed_prompt = if req.system_context.trim().is_empty() {
                req.prompt.clone()
            } else {
                format!("{}\n\nUser request:\n{}", req.system_context, req.prompt)
            };

            let mut cmd = Command::new(&binary);
            cmd.current_dir(&req.working_dir)
                .arg("-p")
                .arg(&composed_prompt)
                .arg("--output-format")
                .arg("stream-json");

            if req.auto_approve_tools {
                cmd.arg("--yolo");
            }
            if let Some(model) = req.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                cmd.arg("-m").arg(model);
            }
            if let Some(sess) = req
                .external_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                cmd.arg("--resume").arg(sess);
            }

            let mut parse_state = GeminiParseState {
                model_id: req.model.clone(),
                started_at: Some(std::time::Instant::now()),
                ..Default::default()
            };
            let cli_res = run_streaming_cli(cmd, cancel, |line| {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    handle_gemini_json(&val, &mut parse_state, &events);
                }
            })
            .await;

            if let Some(err) = parse_state.error_message {
                if let Some(snap) = detect_quota_exhaustion_snapshot(
                    "gemini-cli",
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
                    "gemini-cli",
                    parse_state.model_id.as_deref(),
                    "cli_stream",
                    &err,
                ) {
                    let _ = events.send(AgentStreamEvent::QuotaUpdated { quota: snap });
                }
                let _ = events.send(AgentStreamEvent::Failed { error: err.clone() });
                return Err(err);
            }

            let _ = events.send(AgentStreamEvent::Completed {
                answer: parse_state.assistant_text,
                session_id: parse_state.session_id,
            });
            Ok(())
        })
    }
}

fn handle_gemini_json(
    val: &Value,
    state: &mut GeminiParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "init" => {
            if let Some(m) = val.get("model").and_then(|v| v.as_str()) {
                state.model_id = Some(m.to_string());
            }
            if let Some(sid) = val.get("session_id").and_then(|v| v.as_str()) {
                let sid = sid.trim().to_string();
                if !sid.is_empty() {
                    state.session_id = Some(sid.clone());
                    let _ = events.send(AgentStreamEvent::SessionStarted { session_id: sid });
                }
            }
        }
        "message" => {
            let role = val.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role == "assistant" {
                if let Some(txt) = val.get("content").and_then(|v| v.as_str()) {
                    let is_delta = val.get("delta").and_then(|v| v.as_bool()).unwrap_or(false);
                    if is_delta {
                        state.assistant_text.push_str(txt);
                    } else {
                        state.assistant_text = txt.to_string();
                    }
                    let _ = events.send(AgentStreamEvent::AnswerDelta {
                        text: state.assistant_text.clone(),
                    });
                }
            }
        }
        "tool_use" => {
            let name = val
                .get("tool_name")
                .or_else(|| val.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("tool");
            let params = val
                .get("parameters")
                .map(|v| compact_summary(&v.to_string(), 140))
                .unwrap_or_default();
            let _ = events.send(AgentStreamEvent::Step {
                action: name.to_string(),
                text: params,
                url: val
                    .pointer("/parameters/url")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned),
            });
        }
        "tool_result" => {
            let output = val
                .get("output")
                .map(|v| compact_summary(&v.to_string(), 140))
                .unwrap_or_default();
            if !output.is_empty() {
                let _ = events.send(AgentStreamEvent::Step {
                    action: "tool_result".to_string(),
                    text: output,
                    url: None,
                });
            }
        }
        "error" => {
            let msg = val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Gemini CLI error")
                .to_string();
            state.error_message = Some(msg);
        }
        "result" => {
            let input_tokens = val.pointer("/stats/input_tokens").and_then(|v| v.as_u64());
            let output_tokens = val.pointer("/stats/output_tokens").and_then(|v| v.as_u64());
            let used_tokens = val
                .pointer("/stats/total_tokens")
                .and_then(|v| v.as_u64())
                .or_else(|| match (input_tokens, output_tokens) {
                    (Some(i), Some(o)) => Some(i + o),
                    _ => None,
                });
            if let Some(used) = used_tokens {
                let _ = events.send(AgentStreamEvent::QuotaUpdated {
                    quota: AgentQuotaSnapshot {
                        provider_id: "gemini-cli".to_string(),
                        model_id: state.model_id.clone(),
                        source: "cli_stream".to_string(),
                        status: "ok".to_string(),
                        remaining_percent: None,
                        windows: Vec::new(),
                        tokens_per_sec: state
                            .started_at
                            .and_then(|s| compute_tokens_per_sec(output_tokens, s)),
                        summary: format!("Last turn: {used} tok"),
                        used_tokens: Some(used),
                        input_tokens,
                        output_tokens,
                        total_cost_usd: None,
                        requests_remaining: None,
                        requests_limit: None,
                        tokens_remaining: None,
                        tokens_limit: None,
                        reset_at: None,
                        updated_at: Utc::now().timestamp(),
                    },
                });
            }
            if val.get("status").and_then(|v| v.as_str()) == Some("error") {
                let msg = val
                    .pointer("/error/message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Gemini CLI returned error status")
                    .to_string();
                state.error_message = Some(msg);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_gemini_stream_json_events() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut st = GeminiParseState::default();

        handle_gemini_json(
            &json!({"type":"init","session_id":"gem-77"}),
            &mut st,
            &tx,
        );
        handle_gemini_json(
            &json!({"type":"tool_use","tool_name":"navigate","parameters":{"url":"https://google.com"}}),
            &mut st,
            &tx,
        );
        handle_gemini_json(
            &json!({"type":"message","role":"assistant","content":"Done","delta":false}),
            &mut st,
            &tx,
        );
        handle_gemini_json(
            &json!({"type":"result","status":"success","stats":{"input_tokens":40,"output_tokens":10,"total_tokens":50}}),
            &mut st,
            &tx,
        );

        assert_eq!(st.session_id.as_deref(), Some("gem-77"));
        assert_eq!(st.assistant_text, "Done");
    }
}
