from __future__ import annotations

import json
from dataclasses import dataclass, field
from typing import Any, Protocol

from ....catalog import get_http_provider_spec
from ....errors import AgentError, looks_like_quota_exhaustion
from ...types import (
    AgentLlmRequest,
    AgentModelOption,
    AgentProviderConfig,
    AgentToolCall,
)
from .sse import SseEvent


@dataclass(frozen=True, slots=True)
class PreparedHttpRequest:
    url: str
    method: str
    headers: dict[str, str]
    body: bytes | None = None


@dataclass(slots=True)
class PartialToolCall:
    id: str = ""
    name: str = ""
    args_buf: str = ""


@dataclass(slots=True)
class SseLlmState:
    text_parts: list[str] = field(default_factory=list)
    tool_calls: dict[int, PartialToolCall] = field(default_factory=dict)


def finalize_sse_llm_turn(state: SseLlmState) -> tuple[str, list[AgentToolCall]]:
    text = "".join(state.text_parts)
    calls: list[AgentToolCall] = []
    for idx in sorted(state.tool_calls):
        entry = state.tool_calls[idx]
        if not entry.name:
            continue
        raw_args = entry.args_buf.strip()
        if not raw_args:
            args: dict[str, Any] = {}
        else:
            parsed = json.loads(raw_args)
            if not isinstance(parsed, dict):
                raise AgentError.upstream(
                    "custom",
                    f"Tool '{entry.name}' arguments must decode to a JSON object",
                )
            args = parsed
        calls.append(
            AgentToolCall(
                id=entry.id or f"call_{idx + 1}",
                name=entry.name,
                arguments=args,
            )
        )
    return text, calls


def resolved_model(cfg: AgentProviderConfig) -> str:
    model = cfg.model.strip()
    if model:
        return model
    default_model = get_http_provider_spec("custom").get("defaultModel")
    if isinstance(default_model, str) and default_model.strip():
        return default_model.strip()
    raise RuntimeError(f"Model is required for HTTP provider '{cfg.provider}'")


class HttpProtocol(Protocol):
    def models_request(self, cfg: AgentProviderConfig) -> PreparedHttpRequest: ...
    def parse_models(self, val: dict[str, Any], default_model: str, provider_id: str) -> list[AgentModelOption]: ...
    def completion_request(
        self,
        cfg: AgentProviderConfig,
        system_prompt: str,
        user_prompt: str,
        session_id: str | None = None,
    ) -> PreparedHttpRequest: ...
    def extract_completion_text(self, val: dict[str, Any]) -> str: ...
    def llm_request(self, cfg: AgentProviderConfig, req: AgentLlmRequest) -> PreparedHttpRequest: ...
    def parse_llm_sse(self, ev: SseEvent, state: SseLlmState) -> str | None: ...
    def extract_non_stream_turn(self, val: dict[str, Any]) -> tuple[str, list[AgentToolCall]]: ...


def effort_levels_for_http_model(_provider_id: str, model_id: str) -> list[str]:
    if model_id.startswith(("o1", "o3", "o4", "gpt-5")):
        return ["low", "medium", "high"]
    return []


def _normalized_base_url(raw: str, default_base: str) -> str:
    trimmed = raw.strip().rstrip("/")
    return trimmed or default_base


def _parse_data_array_models(val: dict[str, Any], default_model: str, provider_id: str) -> list[AgentModelOption]:
    arr = val.get("data")
    if not isinstance(arr, list):
        return []
    out: list[AgentModelOption] = []
    for item in arr:
        if not isinstance(item, dict):
            continue
        model_id = str(item.get("id") or "").strip()
        if not model_id:
            continue
        label = str(item.get("display_name") or "").strip() or model_id
        out.append(
            AgentModelOption(
                id=model_id,
                label=label,
                description=None,
                is_default=(model_id == default_model),
                effort_levels=effort_levels_for_http_model(provider_id, model_id),
                quota=None,
            )
        )
    return out


def _catalog_base_url(provider_id: str) -> str:
    base_url = get_http_provider_spec(provider_id).get("defaultBaseUrl")
    if not isinstance(base_url, str) or not base_url:
        raise RuntimeError(f"HTTP provider '{provider_id}' missing defaultBaseUrl in catalog.json")
    return base_url


def _check_openai_error_payload(val: dict[str, Any], raw: str) -> None:
    err = val.get("error")
    if isinstance(err, dict) and err.get("message"):
        msg = str(err["message"])
        raise AgentError.from_http_response(
            "custom",
            "custom",
            429 if looks_like_quota_exhaustion(msg) else 502,
            raw,
        )


