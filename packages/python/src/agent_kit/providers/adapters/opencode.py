from __future__ import annotations

import json
from collections.abc import Callable
from typing import Any

from ...catalog import get_cli_provider_spec
from ..cli_common import (
    CLI_CAPABILITIES,
    compact_summary,
    compose_turn_prompt,
    fail_cli_turn,
    make_cli_descriptor,
    require_cli_binary_for_turn,
    resolve_cli_binary,
    run_probe_command,
    run_streaming_cli,
)
from ..types import (
    AgentModelOption,
    AgentProviderCapabilities,
    AgentProviderConfig,
    AgentProviderDescriptor,
    AgentQuotaSnapshot,
    AgentQuotaUsage,
    AgentStreamEvent,
    AgentTurnRequest,
    AnswerDeltaEvent,
    CompletedEvent,
    ProviderAuthState,
    ProviderKind,
    SessionStartedEvent,
    StepEvent,
)


def format_opencode_model_arg(model: str | None, effort: str | None) -> str | None:
    raw = model.strip() if isinstance(model, str) else ""
    if not raw:
        return None
    base = raw.split("#", 1)[0].strip()
    if not base:
        return None
    variant = effort.strip() if isinstance(effort, str) else ""
    if not variant:
        return raw
    return base if variant == "default" else f"{base}#{variant}"


def _trim_string(value: object) -> str:
    return value.strip() if isinstance(value, str) else ""


def parse_opencode_api_models(raw: str) -> list[AgentModelOption]:
    parsed = json.loads(raw.strip())
    data = parsed.get("data") if isinstance(parsed, dict) else None
    if not isinstance(data, list):
        raise RuntimeError("`opencode api GET /api/model` response missing `data` list")
    models: list[AgentModelOption] = []
    for item in data:
        if not isinstance(item, dict):
            continue
        if item.get("enabled") is False:
            continue
        mtype = _trim_string(item.get("type"))
        if mtype and mtype != "chat":
            continue
        raw_id = _trim_string(item.get("id")) or _trim_string(item.get("modelID"))
        provider_id = _trim_string(item.get("providerID"))
        if not raw_id or (provider_id and provider_id != "opencode"):
            continue
        prefix, slash, model = raw_id.partition("/")
        if slash and prefix == "opencode" and model.strip():
            full_id = raw_id
        elif not slash and provider_id == "opencode":
            full_id = f"opencode/{raw_id}"
        else:
            continue
        name = _trim_string(item.get("name"))
        label = name or full_id
        effort_levels: list[str] = []
        variants = item.get("variants")
        if isinstance(variants, list):
            for v in variants:
                if isinstance(v, dict):
                    vid = _trim_string(v.get("id"))
                    if vid and vid not in effort_levels:
                        effort_levels.append(vid)
        models.append(
            AgentModelOption(
                id=full_id,
                label=label,
                is_default=(len(models) == 0),
                effort_levels=effort_levels,
            )
        )
    if not models:
        raise RuntimeError("`opencode api GET /api/model` returned no active opencode/ chat models")
    return models


def parse_opencode_stats_snapshot(raw: str, requested_model: str | None = None) -> AgentQuotaSnapshot | None:
    try:
        parsed = json.loads(raw.strip())
    except json.JSONDecodeError:
        return None
    if not isinstance(parsed, dict):
        return None
    target_model = requested_model.strip() if isinstance(requested_model, str) and requested_model.strip() else None
    models_list = parsed.get("models") if isinstance(parsed.get("models"), list) else []
    matched: dict[str, Any] | None = None
    if target_model:
        for entry in models_list:
            if not isinstance(entry, dict):
                continue
            model_obj = entry.get("model") if isinstance(entry.get("model"), dict) else {}
            mid = str(model_obj.get("id") or "")
            prov = str(model_obj.get("providerID") or "")
            full = f"{prov}/{mid}" if prov else mid
            if target_model in (mid, full):
                matched = entry
                break
    metrics = matched if matched is not None else parsed
    tok_obj = metrics.get("tokens") if isinstance(metrics.get("tokens"), dict) else None
    if tok_obj is None:
        return None
    inp = tok_obj.get("input") if isinstance(tok_obj.get("input"), int) else None
    out = tok_obj.get("output") if isinstance(tok_obj.get("output"), int) else None
    total = (inp or 0) + (out or 0)
    if total <= 0:
        return None
    cost = metrics.get("cost") if isinstance(metrics.get("cost"), (int, float)) else None
    sessions = parsed.get("sessions") if isinstance(parsed.get("sessions"), int) else 0

    parts = [f"24h: {total} tok"]
    if cost is not None and cost > 0:
        parts.append(f"${float(cost):.4f}")
    if sessions > 0:
        parts.append(f"{sessions} sessions")

    return AgentQuotaSnapshot.from_usage(
        provider_id="opencode",
        model_id=target_model,
        source="local_usage",
        usage=AgentQuotaUsage(
            used_tokens=total,
            input_tokens=inp,
            output_tokens=out,
            tokens_per_sec=None,
            total_cost_usd=float(cost) if cost is not None else None,
        ),
        summary=" · ".join(parts),
    )


