use std::{
    env,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::catalog::cli_provider;
use crate::mcp_agents;
use crate::providers::cli_common::{
    augmented_path_env, compact_summary, fail_cli_turn, require_cli_binary_for_turn,
    resolve_cli_binary, run_cli_capture, run_cli_login, run_probe_command, run_streaming_cli,
};
use crate::providers::provider::AgentProvider;
use crate::providers::types::{
    compute_tokens_per_sec, AgentError, AgentModelOption, AgentProviderCapabilities,
    AgentProviderConfig, AgentProviderDescriptor, AgentProviderReadiness, AgentQuotaKind,
    AgentQuotaReading, AgentQuotaSnapshot, AgentQuotaUsage, AgentStreamEvent, AgentTurnRequest,
    ProviderAuthState, ProviderKind,
};

const OPENCODE_MODEL_PREFIX: &str = "opencode/";

mod server_stream;

#[derive(Default)]
pub struct OpenCodeProvider;

impl OpenCodeProvider {
    pub const fn new() -> Self {
        Self
    }
}

// OpenCode's run command can create a session for an unknown ID. Check first.
pub(crate) async fn verify_session(id: &str, cwd: &Path) -> Result<(), AgentError> {
    validate_session_id(id)?;
    let binary = resolve_cli_binary("opencode")
        .ok_or_else(|| AgentError::not_installed("opencode", "OpenCode CLI is not installed"))?;
    let mut cmd = Command::new(binary);
    cmd.current_dir(cwd)
        .args(["api", "GET", &format!("/api/session/{id}")])
        .env("PATH", augmented_path_env())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| AgentError::timeout("opencode", "OpenCode session lookup timed out"))?
        .map_err(|err| AgentError::from_cli_message("opencode", &err.to_string()))?;

    check_session_response(id, out)
}

fn validate_session_id(id: &str) -> Result<(), AgentError> {
    if id.is_empty()
        || id.starts_with('-')
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(AgentError::invalid_request("Invalid OpenCode session ID"));
    }
    Ok(())
}

fn check_session_response(id: &str, out: Output) -> Result<(), AgentError> {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let parsed: Option<Value> = serde_json::from_str(stdout.trim()).ok();
    let structured_not_found = parsed
        .as_ref()
        .and_then(|body| body.get("_tag"))
        .and_then(Value::as_str)
        == Some("SessionNotFoundError");
    if structured_not_found
        || stderr.contains("HTTP 404")
        || stdout.lines().any(|line| line.starts_with("HTTP 404 "))
    {
        return Err(AgentError::not_found("opencode", "OpenCode session not found"));
    }
    if !out.status.success() {
        return Err(AgentError::from_cli_message(
            "opencode",
            &format!("{stderr} {stdout}"),
        ));
    }
    if !parsed.as_ref().is_some_and(|body| confirms_session(body, id)) {
        return Err(AgentError::upstream(
            "opencode",
            "OpenCode session lookup did not confirm the requested ID",
        ));
    }
    Ok(())
}

fn confirms_session(body: &Value, id: &str) -> bool {
    ["/id", "/sessionID", "/sessionId", "/data/id", "/session/id"]
        .iter()
        .any(|key| body.pointer(key).and_then(Value::as_str) == Some(id))
}

fn format_opencode_model_arg(model: Option<&str>, effort: Option<&str>) -> Option<String> {
    let raw = model.map(str::trim).filter(|m| !m.is_empty())?;
    let base = raw.split('#').next().unwrap_or(raw).trim();
    if base.is_empty() {
        return None;
    }
    match effort.map(str::trim).filter(|e| !e.is_empty()) {
        Some("default") => Some(base.to_string()),
        Some(variant) => Some(format!("{base}#{variant}")),
        None => Some(raw.to_string()),
    }
}

