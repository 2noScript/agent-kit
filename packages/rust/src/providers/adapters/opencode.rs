use std::time::Duration;

use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::catalog::cli_provider;
use crate::mcp_agents;
use crate::providers::cli_common::{
    compact_summary, resolve_cli_binary, run_probe_command, run_streaming_cli,
};
use crate::providers::provider::AgentProvider;
use crate::providers::types::{
    compute_tokens_per_sec, detect_quota_exhaustion_snapshot, AgentModelOption,
    AgentProviderCapabilities, AgentProviderConfig, AgentProviderDescriptor, AgentQuotaSnapshot,
    AgentStreamEvent, AgentTurnRequest, ProviderAuthState, ProviderKind,
};

#[derive(Default)]
pub struct OpenCodeProvider;

impl OpenCodeProvider {
    pub const fn new() -> Self {
        Self
    }
}

#[derive(Default)]
struct OpenCodeParseState {
    session_id: Option<String>,
    model_id: Option<String>,
    started_at: Option<std::time::Instant>,
    text_chunks: Vec<String>,
    error_message: Option<String>,
}

impl AgentProvider for OpenCodeProvider {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn display_name(&self) -> &'static str {
        &cli_provider("opencode").display_name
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
        let mcp_attached = mcp_agents::is_agent_id_connected("opencode", mcp_server_name);
        let spec = cli_provider("opencode");

        Box::pin(async move {
            match resolve_cli_binary("opencode") {
                Some(binary) => AgentProviderDescriptor {
                    id,
                    display_name,
                    kind: ProviderKind::ExternalCli,
                    auth_state: ProviderAuthState::Ready,
                    binary_path: Some(binary.to_string_lossy().into_owned()),
                    mcp_attached,
                    status_detail: "OpenCode CLI ready (built-in or configured provider)".to_string(),
                    default_model: spec.default_model.clone(),
                    install_command: Some(spec.install_command.clone()),
                    login_command: Some(spec.login_command.clone()),
                    capabilities,
                },
                None => AgentProviderDescriptor {
                    id,
                    display_name,
                    kind: ProviderKind::ExternalCli,
                    auth_state: ProviderAuthState::NotInstalled,
                    binary_path: None,
                    mcp_attached,
                    status_detail: "OpenCode CLI not found on this machine".to_string(),
                    default_model: spec.default_model.clone(),
                    install_command: Some(spec.install_command.clone()),
                    login_command: Some(spec.login_command.clone()),
                    capabilities,
                },
            }
        })
    }

    fn list_models<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, String>> {
        Box::pin(async move {
            let binary = resolve_cli_binary("opencode")
                .ok_or_else(|| "OpenCode CLI is not installed".to_string())?;
            let out = run_probe_command(&binary, &["models"], Duration::from_secs(5)).await?;
            let stdout = String::from_utf8_lossy(&out.stdout);
            let models: Vec<AgentModelOption> = stdout
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with("Available"))
                .enumerate()
                .map(|(idx, line)| {
                    let id = line.split_whitespace().next().unwrap_or(line).to_string();
                    AgentModelOption {
                        id: id.clone(),
                        label: id,
                        description: None,
                        is_default: idx == 0,
                        effort_levels: Vec::new(),
                        quota: None,
                    }
                })
                .collect();
            if models.is_empty() {
                return Err("`opencode models` returned no model entries".to_string());
            }
            Ok(models)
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
        mcp_agents::install_mcp_server("opencode", mcp_server_name, mcp_url)
    }

    fn detach_mcp(&self, mcp_server_name: &str) -> Result<(), String> {
        mcp_agents::uninstall_mcp_server("opencode", mcp_server_name)
    }

    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let spec = cli_provider("opencode");
            let binary = resolve_cli_binary("opencode").ok_or_else(|| {
                format!(
                    "OpenCode CLI is not installed. Run `{}` first.",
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
                .arg("run")
                .arg("--format")
                .arg("json");

            if let Some(model) = req.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                cmd.arg("-m").arg(model);
            }
            if let Some(sess) = req
                .external_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                cmd.arg("--session").arg(sess);
            }
            cmd.arg(&composed_prompt);

            let mut parse_state = OpenCodeParseState {
                model_id: req.model.clone(),
                started_at: Some(std::time::Instant::now()),
                ..Default::default()
            };
            let cli_res = run_streaming_cli(cmd, cancel, |line| {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    handle_opencode_json(&val, &mut parse_state, &events);
                }
            })
            .await;

            if let Some(err) = parse_state.error_message {
                if let Some(snap) = detect_quota_exhaustion_snapshot(
                    "opencode",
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
                let _ = events.send(AgentStreamEvent::Failed { error: err.clone() });
                return Err(err);
            }

            let answer = parse_state.text_chunks.join("");
            let _ = events.send(AgentStreamEvent::Completed {
                answer,
                session_id: parse_state.session_id,
            });
            Ok(())
        })
    }
}

