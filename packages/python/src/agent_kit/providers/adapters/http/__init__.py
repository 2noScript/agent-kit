from __future__ import annotations

import json
import time
import urllib.error
import urllib.request
from collections.abc import Callable, Iterable
from dataclasses import replace
from typing import Any

AgentSteerDrain = Callable[[], Iterable[str] | str | None]

from ....catalog import get_http_provider_spec
from ....errors import AgentError
from ...types import (
    AgentLlmMessage,
    AgentLlmRequest,
    AgentModelOption,
    AgentProviderCapabilities,
    AgentProviderConfig,
    AgentProviderDescriptor,
    AgentQuotaSnapshot,
    AgentStreamEvent,
    AgentToolExecutor,
    AgentTurnRequest,
    AgentTurnResult,
    AnswerDeltaEvent,
    CompletedEvent,
    ProviderKind,
    QuotaUpdatedEvent,
    SessionStartedEvent,
    StepEvent,
    detect_quota_exhaustion_snapshot,
    failed_stream_event,
    next_generated_session_id,
)
from .protocols import (
    PreparedHttpRequest,
    SseLlmState,
    effort_levels_for_http_model,
    finalize_sse_llm_turn,
    resolve_protocol,
    resolved_model,
)
from .quota import build_http_quota_snapshot
from .sse import SseDecoder


def _send_json_request(
    prepared: PreparedHttpRequest,
    provider: str,
    label: str,
) -> tuple[dict[str, Any], dict[str, str]]:
    req = urllib.request.Request(
        prepared.url,
        data=prepared.body,
        headers=prepared.headers,
        method=prepared.method,
    )
    try:
        with urllib.request.urlopen(req, timeout=120) as resp:
            status = getattr(resp, "status", 200)
            raw_text = resp.read().decode("utf-8", errors="replace")
            if status < 200 or status >= 300:
                raise AgentError.from_http_response(provider, label, status, raw_text)
            headers = {str(k).lower(): str(v) for k, v in resp.headers.items()} if resp.headers else {}
            body = json.loads(raw_text)
            if not isinstance(body, dict):
                raise AgentError.upstream(provider, f"{label} returned unexpected JSON shape")
            return body, headers
    except urllib.error.HTTPError as err:
        raw_body = err.read().decode("utf-8", errors="replace")
        raise AgentError.from_http_response(provider, label, err.code, raw_body) from err
    except TimeoutError as err:
        raise AgentError.timeout(provider, f"{label} timed out: {err}") from err
    except urllib.error.URLError as err:
        raise AgentError.network(provider, f"{label} connection failed: {err.reason}") from err
    except json.JSONDecodeError as err:
        raise AgentError.upstream(provider, f"{label} returned invalid JSON: {err}") from err


def _resolve_llm_session_id(explicit: str | None) -> str:
    trimmed = explicit.strip() if explicit else ""
    return trimmed or next_generated_session_id("llm")