fn parse_opencode_api_models(raw: &str) -> Result<Vec<AgentModelOption>, AgentError> {
    let parsed: Value = serde_json::from_str(raw.trim()).map_err(|e| {
        AgentError::upstream("opencode", format!("Invalid JSON from `opencode api GET /api/model`: {e}"))
    })?;
    let arr = parsed
        .get("data")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            AgentError::upstream(
                "opencode",
                "`opencode api GET /api/model` response missing `data` array",
            )
        })?;
    let mut models = Vec::new();
    for item in arr {
        if item.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
            continue;
        }
        if let Some(mtype) = item.get("type").and_then(|v| v.as_str()).map(str::trim) {
            if !mtype.is_empty() && mtype != "chat" {
                continue;
            }
        }
        let raw_id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .or_else(|| item.get("modelID").and_then(Value::as_str).map(str::trim))
            .unwrap_or("");
        if raw_id.is_empty() {
            continue;
        }
        let provider_id = item
            .get("providerID")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if !provider_id.is_empty() && provider_id != "opencode" {
            continue;
        }
        let full_id = match raw_id.split_once('/') {
            Some(("opencode", model)) if !model.trim().is_empty() => raw_id.to_string(),
            None if provider_id == "opencode" => format!("{OPENCODE_MODEL_PREFIX}{raw_id}"),
            _ => continue,
        };
        let label = item
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&full_id)
            .to_string();
        let mut effort_levels = Vec::new();
        if let Some(variants) = item.get("variants").and_then(|v| v.as_array()) {
            for v in variants {
                if let Some(vid) = v.get("id").and_then(|s| s.as_str()).map(str::trim) {
                    if !vid.is_empty() && !effort_levels.iter().any(|existing| existing == vid) {
                        effort_levels.push(vid.to_string());
                    }
                }
            }
        }
        let is_default = models.is_empty();
        models.push(AgentModelOption {
            id: full_id,
            label,
            description: None,
            is_default,
            effort_levels,
            quota: None,
        });
    }
    if models.is_empty() {
        return Err(AgentError::upstream(
            "opencode",
            "`opencode api GET /api/model` returned no active opencode/ chat models",
        ));
    }
    Ok(models)
}

#[derive(Default)]
struct OpenCodeParseState {
    requested_session_id: Option<String>,
    session_id: Option<String>,
    model_id: Option<String>,
    started_at: Option<std::time::Instant>,
    text_chunks: Vec<String>,
    suppress_text_events: bool,
    error_message: Option<String>,
}

