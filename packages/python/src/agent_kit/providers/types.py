from __future__ import annotations

import itertools
import threading
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from enum import StrEnum
from typing import Any, Literal, Protocol, Union

from ..errors import AgentError, AgentErrorCode, looks_like_quota_exhaustion

_SESSION_LOCK = threading.Lock()
_SESSION_SEQ = itertools.count(1)


def next_generated_session_id(prefix: str) -> str:
    with _SESSION_LOCK:
        seq = next(_SESSION_SEQ)
    ts_hex = format(int(time.time() * 1000), "x")
    return f"{prefix}-{ts_hex}-{seq}"


class ProviderKind(StrEnum):
    BUILTIN_HTTP = "builtin_http"
    EXTERNAL_CLI = "external_cli"


class ProviderAuthState(StrEnum):
    READY = "ready"
    NOT_INSTALLED = "not_installed"
    NOT_AUTHENTICATED = "not_authenticated"
    NEEDS_API_KEY = "needs_api_key"
    UNAVAILABLE = "unavailable"


QuotaStatus = Literal["ok", "warning", "exhausted", "unavailable"]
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
    status: QuotaStatus = "unavailable"
    reset_at: str | None = None
    detail: str | None = None


@dataclass(slots=True)
class AgentQuotaUsage:
    used_tokens: int | None = None
    input_tokens: int | None = None
    output_tokens: int | None = None
    tokens_per_sec: float | None = None
    total_cost_usd: float | None = None

    def is_empty(self) -> bool:
        return (
            self.used_tokens is None
            and self.input_tokens is None
            and self.output_tokens is None
            and self.tokens_per_sec is None
            and self.total_cost_usd is None
        )

    def into_non_empty(self) -> AgentQuotaUsage | None:
        return None if self.is_empty() else self


@dataclass(slots=True)
class AgentQuotaSnapshot:
    provider_id: str
    model_id: str | None
    available: bool
    source: QuotaSource
    status: QuotaStatus
    remaining_percent: float | None
    windows: list[AgentQuotaWindow] = field(default_factory=list)
    reset_at: str | None = None
    usage: AgentQuotaUsage | None = None
    summary: str = ""
    updated_at: int = field(default_factory=lambda: int(datetime.now(timezone.utc).timestamp()))

    def has_telemetry(self) -> bool:
        return self.available and (
            self.remaining_percent is not None or len(self.windows) > 0 or self.usage is not None
        )

    @classmethod
    def unavailable(
        cls,
        provider_id: str,
        model_id: str | None,
        source: QuotaSource,
        summary: str,
    ) -> AgentQuotaSnapshot:
        clean_model = model_id.strip() if isinstance(model_id, str) and model_id.strip() else None
        return cls(
            provider_id=provider_id,
            model_id=clean_model,
            available=False,
            source=source,
            status="unavailable",
            remaining_percent=None,
            windows=[],
            reset_at=None,
            usage=None,
            summary=summary,
        )

    @classmethod
    def from_usage(
        cls,
        provider_id: str,
        model_id: str | None,
        source: QuotaSource,
        usage: AgentQuotaUsage,
        summary: str,
    ) -> AgentQuotaSnapshot:
        clean_usage = usage.into_non_empty()
        return cls(
            provider_id=provider_id,
            model_id=model_id,
            available=clean_usage is not None,
            source=source,
            status="unavailable",
            remaining_percent=None,
            windows=[],
            reset_at=None,
            usage=clean_usage,
            summary=summary,
        )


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
    prompt: str
    chat_id: str = ""
    turn_id: str = ""
    context_id: str = ""
    context_name: str = ""
    system_context: str = ""
    model: str | None = None
    effort: str | None = None
    session_id: str | None = None
    working_dir: str = "."
    auto_approve_tools: bool = False


@dataclass(frozen=True, slots=True)
class AgentTurnResult:
    session_id: str
    answer: str
    messages: list[AgentLlmMessage] = field(default_factory=list)
    quota: AgentQuotaSnapshot | None = None


AgentLlmRole = Literal["system", "user", "assistant", "tool"]


@dataclass(frozen=True, slots=True)
class AgentToolDefinition:
    name: str
    description: str
    parameters: dict[str, Any] = field(default_factory=dict)