class HttpProvider:
    def __init__(
        self,
        provider_id: str,
        display_name: str,
        default_model: str,
        requires_api_key: bool,
    ) -> None:
        self._id = provider_id
        self._display_name = display_name
        self._default_model = default_model
        self._requires_api_key = requires_api_key

    def id(self) -> str:
        return self._id

    def display_name(self) -> str:
        return self._display_name

    def kind(self) -> ProviderKind:
        return ProviderKind.BUILTIN_HTTP

    def capabilities(self) -> AgentProviderCapabilities:
        return AgentProviderCapabilities(
            supports_resume=False,
            supports_mcp=False,
            supports_model_override=True,
            supports_streaming=True,
            requires_api_key=self._requires_api_key,
        )

    def inspect_status(self, cfg: AgentProviderConfig, _mcp_server_name: str = "") -> AgentProviderDescriptor:
        configured = cfg.provider == self._id
        has_base = configured and bool(cfg.base_url.strip())
        status_detail = (
            f"Endpoint: {cfg.base_url}"
            if has_base
            else "OpenAI-compatible endpoint (default https://api.openai.com/v1)"
        )
        return AgentProviderDescriptor(
            id=self._id,
            display_name=self._display_name,
            kind=ProviderKind.BUILTIN_HTTP,
            auth_state="ready",
            binary_path=None,
            mcp_attached=False,
            status_detail=status_detail,
            default_model=self._default_model,
            install_command=None,
            login_command=None,
            capabilities=self.capabilities(),
        )

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        protocol = resolve_protocol(self._id)
        body, _headers = _send_json_request(
            protocol.models_request(cfg),
            self._id,
            f"{self._display_name} /models",
        )
        models = protocol.parse_models(body, self._default_model, self._id)
        if not models:
            models.append(
                AgentModelOption(
                    id=self._default_model,
                    label=self._default_model,
                    description="Default",
                    is_default=True,
                    effort_levels=effort_levels_for_http_model(self._id, self._default_model),
                    quota=None,
                )
            )
        return models

    def inspect_quota(
        self,
        cfg: AgentProviderConfig,
        cached: AgentQuotaSnapshot | None,
    ) -> AgentQuotaSnapshot:
        if cached is not None and cached.has_telemetry():
            return cached
        return AgentQuotaSnapshot.unavailable(
            self._id,
            cfg.model,
            "unsupported",
            "HTTP provider does not expose standalone quota; rate-limit headers and token usage are captured on responses.",
        )

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        cfg = AgentProviderConfig(
            provider=self._id,
            model=req.model or self._default_model,
            effort=req.effort or "",
            api_key="",
            auto_approve_tools=req.auto_approve_tools,
        )
        sid = (
            (req.session_id.strip() if req.session_id else "")
            or req.chat_id.strip()
            or next_generated_session_id("llm")
        )
        llm_req = AgentLlmRequest(
            session_id=sid,
            messages=[AgentLlmMessage.user(req.prompt)],
            system_context=req.system_context,
        )
        stream_llm_with_tools(cfg, llm_req, on_event, None, cancelled)


def _fail_stream_turn(
    exc: BaseException,
    provider_id: str,
    on_event: Callable[[AgentStreamEvent], None],
) -> AgentError:
    err = (
        AgentError.invalid_request(str(exc), provider=provider_id)
        if isinstance(exc, ValueError) and not isinstance(exc, AgentError)
        else AgentError.from_exception(exc, provider=provider_id)
    )
    on_event(failed_stream_event(err))
    return err


def _resolve_http_config(cfg: AgentProviderConfig) -> AgentProviderConfig:
    spec = get_http_provider_spec(cfg.provider)
    requires_key = bool(spec.get("requiresApiKey", False))
    api_key = cfg.api_key.strip()
    if requires_key and not api_key:
        raise AgentError.authentication(
            cfg.provider,
            f"API key is required for HTTP provider '{cfg.provider}'",
        )
    model = resolved_model(cfg)
    return replace(cfg, api_key=api_key, model=model)


