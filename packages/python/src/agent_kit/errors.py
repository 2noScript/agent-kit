from __future__ import annotations

import json
from dataclasses import dataclass
from typing import Any, Literal

AgentErrorCode = Literal[
    "invalid_request",
    "authentication",
    "not_installed",
    "quota_exhausted",
    "not_found",
    "timeout",
    "network",
    "tool_execution",
    "cancelled",
    "upstream",
]

_QUOTA_MARKERS = (
    "quota",
    "rate limit",
    "rate_limit",
    "usage_limit",
    "resource_exhausted",
    "429",
    "credit balance",
    "limit reached",
)


def looks_like_quota_exhaustion(text: str) -> bool:
    lower = text.lower()
    return any(marker in lower for marker in _QUOTA_MARKERS)


def _collapse_whitespace(raw: str) -> str:
    return " ".join(raw.split())


def _truncate_chars(raw: str, max_chars: int) -> str:
    if len(raw) <= max_chars:
        return raw
    return f"{raw[: max(0, max_chars - 1)]}…"


def extract_http_error_message(raw_body: str) -> str | None:
    trimmed = raw_body.strip()
    if not trimmed:
        return None
    try:
        parsed = json.loads(trimmed)
        if isinstance(parsed, dict):
            err_obj = parsed.get("error")
            if isinstance(err_obj, dict):
                nested = err_obj.get("message")
                if isinstance(nested, str) and nested.strip():
                    return _truncate_chars(_collapse_whitespace(nested), 280)
            for key in ("message", "detail", "error_description", "error"):
                val = parsed.get(key)
                if isinstance(val, str) and val.strip():
                    return _truncate_chars(_collapse_whitespace(val), 280)
    except (ValueError, TypeError):
        pass

    collapsed = _collapse_whitespace(trimmed)
    return _truncate_chars(collapsed, 280) if collapsed else None


class AgentError(RuntimeError):
    """Structured error raised by `agent-kit` operations so clients always get `code` + `message`."""

    def __init__(
        self,
        code: AgentErrorCode,
        message: str,
        *,
        provider: str | None = None,
        status_code: int | None = None,
        detail: str | None = None,
        retryable: bool | None = None,
    ) -> None:
        trimmed = message.strip()
        clean_message = trimmed or f"Agent request failed ({code})"
        super().__init__(clean_message)
        self.code: AgentErrorCode = code
        self.message: str = clean_message
        self.provider: str | None = provider.strip() if provider and provider.strip() else None
        self.status_code: int | None = status_code
        self.detail: str | None = (
            _truncate_chars(detail.strip(), 1024) if detail and detail.strip() else None
        )
        self.retryable: bool = (
            retryable
            if retryable is not None
            else code in ("quota_exhausted", "timeout", "network")
        )

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
        }
        if self.provider is not None:
            out["provider"] = self.provider
        if self.status_code is not None:
            out["statusCode"] = self.status_code
        if self.detail is not None:
            out["detail"] = self.detail
        return out

    @classmethod
    def invalid_request(cls, message: str, provider: str | None = None) -> AgentError:
        return cls("invalid_request", message, provider=provider)

    @classmethod
    def authentication(cls, provider: str | None, message: str) -> AgentError:
        return cls("authentication", message, provider=provider)

    @classmethod
    def not_installed(cls, provider: str, message: str) -> AgentError:
        return cls("not_installed", message, provider=provider)

    @classmethod
    def quota_exhausted(cls, provider: str, message: str) -> AgentError:
        return cls("quota_exhausted", message, provider=provider, retryable=True)

    @classmethod
    def not_found(cls, provider: str | None, message: str) -> AgentError:
        return cls("not_found", message, provider=provider)

    @classmethod
    def timeout(cls, provider: str | None, message: str) -> AgentError:
        return cls("timeout", message, provider=provider, retryable=True)

    @classmethod
    def network(cls, provider: str | None, message: str) -> AgentError:
        return cls("network", message, provider=provider, retryable=True)

    @classmethod
    def tool_execution(cls, provider: str | None, message: str) -> AgentError:
        return cls("tool_execution", message, provider=provider)

    @classmethod
    def cancelled(cls, message: str = "Cancelled", provider: str | None = None) -> AgentError:
        return cls("cancelled", message, provider=provider, retryable=False)

    @classmethod
    def upstream(cls, provider: str | None, message: str) -> AgentError:
        return cls("upstream", message, provider=provider)

    @classmethod
    def from_http_response(
        cls,
        provider: str,
        label: str,
        status: int,
        body: str,
    ) -> AgentError:
        trimmed = body.strip()
        extracted = extract_http_error_message(trimmed)
        message = (
            f"{label} HTTP {status}: {extracted}"
            if extracted
            else f"{label} returned HTTP {status}"
        )

        code: AgentErrorCode = "upstream"
        retryable = False
        if status == 429 or looks_like_quota_exhaustion(message) or looks_like_quota_exhaustion(trimmed):
            code = "quota_exhausted"
            retryable = True
        elif status in (401, 403):
            code = "authentication"
        elif status == 404:
            code = "not_found"
        elif status in (408, 504):
            code = "timeout"
            retryable = True
        elif status in (400, 422):
            code = "invalid_request"
        elif status in (502, 503):
            code = "upstream"
            retryable = True

        return cls(
            code,
            message,
            provider=provider,
            status_code=status,
            detail=trimmed or None,
            retryable=retryable,
        )

    @classmethod
    def from_cli_message(cls, provider: str, raw_err: str) -> AgentError:
        trimmed = raw_err.strip()
        lower = trimmed.lower()
        code: AgentErrorCode = "upstream"
        if "cancelled" in lower or "stopped by user" in lower:
            code = "cancelled"
        elif looks_like_quota_exhaustion(trimmed):
            code = "quota_exhausted"
        elif "timed out" in lower or "timeout" in lower:
            code = "timeout"
        elif (
            "not logged in" in lower
            or "auth login" in lower
            or "unauthorized" in lower
            or "authentication" in lower
            or "api key" in lower
        ):
            code = "authentication"
        return cls(code, trimmed, provider=provider)

    @classmethod
    def from_exception(cls, exc: BaseException, provider: str | None = None) -> AgentError:
        if isinstance(exc, AgentError):
            return exc
        msg = str(exc) or exc.__class__.__name__
        if isinstance(exc, TimeoutError):
            return cls.timeout(provider, msg)
        return cls.upstream(provider, msg)


@dataclass(frozen=True, slots=True)
class FailedEventFields:
    error: str
    code: AgentErrorCode
    message: str
    status_code: int | None
    provider: str | None
    detail: str | None
    retryable: bool