class OpenAiCompatProtocol:
    def __init__(self, default_base_url: str) -> None:
        self.default_base_url = default_base_url

    def models_request(self, cfg: AgentProviderConfig) -> PreparedHttpRequest:
        base = _normalized_base_url(cfg.base_url, self.default_base_url)
        headers: dict[str, str] = {}
        if cfg.api_key.strip():
            headers["Authorization"] = f"Bearer {cfg.api_key}"
        return PreparedHttpRequest(url=f"{base}/models", method="GET", headers=headers)

    def parse_models(self, val: dict[str, Any], default_model: str, provider_id: str) -> list[AgentModelOption]:
        return _parse_data_array_models(val, default_model, provider_id)

    def completion_request(
        self,
        cfg: AgentProviderConfig,
        system_prompt: str,
        user_prompt: str,
        session_id: str | None = None,
    ) -> PreparedHttpRequest:
        base = _normalized_base_url(cfg.base_url, self.default_base_url)
        payload: dict[str, Any] = {
            "model": resolved_model(cfg),
            "response_format": {"type": "json_object"},
            "messages": [
                {"role": "system", "content": system_prompt},
                {"role": "user", "content": user_prompt},
            ],
        }
        effort = cfg.effort.strip()
        if effort and effort != "default":
            payload["reasoning_effort"] = effort
        headers = {"Content-Type": "application/json"}
        if cfg.api_key.strip():
            headers["Authorization"] = f"Bearer {cfg.api_key}"
        sid = session_id.strip() if session_id else ""
        if sid:
            headers["X-Session-Id"] = sid
        return PreparedHttpRequest(
            url=f"{base}/chat/completions",
            method="POST",
            headers=headers,
            body=json.dumps(payload).encode("utf-8"),
        )

    def extract_completion_text(self, val: dict[str, Any]) -> str:
        choices = val.get("choices")
        if not isinstance(choices, list) or not choices:
            return ""
        msg = choices[0].get("message") if isinstance(choices[0], dict) else None
        return str(msg.get("content") or "") if isinstance(msg, dict) else ""

    def llm_request(self, cfg: AgentProviderConfig, req: AgentLlmRequest) -> PreparedHttpRequest:
        base = _normalized_base_url(cfg.base_url, self.default_base_url)
        messages: list[dict[str, Any]] = []
        if req.system_context.strip():
            messages.append({"role": "system", "content": req.system_context.strip()})
        for m in req.messages:
            if m.role in ("system", "user"):
                messages.append({"role": m.role, "content": m.content})
            elif m.role == "assistant":
                if m.tool_calls:
                    messages.append(
                        {
                            "role": "assistant",
                            "content": m.content or None,
                            "tool_calls": [
                                {
                                    "id": tc.id,
                                    "type": "function",
                                    "function": {
                                        "name": tc.name,
                                        "arguments": json.dumps(tc.arguments),
                                    },
                                }
                                for tc in m.tool_calls
                            ],
                        }
                    )
                else:
                    messages.append({"role": "assistant", "content": m.content})
            elif m.role == "tool":
                messages.append(
                    {
                        "role": "tool",
                        "tool_call_id": m.tool_call_id or "",
                        "content": m.content,
                    }
                )

        payload: dict[str, Any] = {
            "model": resolved_model(cfg),
            "stream": True,
            "messages": messages,
        }
        if req.tools:
            payload["tools"] = [
                {
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    },
                }
                for t in req.tools
            ]
        effort = cfg.effort.strip()
        if effort and effort != "default":
            payload["reasoning_effort"] = effort
        headers = {"Content-Type": "application/json"}
        if cfg.api_key.strip():
            headers["Authorization"] = f"Bearer {cfg.api_key}"
        sid = req.session_id.strip() if req.session_id else ""
        if sid:
            headers["X-Session-Id"] = sid
        return PreparedHttpRequest(
            url=f"{base}/chat/completions",
            method="POST",
            headers=headers,
            body=json.dumps(payload).encode("utf-8"),
        )

    def parse_llm_sse(self, ev: SseEvent, state: SseLlmState) -> str | None:
        raw = ev.data.strip()
        if not raw or raw == "[DONE]":
            return None
        val = json.loads(raw)
        if not isinstance(val, dict):
            return None
        _check_openai_error_payload(val, raw)
        choices = val.get("choices")
        if not isinstance(choices, list) or not choices or not isinstance(choices[0], dict):
            return None
        delta = choices[0].get("delta")
        if not isinstance(delta, dict):
            return None

        tc_deltas = delta.get("tool_calls")
        if isinstance(tc_deltas, list):
            for tc_delta in tc_deltas:
                if not isinstance(tc_delta, dict):
                    continue
                idx = int(tc_delta.get("index") or 0)
                entry = state.tool_calls.setdefault(idx, PartialToolCall())
                if isinstance(tc_delta.get("id"), str) and tc_delta["id"]:
                    entry.id = tc_delta["id"]
                fn = tc_delta.get("function")
                if isinstance(fn, dict):
                    if isinstance(fn.get("name"), str) and fn["name"]:
                        entry.name += fn["name"]
                    if isinstance(fn.get("arguments"), str) and fn["arguments"]:
                        entry.args_buf += fn["arguments"]

        content = delta.get("content")
        if isinstance(content, str) and content:
            state.text_parts.append(content)
            return content
        return None

    def extract_non_stream_turn(self, val: dict[str, Any]) -> tuple[str, list[AgentToolCall]]:
        _check_openai_error_payload(val, json.dumps(val))
        state = SseLlmState()
        choices = val.get("choices")
        if isinstance(choices, list) and choices and isinstance(choices[0], dict):
            msg = choices[0].get("message")
            if isinstance(msg, dict):
                content = msg.get("content")
                if isinstance(content, str) and content:
                    state.text_parts.append(content)
                tool_arr = msg.get("tool_calls")
                if isinstance(tool_arr, list):
                    for idx, item in enumerate(tool_arr):
                        if not isinstance(item, dict):
                            continue
                        entry = state.tool_calls.setdefault(idx, PartialToolCall())
                        if isinstance(item.get("id"), str):
                            entry.id = item["id"]
                        fn = item.get("function")
                        if isinstance(fn, dict):
                            if isinstance(fn.get("name"), str):
                                entry.name = fn["name"]
                            args = fn.get("arguments")
                            if isinstance(args, str):
                                entry.args_buf = args
                            elif isinstance(args, dict):
                                entry.args_buf = json.dumps(args)
        return finalize_sse_llm_turn(state)


_OPENAI_COMPAT_PROTOCOL = OpenAiCompatProtocol(_catalog_base_url("custom"))


def resolve_protocol(provider_id: str) -> HttpProtocol:
    if provider_id.strip() == "custom":
        return _OPENAI_COMPAT_PROTOCOL
    raise ValueError(f"Unsupported HTTP LLM provider: {provider_id}")