fn handle_opencode_json(
    val: &Value,
    state: &mut OpenCodeParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    if let Some(sid) = val
        .get("sessionID")
        .or_else(|| val.get("sessionId"))
        .and_then(|v| v.as_str())
    {
        let sid = sid.trim().to_string();
        if !sid.is_empty() && state.session_id.as_deref() != Some(sid.as_str()) {
            state.session_id = Some(sid.clone());
            let _ = events.send(AgentStreamEvent::SessionStarted { session_id: sid });
        }
    }

    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "text" => {
            if let Some(txt) = val
                .pointer("/part/text")
                .or_else(|| val.get("text"))
                .and_then(|v| v.as_str())
            {
                state.text_chunks.push(txt.to_string());
                let _ = events.send(AgentStreamEvent::AnswerDelta {
                    text: state.text_chunks.join(""),
                });
            }
        }
        "tool_use" => {
            let tool = val
                .pointer("/part/tool")
                .or_else(|| val.get("tool"))
                .and_then(|v| v.as_str())
                .unwrap_or("tool");
            let detail = val
                .pointer("/part/state/input")
                .or_else(|| val.pointer("/part/state/output"))
                .map(|v| compact_summary(&v.to_string(), 140))
                .unwrap_or_default();
            let _ = events.send(AgentStreamEvent::Step {
                action: tool.to_string(),
                text: detail,
                url: val
                    .pointer("/part/state/input/url")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned),
            });
        }
        "step_finish" => {
            let input_tokens = val.pointer("/part/tokens/input").and_then(|v| v.as_u64());
            let output_tokens = val.pointer("/part/tokens/output").and_then(|v| v.as_u64());
            let used_tokens = match (input_tokens, output_tokens) {
                (Some(i), Some(o)) => Some(i + o),
                _ => None,
            };
            let total_cost_usd = val.pointer("/part/cost").and_then(|v| v.as_f64());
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
                        provider_id: "opencode".to_string(),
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
        }
        "error" => {
            let msg = val
                .pointer("/error/message")
                .or_else(|| val.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("OpenCode returned an error")
                .to_string();
            state.error_message = Some(msg);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_opencode_json_events() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut st = OpenCodeParseState::default();

        handle_opencode_json(
            &json!({"type":"step_start","sessionID":"oc-42"}),
            &mut st,
            &tx,
        );
        handle_opencode_json(
            &json!({"type":"tool_use","sessionID":"oc-42","part":{"tool":"navigate","state":{"input":{"url":"https://example.org"}}}}),
            &mut st,
            &tx,
        );
        handle_opencode_json(
            &json!({"type":"text","sessionID":"oc-42","part":{"text":"All done"}}),
            &mut st,
            &tx,
        );
        handle_opencode_json(
            &json!({"type":"step_finish","sessionID":"oc-42","part":{"cost":0.002,"tokens":{"input":80,"output":20}}}),
            &mut st,
            &tx,
        );

        assert_eq!(st.session_id.as_deref(), Some("oc-42"));
        assert_eq!(st.text_chunks.join(""), "All done");
    }
}
