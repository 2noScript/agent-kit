use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::catalog::cli_provider;
use crate::mcp_agents;
use crate::providers::cli_common::{
    augmented_path_env, compact_summary, fail_cli_turn, require_cli_binary_for_turn,
    resolve_cli_binary, run_cli_login, run_probe_command, run_streaming_cli,
};
use crate::providers::{input::InputRequest, provider::{AgentProvider, TurnSteering}};
use crate::providers::types::{
    compute_tokens_per_sec, quota_status_for_percent, AgentError, AgentModelOption,
    AgentProviderCapabilities, AgentProviderConfig, AgentProviderDescriptor,
    AgentProviderReadiness, AgentQuotaReading, AgentQuotaSnapshot, AgentQuotaUsage,
    AgentQuotaWindow, AgentStreamEvent, AgentTurnRequest, ProviderAuthState, ProviderKind,
};

mod app_server;

#[derive(Default)]
pub struct CodexProvider;

impl CodexProvider {
    fn run_managed_stream(
        mut req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        mut cancel: watch::Receiver<bool>,
        steering: Option<TurnSteering>,
        input: Option<mpsc::Sender<InputRequest>>,
    ) -> BoxFuture<'static, Result<(), AgentError>> {
        Box::pin(async move {
            let binary = require_cli_binary_for_turn("codex", "Codex CLI", &events)?;
            let run = async {
                apply_managed_effort(&mut req).await;
                app_server::stream_turn(&binary, req, &events, steering, input).await
            };
            let result = tokio::select! {
                biased;
                _ = cancel.wait_for(|value| *value) => Err(AgentError::cancelled("Codex turn was cancelled")),
                result = run => result,
            };
            result.inspect_err(|error| {
                let _ = events.send(AgentStreamEvent::failed(error));
            })
        })
    }

    pub const fn new() -> Self {
        Self
    }
}

async fn apply_managed_effort(req: &mut AgentTurnRequest) {
    if let (None, Some(model)) = (&req.effort, req.model.as_deref()) {
        if let Ok(models) = load_codex_models_from_cli_or_cache().await {
            req.effort = models
                .iter()
                .find(|option| option.id == model)
                .and_then(AgentModelOption::lowest_effort)
                .map(str::to_owned);
        }
    }
}

#[derive(Default)]
struct CodexParseState {
    requested_thread_id: Option<String>,
    thread_id: Option<String>,
    model_id: Option<String>,
    started_at: Option<std::time::Instant>,
    latest_message: String,
    turn_error: Option<String>,
}

fn codex_home_dir() -> Option<PathBuf> {
    if let Some(custom) = env::var_os("CODEX_HOME") {
        return Some(PathBuf::from(custom));
    }
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join(".codex"))
}

fn read_configured_codex_model() -> Option<String> {
    let path = codex_home_dir()?.join("config.toml");
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if let Some(rest) = trimmed.strip_prefix("model") {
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

fn format_unix_reset(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&Local).format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|| ts.to_string())
}

fn codex_remaining_percent(win: &Value) -> Option<f64> {
    win.get("usedPercent")
        .or_else(|| win.get("used_percent"))
        .and_then(Value::as_f64)
        .map(|used| (100.0 - used).clamp(0.0, 100.0))
}

fn codex_window_minutes(win: &Value) -> Option<u64> {
    win.get("windowDurationMins")
        .or_else(|| win.get("window_minutes"))
        .and_then(Value::as_u64)
}

fn codex_window_reset(win: &Value) -> Option<&Value> {
    win.get("resetsAt").or_else(|| win.get("resets_at"))
}

