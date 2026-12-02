use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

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
    detect_quota_exhaustion_snapshot, AgentModelOption, AgentProviderCapabilities,
    AgentProviderConfig, AgentProviderDescriptor, AgentQuotaSnapshot, AgentStreamEvent,
    AgentTurnRequest, ProviderAuthState, ProviderKind,
};

#[derive(Default)]
pub struct GrokCliProvider;

impl GrokCliProvider {
    pub const fn new() -> Self {
        Self
    }
}

#[derive(Default)]
struct GrokParseState {
    session_id: Option<String>,
    model_id: Option<String>,
    text_chunks: Vec<String>,
    error_message: Option<String>,
}

#[derive(Clone, Default)]
pub(crate) struct CachedModelMeta {
    label: Option<String>,
    description: Option<String>,
    effort_levels: Vec<String>,
}

fn grok_home_dir() -> Option<PathBuf> {
    if let Some(custom) = env::var_os("GROK_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(custom));
    }
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join(".grok"))
}

fn grok_auth_file_exists() -> bool {
    grok_home_dir()
        .map(|dir| dir.join("auth.json").is_file())
        .unwrap_or(false)
}

fn parse_grok_default_model_from_toml(raw: &str) -> Option<String> {
    let mut in_models_section = false;
    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_models_section = trimmed == "[models]";
            continue;
        }
        if !in_models_section {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("default") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let cleaned = val.trim().trim_matches(['"', '\'']).trim();
                if !cleaned.is_empty() {
                    return Some(cleaned.to_string());
                }
            }
        }
    }
    None
}

fn read_configured_grok_default_model() -> Option<String> {
    let path = grok_home_dir()?.join("config.toml");
    let raw = fs::read_to_string(path).ok()?;
    parse_grok_default_model_from_toml(&raw)
}

fn parse_models_cache_meta(raw: &str) -> HashMap<String, CachedModelMeta> {
    let mut map = HashMap::new();
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return map;
    };
    let Some(models_obj) = val.get("models").and_then(|v| v.as_object()) else {
        return map;
    };
    for (key, entry) in models_obj {
        let Some(info) = entry.get("info") else {
            continue;
        };
        let label = info
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let description = info
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let effort_levels = info
            .get("reasoning_efforts")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| e.get("value").and_then(|v| v.as_str()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        map.insert(
            key.clone(),
            CachedModelMeta {
                label,
                description,
                effort_levels,
            },
        );
    }
    map
}

fn read_models_cache_meta() -> HashMap<String, CachedModelMeta> {
    let Some(path) = grok_home_dir().map(|d| d.join("models_cache.json")) else {
        return HashMap::new();
    };
    fs::read_to_string(path)
        .map(|raw| parse_models_cache_meta(&raw))
        .unwrap_or_default()
}

/// Parse stdout of `grok models`:
/// ```text
/// You are not authenticated.
///
/// Default model: grok-4.6
///
/// Available models:
///   * grok-4.6 (default)
///   - grok-4.5
/// ```
pub(crate) fn parse_grok_models_output(
    raw: &str,
    configured_default: Option<&str>,
    cache_meta: &HashMap<String, CachedModelMeta>,
) -> Result<Vec<AgentModelOption>, String> {
    let mut cli_default: Option<String> = None;
    let mut models: Vec<AgentModelOption> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Default model:") {
            let candidate = rest.trim();
            if !candidate.is_empty() {
                cli_default = Some(candidate.to_string());
            }
            continue;
        }
        let body = if let Some(rest) = trimmed.strip_prefix("* ") {
            rest.trim()
        } else if let Some(rest) = trimmed.strip_prefix("- ") {
            rest.trim()
        } else {
            continue;
        };
        let mut tokens = body.split_whitespace();
        let Some(id) = tokens.next().filter(|s| !s.is_empty()) else {
            continue;
        };
        let is_cli_default_marker = tokens.any(|t| t == "(default)");
        if is_cli_default_marker && cli_default.is_none() {
            cli_default = Some(id.to_string());
        }
        let meta = cache_meta.get(id);
        let is_default = configured_default == Some(id)
            || (configured_default.is_none()
                && (is_cli_default_marker || cli_default.as_deref() == Some(id)));
        models.push(AgentModelOption {
            id: id.to_string(),
            label: meta
                .and_then(|m| m.label.clone())
                .unwrap_or_else(|| id.to_string()),
            description: meta.and_then(|m| m.description.clone()),
            is_default,
            effort_levels: meta.map(|m| m.effort_levels.clone()).unwrap_or_default(),
            quota: None,
        });
    }

    if models.is_empty() {
        return Err("`grok models` returned no model entries".to_string());
    }
    if !models.iter().any(|m| m.is_default) {
        models[0].is_default = true;
    }
    Ok(models)
}

