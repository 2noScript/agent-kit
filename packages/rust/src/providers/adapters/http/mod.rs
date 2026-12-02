mod protocols;
mod quota;
mod sse;

use futures_util::future::BoxFuture;
use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

use crate::client::AgentToolExecutor;
use crate::providers::provider::AgentProvider;
use crate::providers::types::{
    detect_quota_exhaustion_snapshot, next_generated_session_id, AgentError, AgentErrorCode,
    AgentLlmMessage, AgentLlmRequest, AgentLlmRole, AgentModelOption, AgentProviderCapabilities,
    AgentProviderConfig, AgentProviderDescriptor, AgentQuotaSnapshot, AgentStreamEvent,
    AgentTurnRequest, AgentTurnResult, ProviderAuthState, ProviderKind,
};

use protocols::{
    effort_levels_for_http_model, resolve_protocol, resolved_model, HttpProtocol, SseLlmState,
};
use quota::build_http_quota_snapshot;
use sse::SseDecoder;

/// Adapter for direct OpenAI-compatible HTTP LLM endpoints (`custom`).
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
    provider: &str,
    label: &str,
) -> Result<(Value, reqwest::header::HeaderMap), AgentError> {
    let resp = req
        .send()
        .await
        .map_err(|e| AgentError::from_reqwest(provider, label, &e))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body_text = resp.text().await.unwrap_or_default();
        return Err(AgentError::from_http_response(
            provider, label, status, &body_text,
        ));
    }
    let headers = resp.headers().clone();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| AgentError::from_reqwest(provider, label, &e))?;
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
            supports_streaming: true,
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
        let has_base = configured_for_self && !cfg.base_url.trim().is_empty();

        let (auth_state, status_detail) = if configured_for_self && has_base {
            (ProviderAuthState::Ready, format!("Endpoint: {}", cfg.base_url))
        } else {
            (
                ProviderAuthState::Ready,
                "OpenAI-compatible endpoint (default https://api.openai.com/v1)".to_string(),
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
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, AgentError>> {
        let id = self.id;
        let display_name = self.display_name;
        let default_model = self.default_model;
        let protocol = match resolve_protocol(id) {
            Ok(p) => p,
            Err(e) => return Box::pin(async move { Err(e) }),
        };

        let client = reqwest::Client::new();
        let req = protocol.models_request(&client, cfg);

        Box::pin(async move {
            let label = format!("{display_name} /models");
            let (val, _headers) = send_json_request(req, id, &label).await?;
            let mut models = protocol.parse_models(&val, default_model, id);
            if !models.iter().any(|m| m.id == default_model) {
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
        cfg: &'a AgentProviderConfig,
        cached: Option<&'a AgentQuotaSnapshot>,
    ) -> BoxFuture<'a, AgentQuotaSnapshot> {
        let cached_owned = cached.filter(|s| s.has_telemetry()).cloned();
        let model = (!cfg.model.trim().is_empty()).then(|| cfg.model.trim().to_string());
        let id = self.id;

        Box::pin(async move {
            cached_owned.unwrap_or_else(|| {
                AgentQuotaSnapshot::unavailable(
                    id,
                    model.as_deref(),
                    "unsupported",
                    "HTTP provider does not expose standalone quota; rate-limit headers and token usage are captured on responses.",
                )
            })
        })
    }

    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let id = self.id;
        let requires_key = self.requires_api_key;
        Box::pin(async move {
            let cfg = AgentProviderConfig {
                provider: id.to_string(),
                model: req.model.unwrap_or_default(),
                effort: req.effort.unwrap_or_default(),
                api_key: String::new(),
                auto_approve_tools: req.auto_approve_tools,
                ..Default::default()
            };
            if let Err(err) = validate_http_api_key(&cfg, requires_key) {
                return fail_stream_turn(&events, err);
            }
            let session_id = req
                .session_id
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    let c = req.chat_id.trim();
                    if c.is_empty() {
                        None
                    } else {
                        Some(c.to_string())
                    }
                });
            let llm_req = AgentLlmRequest {
                session_id,
                messages: vec![AgentLlmMessage::user(req.prompt)],
                tools: Vec::new(),
                system_context: req.system_context,
                max_tool_rounds: None,
            };
            let client = reqwest::Client::new();
            stream_llm_with_tools(&client, &cfg, llm_req, None, events, cancel).await?;
            Ok(())
        })
    }
}

