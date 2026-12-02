from __future__ import annotations

import json
import os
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


class GeminiCliProvider:
    def id(self) -> str:
        return "gemini-cli"

    def display_name(self) -> str:
        return get_cli_provider_spec("gemini-cli")["displayName"]

    def kind(self) -> ProviderKind:
        return ProviderKind.EXTERNAL_CLI

    def capabilities(self) -> AgentProviderCapabilities:
        return CLI_CAPABILITIES

    def inspect_status(
        self,
        cfg: AgentProviderConfig,
        mcp_server_name: str,
    ) -> AgentProviderDescriptor:
        spec = get_cli_provider_spec("gemini-cli")
        binary = resolve_cli_binary("gemini-cli")
        if not binary:
            return make_cli_descriptor(
                id="gemini-cli",
                display_name=spec["displayName"],
                mcp_server_name=mcp_server_name,
                auth_state=ProviderAuthState.NOT_INSTALLED,
                binary_path=None,
                status_detail="Gemini CLI not found on this machine",
                default_model="gemini-2.5-pro",
                install_command=spec["installCommand"],
                login_command=spec["loginCommand"],
            )
        has_oauth = (Path.home() / ".gemini/oauth_creds.json").is_file()
        has_key = bool(os.environ.get("GEMINI_API_KEY", "").strip() or os.environ.get("GOOGLE_API_KEY", "").strip())
        detail = (
            "Google OAuth signed in"
            if has_oauth
            else "Using GEMINI_API_KEY environment variable"
            if has_key
            else "Installed, sign in once via `gemini` in terminal"
        )
        return make_cli_descriptor(
            id="gemini-cli",
            display_name=spec["displayName"],
            mcp_server_name=mcp_server_name,
            auth_state=ProviderAuthState.READY if (has_oauth or has_key) else ProviderAuthState.NOT_AUTHENTICATED,
            binary_path=binary,
            status_detail=detail,
            default_model="gemini-2.5-pro",
            install_command=spec["installCommand"],
            login_command=spec["loginCommand"],
        )

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        return [
            AgentModelOption("gemini-2.5-pro", "Gemini 2.5 Pro", "Default complex reasoning model", True),
            AgentModelOption("gemini-2.5-flash", "Gemini 2.5 Flash", "Fast & higher rate quota", False),
        ]

    def inspect_quota(self, cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | None = None) -> AgentQuotaSnapshot | None:
        return cached

    def attach_mcp(self, mcp_server_name: str, mcp_url: str) -> None:
        install_mcp_server("gemini-cli", mcp_server_name, mcp_url)

    def detach_mcp(self, mcp_server_name: str) -> None:
        uninstall_mcp_server("gemini-cli", mcp_server_name)

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        spec = get_cli_provider_spec("gemini-cli")
        binary = resolve_cli_binary("gemini-cli")
        if not binary:
            raise RuntimeError(f"Gemini CLI is not installed. Run `{spec['installCommand']}` first.")
        if req.mcp_url.strip():
            self.attach_mcp(req.mcp_server_name, req.mcp_url)
        args = ["-p", compose_turn_prompt(req.system_context, req.prompt), "--output-format", "stream-json"]
        if req.auto_approve_tools:
            args.append("--yolo")
        if req.model and req.model.strip():
            args.extend(["-m", req.model.strip()])
        if req.external_session_id and req.external_session_id.strip():
            args.extend(["--resume", req.external_session_id.strip()])

        state: dict[str, Any] = {"session_id": None, "assistant_text": "", "error": None}

        def _on_line(line: str) -> None:
            try:
                val = json.loads(line)
                if not isinstance(val, dict):
                    return
                if val.get("type") == "init" and isinstance(val.get("session_id"), str) and val["session_id"].strip():
                    state["session_id"] = val["session_id"].strip()
                    on_event(SessionStartedEvent(session_id=state["session_id"]))
                elif val.get("type") == "message" and val.get("role") == "assistant" and isinstance(val.get("content"), str):
                    state["assistant_text"] = (
                        state["assistant_text"] + val["content"] if val.get("delta") is True else val["content"]
                    )
                    on_event(AnswerDeltaEvent(text=state["assistant_text"]))
                elif val.get("type") == "tool_use":
                    params = val.get("parameters") if isinstance(val.get("parameters"), dict) else None
                    on_event(
                        StepEvent(
                            action=str(val.get("tool_name") or "tool"),
                            text=compact_summary(json.dumps(params)) if params else "",
                            url=str(params["url"]) if params and isinstance(params.get("url"), str) else None,
                        )
                    )
                elif val.get("type") == "error":
                    state["error"] = str(val.get("message") or "Gemini CLI error")
            except Exception:
                pass

        try:
            run_streaming_cli(binary, args, req.working_dir, _on_line, cancelled)
        except Exception as exc:
            fail_cli_turn("gemini-cli", req.model, state["error"] or str(exc), on_event)
        if state["error"]:
            fail_cli_turn("gemini-cli", req.model, state["error"], on_event)
        on_event(CompletedEvent(answer=state["assistant_text"], session_id=state["session_id"]))