impl AgentProvider for GrokCliProvider {
    fn id(&self) -> &'static str {
        "grok-cli"
    }

    fn display_name(&self) -> &'static str {
        &cli_provider("grok-cli").display_name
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
        let mcp_attached = mcp_agents::is_agent_id_connected("grok-cli", mcp_server_name);
        let spec = cli_provider("grok-cli");
        let default_model =
            read_configured_grok_default_model().unwrap_or_else(|| spec.default_model.clone());

        Box::pin(async move {
            let Some(binary) = resolve_cli_binary("grok-cli") else {
                return AgentProviderDescriptor {
                    id,
                    display_name,
                    kind: ProviderKind::ExternalCli,
                    auth_state: ProviderAuthState::NotInstalled,
                    binary_path: None,
                    mcp_attached,
                    status_detail: "Grok CLI not found on this machine".to_string(),
                    default_model,
                    install_command: Some(spec.install_command.clone()),
                    login_command: Some(spec.login_command.clone()),
                    capabilities,
                };
            };

            let has_key = env::var("XAI_API_KEY")
                .map(|k| !k.trim().is_empty())
                .unwrap_or(false);
            let has_oauth = grok_auth_file_exists();

            let (auth_state, status_detail) = if has_oauth {
                (ProviderAuthState::Ready, "Signed in (~/.grok/auth.json)".to_string())
            } else if has_key {
                (
                    ProviderAuthState::Ready,
                    "Using XAI_API_KEY environment variable".to_string(),
                )
            } else {
                (
                    ProviderAuthState::NotAuthenticated,
                    "Installed, sign in via `grok login` or set XAI_API_KEY".to_string(),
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
                default_model,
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
            let binary = resolve_cli_binary("grok-cli")
                .ok_or_else(|| "Grok CLI is not installed".to_string())?;
            let out = run_probe_command(&binary, &["models"], Duration::from_secs(5)).await?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let msg = if stderr.is_empty() {
                    format!("`grok models` exited with status {}", out.status)
                } else {
                    format!("`grok models` failed: {stderr}")
                };
                return Err(msg);
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            let configured_default = read_configured_grok_default_model();
            let cache_meta = read_models_cache_meta();
            parse_grok_models_output(&stdout, configured_default.as_deref(), &cache_meta)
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
        mcp_agents::install_mcp_server("grok-cli", mcp_server_name, mcp_url)
    }

    fn detach_mcp(&self, mcp_server_name: &str) -> Result<(), String> {
        mcp_agents::uninstall_mcp_server("grok-cli", mcp_server_name)
    }

    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let spec = cli_provider("grok-cli");
            let binary = resolve_cli_binary("grok-cli").ok_or_else(|| {
                format!(
                    "Grok CLI is not installed. Run `{}` first.",
                    spec.install_command
                )
            })?;

            if !req.mcp_url.trim().is_empty() {
                self.attach_mcp(&req.mcp_server_name, &req.mcp_url)?;
            }

            let mut cmd = Command::new(&binary);
            cmd.current_dir(&req.working_dir)
                .arg("--cwd")
                .arg(&req.working_dir)
                .arg("--output-format")
                .arg("streaming-json");

            if req.auto_approve_tools {
                cmd.arg("--always-approve");
            } else {
                cmd.arg("--permission-mode").arg("acceptEdits");
            }
            if !req.system_context.trim().is_empty() {
                cmd.arg("--rules").arg(&req.system_context);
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
                cmd.arg("--reasoning-effort").arg(effort);
            }
            if let Some(sess) = req
                .external_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                cmd.arg("--resume").arg(sess);
            }
            cmd.arg("-p").arg(&req.prompt);

            let mut parse_state = GrokParseState {
                model_id: req.model.clone(),
                ..Default::default()
            };
            let cli_res = run_streaming_cli(cmd, cancel, |line| {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    handle_grok_json(&val, &mut parse_state, &events);
                }
            })
            .await;

            if let Some(err) = parse_state.error_message {
                if let Some(snap) = detect_quota_exhaustion_snapshot(
                    "grok-cli",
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
                    "grok-cli",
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
                answer: parse_state.text_chunks.join(""),
                session_id: parse_state.session_id,
            });
            Ok(())
        })
    }
}