impl AgentProvider for OpenCodeProvider {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn display_name(&self) -> &'static str {
        &cli_provider("opencode").display_name
    }

    fn model_id_for_display<'a>(&self, model_id: &'a str) -> &'a str {
        model_id
            .strip_prefix(OPENCODE_MODEL_PREFIX)
            .unwrap_or(model_id)
    }

    fn managed_profile_path(&self, home: &Path) -> Option<PathBuf> {
        Some(
            env::var_os("XDG_DATA_HOME")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local/share"))
                .join("opencode"),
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
            match resolve_cli_binary(self.id()) {
                Some(binary) => AgentProviderReadiness {
                    binary_path: Some(binary.to_string_lossy().into_owned()),
                    auth_state: None,
                    detail: "OpenCode CLI installed".to_string(),
                },
                None => AgentProviderReadiness {
                    binary_path: None,
                    auth_state: Some(ProviderAuthState::NotInstalled),
                    detail: "OpenCode CLI not found on this machine".to_string(),
                },
            }
        })
    }

    fn login(&self, stdout: Stdio) -> BoxFuture<'_, Result<(), AgentError>> {
        Box::pin(run_cli_login(self.id(), &["auth", "login"], stdout))
    }

    fn delete_managed_session<'a>(
        &'a self,
        id: &'a str,
        cwd: &'a Path,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            validate_session_id(id)?;
            let binary = resolve_cli_binary(self.id()).ok_or_else(|| {
                AgentError::not_installed(self.id(), "OpenCode CLI is not installed")
            })?;
            let mut cmd = Command::new(binary);
            cmd.current_dir(cwd).args(["session", "delete", id]);
            let output = run_cli_capture(cmd, Duration::from_secs(20))
                .await
                .map_err(|error| AgentError::from_cli_message(self.id(), &error))?;
            if output.status.success() {
                return Ok(());
            }
            if let Err(error) = verify_session(id, cwd).await {
                if error.code == crate::AgentErrorCode::NotFound {
                    return Ok(());
                }
            }
            let message = format!(
                "{} {}",
                String::from_utf8_lossy(&output.stderr),
                String::from_utf8_lossy(&output.stdout)
            );
            Err(AgentError::from_cli_message(self.id(), &message))
        })
    }

    fn inspect_status<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
        mcp_server_name: &'a str,
    ) -> BoxFuture<'a, AgentProviderDescriptor> {
        Box::pin(async move {
            let readiness = self.inspect_readiness().await;
            let spec = cli_provider(self.id());
            let status_detail = if readiness.binary_path.is_some() {
                "OpenCode CLI ready (built-in or configured provider)".to_string()
            } else {
                readiness.detail
            };
            AgentProviderDescriptor {
                id: self.id().to_string(),
                display_name: self.display_name().to_string(),
                kind: self.kind(),
                auth_state: readiness.auth_state.unwrap_or(ProviderAuthState::Ready),
                binary_path: readiness.binary_path,
                mcp_attached: mcp_agents::is_agent_id_connected(self.id(), mcp_server_name),
                status_detail,
                default_model: spec.default_model.clone(),
                install_command: Some(spec.install_command.clone()),
                login_command: Some(spec.login_command.clone()),
                capabilities: self.capabilities(),
            }
        })
    }

    fn list_models<'a>(
        &'a self,
        _cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, AgentError>> {
        Box::pin(async move {
            let binary = resolve_cli_binary("opencode").ok_or_else(|| {
                AgentError::not_installed("opencode", "OpenCode CLI is not installed")
            })?;
            let out = run_probe_command(
                &binary,
                &["api", "GET", "/api/model"],
                Duration::from_secs(8),
            )
            .await
            .map_err(|e| AgentError::from_cli_message("opencode", &e))?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let msg = if stderr.is_empty() {
                    format!("`opencode api GET /api/model` exited with status {}", out.status)
                } else {
                    format!("`opencode api GET /api/model` failed: {stderr}")
                };
                return Err(AgentError::from_cli_message("opencode", &msg).with_detail(stderr));
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            parse_opencode_api_models(&stdout)
        })
    }

    fn inspect_quota<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
        cached: Option<&'a AgentQuotaSnapshot>,
    ) -> BoxFuture<'a, AgentQuotaSnapshot> {
        let cached_owned = cached.filter(|s| s.has_telemetry()).cloned();
        let model = (!cfg.model.trim().is_empty()).then(|| cfg.model.trim().to_string());
        Box::pin(async move {
            if let Some(binary) = resolve_cli_binary("opencode") {
                if let Ok(out) = run_opencode_stats(&binary).await {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if let Some(mut live) =
                        parse_opencode_stats_snapshot(&stdout, model.as_deref())
                    {
                        if let Some(tps) = cached_owned
                            .as_ref()
                            .and_then(|c| c.usage.as_ref())
                            .and_then(|u| u.tokens_per_sec)
                        {
                            if let Some(ref mut u) = live.usage {
                                u.tokens_per_sec = Some(tps);
                            }
                        }
                        return live;
                    }
                }
            }
            cached_owned.unwrap_or_else(|| {
                AgentQuotaSnapshot::unavailable(
                    "opencode",
                    model.as_deref(),
                    "local_usage",
                    "No OpenCode usage telemetry yet; run a turn to capture tokens.",
                )
            })
        })
    }

    fn read_quota(&self) -> BoxFuture<'_, Result<Vec<AgentQuotaReading>, AgentError>> {
        Box::pin(async {
            let binary = resolve_cli_binary("opencode").ok_or_else(|| {
                AgentError::not_installed("opencode", "OpenCode CLI is not installed")
            })?;
            let output = run_opencode_stats(&binary)
                .await
                .map_err(|error| AgentError::from_cli_message("opencode", &error))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(if stderr.trim().is_empty() {
                    AgentError::upstream(
                        "opencode",
                        format!("OpenCode stats exited with {}", output.status),
                    )
                } else {
                    AgentError::from_cli_message("opencode", &stderr)
                });
            }
            let metrics: Value = serde_json::from_slice(&output.stdout).map_err(|error| {
                AgentError::upstream("opencode", format!("Invalid OpenCode usage JSON: {error}"))
            })?;
            let Some(usage) = opencode_stats_usage(&metrics).into_non_empty() else {
                return Ok(Vec::new());
            };
            Ok(vec![AgentQuotaReading {
                id: "usage/1d".to_string(),
                name: "1-day usage".to_string(),
                kind: AgentQuotaKind::Usage,
                source: Some("local_usage"),
                period_seconds: Some(86400),
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                used_tokens: usage.used_tokens,
                total_cost_usd: usage.total_cost_usd,
                ..Default::default()
            }])
        })
    }

    fn execute_managed_turn<'a>(
        &'a self,
        mut req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            if let Some(id) = req.session_id.as_deref() {
                verify_session(id, &req.working_dir)
                    .await
                    .inspect_err(|error| {
                        let _ = events.send(AgentStreamEvent::failed(error));
                    })?;
            }
            self.prepare_managed_model(&mut req).await;
            self.execute_turn(req, events, cancel).await
        })
    }

    fn stream_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.run_managed_stream(req, events, cancel, None, None)
    }

    fn steerable_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
        steering: crate::providers::provider::TurnSteering,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.run_managed_stream(req, events, cancel, Some(steering), None)
    }

    fn interactive_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
        steering: Option<crate::providers::provider::TurnSteering>,
        input: mpsc::Sender<crate::providers::input::InputRequest>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.run_managed_stream(req, events, cancel, steering, Some(input))
    }

    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let binary = require_cli_binary_for_turn("opencode", "OpenCode CLI", &events)?;
            Self::run_turn(&binary, req, &events, cancel, None).await
        })
    }
}

