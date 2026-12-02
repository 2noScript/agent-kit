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


def _codex_home_dir() -> Path:
    custom = os.environ.get("CODEX_HOME", "").strip()
    return Path(custom) if custom else Path.home() / ".codex"


class CodexProvider:
    def id(self) -> str:
        return "codex"

    def display_name(self) -> str:
        return get_cli_provider_spec("codex")["displayName"]

    def kind(self) -> ProviderKind:
        return ProviderKind.EXTERNAL_CLI

    def capabilities(self) -> AgentProviderCapabilities:
        return CLI_CAPABILITIES

    def inspect_status(
        self,
        cfg: AgentProviderConfig,
        mcp_server_name: str,
    ) -> AgentProviderDescriptor:
        spec = get_cli_provider_spec("codex")
        binary = resolve_cli_binary("codex")
        if not binary:
            return make_cli_descriptor(
                id="codex",
                display_name=spec["displayName"],
                mcp_server_name=mcp_server_name,
                auth_state=ProviderAuthState.NOT_INSTALLED,
                binary_path=None,
                status_detail="Codex CLI not found on this machine",
                default_model="gpt-5.4",
                install_command=spec["installCommand"],
                login_command=spec["loginCommand"],
            )
        auth_state = ProviderAuthState.NOT_AUTHENTICATED
        status_detail = "Run `codex login` in terminal"
        try:
            out = run_probe_command(binary, ["login", "status"], 4.0)
            combined = f"{out.stdout}\n{out.stderr}".strip()
            if out.returncode == 0 or "logged in" in combined.lower():
                auth_state = ProviderAuthState.READY
                status_detail = combined or "Codex authenticated"
            elif os.environ.get("OPENAI_API_KEY", "").strip():
                auth_state = ProviderAuthState.READY
                status_detail = "Using OPENAI_API_KEY environment variable"
        except Exception as exc:
            auth_state = ProviderAuthState.UNAVAILABLE
            status_detail = str(exc)
        return make_cli_descriptor(
            id="codex",
            display_name=spec["displayName"],
            mcp_server_name=mcp_server_name,
            auth_state=auth_state,
            binary_path=binary,
            status_detail=status_detail,
            default_model="gpt-5.4",
            install_command=spec["installCommand"],
            login_command=spec["loginCommand"],
        )

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        cache_path = _codex_home_dir() / "models_cache.json"
        if not cache_path.is_file():
            raise RuntimeError("Codex models cache not found; run `codex` once to populate ~/.codex/models_cache.json")
        val = json.loads(cache_path.read_text("utf-8"))
        arr = val.get("models") if isinstance(val, dict) else None
        if not isinstance(arr, list):
            raise RuntimeError("Codex model catalog missing `models` array")
        out: list[AgentModelOption] = []
        for item in arr:
            if not isinstance(item, dict):
                continue
            if item.get("visibility") and item.get("visibility") != "list":
                continue
            slug = str(item.get("slug") or "").strip()
            if not slug:
                continue
            levels = item.get("supported_reasoning_levels")
            efforts = [str(e["effort"]) for e in levels if isinstance(e, dict) and e.get("effort")] if isinstance(levels, list) else []
            out.append(
                AgentModelOption(
                    id=slug,
                    label=str(item.get("display_name") or "").strip() or slug,
                    description=str(item.get("description")).strip() if isinstance(item.get("description"), str) else None,
                    is_default=(len(out) == 0),
                    effort_levels=efforts,
                )
            )
        if not out:
            raise RuntimeError("Codex model catalog returned no entries")
        return out

    def inspect_quota(self, cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | None = None) -> AgentQuotaSnapshot | None:
        return cached

    def attach_mcp(self, mcp_server_name: str, mcp_url: str) -> None:
        install_mcp_server("codex", mcp_server_name, mcp_url)

    def detach_mcp(self, mcp_server_name: str) -> None:
        uninstall_mcp_server("codex", mcp_server_name)

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        spec = get_cli_provider_spec("codex")
        binary = resolve_cli_binary("codex")
        if not binary:
            raise RuntimeError(f"Codex CLI is not installed. Run `{spec['installCommand']}` first.")
        prompt = compose_turn_prompt(req.system_context, req.prompt)
        args = [
            "exec",
            "--json",
            "--skip-git-repo-check",
            "-c",
            f'mcp_servers.{req.mcp_server_name}.type="http"',
            "-c",
            f'mcp_servers.{req.mcp_server_name}.url="{req.mcp_url}"',
            "--dangerously-bypass-approvals-and-sandbox" if req.auto_approve_tools else "--full-auto",
        ]
        if req.model and req.model.strip():
            args.extend(["-m", req.model.strip()])
        if req.effort and req.effort.strip() and req.effort.strip() != "default":
            args.extend(["-c", f'model_reasoning_effort="{req.effort.strip()}"'])
        if req.external_session_id and req.external_session_id.strip():
            args.extend(["resume", req.external_session_id.strip(), prompt])
        else:
            args.append(prompt)

        state: dict[str, Any] = {"session_id": None, "latest_message": "", "turn_error": None}

        def _on_line(line: str) -> None:
            try:
                val = json.loads(line)
                if not isinstance(val, dict):
                    return
                if val.get("type") == "thread.started" and isinstance(val.get("thread_id"), str):
                    state["session_id"] = val["thread_id"]
                    on_event(SessionStartedEvent(session_id=val["thread_id"]))
                elif val.get("type") == "item.completed" and isinstance(val.get("item"), dict):
                    item = val["item"]
                    if item.get("type") == "agent_message" and isinstance(item.get("text"), str):
                        state["latest_message"] = item["text"]
                        on_event(AnswerDeltaEvent(text=item["text"]))
                    elif item.get("type") in ("mcp_tool_call", "command_execution"):
                        on_event(
                            StepEvent(
                                action=str(item.get("tool") or item.get("command") or item.get("type")),
                                text=compact_summary(json.dumps(item)),
                            )
                        )
                elif val.get("type") in ("turn.failed", "error"):
                    err = val.get("error") if isinstance(val.get("error"), dict) else {}
                    state["turn_error"] = str(err.get("message") or val.get("message") or "Codex turn failed")
            except Exception:
                pass

        try:
            run_streaming_cli(binary, args, req.working_dir, _on_line, cancelled)
        except Exception as exc:
            fail_cli_turn("codex", req.model, state["turn_error"] or str(exc), on_event)

        if state["turn_error"]:
            fail_cli_turn("codex", req.model, state["turn_error"], on_event)
        on_event(CompletedEvent(answer=state["latest_message"], session_id=state["session_id"]))