fn window_from_json(
    win: &Value,
    fallback_id: &str,
    fallback_label: &str,
) -> Option<AgentQuotaWindow> {
    let rem_pct = Some(codex_remaining_percent(win)?);
    let mins = codex_window_minutes(win);
    let (id, label) = match mins {
        Some(m) if m >= 10000 => ("seven_day".to_string(), "7d".to_string()),
        Some(m) if m >= 1400 => ("daily".to_string(), "1d".to_string()),
        Some(m) if m <= 90 => ("hourly".to_string(), "1h".to_string()),
        Some(m) if m > 0 => ("five_hour".to_string(), format!("{}h", (m / 60).max(1))),
        _ => (fallback_id.to_string(), fallback_label.to_string()),
    };
    let reset_at = codex_window_reset(win).and_then(|v| {
        v.as_i64()
            .map(format_unix_reset)
            .or_else(|| v.as_str().map(ToOwned::to_owned))
    });
    let status = quota_status_for_percent(rem_pct, None);
    Some(AgentQuotaWindow {
        id,
        label,
        remaining_percent: rem_pct,
        status,
        reset_at,
        detail: None,
    })
}

pub(crate) fn parse_codex_models_json(
    raw: &str,
    configured_default: Option<&str>,
) -> Result<Vec<AgentModelOption>, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid Codex model catalog JSON: {e}"))?;
    let Some(arr) = val.get("models").and_then(|v| v.as_array()) else {
        return Err("Codex model catalog missing `models` array".to_string());
    };

    let mut entries: Vec<(i64, AgentModelOption)> = Vec::new();
    for item in arr {
        let visibility = item
            .get("visibility")
            .and_then(|v| v.as_str())
            .unwrap_or("list");
        if visibility != "list" {
            continue;
        }
        let Some(slug) = item.get("slug").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        if slug.is_empty() {
            continue;
        }
        let label = item
            .get("display_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(slug)
            .to_string();
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let effort_levels: Vec<String> = item
            .get("supported_reasoning_levels")
            .and_then(|v| v.as_array())
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(|lvl| lvl.get("effort").and_then(|e| e.as_str()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let priority = item
            .get("priority")
            .and_then(|v| v.as_i64())
            .unwrap_or(i64::MAX);

        entries.push((
            priority,
            AgentModelOption {
                id: slug.to_string(),
                label,
                description,
                is_default: configured_default == Some(slug),
                effort_levels,
                quota: None,
            },
        ));
    }

    entries.sort_by_key(|(prio, _)| *prio);
    let mut models: Vec<AgentModelOption> = entries.into_iter().map(|(_, m)| m).collect();
    if !models.is_empty() && !models.iter().any(|m| m.is_default) {
        models[0].is_default = true;
    }
    Ok(models)
}

fn snapshot_from_rate_limit_obj(
    snap_obj: &Value,
    requested_model: Option<&str>,
) -> Option<AgentQuotaSnapshot> {
    let mut windows = Vec::new();
    if let Some(primary) = snap_obj.get("primary").filter(|v| !v.is_null()) {
        if let Some(w) = window_from_json(primary, "five_hour", "5h") {
            windows.push(w);
        }
    }
    if let Some(secondary) = snap_obj.get("secondary").filter(|v| !v.is_null()) {
        if let Some(w) = window_from_json(secondary, "seven_day", "7d") {
            windows.push(w);
        }
    }
    let reached = snap_obj
        .get("rateLimitReachedType")
        .and_then(|v| v.as_str())
        .is_some();
    if windows.is_empty() && !reached {
        return None;
    }

    let min_pct = windows
        .iter()
        .filter_map(|w| w.remaining_percent)
        .fold(None, |acc: Option<f64>, v| {
            Some(acc.map_or(v, |prev| prev.min(v)))
        });
    let status = if reached {
        "exhausted".to_string()
    } else {
        quota_status_for_percent(min_pct, None)
    };
    let mut summary_parts: Vec<String> = windows
        .iter()
        .filter_map(|w| w.remaining_percent.map(|p| format!("{} {p:.0}%", w.label)))
        .collect();
    if let Some(plan) = snap_obj.get("planType").and_then(|v| v.as_str()) {
        summary_parts.push(format!("Plan: {plan}"));
    }
    let reset_at = windows.iter().find_map(|w| w.reset_at.clone());
    let model_id = requested_model
        .map(ToOwned::to_owned)
        .or_else(|| {
            snap_obj
                .get("normalModelSlug")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
        });

    Some(AgentQuotaSnapshot {
        provider_id: "codex".to_string(),
        model_id,
        available: true,
        source: "provider_api".to_string(),
        status,
        remaining_percent: min_pct,
        windows,
        reset_at,
        usage: None,
        summary: if summary_parts.is_empty() {
            "Codex rate limits active".to_string()
        } else {
            summary_parts.join(" · ")
        },
        updated_at: Utc::now().timestamp(),
    })
}

pub(crate) fn parse_codex_rate_limits_result(
    result: &Value,
    requested_model: Option<&str>,
) -> Option<AgentQuotaSnapshot> {
    codex_rate_limit_sources(result, requested_model)
        .find_map(|limits| snapshot_from_rate_limit_obj(limits, requested_model))
}

fn codex_rate_limit_sources<'a>(
    result: &'a Value,
    requested_model: Option<&'a str>,
) -> impl Iterator<Item = &'a Value> {
    let requested_model = requested_model
        .map(str::trim)
        .filter(|model| !model.is_empty());
    result
        .get("rateLimitsByLimitId")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|limits| limits.values())
        .filter(move |entry| {
            requested_model.is_some_and(|model| {
                ["normalModelSlug", "limitId"]
                    .iter()
                    .any(|key| entry.get(*key).and_then(Value::as_str) == Some(model))
            })
        })
        .chain(result.get("rateLimits"))
}