impl OpenCodeProvider {
    fn run_managed_stream(
        &self,
        mut req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
        steering: Option<crate::providers::provider::TurnSteering>,
        input: Option<mpsc::Sender<crate::providers::input::InputRequest>>,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        Box::pin(async move {
            let binary = require_cli_binary_for_turn("opencode", "OpenCode CLI", &events)?;
            let steerable = steering.is_some();
            let run = async {
                self.prepare_managed_model(&mut req).await;
                server_stream::stream_turn(&binary, req, &events, cancel.clone(), steering, input).await
            };
            let mut stop = cancel.clone();
            let result = tokio::select! {
                biased;
                _ = stop.wait_for(|value| *value), if !steerable => Err(AgentError::cancelled("OpenCode turn was cancelled")),
                result = run => result,
            };
            result.inspect_err(|error| {
                let _ = events.send(AgentStreamEvent::failed(error));
            })
        })
    }

    async fn prepare_managed_model(&self, req: &mut AgentTurnRequest) {
        req.model = req.model.take().map(|model| {
            if model.contains('/') {
                model
            } else {
                format!("{OPENCODE_MODEL_PREFIX}{model}")
            }
        });
        if let (None, Some(model)) = (&req.effort, req.model.as_deref()) {
            if model.starts_with(OPENCODE_MODEL_PREFIX) && !model.contains('#') {
                if let Ok(models) = self
                    .list_selectable_models(&AgentProviderConfig::default())
                    .await
                {
                    req.effort = models
                        .iter()
                        .find(|option| option.id == model)
                        .and_then(AgentModelOption::lowest_effort)
                        .map(str::to_owned);
                }
            }
        }
    }

    async fn run_turn(
        binary: &Path,
        req: AgentTurnRequest,
        events: &mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
        server: Option<&server_stream::Server>,
    ) -> Result<(), AgentError> {
        let composed_prompt = if req.system_context.trim().is_empty() {
            req.prompt.clone()
        } else {
            format!("{}\n\nUser request:\n{}", req.system_context, req.prompt)
        };

        let mut cmd = Command::new(binary);
        cmd.current_dir(&req.working_dir)
            .arg("run")
            .arg("--format")
            .arg("json");
        if let Some(server) = server {
            server.attach(&mut cmd);
        }

        if let Some(model_arg) =
            format_opencode_model_arg(req.model.as_deref(), req.effort.as_deref())
        {
            cmd.arg("-m").arg(model_arg);
        }
        let requested_session_id = req
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(sess) = requested_session_id {
            cmd.arg("--session").arg(sess);
        }
        cmd.arg(&composed_prompt);

        let mut parse_state = OpenCodeParseState {
            requested_session_id: requested_session_id.map(str::to_owned),
            model_id: req.model.clone(),
            started_at: Some(std::time::Instant::now()),
            suppress_text_events: server.is_some(),
            ..Default::default()
        };
        let cli_res = run_streaming_cli(cmd, cancel, |line| {
            if let Ok(val) = serde_json::from_str::<Value>(line) {
                handle_opencode_json(&val, &mut parse_state, events);
            }
        })
        .await;

        if let Some(err) = parse_state.error_message {
            return fail_cli_turn("opencode", parse_state.model_id.as_deref(), &err, events);
        }
        if let Err(err) = cli_res {
            return fail_cli_turn("opencode", parse_state.model_id.as_deref(), &err, events);
        }

        let Some(session_id) = parse_state.session_id.or(parse_state.requested_session_id) else {
            return fail_cli_turn(
                "opencode",
                parse_state.model_id.as_deref(),
                "OpenCode finished without returning a session ID",
                events,
            );
        };
        let answer = parse_state.text_chunks.join("");
        let _ = events.send(AgentStreamEvent::Completed {
            answer,
            session_id: Some(session_id),
        });
        Ok(())
    }
}