def _stream_llm_once(
    cfg: AgentProviderConfig,
    req: AgentLlmRequest,
    on_event: Callable[[AgentStreamEvent], None],
    cancelled: Callable[[], bool] | None = None,
) -> tuple[str, list[Any], AgentQuotaSnapshot | None]:
    started = time.monotonic()
    protocol = resolve_protocol(cfg.provider)
    prepared = protocol.llm_request(cfg, req)
    http_req = urllib.request.Request(
        prepared.url,
        data=prepared.body,
        headers=prepared.headers,
        method=prepared.method,
    )

    state = SseLlmState()
    decoder = SseDecoder()
    quota: AgentQuotaSnapshot | None = None

    def _emit_events(events: list[Any]) -> None:
        for ev in events:
            delta = protocol.parse_llm_sse(ev, state)
            if delta:
                on_event(AnswerDeltaEvent(text=delta))

    try:
        with urllib.request.urlopen(http_req, timeout=120) as resp:
            raw_headers = {str(k).lower(): str(v) for k, v in resp.headers.items()} if resp.headers else {}
            content_type = raw_headers.get("content-type", "").lower()
            if "application/json" in content_type and "text/event-stream" not in content_type:
                raw_body = resp.read().decode("utf-8", errors="replace")
                val = json.loads(raw_body)
                if not isinstance(val, dict):
                    raise AgentError.upstream(cfg.provider, "Expected JSON object response from LLM")
                text, tool_calls = protocol.extract_non_stream_turn(val)
                if text:
                    on_event(AnswerDeltaEvent(text=text))
                quota = build_http_quota_snapshot(cfg.provider, cfg.model, raw_headers, val, started)
                if quota is not None:
                    on_event(QuotaUpdatedEvent(quota=quota))
                return text, tool_calls, quota
            quota = build_http_quota_snapshot(cfg.provider, cfg.model, raw_headers, {}, started)
            while True:
                if cancelled is not None and cancelled():
                    raise AgentError.cancelled("Cancelled", provider=cfg.provider)
                chunk = resp.readline()
                if not chunk:
                    break
                _emit_events(decoder.push(chunk))
            _emit_events(decoder.finish())
    except urllib.error.HTTPError as err:
        body = err.read().decode("utf-8", errors="replace")
        agent_err = AgentError.from_http_response(cfg.provider, cfg.provider, err.code, body)
        exhausted = detect_quota_exhaustion_snapshot(
            cfg.provider,
            cfg.model or None,
            "provider_api",
            agent_err.message,
        )
        if exhausted is not None:
            on_event(QuotaUpdatedEvent(quota=exhausted))
        raise agent_err from err
    except TimeoutError as err:
        raise AgentError.timeout(cfg.provider, f"{cfg.provider} timed out: {err}") from err
    except urllib.error.URLError as err:
        raise AgentError.network(cfg.provider, f"{cfg.provider} connection failed: {err.reason}") from err

    if quota is not None:
        on_event(QuotaUpdatedEvent(quota=quota))
    text, tool_calls = finalize_sse_llm_turn(state)
    return text, tool_calls, quota


def _collect_steers(drain_steers: AgentSteerDrain | None) -> list[str]:
    if drain_steers is None:
        return []
    raw = drain_steers()
    if raw is None:
        return []
    items = [raw] if isinstance(raw, str) else list(raw)
    return [s.strip() for s in items if isinstance(s, str) and s.strip()]


def stream_llm_with_tools(
    cfg: AgentProviderConfig,
    req: AgentLlmRequest,
    on_event: Callable[[AgentStreamEvent], None],
    tool_executor: AgentToolExecutor | None = None,
    cancelled: Callable[[], bool] | None = None,
) -> AgentTurnResult:
    return stream_llm_with_tools_steerable(
        cfg, req, on_event, tool_executor, None, cancelled
    )