fn fail_stream_turn<T>(
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
    err: AgentError,
) -> Result<T, AgentError> {
    let _ = events.send(AgentStreamEvent::failed(&err));
    Err(err)
}

fn validate_http_api_key(cfg: &AgentProviderConfig, requires_key: bool) -> Result<(), AgentError> {
    if requires_key && cfg.api_key.trim().is_empty() {
        return Err(AgentError::authentication(
            &cfg.provider,
            format!("API key is required for HTTP provider '{}'", cfg.provider),
        ));
    }
    Ok(())
}

fn resolve_llm_session_id(explicit: Option<&str>) -> String {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        raw.to_string()
    } else {
        next_generated_session_id("llm")
    }
}

struct StreamLlmCtx<'a> {
    client: &'a reqwest::Client,
    protocol: &'a dyn HttpProtocol,
    cfg: &'a AgentProviderConfig,
    session_id: &'a str,
    events: &'a mpsc::UnboundedSender<AgentStreamEvent>,
}

async fn stream_llm_once(
    ctx: &StreamLlmCtx<'_>,
    messages: &[AgentLlmMessage],
    tools: &[crate::providers::types::AgentToolDefinition],
    mut cancel: watch::Receiver<bool>,
) -> Result<(String, Vec<crate::providers::types::AgentToolCall>, AgentQuotaSnapshot), AgentError>
{
    let started = std::time::Instant::now();
    let resp = ctx
        .protocol
        .llm_request(ctx.client, ctx.cfg, messages, tools, true, Some(ctx.session_id))
        .send()
        .await
        .map_err(|e| AgentError::from_reqwest(&ctx.cfg.provider, &ctx.cfg.provider, &e))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body_text = resp.text().await.unwrap_or_default();
        let err = AgentError::from_http_response(
            &ctx.cfg.provider,
            &ctx.cfg.provider,
            status,
            &body_text,
        );
        if let Some(snap) = detect_quota_exhaustion_snapshot(
            &ctx.cfg.provider,
            Some(&resolved_model(ctx.cfg)),
            "provider_api",
            &err.message,
        ) {
            let _ = ctx.events.send(AgentStreamEvent::QuotaUpdated { quota: snap });
        }
        return Err(err);
    }

    let headers = resp.headers().clone();
    let content_type = headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.contains("application/json") && !content_type.contains("text/event-stream") {
        let val: Value = resp
            .json()
            .await
            .map_err(|e| AgentError::from_reqwest(&ctx.cfg.provider, &ctx.cfg.provider, &e))?;
        let (text, tool_calls, usage_payload) = ctx.protocol.extract_non_stream_turn(&val)?;
        if !text.is_empty() {
            let _ = ctx.events.send(AgentStreamEvent::AnswerDelta { text: text.clone() });
        }
        let quota = build_http_quota_snapshot(
            &ctx.cfg.provider,
            &resolved_model(ctx.cfg),
            &headers,
            &usage_payload,
            started,
        );
        return Ok((text, tool_calls, quota));
    }

    let mut byte_stream = resp.bytes_stream();
    let mut decoder = SseDecoder::default();
    let mut state = SseLlmState::default();

    loop {
        if *cancel.borrow() {
            return Err(AgentError::cancelled("Cancelled").with_provider(&ctx.cfg.provider));
        }
        let next_chunk = tokio::select! {
            _ = cancel.changed() => {
                return Err(AgentError::cancelled("Cancelled").with_provider(&ctx.cfg.provider))
            }
            item = byte_stream.next() => item,
        };
        let Some(chunk_res) = next_chunk else {
            break;
        };
        let bytes = chunk_res
            .map_err(|e| AgentError::from_reqwest(&ctx.cfg.provider, &ctx.cfg.provider, &e))?;
        for ev in decoder.push(&bytes) {
            if let Some(delta) =
                ctx.protocol
                    .parse_llm_sse(ev.event.as_deref(), &ev.data, &mut state)?
            {
                let _ = ctx.events.send(AgentStreamEvent::AnswerDelta { text: delta });
            }
        }
    }

    for ev in decoder.finish() {
        if let Some(delta) =
            ctx.protocol
                .parse_llm_sse(ev.event.as_deref(), &ev.data, &mut state)?
        {
            let _ = ctx.events.send(AgentStreamEvent::AnswerDelta { text: delta });
        }
    }

    let (text, tool_calls, usage_payload) = state.into_turn()?;
    let quota = build_http_quota_snapshot(
        &ctx.cfg.provider,
        &resolved_model(ctx.cfg),
        &headers,
        &usage_payload,
        started,
    );
    Ok((text, tool_calls, quota))
}