fn record_session_id(
    sid_raw: Option<&str>,
    state: &mut GrokParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    let Some(sid) = sid_raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    if state.session_id.as_deref() != Some(sid) {
        state.session_id = Some(sid.to_string());
        let _ = events.send(AgentStreamEvent::SessionStarted {
            session_id: sid.to_string(),
        });
    }
}

fn handle_acp_update(
    update: &Value,
    state: &mut GrokParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    let kind = update
        .get("sessionUpdate")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            if let Some(txt) = update.pointer("/content/text").and_then(|v| v.as_str()) {
                if !txt.is_empty() {
                    state.text_chunks.push(txt.to_string());
                    let _ = events.send(AgentStreamEvent::AnswerDelta {
                        text: state.text_chunks.join(""),
                    });
                }
            }
        }
        "agent_thought_chunk" => {
            if let Some(txt) = update.pointer("/content/text").and_then(|v| v.as_str()) {
                let summary = compact_summary(txt, 160);
                if !summary.is_empty() {
                    let _ = events.send(AgentStreamEvent::Step {
                        action: "thinking".to_string(),
                        text: summary,
                        url: None,
                    });
                }
            }
        }
        "tool_call" => {
            let name = update
                .get("tool")
                .and_then(|v| v.as_str())
                .unwrap_or("tool");
            let args = update.get("arguments");
            let summary = args
                .map(|v| compact_summary(&v.to_string(), 140))
                .unwrap_or_default();
            let url = args
                .and_then(|v| v.get("url"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            let _ = events.send(AgentStreamEvent::Step {
                action: name.to_string(),
                text: summary,
                url,
            });
        }
        "tool_call_update" => {
            let status_txt = update
                .get("status")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(s) = status_txt {
                let _ = events.send(AgentStreamEvent::Step {
                    action: "tool_result".to_string(),
                    text: compact_summary(s, 140),
                    url: None,
                });
            }
        }
        "plan" => {
            if let Some(entries) = update.get("entries") {
                let summary = compact_summary(&entries.to_string(), 160);
                if !summary.is_empty() {
                    let _ = events.send(AgentStreamEvent::Step {
                        action: "plan".to_string(),
                        text: summary,
                        url: None,
                    });
                }
            }
        }
        _ => {}
    }
}