fn parse_codex_quota_rows(limits: &Value) -> Vec<AgentQuotaReading> {
    let mut rows: Vec<AgentQuotaReading> = Vec::new();
    for slot in ["primary", "secondary"] {
        let Some(window) = limits.get(slot).filter(|window| window.is_object()) else {
            continue;
        };
        let minutes = codex_window_minutes(window).filter(|minutes| *minutes > 0);
        let (mut id, name) = match minutes {
            Some(mins) => {
                let (count, unit, suffix) = if mins % 1440 == 0 {
                    (mins / 1440, "day", "d")
                } else if mins % 60 == 0 {
                    (mins / 60, "hour", "h")
                } else {
                    (mins, "minute", "m")
                };
                let plural = if count == 1 { "" } else { "s" };
                (
                    format!("{count}{suffix}"),
                    format!("{count} {unit}{plural}"),
                )
            }
            None => (slot.to_string(), slot.to_string()),
        };
        if rows.iter().any(|row| row.id == id) {
            id.push('/');
            id.push_str(slot);
        }
        let remaining_percent = codex_remaining_percent(window);
        let reset_at = codex_window_reset(window).and_then(|reset| {
            reset
                .as_i64()
                .and_then(|ts| DateTime::from_timestamp(ts, 0))
                .or_else(|| {
                    let timestamp = DateTime::parse_from_rfc3339(reset.as_str()?.trim()).ok()?;
                    Some(timestamp.to_utc())
                })
        });
        rows.push(AgentQuotaReading {
            id,
            name,
            source: Some("provider_api"),
            period_seconds: minutes.and_then(|minutes| minutes.checked_mul(60)),
            remaining_percent,
            reset_at,
            status: remaining_percent.map(|pct| quota_status_for_percent(Some(pct), None)),
            ..Default::default()
        });
    }

    if limits
        .get("rateLimitReachedType")
        .and_then(Value::as_str)
        .is_some_and(|state| !state.trim().is_empty())
        && !rows
            .iter()
            .any(|row| row.status.as_deref() == Some("exhausted"))
    {
        rows.push(AgentQuotaReading {
            id: "account".to_string(),
            name: "Account".to_string(),
            source: Some("provider_api"),
            status: Some("exhausted".to_string()),
            ..Default::default()
        });
    }
    rows
}

