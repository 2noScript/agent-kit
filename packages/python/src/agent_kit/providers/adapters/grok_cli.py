from __future__ import annotations

import json
import os
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from ...catalog import get_cli_provider_spec
from ...mcp_agents import install_mcp_server, uninstall_mcp_server
from ..cli_common import (
    CLI_CAPABILITIES,
    compact_summary,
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
    AgentStreamEvent,
    AgentTurnRequest,
    AnswerDeltaEvent,
    CompletedEvent,
    ProviderAuthState,
    ProviderKind,
    SessionStartedEvent,
    StepEvent,
)


def _grok_home_dir() -> Path:
    custom = os.environ.get("GROK_HOME", "").strip()
    return Path(custom) if custom else Path.home() / ".grok"


def parse_grok_default_model_from_toml(raw: str) -> str | None:
    in_models = False
    for line in raw.splitlines():
        trimmed = line.strip()
        if not trimmed or trimmed.startswith("#"):
            continue
        if trimmed.startswith("["):
            in_models = trimmed == "[models]"
            continue
        if not in_models or not trimmed.startswith("default"):
            continue
        if "=" not in trimmed:
            continue
        lhs, rhs = trimmed.split("=", 1)
        if lhs.strip() != "default":
            continue
        cleaned = rhs.strip().strip('"').strip("'")
        if cleaned:
            return cleaned
    return None


def _read_configured_grok_default_model() -> str | None:
    cfg_path = _grok_home_dir() / "config.toml"
    if not cfg_path.is_file():
        return None
    try:
        return parse_grok_default_model_from_toml(cfg_path.read_text(encoding="utf-8"))
    except OSError:
        return None


def parse_grok_models_output(raw: str) -> list[AgentModelOption]:
    models: list[AgentModelOption] = []
    cli_default: str | None = None
    for line in raw.splitlines():
        trimmed = line.strip()
        if trimmed.startswith("Default model:"):
            candidate = trimmed[len("Default model:") :].strip()
            if candidate:
                cli_default = candidate
            continue
        if trimmed.startswith("* "):
            body = trimmed[2:].strip()
        elif trimmed.startswith("- "):
            body = trimmed[2:].strip()
        else:
            continue
        tokens = body.split()
        if not tokens:
            continue
        model_id = tokens[0]
        is_default = "(default)" in tokens or cli_default == model_id
        models.append(AgentModelOption(id=model_id, label=model_id, is_default=is_default))
    if not models:
        raise RuntimeError("`grok models` returned no model entries")
    if not any(m.is_default for m in models):
        models[0].is_default = True
    return models


@dataclass(slots=True)
class GrokParseState:
    session_id: str | None = None
    chunks: list[str] = field(default_factory=list)
    error: str | None = None


def handle_grok_event(
    val: dict[str, Any],
    state: GrokParseState,
    on_event: Callable[[AgentStreamEvent], None],
) -> None:
    sid = str(val.get("sessionId") or "").strip()
    if sid and state.session_id != sid:
        state.session_id = sid
        on_event(SessionStartedEvent(session_id=sid))

    params = val.get("params") if isinstance(val.get("params"), dict) else {}
    acp_update = params.get("update") if isinstance(params.get("update"), dict) else val
    if isinstance(acp_update.get("sessionUpdate"), str):
        u = acp_update["sessionUpdate"]
        content = acp_update.get("content") if isinstance(acp_update.get("content"), dict) else {}
        if u == "agent_message_chunk" and isinstance(content.get("text"), str) and content["text"]:
            state.chunks.append(content["text"])
            on_event(AnswerDeltaEvent(text="".join(state.chunks)))
        elif u == "agent_thought_chunk" and isinstance(content.get("text"), str) and content["text"].strip():
            on_event(StepEvent(action="thinking", text=compact_summary(content["text"], 160)))
        elif u == "tool_call":
            args = acp_update.get("arguments") if isinstance(acp_update.get("arguments"), dict) else None
            on_event(
                StepEvent(
                    action=str(acp_update.get("tool") or "tool"),
                    text=compact_summary(json.dumps(args)) if args else "",
                    url=str(args["url"]) if args and isinstance(args.get("url"), str) else None,
                )
            )
        return

    kind = val.get("type")
    if kind == "text" and isinstance(val.get("data"), str) and val["data"]:
        state.chunks.append(val["data"])
        on_event(AnswerDeltaEvent(text="".join(state.chunks)))
    elif kind == "thought" and isinstance(val.get("data"), str):
        summary = compact_summary(val["data"], 160)
        if summary:
            on_event(StepEvent(action="thinking", text=summary))
    elif kind == "end" and isinstance(val.get("stopReason"), str) and val["stopReason"].lower() == "error":
        state.error = str(val.get("message") or "Grok CLI stopped with error")
    elif kind == "error":
        state.error = str(val.get("message") or "Grok CLI error")