def stream_llm_with_tools_steerable(
    cfg: AgentProviderConfig,
    req: AgentLlmRequest,
    on_event: Callable[[AgentStreamEvent], None],
    tool_executor: AgentToolExecutor | None = None,
    drain_steers: AgentSteerDrain | None = None,
    cancelled: Callable[[], bool] | None = None,
) -> AgentTurnResult:
    try:
        resolved_cfg = _resolve_http_config(cfg)
        resolve_protocol(resolved_cfg.provider)
    except Exception as exc:
        raise _fail_stream_turn(exc, cfg.provider, on_event) from exc

    session_id = _resolve_llm_session_id(req.session_id)
    on_event(SessionStartedEvent(session_id=session_id))

    history: list[AgentLlmMessage] = []
    if req.system_context.strip():
        history.append(AgentLlmMessage.system(req.system_context))
    history.extend(req.messages)
    max_rounds = max(1, min(32, req.max_tool_rounds))
    last_quota: AgentQuotaSnapshot | None = None

    try:
        for round_idx in range(max_rounds):
            if cancelled is not None and cancelled():
                raise AgentError.cancelled("Cancelled", provider=resolved_cfg.provider)
            for steer in _collect_steers(drain_steers):
                history.append(AgentLlmMessage.user(steer))
            turn_req = replace(req, session_id=session_id, messages=history, system_context="")
            text, tool_calls, quota = _stream_llm_once(resolved_cfg, turn_req, on_event, cancelled)
            if quota is not None:
                last_quota = quota
            if not tool_calls:
                pending_after_text = (
                    _collect_steers(drain_steers) if round_idx + 1 < max_rounds else []
                )
                if pending_after_text:
                    history.append(AgentLlmMessage.assistant(text))
                    for steer in pending_after_text:
                        history.append(AgentLlmMessage.user(steer))
                    continue
                history.append(AgentLlmMessage.assistant(text))
                on_event(CompletedEvent(answer=text, session_id=session_id))
                return AgentTurnResult(
                    session_id=session_id,
                    answer=text,
                    messages=history,
                    quota=last_quota,
                )

            if tool_executor is None:
                raise AgentError.tool_execution(
                    resolved_cfg.provider,
                    f"Model requested tool call '{tool_calls[0].name}' but no AgentToolExecutor was provided",
                )

            history.append(AgentLlmMessage(role="assistant", content=text, tool_calls=tool_calls))
            interrupted_steers: list[str] = []
            for tc in tool_calls:
                if cancelled is not None and cancelled():
                    raise AgentError.cancelled("Cancelled", provider=resolved_cfg.provider)
                if interrupted_steers:
                    history.append(
                        AgentLlmMessage.tool_result(
                            tc.id, "Skipped: interrupted by new user instruction."
                        )
                    )
                    continue
                on_event(StepEvent(action="tool_call", text=f"{tc.name}({json.dumps(tc.arguments)})"))
                try:
                    output = tool_executor.execute_tool(tc)
                except Exception as exc:
                    raise AgentError.tool_execution(resolved_cfg.provider, str(exc)) from exc
                history.append(AgentLlmMessage.tool_result(tc.id, output))
                newly_steered = _collect_steers(drain_steers)
                if newly_steered:
                    interrupted_steers.extend(newly_steered)
            for steer in interrupted_steers:
                history.append(AgentLlmMessage.user(steer))

        raise AgentError.tool_execution(
            resolved_cfg.provider,
            f"Exceeded max_tool_rounds ({max_rounds}) for provider '{resolved_cfg.provider}'",
        )
    except Exception as exc:
        raise _fail_stream_turn(exc, resolved_cfg.provider, on_event) from exc


def complete_json(
    cfg: AgentProviderConfig,
    system_prompt: str,
    user_prompt: str,
    session_id: str | None = None,
) -> tuple[dict[str, Any], AgentQuotaSnapshot]:
    try:
        protocol = resolve_protocol(cfg.provider)
    except ValueError as err:
        raise AgentError.invalid_request(str(err), provider=cfg.provider) from err
    started = time.monotonic()
    val, headers = _send_json_request(
        protocol.completion_request(cfg, system_prompt, user_prompt, session_id),
        cfg.provider,
        cfg.provider,
    )
    quota = build_http_quota_snapshot(cfg.provider, cfg.model, headers, val, started)
    raw = protocol.extract_completion_text(val).strip()
    if raw.startswith("```json"):
        raw = raw[len("```json") :]
    elif raw.startswith("```"):
        raw = raw[len("```") :]
    if raw.endswith("```"):
        raw = raw[: -len("```")]
    try:
        parsed = json.loads(raw.strip())
    except json.JSONDecodeError as err:
        raise AgentError.upstream(
            cfg.provider,
            f"Invalid JSON response from model: {err}",
            detail=raw,
        ) from err
    if not isinstance(parsed, dict):
        raise AgentError.upstream(cfg.provider, "Model JSON response must be a JSON object")
    return parsed, quota
