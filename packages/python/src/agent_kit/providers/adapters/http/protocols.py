from __future__ import annotations

import json
from dataclasses import dataclass
from typing import Any, Protocol

from ....catalog import get_http_provider_spec
from ...types import AgentModelOption, AgentProviderConfig


@dataclass(frozen=True, slots=True)
class PreparedHttpRequest:
    url: str
    method: str
    headers: dict[str, str]
    body: bytes | None = None


class HttpProtocol(Protocol):
    def models_request(self, cfg: AgentProviderConfig) -> PreparedHttpRequest: ...
    def parse_models(self, val: dict[str, Any], default_model: str, provider_id: str) -> list[AgentModelOption]: ...
    def completion_request(self, cfg: AgentProviderConfig, system_prompt: str, user_prompt: str) -> PreparedHttpRequest: ...
    def extract_completion_text(self, val: dict[str, Any]) -> str: ...


def effort_levels_for_http_model(provider_id: str, model_id: str) -> list[str]:
    if provider_id == "openai" and model_id.startswith(("o1", "o3", "o4", "gpt-5")):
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


class OpenAiProtocol:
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

    def completion_request(self, cfg: AgentProviderConfig, system_prompt: str, user_prompt: str) -> PreparedHttpRequest:
        base = _normalized_base_url(cfg.base_url, self.default_base_url)
        payload: dict[str, Any] = {
            "model": cfg.model,
            "response_format": {"type": "json_object"},
            "messages": [
                {"role": "system", "content": system_prompt},
                {"role": "user", "content": user_prompt},
            ],
        }
        effort = cfg.effort.strip()
        if cfg.provider == "openai" and effort and effort != "default":
            payload["reasoning_effort"] = effort
        headers = {"Content-Type": "application/json"}
        if cfg.api_key.strip():
            headers["Authorization"] = f"Bearer {cfg.api_key}"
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


class AnthropicProtocol:
    @staticmethod
    def _base_url(raw: str) -> str:
        stripped = raw.strip().rstrip("/")
        if stripped.endswith("/v1"):
            stripped = stripped[:-3]
        return _normalized_base_url(stripped, _catalog_base_url("anthropic"))

    def models_request(self, cfg: AgentProviderConfig) -> PreparedHttpRequest:
        return PreparedHttpRequest(
            url=f"{self._base_url(cfg.base_url)}/v1/models",
            method="GET",
            headers={"x-api-key": cfg.api_key, "anthropic-version": "2023-06-01"},
        )

    def parse_models(self, val: dict[str, Any], default_model: str, provider_id: str) -> list[AgentModelOption]:
        return _parse_data_array_models(val, default_model, provider_id)

    def completion_request(self, cfg: AgentProviderConfig, system_prompt: str, user_prompt: str) -> PreparedHttpRequest:
        payload = {
            "model": cfg.model,
            "max_tokens": 700,
            "system": system_prompt,
            "messages": [{"role": "user", "content": user_prompt}],
        }
        return PreparedHttpRequest(
            url=f"{self._base_url(cfg.base_url)}/v1/messages",
            method="POST",
            headers={
                "Content-Type": "application/json",
                "x-api-key": cfg.api_key,
                "anthropic-version": "2023-06-01",
            },
            body=json.dumps(payload).encode("utf-8"),
        )

    def extract_completion_text(self, val: dict[str, Any]) -> str:
        content = val.get("content")
        if not isinstance(content, list) or not content:
            return ""
        first = content[0]
        return str(first.get("text") or "") if isinstance(first, dict) else ""


class GeminiProtocol:
    def models_request(self, cfg: AgentProviderConfig) -> PreparedHttpRequest:
        base = _normalized_base_url(cfg.base_url, _catalog_base_url("gemini"))
        return PreparedHttpRequest(url=f"{base}/models?key={cfg.api_key}", method="GET", headers={})

    def parse_models(self, val: dict[str, Any], default_model: str, provider_id: str) -> list[AgentModelOption]:
        arr = val.get("models")
        if not isinstance(arr, list):
            return []
        out: list[AgentModelOption] = []
        for item in arr:
            if not isinstance(item, dict):
                continue
            raw_name = str(item.get("name") or "")
            model_id = raw_name.removeprefix("models/").strip()
            if not model_id:
                continue
            methods = item.get("supportedGenerationMethods")
            if isinstance(methods, list) and "generateContent" not in methods:
                continue
            label = str(item.get("displayName") or "").strip() or model_id
            desc = item.get("description")
            out.append(
                AgentModelOption(
                    id=model_id,
                    label=label,
                    description=str(desc)[:80] if isinstance(desc, str) else None,
                    is_default=(model_id == default_model),
                    effort_levels=[],
                    quota=None,
                )
            )
        return out

    def completion_request(self, cfg: AgentProviderConfig, system_prompt: str, user_prompt: str) -> PreparedHttpRequest:
        base = _normalized_base_url(cfg.base_url, _catalog_base_url("gemini"))
        payload = {
            "contents": [{"parts": [{"text": f"{system_prompt}\n\n{user_prompt}"}]}],
            "generationConfig": {"responseMimeType": "application/json"},
        }
        return PreparedHttpRequest(
            url=f"{base}/models/{cfg.model}:generateContent?key={cfg.api_key}",
            method="POST",
            headers={"Content-Type": "application/json"},
            body=json.dumps(payload).encode("utf-8"),
        )

    def extract_completion_text(self, val: dict[str, Any]) -> str:
        candidates = val.get("candidates")
        if not isinstance(candidates, list) or not candidates:
            return ""
        content = candidates[0].get("content") if isinstance(candidates[0], dict) else None
        parts = content.get("parts") if isinstance(content, dict) else None
        if not isinstance(parts, list) or not parts:
            return ""
        return str(parts[0].get("text") or "") if isinstance(parts[0], dict) else ""


def _catalog_base_url(provider_id: str) -> str:
    base_url = get_http_provider_spec(provider_id).get("defaultBaseUrl")
    if not isinstance(base_url, str) or not base_url:
        raise RuntimeError(f"HTTP provider '{provider_id}' missing defaultBaseUrl in catalog.json")
    return base_url


_OPENAI_PROTOCOL = OpenAiProtocol(_catalog_base_url("openai"))
_GROK_PROTOCOL = OpenAiProtocol(_catalog_base_url("grok"))
_ANTHROPIC_PROTOCOL = AnthropicProtocol()
_GEMINI_PROTOCOL = GeminiProtocol()


def resolve_protocol(provider_id: str) -> HttpProtocol:
    match provider_id:
        case "anthropic":
            return _ANTHROPIC_PROTOCOL
        case "gemini":
            return _GEMINI_PROTOCOL
        case "grok":
            return _GROK_PROTOCOL
        case "openai" | "custom":
            return _OPENAI_PROTOCOL
        case _:
            raise ValueError(f"Unsupported HTTP LLM provider: {provider_id}")