async fn fetch_codex_rate_limits(binary: &Path) -> Result<Value, AgentError> {
    let mut cmd = app_server::command(binary);

    let transport_error = |error: std::io::Error| AgentError::upstream("codex", error.to_string());
    let mut child = cmd.spawn().map_err(transport_error)?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| AgentError::upstream("codex", "Codex app-server stdin is unavailable"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AgentError::upstream("codex", "Codex app-server stdout is unavailable"))?;

    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "clientInfo": { "name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION") } }
    });
    let inited = json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} });
    let rl_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "account/rateLimits/read",
        "params": Value::Null
    });

    let payload = format!("{init_req}\n{inited}\n{rl_req}\n");
    let mut lines = BufReader::new(stdout).lines();
    let res = tokio::time::timeout(Duration::from_secs(5), async {
        stdin
            .write_all(payload.as_bytes())
            .await
            .map_err(transport_error)?;
        stdin.flush().await.map_err(transport_error)?;
        while let Some(line) = lines.next_line().await.map_err(transport_error)? {
            if let Ok(mut msg) = serde_json::from_str::<Value>(&line) {
                if msg.get("id").and_then(|v| v.as_i64()) == Some(2) {
                    if let Some(error) = msg.pointer("/error/message").and_then(Value::as_str) {
                        return Err(AgentError::from_cli_message("codex", error));
                    }
                    return msg
                        .as_object_mut()
                        .and_then(|msg| msg.remove("result"))
                        .ok_or_else(|| {
                            AgentError::upstream(
                                "codex",
                                "Codex app-server quota response is missing a result",
                            )
                        });
                }
            }
        }
        Err(AgentError::upstream(
            "codex",
            "Codex app-server closed before returning quota",
        ))
    })
    .await;

    let _ = child.kill().await;
    let _ = child.wait().await;
    res.map_err(|_| AgentError::timeout("codex", "Codex app-server quota request timed out"))?
}

async fn load_codex_models_from_cli_or_cache() -> Result<Vec<AgentModelOption>, String> {
    let configured = read_configured_codex_model();
    if let Some(binary) = resolve_cli_binary("codex") {
        if let Ok(out) = run_probe_command(&binary, &["debug", "models"], Duration::from_secs(8)).await {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let models = parse_codex_models_json(&stdout, configured.as_deref())?;
                return if models.is_empty() {
                    Err("Codex CLI returned no visible models".to_string())
                } else {
                    Ok(models)
                };
            }
        }
    }
    if let Some(cache_path) = codex_home_dir().map(|d| d.join("models_cache.json")) {
        if let Ok(raw) = fs::read_to_string(&cache_path) {
            let models = parse_codex_models_json(&raw, configured.as_deref())?;
            if !models.is_empty() {
                return Ok(models);
            }
        }
    }
    Err("Codex CLI is not installed or model catalog (`~/.codex/models_cache.json`) is unavailable".to_string())
}