fn drain_pending_steers(steer_rx: &mut Option<mpsc::UnboundedReceiver<String>>) -> Vec<String> {
    let Some(rx) = steer_rx.as_mut() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    while let Ok(raw) = rx.try_recv() {
        let clean = raw.trim();
        if !clean.is_empty() {
            out.push(clean.to_string());
        }
    }
    out
}

/// Streams a multi-turn OpenAI-compatible HTTP LLM conversation, executing native tool calls when supplied.
pub async fn stream_llm_with_tools(
    client: &reqwest::Client,
    cfg: &AgentProviderConfig,
    req: AgentLlmRequest,
    executor: Option<&dyn AgentToolExecutor>,
    events: mpsc::UnboundedSender<AgentStreamEvent>,
    cancel: watch::Receiver<bool>,
) -> Result<AgentTurnResult, AgentError> {
    stream_llm_with_tools_steerable(client, cfg, req, executor, None, events, cancel).await
}

/// Streams a multi-turn OpenAI-compatible HTTP LLM conversation with optional mid-run steer injection.
pub async fn stream_llm_with_tools_steerable(
    client: &reqwest::Client,
    cfg: &AgentProviderConfig,
    req: AgentLlmRequest,
    executor: Option<&dyn AgentToolExecutor>,
    mut steer_rx: Option<mpsc::UnboundedReceiver<String>>,
    events: mpsc::UnboundedSender<AgentStreamEvent>,
    cancel: watch::Receiver<bool>,
) -> Result<AgentTurnResult, AgentError> {
    let protocol = match resolve_protocol(&cfg.provider) {
        Ok(p) => p,
        Err(err) => return fail_stream_turn(&events, err),
    };
    let requires_key = crate::catalog::http_provider(&cfg.provider)
        .map(|s| s.requires_api_key)
        .unwrap_or(false);
    if let Err(err) = validate_http_api_key(cfg, requires_key) {
        return fail_stream_turn(&events, err);
    }

    let session_id = resolve_llm_session_id(req.session_id.as_deref());
    let _ = events.send(AgentStreamEvent::SessionStarted {
        session_id: session_id.clone(),
    });

    let mut history = Vec::new();
    if !req.system_context.trim().is_empty() {
        history.push(AgentLlmMessage::system(req.system_context));
    }
    history.extend(req.messages);

    let ctx = StreamLlmCtx {
        client,
        protocol,
        cfg,
        session_id: &session_id,
        events: &events,
    };
    let max_rounds = req.max_tool_rounds.unwrap_or(8).clamp(1, 32);
    for round in 0..max_rounds {
        if *cancel.borrow() {
            return fail_stream_turn(
                &events,
                AgentError::cancelled("Cancelled").with_provider(&cfg.provider),
            );
        }
        for steer in drain_pending_steers(&mut steer_rx) {
            history.push(AgentLlmMessage::user(steer));
        }

        let (text, tool_calls, quota) =
            match stream_llm_once(&ctx, &history, &req.tools, cancel.clone()).await {
                Ok(res) => res,
                Err(err) => return fail_stream_turn(&events, err),
            };
        let _ = events.send(AgentStreamEvent::QuotaUpdated {
            quota: quota.clone(),
        });

        if tool_calls.is_empty() {
            let pending_after_text = if round + 1 < max_rounds {
                drain_pending_steers(&mut steer_rx)
            } else {
                Vec::new()
            };
            if !pending_after_text.is_empty() {
                history.push(AgentLlmMessage::assistant(text));
                for steer in pending_after_text {
                    history.push(AgentLlmMessage::user(steer));
                }
                continue;
            }
            history.push(AgentLlmMessage::assistant(text.clone()));
            let _ = events.send(AgentStreamEvent::Completed {
                answer: text.clone(),
                session_id: Some(session_id.clone()),
            });
            return Ok(AgentTurnResult {
                session_id,
                answer: text,
                messages: history,
                quota: Some(quota),
            });
        }

        let Some(exec) = executor else {
            let err = AgentError::tool_execution(
                &cfg.provider,
                format!(
                    "Model requested tool call '{}' but no AgentToolExecutor was provided",
                    tool_calls[0].name
                ),
            );
            return fail_stream_turn(&events, err);
        };

        history.push(AgentLlmMessage {
            role: AgentLlmRole::Assistant,
            content: text,
            tool_call_id: None,
            tool_calls: tool_calls.clone(),
        });

        let mut interrupted_steers: Vec<String> = Vec::new();
        for call in &tool_calls {
            if *cancel.borrow() {
                return fail_stream_turn(
                    &events,
                    AgentError::cancelled("Cancelled").with_provider(&cfg.provider),
                );
            }
            if !interrupted_steers.is_empty() {
                history.push(AgentLlmMessage::tool_result(
                    &call.id,
                    "Skipped: interrupted by new user instruction.",
                ));
                continue;
            }
            let _ = events.send(AgentStreamEvent::Step {
                action: "tool_call".to_string(),
                text: format!("{}({})", call.name, call.arguments),
                url: None,
            });
            let output = match exec.execute_tool(call).await {
                Ok(out) => out,
                Err(msg) => {
                    return fail_stream_turn(
                        &events,
                        AgentError::tool_execution(&cfg.provider, msg),
                    );
                }
            };
            history.push(AgentLlmMessage::tool_result(&call.id, output));
            let newly_steered = drain_pending_steers(&mut steer_rx);
            if !newly_steered.is_empty() {
                interrupted_steers.extend(newly_steered);
            }
        }
        for steer in interrupted_steers {
            history.push(AgentLlmMessage::user(steer));
        }
    }

    let err = AgentError::new(
        AgentErrorCode::ToolExecution,
        format!("Exceeded max tool rounds ({max_rounds}) without final answer"),
    )
    .with_provider(&cfg.provider);
    fail_stream_turn(&events, err)
}

/// Executes a single JSON-mode OpenAI-compatible HTTP completion and returns `(parsed_json, quota_snapshot)`.
pub async fn complete_json(
    client: &reqwest::Client,
    cfg: &AgentProviderConfig,
    system_prompt: &str,
    user_prompt: &str,
    session_id: Option<&str>,
) -> Result<(Value, AgentQuotaSnapshot), AgentError> {
    let protocol = resolve_protocol(&cfg.provider)?;
    let started = std::time::Instant::now();
    let req = protocol.completion_request(client, cfg, system_prompt, user_prompt, session_id);
    let (val, headers) = send_json_request(req, &cfg.provider, &cfg.provider).await?;
    let quota_snap =
        build_http_quota_snapshot(&cfg.provider, &cfg.model, &headers, &val, started);
    let raw_text = protocol.extract_completion_text(&val);

    let cleaned = raw_text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let parsed = serde_json::from_str::<Value>(cleaned).map_err(|e| {
        AgentError::upstream(&cfg.provider, format!("Invalid JSON response from model: {e}"))
            .with_detail(raw_text.trim())
    })?;
    Ok((parsed, quota_snap))
}