fn handle_grok_json(
    val: &Value,
    state: &mut GrokParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    record_session_id(
        val.get("sessionId").and_then(|v| v.as_str()),
        state,
        events,
    );

    if let Some(update) = val.pointer("/params/update") {
        handle_acp_update(update, state, events);
        return;
    }
    if val.get("sessionUpdate").is_some() {
        handle_acp_update(val, state, events);
        return;
    }

    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "text" => {
            if let Some(chunk) = val.get("data").and_then(|v| v.as_str()) {
                if !chunk.is_empty() {
                    state.text_chunks.push(chunk.to_string());
                    let _ = events.send(AgentStreamEvent::AnswerDelta {
                        text: state.text_chunks.join(""),
                    });
                }
            }
        }
        "thought" => {
            if let Some(chunk) = val.get("data").and_then(|v| v.as_str()) {
                let summary = compact_summary(chunk, 160);
                if !summary.is_empty() {
                    let _ = events.send(AgentStreamEvent::Step {
                        action: "thinking".to_string(),
                        text: summary,
                        url: None,
                    });
                }
            }
        }
        "end" => {
            if let Some(reason) = val.get("stopReason").and_then(|v| v.as_str()) {
                if reason.eq_ignore_ascii_case("error") {
                    let msg = val
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Grok CLI stopped with error")
                        .to_string();
                    state.error_message = Some(msg);
                }
            }
        }
        "error" => {
            let msg = val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Grok CLI error")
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
    fn parses_default_model_from_grok_config_toml() {
        let toml = r#"
[sandbox]
profile = "workspace"

[models]
default = "grok-4.7"
web_search = "grok-4.7"
"#;
        assert_eq!(
            parse_grok_default_model_from_toml(toml).as_deref(),
            Some("grok-4.7")
        );
    }

    #[test]
    fn parses_real_grok_models_output_and_enriches_from_cache() {
        let raw = r#"
You are not authenticated.

Default model: grok-4.6

Available models:
  * grok-4.6 (default)
  - grok-4.5
"#;
        let cache_json = json!({
            "models": {
                "grok-4.6": {
                    "info": {
                        "name": "Grok 4.6",
                        "description": "Frontier model",
                        "reasoning_efforts": [
                            {"value": "low"},
                            {"value": "high"}
                        ]
                    }
                }
            }
        });
        let meta = parse_models_cache_meta(&cache_json.to_string());
        let models = parse_grok_models_output(raw, None, &meta).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "grok-4.6");
        assert_eq!(models[0].label, "Grok 4.6");
        assert_eq!(models[0].description.as_deref(), Some("Frontier model"));
        assert!(models[0].is_default);
        assert_eq!(models[0].effort_levels, vec!["low", "high"]);
        assert_eq!(models[1].id, "grok-4.5");
        assert!(!models[1].is_default);
    }

    #[test]
    fn parses_grok_streaming_json_and_acp_updates() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut st = GrokParseState::default();

        handle_grok_json(
            &json!({"type":"thought","data":"Checking directory"}),
            &mut st,
            &tx,
        );
        handle_grok_json(
            &json!({"sessionUpdate":"tool_call","tool":"navigate","arguments":{"url":"https://x.ai"}}),
            &mut st,
            &tx,
        );
        handle_grok_json(&json!({"type":"text","data":"Hello "}), &mut st, &tx);
        handle_grok_json(&json!({"type":"text","data":"Grok"}), &mut st, &tx);
        handle_grok_json(
            &json!({"type":"end","stopReason":"EndTurn","sessionId":"grok-sess-42"}),
            &mut st,
            &tx,
        );

        assert_eq!(st.session_id.as_deref(), Some("grok-sess-42"));
        assert_eq!(st.text_chunks.join(""), "Hello Grok");

        let mut collected = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            collected.push(ev);
        }
        assert!(matches!(collected[0], AgentStreamEvent::Step { ref action, .. } if action == "thinking"));
        assert!(matches!(collected[1], AgentStreamEvent::Step { ref action, .. } if action == "navigate"));
        assert!(matches!(collected[2], AgentStreamEvent::AnswerDelta { ref text } if text == "Hello "));
        assert!(matches!(collected[3], AgentStreamEvent::AnswerDelta { ref text } if text == "Hello Grok"));
        assert!(matches!(collected[4], AgentStreamEvent::SessionStarted { ref session_id } if session_id == "grok-sess-42"));
    }
}