@dataclass(frozen=True, slots=True)
class AgentToolCall:
    id: str
    name: str
    arguments: dict[str, Any] = field(default_factory=dict)


@dataclass(slots=True)
class AgentLlmMessage:
    role: AgentLlmRole
    content: str = ""
    tool_call_id: str | None = None
    tool_calls: list[AgentToolCall] = field(default_factory=list)

    @classmethod
    def system(cls, content: str) -> AgentLlmMessage:
        return cls(role="system", content=content)

    @classmethod
    def user(cls, content: str) -> AgentLlmMessage:
        return cls(role="user", content=content)

    @classmethod
    def assistant(cls, content: str) -> AgentLlmMessage:
        return cls(role="assistant", content=content)

    @classmethod
    def tool_result(cls, tool_call_id: str, content: str) -> AgentLlmMessage:
        return cls(role="tool", content=content, tool_call_id=tool_call_id)


@dataclass(slots=True)
class AgentLlmRequest:
    messages: list[AgentLlmMessage]
    session_id: str | None = None
    tools: list[AgentToolDefinition] = field(default_factory=list)
    system_context: str = ""
    max_tool_rounds: int = 8

    @classmethod
    def from_prompt(cls, prompt: str, session_id: str | None = None) -> AgentLlmRequest:
        return cls(messages=[AgentLlmMessage.user(prompt)], session_id=session_id)


class AgentToolExecutor(Protocol):
    def execute_tool(self, call: AgentToolCall) -> str: ...


@dataclass(frozen=True, slots=True)
class SessionStartedEvent:
    session_id: str
    type: Literal["session_started"] = "session_started"


@dataclass(frozen=True, slots=True)
class StepEvent:
    action: str
    text: str
    url: str | None = None
    type: Literal["step"] = "step"


@dataclass(frozen=True, slots=True)
class AnswerDeltaEvent:
    text: str
    type: Literal["answer_delta"] = "answer_delta"


@dataclass(frozen=True, slots=True)
class QuotaUpdatedEvent:
    quota: AgentQuotaSnapshot
    type: Literal["quota_updated"] = "quota_updated"


@dataclass(frozen=True, slots=True)
class CompletedEvent:
    answer: str
    session_id: str | None = None
    type: Literal["completed"] = "completed"


@dataclass(frozen=True, slots=True)
class FailedEvent:
    error: str
    code: AgentErrorCode = "upstream"
    message: str = ""
    status_code: int | None = None
    provider: str | None = None
    detail: str | None = None
    retryable: bool = False
    type: Literal["failed"] = "failed"

    def __post_init__(self) -> None:
        if not self.message:
            object.__setattr__(self, "message", self.error)

    def to_agent_error(self) -> AgentError:
        return AgentError(
            self.code,
            self.message or self.error,
            provider=self.provider,
            status_code=self.status_code,
            detail=self.detail,
            retryable=self.retryable,
        )


def failed_stream_event(err: AgentError) -> FailedEvent:
    return FailedEvent(
        error=err.message,
        code=err.code,
        message=err.message,
        status_code=err.status_code,
        provider=err.provider,
        detail=err.detail,
        retryable=err.retryable,
    )


AgentStreamEvent = Union[
    SessionStartedEvent,
    StepEvent,
    AnswerDeltaEvent,
    QuotaUpdatedEvent,
    CompletedEvent,
    FailedEvent,
]


def compute_tokens_per_sec(output_tokens: int | None, started_monotonic: float) -> float | None:
    if not output_tokens or output_tokens <= 0:
        return None
    secs = time.monotonic() - started_monotonic
    if secs < 0.05:
        return None
    return round(output_tokens / secs, 1)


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
    if explicit == "allowed":
        return "ok"
    return "unavailable"


def detect_quota_exhaustion_snapshot(
    provider_id: str,
    model_id: str | None,
    source: QuotaSource,
    err_text: str,
) -> AgentQuotaSnapshot | None:
    if not looks_like_quota_exhaustion(err_text):
        return None
    return AgentQuotaSnapshot(
        provider_id=provider_id,
        model_id=model_id,
        available=True,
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