class GrokCliProvider:
    def id(self) -> str:
        return "grok-cli"

    def display_name(self) -> str:
        return get_cli_provider_spec("grok-cli")["displayName"]

    def kind(self) -> ProviderKind:
        return ProviderKind.EXTERNAL_CLI

    def capabilities(self) -> AgentProviderCapabilities:
        return CLI_CAPABILITIES

    def inspect_status(
        self,
        cfg: AgentProviderConfig,
        mcp_server_name: str,
    ) -> AgentProviderDescriptor:
        spec = get_cli_provider_spec("grok-cli")
        default_model = _read_configured_grok_default_model() or spec["defaultModel"]
        binary = resolve_cli_binary("grok-cli")
        if not binary:
            return make_cli_descriptor(
                id="grok-cli",
                display_name=spec["displayName"],
                mcp_server_name=mcp_server_name,
                auth_state=ProviderAuthState.NOT_INSTALLED,
                binary_path=None,
                status_detail="Grok CLI not found on this machine",
                default_model=default_model,
                install_command=spec["installCommand"],
                login_command=spec["loginCommand"],
            )
        has_auth = (_grok_home_dir() / "auth.json").is_file()
        has_key = bool(os.environ.get("XAI_API_KEY", "").strip())
        detail = (
            "Signed in (~/.grok/auth.json)"
            if has_auth
            else "Using XAI_API_KEY environment variable"
            if has_key
            else "Installed, sign in via `grok login` or set XAI_API_KEY"
        )
        return make_cli_descriptor(
            id="grok-cli",
            display_name=spec["displayName"],
            mcp_server_name=mcp_server_name,
            auth_state=ProviderAuthState.READY if (has_auth or has_key) else ProviderAuthState.NOT_AUTHENTICATED,
            binary_path=binary,
            status_detail=detail,
            default_model=default_model,
            install_command=spec["installCommand"],
            login_command=spec["loginCommand"],
        )

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        binary = resolve_cli_binary("grok-cli")
        if not binary:
            raise RuntimeError("Grok CLI is not installed")
        out = run_probe_command(binary, ["models"], 5.0)
        if out.returncode != 0:
            raise RuntimeError(out.stderr.strip() or f"`grok models` exited with status {out.returncode}")
        models = parse_grok_models_output(out.stdout)
        cache_path = _grok_home_dir() / "models_cache.json"
        if cache_path.is_file():
            cache = json.loads(cache_path.read_text("utf-8"))
            entries = cache.get("models") if isinstance(cache, dict) and isinstance(cache.get("models"), dict) else {}
            for m in models:
                info = entries.get(m.id, {}).get("info") if isinstance(entries.get(m.id), dict) else None
                if not isinstance(info, dict):
                    continue
                if isinstance(info.get("name"), str) and info["name"].strip():
                    m.label = info["name"].strip()
                if isinstance(info.get("description"), str) and info["description"].strip():
                    m.description = info["description"].strip()
                if isinstance(info.get("reasoning_efforts"), list):
                    m.effort_levels = [str(e["value"]) for e in info["reasoning_efforts"] if isinstance(e, dict) and e.get("value")]
        return models

    def inspect_quota(self, cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | None = None) -> AgentQuotaSnapshot | None:
        return cached

    def attach_mcp(self, mcp_server_name: str, mcp_url: str) -> None:
        install_mcp_server("grok-cli", mcp_server_name, mcp_url)

    def detach_mcp(self, mcp_server_name: str) -> None:
        uninstall_mcp_server("grok-cli", mcp_server_name)

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        spec = get_cli_provider_spec("grok-cli")
        binary = resolve_cli_binary("grok-cli")
        if not binary:
            raise RuntimeError(f"Grok CLI is not installed. Run `{spec['installCommand']}` first.")
        if req.mcp_url.strip():
            self.attach_mcp(req.mcp_server_name, req.mcp_url)
        args = ["--cwd", req.working_dir, "--output-format", "streaming-json"]
        args.extend(["--always-approve"] if req.auto_approve_tools else ["--permission-mode", "acceptEdits"])
        if req.system_context.strip():
            args.extend(["--rules", req.system_context])
        if req.model and req.model.strip():
            args.extend(["--model", req.model.strip()])
        if req.effort and req.effort.strip() and req.effort.strip() != "default":
            args.extend(["--reasoning-effort", req.effort.strip()])
        if req.external_session_id and req.external_session_id.strip():
            args.extend(["--resume", req.external_session_id.strip()])
        args.extend(["-p", req.prompt])

        state = GrokParseState()

        def _on_line(line: str) -> None:
            try:
                val = json.loads(line)
                if isinstance(val, dict):
                    handle_grok_event(val, state, on_event)
            except Exception:
                pass

        try:
            run_streaming_cli(binary, args, req.working_dir, _on_line, cancelled)
        except Exception as exc:
            fail_cli_turn("grok-cli", req.model, state.error or str(exc), on_event)
        if state.error:
            fail_cli_turn("grok-cli", req.model, state.error, on_event)
        on_event(CompletedEvent(answer="".join(state.chunks), session_id=state.session_id))