impl AgentProvider for CodexProvider {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn display_name(&self) -> &'static str {
        &cli_provider("codex").display_name
    }

    fn managed_profile_path(&self, home: &Path) -> Option<PathBuf> {
        Some(
            env::var_os("CODEX_HOME")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex")),
        )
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

    fn inspect_readiness(&self) -> BoxFuture<'_, AgentProviderReadiness> {
        Box::pin(async move {
            let Some(binary) = resolve_cli_binary(self.id()) else {
                return AgentProviderReadiness {
                    binary_path: None,
                    auth_state: Some(ProviderAuthState::NotInstalled),
                    detail: "Codex CLI not found on this machine".to_string(),
                };
            };

            let has_env_key = env::var("OPENAI_API_KEY")
                .map(|k| !k.trim().is_empty())
                .unwrap_or(false);
            let has_auth_file = codex_home_dir()
                .map(|d| d.join("auth.json").is_file())
                .unwrap_or(false);

            let (auth_state, status_detail) = match run_probe_command(
                &binary,
                &["login", "status"],
                Duration::from_secs(4),
            )
            .await
            {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let combined = format!("{stdout} {stderr}").trim().to_string();
                    let lower = combined.to_lowercase();
                    if out.status.success() && !lower.contains("not logged in") {
                        (
                            ProviderAuthState::Ready,
                            if combined.is_empty() {
                                "Signed in".to_string()
                            } else {
                                compact_summary(&combined, 100)
                            },
                        )
                    } else if has_env_key {
                        (
                            ProviderAuthState::Ready,
                            "Using OPENAI_API_KEY environment variable".to_string(),
                        )
                    } else if has_auth_file {
                        (ProviderAuthState::Ready, "Codex credentials found".to_string())
                    } else {
                        (
                            ProviderAuthState::NotAuthenticated,
                            "Installed, sign in with `codex login`".to_string(),
                        )
                    }
                }
                Err(_) if has_env_key || has_auth_file => {
                    (ProviderAuthState::Ready, "Codex credentials available".to_string())
                }
                Err(err) => (ProviderAuthState::Unavailable, err),
            };

            AgentProviderReadiness {
                binary_path: Some(binary.to_string_lossy().into_owned()),
                auth_state: Some(auth_state),
                detail: status_detail,
            }
        })
    }

    fn login(&self, stdout: Stdio) -> BoxFuture<'_, Result<(), AgentError>> {
        Box::pin(run_cli_login(self.id(), &["login"], stdout))
    }

    fn delete_managed_session<'a>(
        &'a self,
        id: &'a str,
        cwd: &'a Path,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let binary = resolve_cli_binary(self.id()).ok_or_else(|| {
                AgentError::not_installed(self.id(), "Codex CLI is not installed")
            })?;
            app_server::delete_thread(&binary, cwd, id).await
        })
    }

    fn inspect_status<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
        mcp_server_name: &'a str,
    ) -> BoxFuture<'a, AgentProviderDescriptor> {
        let id = self.id().to_string();
        let display_name = self.display_name().to_string();
        let capabilities = self.capabilities();
        let mcp_attached = mcp_agents::is_agent_id_connected("codex", mcp_server_name);
        let default_model = read_configured_codex_model().unwrap_or_default();
        let spec = cli_provider("codex");

        Box::pin(async move {
            let readiness = self.inspect_readiness().await;
            let resolved_default = if readiness.binary_path.is_some() && default_model.is_empty() {
                load_codex_models_from_cli_or_cache()
                    .await
                    .ok()
                    .and_then(|list| list.into_iter().next())
                    .map(|m| m.id)
                    .unwrap_or_default()
            } else {
                default_model
            };

            AgentProviderDescriptor {
                id,
                display_name,
                kind: ProviderKind::ExternalCli,
                auth_state: readiness.auth_state.unwrap_or(ProviderAuthState::Unavailable),
                binary_path: readiness.binary_path,
                mcp_attached,
                status_detail: readiness.detail,
                default_model: resolved_default,
                install_command: Some(spec.install_command.clone()),
                login_command: Some(spec.login_command.clone()),
                capabilities,
            }
        })
    }

    fn list_models<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, AgentError>> {
        Box::pin(async move {
            load_codex_models_from_cli_or_cache()
                .await
                .map_err(|e| AgentError::from_cli_message("codex", &e))
        })
    }

    fn inspect_quota<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
        cached: Option<&'a AgentQuotaSnapshot>,
    ) -> BoxFuture<'a, AgentQuotaSnapshot> {
        let requested_model = if cfg.provider == self.id() && !cfg.model.trim().is_empty() {
            Some(cfg.model.trim().to_string())
        } else {
            read_configured_codex_model()
        };
        let cached_owned = cached.filter(|s| s.has_telemetry()).cloned();

        Box::pin(async move {
            if let Some(binary) = resolve_cli_binary("codex") {
                if let Some(mut live) =
                    fetch_codex_rate_limits(&binary)
                        .await
                        .ok()
                        .and_then(|result| {
                            parse_codex_rate_limits_result(&result, requested_model.as_deref())
                        })
                {
                    live.usage = cached_owned.as_ref().and_then(|c| c.usage.clone());
                    return live;
                }
            }
            cached_owned.unwrap_or_else(|| {
                AgentQuotaSnapshot::unavailable(
                    "codex",
                    requested_model.as_deref(),
                    "provider_api",
                    "Codex CLI rate-limit quota is currently unavailable.",
                )
            })
        })
    }

    fn read_quota(&self) -> BoxFuture<'_, Result<Vec<AgentQuotaReading>, AgentError>> {
        Box::pin(async {
            let binary = resolve_cli_binary("codex")
                .ok_or_else(|| AgentError::not_installed("codex", "Codex CLI is not installed"))?;
            let result = fetch_codex_rate_limits(&binary).await?;
            let model = read_configured_codex_model();
            let rows = codex_rate_limit_sources(&result, model.as_deref())
                .chain(result.pointer("/rateLimitsByLimitId/codex"))
                .map(parse_codex_quota_rows)
                .find(|rows| !rows.is_empty())
                .unwrap_or_default();
            Ok(rows)
        })
    }

    fn execute_managed_turn<'a>(
        &'a self,
        mut req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            apply_managed_effort(&mut req).await;
            self.execute_turn(req, events, cancel).await
        })
    }

    fn stream_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Self::run_managed_stream(req, events, cancel, None, None)
    }

    fn steerable_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
        steering: TurnSteering,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Self::run_managed_stream(req, events, cancel, Some(steering), None)
    }

    fn interactive_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
        steering: Option<TurnSteering>,
        input: mpsc::Sender<InputRequest>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Self::run_managed_stream(req, events, cancel, steering, Some(input))
    }

    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let binary = require_cli_binary_for_turn("codex", "Codex CLI", &events)?;

            let composed_prompt = if req.system_context.trim().is_empty() {
                req.prompt.clone()
            } else {
                format!("{}\n\nUser request:\n{}", req.system_context, req.prompt)
            };

            let mut cmd = Command::new(&binary);
            cmd.current_dir(&req.working_dir)
                .arg("exec")
                .arg("--json")
                .arg("--skip-git-repo-check");

            if req.auto_approve_tools {
                cmd.arg("--dangerously-bypass-approvals-and-sandbox");
            } else {
                cmd.arg("--sandbox").arg("workspace-write");
            }

            let requested_thread_id = req
                .session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if requested_thread_id.is_some() {
                cmd.arg("resume");
            }

            if let Some(model) = req.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                cmd.arg("-m").arg(model);
            }
            if let Some(effort) = req
                .effort
                .as_deref()
                .map(str::trim)
                .filter(|e| !e.is_empty() && *e != "default")
            {
                cmd.arg("-c")
                    .arg(format!("model_reasoning_effort=\"{effort}\""));
            }

            if let Some(thread_id) = requested_thread_id {
                cmd.arg(thread_id);
            }
            cmd.arg(&composed_prompt);

            let mut parse_state = CodexParseState {
                requested_thread_id: requested_thread_id.map(str::to_owned),
                model_id: req.model.clone(),
                started_at: Some(std::time::Instant::now()),
                ..Default::default()
            };
            let cli_res = run_streaming_cli(cmd, cancel, |line| {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    handle_codex_json(&val, &mut parse_state, &events);
                }
            })
            .await;

            if let Some(err) = parse_state.turn_error {
                return fail_cli_turn("codex", parse_state.model_id.as_deref(), &err, &events);
            }
            if let Err(err) = cli_res {
                return fail_cli_turn("codex", parse_state.model_id.as_deref(), &err, &events);
            }

            let Some(thread_id) = parse_state.thread_id.or(parse_state.requested_thread_id) else {
                return fail_cli_turn(
                    "codex",
                    parse_state.model_id.as_deref(),
                    "Codex finished without returning a thread ID",
                    &events,
                );
            };
            let _ = events.send(AgentStreamEvent::Completed {
                answer: parse_state.latest_message,
                session_id: Some(thread_id),
            });
            Ok(())
        })
    }
}