class OpenCodeProvider:
    def id(self) -> str:
        return "opencode"

    def display_name(self) -> str:
        return get_cli_provider_spec("opencode")["displayName"]

    def kind(self) -> ProviderKind:
        return ProviderKind.EXTERNAL_CLI

    def capabilities(self) -> AgentProviderCapabilities:
        return CLI_CAPABILITIES

    def inspect_status(
        self,
        cfg: AgentProviderConfig,
        mcp_server_name: str,
    ) -> AgentProviderDescriptor:
        spec = get_cli_provider_spec("opencode")
        binary = resolve_cli_binary("opencode")
        return make_cli_descriptor(
            id="opencode",
            display_name=spec["displayName"],
            mcp_server_name=mcp_server_name,
            auth_state=ProviderAuthState.READY if binary else ProviderAuthState.NOT_INSTALLED,
            binary_path=binary,
            status_detail="OpenCode CLI ready" if binary else "OpenCode CLI not found on this machine",
            default_model=spec["defaultModel"],
            install_command=spec["installCommand"],
            login_command=spec["loginCommand"],
        )

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        binary = resolve_cli_binary("opencode")
        if not binary:
            raise RuntimeError("OpenCode CLI is not installed")
        out = run_probe_command(binary, ["api", "GET", "/api/model"], 8.0)
        return parse_opencode_api_models(out.stdout)

    def inspect_quota(self, cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | None = None) -> AgentQuotaSnapshot:
        binary = resolve_cli_binary("opencode")
        if binary:
            try:
                out = run_probe_command(binary, ["stats", "--json", "--models", "--days", "1"], 5.0)
                live = parse_opencode_stats_snapshot(out.stdout, cfg.model)
                if live is not None:
                    if cached and cached.usage and cached.usage.tokens_per_sec is not None and live.usage is not None:
                        live.usage.tokens_per_sec = cached.usage.tokens_per_sec
                    return live
            except Exception:
                pass
        if cached is not None and cached.has_telemetry():
            return cached
        return AgentQuotaSnapshot.unavailable(
            "opencode",
            cfg.model,
            "local_usage",
            "No OpenCode usage telemetry yet; run a turn to capture tokens.",
        )

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        binary = require_cli_binary_for_turn("opencode", "OpenCode CLI", on_event)
        args = ["run", "--format", "json"]
        model_arg = format_opencode_model_arg(req.model, req.effort)
        if model_arg:
            args.extend(["-m", model_arg])
        requested_session_id = _trim_string(req.session_id)
        if requested_session_id:
            args.extend(["--session", requested_session_id])
        args.append(compose_turn_prompt(req.system_context, req.prompt))

        state: dict[str, Any] = {"session_id": None, "chunks": [], "error": None}

        def _on_line(line: str) -> None:
            try:
                val = json.loads(line)
                if not isinstance(val, dict) or state["error"]:
                    return
                sid = _trim_string(val.get("sessionID")) or _trim_string(val.get("sessionId"))
                if sid and requested_session_id and sid != requested_session_id:
                    state["error"] = "OpenCode returned a different session than requested"
                    return
                if sid and state["session_id"] != sid:
                    state["session_id"] = sid
                    on_event(SessionStartedEvent(session_id=sid))
                if val.get("type") == "text":
                    part = val.get("part") if isinstance(val.get("part"), dict) else {}
                    txt = part.get("text")
                    if isinstance(txt, str) and txt:
                        state["chunks"].append(txt)
                        on_event(AnswerDeltaEvent(text="".join(state["chunks"])))
                elif val.get("type") == "tool_use":
                    part = val.get("part") if isinstance(val.get("part"), dict) else {}
                    on_event(StepEvent(action=str(part.get("tool") or "tool"), text=compact_summary(json.dumps(part))))
                elif val.get("type") == "error":
                    state["error"] = str(val.get("message") or "OpenCode CLI error")
            except Exception:
                pass

        try:
            run_streaming_cli(binary, args, req.working_dir, _on_line, cancelled)
        except Exception as exc:
            fail_cli_turn("opencode", req.model, state["error"] or str(exc), on_event)
        if state["error"]:
            fail_cli_turn("opencode", req.model, state["error"], on_event)
        session_id = state["session_id"] or requested_session_id
        if not session_id:
            fail_cli_turn("opencode", req.model, "OpenCode finished without returning a session ID", on_event)
        on_event(CompletedEvent(answer="".join(state["chunks"]), session_id=session_id))
