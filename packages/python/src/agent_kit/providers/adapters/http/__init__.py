from __future__ import annotations

import json
import time
import urllib.error
import urllib.request
from collections.abc import Callable
from typing import Any

from ...types import (
    AgentModelOption,
    AgentProviderCapabilities,
    AgentProviderConfig,
    AgentProviderDescriptor,
    AgentQuotaSnapshot,
    AgentStreamEvent,
    AgentTurnRequest,
    ProviderAuthState,
    ProviderKind,
)
from .protocols import PreparedHttpRequest, effort_levels_for_http_model, resolve_protocol
from .quota import build_http_quota_snapshot


def _send_json_request(prepared: PreparedHttpRequest, label: str, timeout_secs: float = 30.0) -> tuple[dict[str, Any], dict[str, str]]:
    req = urllib.request.Request(
        prepared.url,
        data=prepared.body,
        headers=prepared.headers,
        method=prepared.method,
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout_secs) as resp:
            headers = {k: v for k, v in resp.headers.items()}
            payload = json.loads(resp.read().decode("utf-8"))
            if not isinstance(payload, dict):
                raise RuntimeError(f"{label} returned non-object JSON")
            return payload, headers
    except urllib.error.HTTPError as err:
        raise RuntimeError(f"{label} returned HTTP {err.code}") from err
    except urllib.error.URLError as err:
        raise RuntimeError(str(err.reason)) from err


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
            supports_streaming=False,
            requires_api_key=self._requires_api_key,
        )

    def inspect_status(
        self,
        cfg: AgentProviderConfig,
        mcp_server_name: str,
    ) -> AgentProviderDescriptor:
        configured = cfg.provider == self._id
        has_key = configured and bool(cfg.api_key.strip())
        has_base = configured and bool(cfg.base_url.strip())

        if not self._requires_api_key:
            auth_state = ProviderAuthState.READY
            status_detail = f"Endpoint: {cfg.base_url}" if has_base else "Set Base URL in AI Agent & Provider settings"
        elif has_key:
            active_model = cfg.model.strip() or self._default_model
            auth_state = ProviderAuthState.READY
            status_detail = f"API key configured ({active_model})"
        else:
            auth_state = ProviderAuthState.NEEDS_API_KEY
            status_detail = "Configure API key in AI Agent & Provider settings"

        return AgentProviderDescriptor(
            id=self._id,
            display_name=self._display_name,
            kind=ProviderKind.BUILTIN_HTTP,
            auth_state=auth_state,
            binary_path=None,
            mcp_attached=False,
            status_detail=status_detail,
            default_model=self._default_model,
            install_command=None,
            login_command=None,
            capabilities=self.capabilities(),
        )

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        if self._requires_api_key and (cfg.provider != self._id or not cfg.api_key.strip()):
            raise RuntimeError(f"Configure your {self._display_name} API key to fetch available models")
        protocol = resolve_protocol(self._id)
        val, _ = _send_json_request(protocol.models_request(cfg), f"{self._display_name} /models", timeout_secs=10.0)
        models = protocol.parse_models(val, self._default_model, self._id)
        if not models:
            models.append(
                AgentModelOption(
                    id=self._default_model,
                    label=self._default_model,
                    description="Default",
                    is_default=True,
                    effort_levels=effort_levels_for_http_model(self._id, self._default_model),
                )
            )
        return models

    def inspect_quota(
        self,
        cfg: AgentProviderConfig,
        cached: AgentQuotaSnapshot | None = None,
    ) -> AgentQuotaSnapshot | None:
        if cached is None:
            return None
        if (
            self._id == "custom"
            and cached.remaining_percent is None
            and cached.requests_remaining is None
            and cached.tokens_remaining is None
        ):
            return None
        return cached

    def attach_mcp(self, mcp_server_name: str, mcp_url: str) -> None:
        raise RuntimeError(
            f"Provider '{self._id}' uses direct HTTP completions and does not require external MCP setup"
        )

    def detach_mcp(self, mcp_server_name: str) -> None:
        raise RuntimeError(
            f"Provider '{self._id}' uses direct HTTP completions and does not require external MCP setup"
        )

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        raise RuntimeError(f"Direct HTTP provider '{self._id}' executes via complete_json / run_host_loop")


def complete_json(
    cfg: AgentProviderConfig,
    system_prompt: str,
    user_prompt: str,
) -> tuple[dict[str, Any], AgentQuotaSnapshot]:
    protocol = resolve_protocol(cfg.provider)
    if cfg.provider != "custom" and not cfg.api_key.strip():
        raise RuntimeError(f"API key is required for HTTP provider '{cfg.provider}'")
    started = time.monotonic()
    val, headers = _send_json_request(
        protocol.completion_request(cfg, system_prompt, user_prompt),
        cfg.provider,
    )
    quota = build_http_quota_snapshot(cfg.provider, cfg.model, headers, val, started)
    raw_text = protocol.extract_completion_text(val).strip()
    if raw_text.startswith("```json"):
        raw_text = raw_text[len("```json") :]
    elif raw_text.startswith("```"):
        raw_text = raw_text[3:]
    if raw_text.endswith("```"):
        raw_text = raw_text[:-3]
    parsed = json.loads(raw_text.strip())
    if not isinstance(parsed, dict):
        raise RuntimeError("Invalid JSON response from model: expected object")
    return parsed, quota
