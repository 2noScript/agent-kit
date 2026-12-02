from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timezone
from enum import StrEnum
from typing import Literal


class ProviderKind(StrEnum):
    BUILTIN_HTTP = "builtin_http"
    EXTERNAL_CLI = "external_cli"


class ProviderAuthState(StrEnum):
    READY = "ready"
    NOT_INSTALLED = "not_installed"
    NOT_AUTHENTICATED = "not_authenticated"
    NEEDS_API_KEY = "needs_api_key"
    UNAVAILABLE = "unavailable"


QuotaStatus = Literal["ok", "warning", "exhausted"]
QuotaSource = Literal["provider_api", "cli_stream", "local_usage", "unsupported"]


@dataclass(frozen=True, slots=True)
class AgentProviderCapabilities:
    supports_resume: bool
    supports_mcp: bool
    supports_model_override: bool
    supports_streaming: bool
    requires_api_key: bool


@dataclass(slots=True)
class AgentQuotaWindow:
    id: str
    label: str
    remaining_percent: float | None = None
    status: QuotaStatus = "ok"
    reset_at: str | None = None
    detail: str | None = None


@dataclass(slots=True)
class AgentQuotaSnapshot:
    provider_id: str
    model_id: str | None
    source: QuotaSource
    status: QuotaStatus
    remaining_percent: float | None
    windows: list[AgentQuotaWindow] = field(default_factory=list)
    tokens_per_sec: float | None = None
    summary: str = ""
    used_tokens: int | None = None
    input_tokens: int | None = None
    output_tokens: int | None = None
    total_cost_usd: float | None = None
    requests_remaining: int | None = None
    requests_limit: int | None = None
    tokens_remaining: int | None = None
    tokens_limit: int | None = None
    reset_at: str | None = None
    updated_at: int = field(default_factory=lambda: int(datetime.now(timezone.utc).timestamp()))


@dataclass(slots=True)
class AgentModelOption:
    id: str
    label: str
    description: str | None = None
    is_default: bool = False
    effort_levels: list[str] = field(default_factory=list)
    quota: AgentQuotaSnapshot | None = None


@dataclass(slots=True)
class AgentProviderDescriptor:
    id: str
    display_name: str
    kind: ProviderKind
    auth_state: ProviderAuthState
    binary_path: str | None
    mcp_attached: bool
    status_detail: str
    default_model: str
    install_command: str | None
    login_command: str | None
    capabilities: AgentProviderCapabilities


@dataclass(slots=True)
class AgentProviderConfig:
    provider: str
    base_url: str = ""
    model: str = ""
    effort: str = ""
    api_key: str = ""
    max_steps: int = 12
    auto_approve_tools: bool = True


@dataclass(slots=True)
class AgentTurnRequest:
    chat_id: str
    turn_id: str
    context_id: str
    context_name: str
    prompt: str
    system_context: str = ""
    model: str | None = None
    effort: str | None = None
    external_session_id: str | None = None
    mcp_url: str = ""
    mcp_server_name: str = ""
    working_dir: str = "."
    auto_approve_tools: bool = False


@dataclass(slots=True)
class McpAgentInfo:
    id: str
    display_name: str
    category: str
    connected: bool
    detected: bool


def quota_status_for_percent(
    remaining_percent: float | None,
    explicit: str | None = None,
) -> QuotaStatus:
    if explicit in ("rejected", "exhausted"):
        return "exhausted"
    if explicit in ("allowed_warning", "warning"):
        return "warning"
    if remaining_percent is not None:
        if remaining_percent <= 0.0:
            return "exhausted"
        if remaining_percent <= 20.0:
            return "warning"
    return "ok"


def detect_quota_exhaustion_snapshot(
    provider_id: str,
    model_id: str | None,
    source: QuotaSource,
    err_text: str,
) -> AgentQuotaSnapshot | None:
    lower = err_text.lower()
    markers = (
        "quota",
        "rate limit",
        "rate_limit",
        "usage_limit",
        "resource_exhausted",
        "429",
        "credit balance",
        "limit reached",
    )
    if not any(m in lower for m in markers):
        return None
    return AgentQuotaSnapshot(
        provider_id=provider_id,
        model_id=model_id,
        source=source,
        status="exhausted",
        remaining_percent=0.0,
        windows=[
            AgentQuotaWindow(
                id="limit",
                label="Limit",
                remaining_percent=0.0,
                status="exhausted",
                reset_at=None,
                detail=err_text[:120],
            )
        ],
        summary=err_text[:160],
    )
