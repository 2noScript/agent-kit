from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from ...types import (
    AgentQuotaSnapshot,
    AgentQuotaUsage,
    AgentQuotaWindow,
    compute_tokens_per_sec,
    quota_status_for_percent,
)


def _header_int(headers: Mapping[str, str], name: str) -> int | None:
    raw = headers.get(name, "").strip()
    if not raw:
        return None
    try:
        return int(raw)
    except ValueError:
        return None


def _header_float(headers: Mapping[str, str], name: str) -> float | None:
    raw = headers.get(name, "").strip()
    if not raw:
        return None
    try:
        return float(raw)
    except ValueError:
        return None


def _header_str(headers: Mapping[str, str], name: str) -> str | None:
    raw = headers.get(name, "").strip()
    return raw or None


def _push_unified_window(
    windows: list[AgentQuotaWindow],
    headers: Mapping[str, str],
    win_id: str,
    label: str,
    prefix: str,
) -> None:
    util = _header_float(headers, f"{prefix}-utilization")
    if util is None:
        return
    rem = max(0.0, min(100.0, (1.0 - util) * 100.0))
    st = _header_str(headers, f"{prefix}-status")
    windows.append(
        AgentQuotaWindow(
            id=win_id,
            label=label,
            remaining_percent=rem,
            status=quota_status_for_percent(rem, st),
            reset_at=_header_str(headers, f"{prefix}-reset"),
        )
    )


def _push_ratio_window(
    windows: list[AgentQuotaWindow],
    win_id: str,
    label: str,
    rem: int | None,
    lim: int | None,
    reset_at: str | None,
) -> None:
    if rem is None or lim is None or lim <= 0:
        return
    pct = max(0.0, min(100.0, (rem / lim) * 100.0))
    windows.append(
        AgentQuotaWindow(
            id=win_id,
            label=label,
            remaining_percent=pct,
            status=quota_status_for_percent(pct),
            reset_at=reset_at,
            detail=f"{rem}/{lim}",
        )
    )


def build_http_quota_snapshot(
    provider_id: str,
    model_id: str,
    headers: Mapping[str, str],
    body: dict[str, Any],
    started_monotonic: float,
) -> AgentQuotaSnapshot:
    lower_headers = {k.lower(): v for k, v in headers.items()}

    req_rem = _header_int(lower_headers, "anthropic-ratelimit-requests-remaining") or _header_int(lower_headers, "x-ratelimit-remaining-requests")
    req_lim = _header_int(lower_headers, "anthropic-ratelimit-requests-limit") or _header_int(lower_headers, "x-ratelimit-limit-requests")
    tok_rem = _header_int(lower_headers, "anthropic-ratelimit-tokens-remaining") or _header_int(lower_headers, "x-ratelimit-remaining-tokens")
    tok_lim = _header_int(lower_headers, "anthropic-ratelimit-tokens-limit") or _header_int(lower_headers, "x-ratelimit-limit-tokens")
    req_reset = _header_str(lower_headers, "anthropic-ratelimit-requests-reset") or _header_str(lower_headers, "x-ratelimit-reset-requests")
    tok_reset = _header_str(lower_headers, "anthropic-ratelimit-tokens-reset") or _header_str(lower_headers, "x-ratelimit-reset-tokens")

    windows: list[AgentQuotaWindow] = []
    _push_unified_window(windows, lower_headers, "five_hour", "5h", "anthropic-ratelimit-unified-5h")
    _push_unified_window(windows, lower_headers, "seven_day", "7d", "anthropic-ratelimit-unified-7d")
    _push_ratio_window(windows, "requests", "Req", req_rem, req_lim, req_reset)
    _push_ratio_window(windows, "tokens", "Tok", tok_rem, tok_lim, tok_reset)

    reset_at = next((w.reset_at for w in windows if w.reset_at), None) or req_reset or tok_reset
    usage = body.get("usage") if isinstance(body.get("usage"), dict) else {}
    usage_meta = body.get("usageMetadata") if isinstance(body.get("usageMetadata"), dict) else {}

    input_tokens = usage.get("prompt_tokens") or usage.get("input_tokens") or usage_meta.get("promptTokenCount")
    output_tokens = usage.get("completion_tokens") or usage.get("output_tokens") or usage_meta.get("candidatesTokenCount")
    used_tokens = usage.get("total_tokens") or usage_meta.get("totalTokenCount")
    if used_tokens is None and isinstance(input_tokens, int) and isinstance(output_tokens, int):
        used_tokens = input_tokens + output_tokens

    rem_values = [w.remaining_percent for w in windows if w.remaining_percent is not None]
    remaining_percent = min(rem_values) if rem_values else None
    status = quota_status_for_percent(remaining_percent)
    tps = compute_tokens_per_sec(output_tokens if isinstance(output_tokens, int) else None, started_monotonic)
    usage_summary = AgentQuotaUsage(
        used_tokens=used_tokens if isinstance(used_tokens, int) else None,
        input_tokens=input_tokens if isinstance(input_tokens, int) else None,
        output_tokens=output_tokens if isinstance(output_tokens, int) else None,
        tokens_per_sec=tps,
        total_cost_usd=None,
    ).into_non_empty()
    available = remaining_percent is not None or len(windows) > 0 or usage_summary is not None

    parts = [f"{w.label} {w.remaining_percent:.0f}%" for w in windows if w.remaining_percent is not None]
    if isinstance(used_tokens, int):
        parts.append(f"{used_tokens} tok")
    if tps is not None:
        parts.append(f"{tps:.1f} tok/s")

    return AgentQuotaSnapshot(
        provider_id=provider_id,
        model_id=model_id,
        available=available,
        source="provider_api",
        status=status,
        remaining_percent=remaining_percent,
        windows=windows,
        reset_at=reset_at,
        usage=usage_summary,
        summary=" · ".join(parts) if parts else "Connected via API (provider did not emit rate-limit headers or usage)",
    )
