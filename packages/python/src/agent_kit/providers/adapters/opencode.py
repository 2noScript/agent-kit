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
        out = run_probe_command(binary, ["models"], 5.0)
        lines = [l.strip() for l in out.stdout.splitlines() if l.strip() and not l.strip().startswith("Available")]
        models = [
            AgentModelOption(id=line.split()[0], label=line.split()[0], is_default=(idx == 0))
            for idx, line in enumerate(lines)
        ]
        if not models:
            raise RuntimeError("`opencode models` returned no model entries")
        return models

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
        spec = get_cli_provider_spec("opencode")
        binary = resolve_cli_binary("opencode")
        if not binary:
            raise RuntimeError(f"OpenCode CLI is not installed. Run `{spec['installCommand']}` first.")
        args = ["run", "--format", "json"]
        if req.model and req.model.strip():
            args.extend(["-m", req.model.strip()])
        if req.external_session_id and req.external_session_id.strip():
            args.extend(["--session", req.external_session_id.strip()])
        args.append(compose_turn_prompt(req.system_context, req.prompt))

        state: dict[str, Any] = {"session_id": None, "chunks": [], "error": None}

        def _on_line(line: str) -> None:
            try:
                val = json.loads(line)
                if not isinstance(val, dict):
                    return
                sid = str(val.get("sessionID") or "").strip()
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
        on_event(CompletedEvent(answer="".join(state["chunks"]), session_id=state["session_id"]))
