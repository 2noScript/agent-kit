from __future__ import annotations

import json
from collections.abc import Callable
from typing import Any

from ...catalog import get_cli_provider_spec
from ...mcp_agents import install_mcp_server, uninstall_mcp_server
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
    AgentStreamEvent,
    AgentTurnRequest,
    AnswerDeltaEvent,
    CompletedEvent,
    ProviderAuthState,
    ProviderKind,
    SessionStartedEvent,
    StepEvent,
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

    def inspect_quota(self, cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | None = None) -> AgentQuotaSnapshot | None:
        return cached

    def attach_mcp(self, mcp_server_name: str, mcp_url: str) -> None:
        install_mcp_server("opencode", mcp_server_name, mcp_url)

    def detach_mcp(self, mcp_server_name: str) -> None:
        uninstall_mcp_server("opencode", mcp_server_name)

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
        if req.mcp_url.strip():
            self.attach_mcp(req.mcp_server_name, req.mcp_url)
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
