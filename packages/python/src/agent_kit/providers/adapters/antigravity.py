from __future__ import annotations

import json
from collections.abc import Callable
from pathlib import Path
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


def _has_antigravity_profile() -> bool:
    root = Path.home() / ".gemini"
    return (
        (root / "antigravity-cli").exists()
        or (root / "antigravity").exists()
        or (root / "oauth_creds.json").is_file()
    )


class AntigravityProvider:
    def id(self) -> str:
        return "antigravity"

    def display_name(self) -> str:
        return get_cli_provider_spec("antigravity")["displayName"]

    def kind(self) -> ProviderKind:
        return ProviderKind.EXTERNAL_CLI

    def capabilities(self) -> AgentProviderCapabilities:
        return CLI_CAPABILITIES

    def inspect_status(
        self,
        cfg: AgentProviderConfig,
        mcp_server_name: str,
    ) -> AgentProviderDescriptor:
        spec = get_cli_provider_spec("antigravity")
        binary = resolve_cli_binary("antigravity")
        if not binary:
            return make_cli_descriptor(
                id="antigravity",
                display_name=spec["displayName"],
                mcp_server_name=mcp_server_name,
                auth_state=ProviderAuthState.NOT_INSTALLED,
                binary_path=None,
                status_detail="Antigravity CLI (`agy`) not found on this machine",
                default_model=spec["defaultModel"],
                install_command=spec["installCommand"],
                login_command=spec["loginCommand"],
            )
        ready = _has_antigravity_profile()
        return make_cli_descriptor(
            id="antigravity",
            display_name=spec["displayName"],
            mcp_server_name=mcp_server_name,
            auth_state=ProviderAuthState.READY if ready else ProviderAuthState.NOT_AUTHENTICATED,
            binary_path=binary,
            status_detail="Antigravity profile detected" if ready else "Sign in via `agy acp --login`",
            default_model=spec["defaultModel"],
            install_command=spec["installCommand"],
            login_command=spec["loginCommand"],
        )

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        binary = resolve_cli_binary("antigravity")
        if not binary:
            raise RuntimeError("Antigravity CLI (`agy`) is not installed")
        out = run_probe_command(binary, ["models", "list"], 6.0)
        models: list[AgentModelOption] = []
        for raw_line in out.stdout.splitlines():
            trimmed = raw_line.strip()
            if not trimmed or trimmed.startswith(("Available", "---")):
                continue
            model_id = trimmed.split()[0]
            if not model_id or model_id == "Model":
                continue
            models.append(AgentModelOption(id=model_id, label=model_id, is_default=(len(models) == 0)))
        if not models:
            raise RuntimeError("`agy models list` returned no model entries")
        return models

    def inspect_quota(self, cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | None = None) -> AgentQuotaSnapshot | None:
        return cached

    def attach_mcp(self, mcp_server_name: str, mcp_url: str) -> None:
        install_mcp_server("antigravity", mcp_server_name, mcp_url)

    def detach_mcp(self, mcp_server_name: str) -> None:
        uninstall_mcp_server("antigravity", mcp_server_name)

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        spec = get_cli_provider_spec("antigravity")
        binary = resolve_cli_binary("antigravity")
        if not binary:
            raise RuntimeError(f"Antigravity CLI (`agy`) is not installed. Run `{spec['installCommand']}` first.")
        if req.mcp_url.strip():
            self.attach_mcp(req.mcp_server_name, req.mcp_url)
        args = ["-p", "--output-format", "stream-json"]
        if req.auto_approve_tools:
            args.append("--yolo")
        if req.model and req.model.strip():
            args.extend(["-m", req.model.strip()])
        if req.external_session_id and req.external_session_id.strip():
            args.extend(["--resume", req.external_session_id.strip()])
        args.append(compose_turn_prompt(req.system_context, req.prompt))

        state: dict[str, Any] = {"session_id": None, "latest_text": "", "error": None}

        def _on_line(line: str) -> None:
            try:
                val = json.loads(line)
                if not isinstance(val, dict):
                    return
                if isinstance(val.get("session_id"), str) and not state["session_id"]:
                    state["session_id"] = val["session_id"]
                    on_event(SessionStartedEvent(session_id=val["session_id"]))
                if val.get("type") == "assistant" and isinstance(val.get("text"), str):
                    state["latest_text"] = val["text"]
                    on_event(AnswerDeltaEvent(text=val["text"]))
                elif val.get("type") == "tool_use":
                    on_event(
                        StepEvent(
                            action=str(val.get("name") or "tool"),
                            text=compact_summary(json.dumps(val.get("input") or {})),
                        )
                    )
                elif val.get("type") == "error":
                    state["error"] = str(val.get("message") or "Antigravity CLI error")
            except Exception:
                pass

        try:
            run_streaming_cli(binary, args, req.working_dir, _on_line, cancelled)
        except Exception as exc:
            fail_cli_turn("antigravity", req.model, state["error"] or str(exc), on_event)

        if state["error"]:
            fail_cli_turn("antigravity", req.model, state["error"], on_event)
        on_event(CompletedEvent(answer=state["latest_text"], session_id=state["session_id"]))