fn handle_codex_json(
    val: &Value,
    state: &mut CodexParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    if state.turn_error.is_some() {
        return;
    }
    let top_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let kind = if top_type == "event_msg" {
        val.pointer("/payload/type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
    } else {
        top_type
    };
    let body = if top_type == "event_msg" {
        val.get("payload").unwrap_or(val)
    } else {
        val
    };

    match kind {
        "thread.started" => {
            let Some(tid) = body
                .get("thread_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
            else {
                return;
            };
            let expected_id = state.requested_thread_id.as_deref().or(state.thread_id.as_deref());
            if expected_id.is_some_and(|id| id != tid) {
                state.turn_error = Some("Codex returned a different thread ID".into());
                return;
            }
            if state.thread_id.is_none() {
                state.thread_id = Some(tid.to_owned());
                let _ = events.send(AgentStreamEvent::SessionStarted { session_id: tid.to_owned() });
            }
        }
        "turn.completed" | "token_count" => {
            let input_tokens = body
                .pointer("/usage/input_tokens")
                .or_else(|| body.pointer("/info/total_token_usage/input_tokens"))
                .and_then(|v| v.as_u64());
            let cached_tokens = body
                .pointer("/usage/cached_input_tokens")
                .or_else(|| body.pointer("/info/total_token_usage/cached_input_tokens"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let output_tokens = body
                .pointer("/usage/output_tokens")
                .or_else(|| body.pointer("/info/total_token_usage/output_tokens"))
                .and_then(|v| v.as_u64());
            let used_tokens = body
                .pointer("/info/total_token_usage/total_tokens")
                .and_then(|v| v.as_u64())
                .or_else(|| match (input_tokens, output_tokens) {
                    (Some(i), Some(o)) => Some(i + o),
                    _ => None,
                });

            let mut windows = Vec::new();
            for (ptr, fallback_id, fallback_label) in [
                ("/rate_limits/primary", "five_hour", "5h"),
                ("/rate_limits/secondary", "seven_day", "7d"),
            ] {
                if let Some(win) = body.pointer(ptr) {
                    if let Some(w) = window_from_json(win, fallback_id, fallback_label) {
                        windows.push(w);
                    }
                }
            }
            let min_pct = windows
                .iter()
                .filter_map(|w| w.remaining_percent)
                .fold(None, |acc: Option<f64>, v| {
                    Some(acc.map_or(v, |prev| prev.min(v)))
                });
            let overall_status = quota_status_for_percent(min_pct, None);
            if used_tokens.is_some() || !windows.is_empty() {
                let summary = if let Some(used) = used_tokens {
                    format!(
                        "Last turn: {used} tok (in {}, cached {cached_tokens}, out {})",
                        input_tokens.unwrap_or(0),
                        output_tokens.unwrap_or(0)
                    )
                } else {
                    windows
                        .iter()
                        .filter_map(|w| w.remaining_percent.map(|p| format!("{} {:.0}%", w.label, p)))
                        .collect::<Vec<_>>()
                        .join(" · ")
                };
                let reset_at = windows.iter().find_map(|w| w.reset_at.clone());
                let usage = AgentQuotaUsage {
                    used_tokens,
                    input_tokens,
                    output_tokens,
                    tokens_per_sec: state
                        .started_at
                        .and_then(|s| compute_tokens_per_sec(output_tokens, s)),
                    total_cost_usd: None,
                }
                .into_non_empty();
                let available = min_pct.is_some() || !windows.is_empty() || usage.is_some();
                let _ = events.send(AgentStreamEvent::QuotaUpdated {
                    quota: AgentQuotaSnapshot {
                        provider_id: "codex".to_string(),
                        model_id: state.model_id.clone(),
                        available,
                        source: "cli_stream".to_string(),
                        status: overall_status,
                        remaining_percent: min_pct,
                        windows,
                        reset_at,
                        usage,
                        summary,
                        updated_at: Utc::now().timestamp(),
                    },
                });
            }
        }
        "item.started" | "item.completed" => {
            let Some(item) = body.get("item") else {
                return;
            };
            let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match item_type {
                "agent_message" => {
                    if let Some(txt) = item.get("text").and_then(|v| v.as_str()) {
                        let clean = txt.trim().to_string();
                        if !clean.is_empty() {
                            state.latest_message = clean.clone();
                            let _ = events.send(AgentStreamEvent::AnswerDelta { text: clean });
                        }
                    }
                }
                "mcp_tool_call" => {
                    let tool = item
                        .get("tool")
                        .and_then(|v| v.as_str())
                        .unwrap_or("mcp_tool");
                    let server = item.get("server").and_then(|v| v.as_str()).unwrap_or("");
                    let action = if server.is_empty() {
                        tool.to_string()
                    } else {
                        format!("{server}/{tool}")
                    };
                    let detail = if kind == "item.completed" {
                        item.get("result")
                            .map(|v| compact_summary(&v.to_string(), 140))
                            .unwrap_or_else(|| "done".to_string())
                    } else {
                        item.get("arguments")
                            .map(|v| compact_summary(&v.to_string(), 140))
                            .unwrap_or_default()
                    };
                    let _ = events.send(AgentStreamEvent::Step {
                        action,
                        text: detail,
                        url: item
                            .pointer("/arguments/url")
                            .and_then(|v| v.as_str())
                            .map(ToOwned::to_owned),
                    });
                }
                "command_execution" => {
                    let cmd = item.get("command").and_then(|v| v.as_str()).unwrap_or("");
                    if !cmd.is_empty() {
                        let _ = events.send(AgentStreamEvent::Step {
                            action: "command".to_string(),
                            text: compact_summary(cmd, 140),
                            url: None,
                        });
                    }
                }
                "reasoning" => {
                    if let Some(txt) = item.get("text").and_then(|v| v.as_str()) {
                        let summary = compact_summary(txt, 140);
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
        "turn.failed" | "error" => {
            let msg = body
                .pointer("/error/message")
                .or_else(|| body.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("Codex turn failed")
                .to_string();
            state.turn_error = Some(msg);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_codex_models_catalog_and_efforts() {
        let raw = r#"{
          "models": [
            {
              "slug": "gpt-6.2-sol",
              "display_name": "GPT-6.2-Sol",
              "description": "Fast, go-to model for coding and everyday work.",
              "visibility": "list",
              "priority": 1,
              "supported_reasoning_levels": [
                {"effort":"low"}, {"effort":"medium"}, {"effort":"high"}, {"effort":"xhigh"}, {"effort":"max"}, {"effort":"ultra"}
              ]
            },
            {
              "slug": "gpt-reserve",
              "display_name": "GPT-Reserve",
              "visibility": "hide",
              "priority": 2,
              "supported_reasoning_levels": []
            }
          ]
        }"#;
        let models = parse_codex_models_json(raw, Some("gpt-6.2-sol")).expect("parse catalog");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gpt-6.2-sol");
        assert_eq!(models[0].label, "GPT-6.2-Sol");
        assert!(models[0].is_default);
        assert_eq!(
            models[0].effort_levels,
            vec!["low", "medium", "high", "xhigh", "max", "ultra"]
        );
    }

    #[test]
    fn parses_codex_app_server_rate_limits_response() {
        let result = json!({
            "rateLimits": {
                "limitId": "codex",
                "planType": "plus",
                "primary": { "usedPercent": 44, "windowDurationMins": 300, "resetsAt": 1796196432 },
                "secondary": { "usedPercent": 31, "windowDurationMins": 10080, "resetsAt": 1796783232 }
            }
        });
        let snap = parse_codex_rate_limits_result(&result, Some("gpt-6.2-sol")).expect("snapshot");
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].id, "five_hour");
        assert_eq!(snap.windows[0].remaining_percent, Some(56.0));
        assert_eq!(snap.windows[1].id, "seven_day");
        assert_eq!(snap.windows[1].remaining_percent, Some(69.0));
        assert_eq!(snap.remaining_percent, Some(56.0));
    }

    #[test]
    fn parses_codex_jsonl_events() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut st = CodexParseState::default();

        handle_codex_json(
            &json!({"type":"thread.started","thread_id":"th-999"}),
            &mut st,
            &tx,
        );
        handle_codex_json(
            &json!({
                "type":"item.completed",
                "item":{"type":"mcp_tool_call","server":"unlimited-browser","tool":"list_profiles","result":{"count":2}}
            }),
            &mut st,
            &tx,
        );
        handle_codex_json(
            &json!({"type":"item.completed","item":{"type":"agent_message","text":"Found 2 profiles"}}),
            &mut st,
            &tx,
        );
        handle_codex_json(
            &json!({"type":"turn.completed","usage":{"input_tokens":500,"cached_input_tokens":100,"output_tokens":75}}),
            &mut st,
            &tx,
        );

        assert_eq!(st.thread_id.as_deref(), Some("th-999"));
        assert_eq!(st.latest_message, "Found 2 profiles");
        let mut count = 0;
        while rx.try_recv().is_ok() {
            count += 1;
        }
        assert_eq!(count, 4);
    }
}