fn handle_opencode_json(
    val: &Value,
    state: &mut OpenCodeParseState,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) {
    if state.error_message.is_some() {
        return;
    }
    if let Some(sid) = ["sessionID", "sessionId"].into_iter().find_map(|key| {
        val.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }) {
        if state.requested_session_id.as_deref().is_some_and(|id| id != sid) {
            state.error_message = Some("OpenCode returned a different session than requested".into());
            return;
        }
        if state.session_id.as_deref() != Some(sid) {
            state.session_id = Some(sid.to_owned());
            let _ = events.send(AgentStreamEvent::SessionStarted {
                session_id: sid.to_owned(),
            });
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
                if !state.suppress_text_events {
                    let _ = events.send(AgentStreamEvent::AnswerDelta {
                        text: state.text_chunks.join(""),
                    });
                }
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
            let usage = AgentQuotaUsage {
                used_tokens,
                input_tokens,
                output_tokens,
                tokens_per_sec: state
                    .started_at
                    .and_then(|s| compute_tokens_per_sec(output_tokens, s)),
                total_cost_usd,
            };
            if !usage.is_empty() {
                let mut parts = Vec::new();
                if let Some(tok) = used_tokens {
                    parts.push(format!("Last turn: {tok} tok"));
                }
                if let Some(cost) = total_cost_usd {
                    parts.push(format!("${cost:.4}"));
                }
                let _ = events.send(AgentStreamEvent::QuotaUpdated {
                    quota: AgentQuotaSnapshot::from_usage(
                        "opencode",
                        state.model_id.clone(),
                        "cli_stream",
                        usage,
                        parts.join(" · "),
                    ),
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

async fn run_opencode_stats(binary: &Path) -> Result<Output, String> {
    run_probe_command(
        binary,
        &["stats", "--json", "--models", "--days", "1"],
        Duration::from_secs(5),
    )
    .await
}

fn opencode_stats_usage(metrics: &Value) -> AgentQuotaUsage {
    let input_tokens = metrics.pointer("/tokens/input").and_then(Value::as_u64);
    let output_tokens = metrics.pointer("/tokens/output").and_then(Value::as_u64);
    AgentQuotaUsage {
        used_tokens: input_tokens
            .zip(output_tokens)
            .and_then(|(input, output)| input.checked_add(output)),
        input_tokens,
        output_tokens,
        total_cost_usd: metrics.get("cost").and_then(Value::as_f64),
        ..Default::default()
    }
}

fn parse_opencode_stats_snapshot(
    raw: &str,
    requested_model: Option<&str>,
) -> Option<AgentQuotaSnapshot> {
    let parsed: Value = serde_json::from_str(raw.trim()).ok()?;
    let target_model = requested_model.map(str::trim).filter(|s| !s.is_empty());

    let matched_model = target_model.and_then(|wanted| {
        parsed.get("models")?.as_array()?.iter().find(|entry| {
            let Some(m) = entry.get("model") else {
                return false;
            };
            let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let provider = m.get("providerID").and_then(|v| v.as_str()).unwrap_or("");
            let full = if provider.is_empty() {
                id.to_string()
            } else {
                format!("{provider}/{id}")
            };
            wanted == id || wanted == full
        })
    });

    let metrics = matched_model.unwrap_or(&parsed);
    let mut usage = opencode_stats_usage(metrics);
    let used_tokens = match (usage.input_tokens, usage.output_tokens) {
        (Some(_), Some(_)) => usage.used_tokens,
        (input, output) => input.or(output),
    }
    .filter(|count| *count > 0)?;
    usage.used_tokens = Some(used_tokens);

    let mut summary_parts = vec![format!("24h: {used_tokens} tok")];
    if let Some(cost) = usage.total_cost_usd.filter(|c| *c > 0.0) {
        summary_parts.push(format!("${cost:.4}"));
    }
    if let Some(sessions) = parsed.get("sessions").and_then(|v| v.as_u64()).filter(|s| *s > 0) {
        summary_parts.push(format!("{sessions} sessions"));
    }

    Some(AgentQuotaSnapshot::from_usage(
        "opencode",
        target_model.map(ToOwned::to_owned),
        "local_usage",
        usage,
        summary_parts.join(" · "),
    ))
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

    #[test]
    fn parses_opencode_stats_json_snapshot() {
        let stats_raw = r#"{
            "sessions": 2,
            "prompts": 4,
            "tokens": { "input": 397984, "output": 104599 },
            "cost": 0,
            "models": [
                {
                    "model": { "id": "big-pickle", "providerID": "opencode" },
                    "tokens": { "input": 120000, "output": 30000 },
                    "cost": 0.125
                }
            ]
        }"#;

        let by_model = parse_opencode_stats_snapshot(stats_raw, Some("opencode/big-pickle")).unwrap();
        assert!(by_model.available);
        assert_eq!(by_model.source, "local_usage");
        assert_eq!(by_model.status, "unavailable");
        assert_eq!(by_model.usage.as_ref().and_then(|u| u.used_tokens), Some(150000));
        assert_eq!(by_model.usage.as_ref().and_then(|u| u.total_cost_usd), Some(0.125));

        let global_snap = parse_opencode_stats_snapshot(stats_raw, None).unwrap();
        assert_eq!(global_snap.usage.as_ref().and_then(|u| u.used_tokens), Some(502583));
        assert!(global_snap.summary.contains("2 sessions"));
    }

    #[test]
    fn parses_opencode_api_models_and_formats_variant_flag() {
        let raw = r#"{
            "data": [
                {"id": "gpt-5", "providerID": "openai", "type": "chat"},
                {"id": "opencode/conflicting", "providerID": "anthropic", "type": "chat"},
                {"id": "openai/conflicting", "providerID": "opencode", "type": "chat"},
                {"id": "unqualified", "type": "chat"},
                {"id": "opencode/", "type": "chat"},
                {
                    "id": "gemini-4-neon",
                    "providerID": "opencode",
                    "type": "chat",
                    "name": "Gemini 4 Neon",
                    "enabled": true,
                    "variants": [{"id": "low"}, {"id": "medium"}, {"id": "high"}, {"id": "xhigh"}]
                },
                {
                    "id": "bge-m3",
                    "providerID": "opencode",
                    "type": "embedding",
                    "name": "BGE M3",
                    "enabled": true,
                    "variants": []
                },
                {
                    "id": "disabled-model",
                    "providerID": "opencode",
                    "type": "chat",
                    "enabled": false,
                    "variants": [{"id": "high"}]
                },
                {"modelID": "opencode/mimo-v2.6-flash-free"}
            ]
        }"#;
        let models = parse_opencode_api_models(raw).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "opencode/gemini-4-neon");
        assert_eq!(models[1].id, "opencode/mimo-v2.6-flash-free");
        assert!(!models[1].is_default);
        assert_eq!(models[0].label, "Gemini 4 Neon");
        assert!(models[0].is_default);
        assert_eq!(models[0].effort_levels, vec!["low", "medium", "high", "xhigh"]);

        assert_eq!(
            format_opencode_model_arg(Some("opencode/gemini-4-neon"), Some("xhigh")).as_deref(),
            Some("opencode/gemini-4-neon#xhigh")
        );
        assert_eq!(
            format_opencode_model_arg(Some("opencode/gemini-4-neon#low"), Some("high")).as_deref(),
            Some("opencode/gemini-4-neon#high")
        );
        for effort in [None, Some(" ")] {
            assert_eq!(
                format_opencode_model_arg(Some("opencode/gemini-4-neon#low"), effort).as_deref(),
                Some("opencode/gemini-4-neon#low")
            );
        }
        assert_eq!(
            format_opencode_model_arg(Some("opencode/gemini-4-neon#low"), Some("default")).as_deref(),
            Some("opencode/gemini-4-neon")
        );
        assert_eq!(format_opencode_model_arg(None, Some("high")), None);
    }
}
