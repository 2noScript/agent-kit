from __future__ import annotations

import json
import os
from collections.abc import Callable
from pathlib import Path
from subprocess import SubprocessError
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
                default_model=spec["defaultModel"],
                install_command=spec["installCommand"],
                login_command=spec["loginCommand"],
            )
        auth_state = ProviderAuthState.NOT_AUTHENTICATED
        status_detail = "Run `codex login` in terminal"
        try:
            out = run_probe_command(binary, ["login", "status"], 4.0)
            combined = f"{out.stdout}\n{out.stderr}".strip()
            if out.returncode == 0 and "not logged in" not in combined.lower():
                auth_state = ProviderAuthState.READY
                status_detail = combined or "Codex authenticated"
            elif os.environ.get("OPENAI_API_KEY", "").strip():
                auth_state = ProviderAuthState.READY
                status_detail = "Using OPENAI_API_KEY environment variable"
        except Exception as exc:
            auth_state = ProviderAuthState.UNAVAILABLE
            status_detail = str(exc)
        default_model = spec["defaultModel"]
        if auth_state == ProviderAuthState.READY:
            try:
                models = self.list_models(cfg)
                default_model = next((m.id for m in models if m.is_default), default_model)
            except (OSError, RuntimeError, ValueError):
                pass
        return make_cli_descriptor(
            id="codex",
            display_name=spec["displayName"],
            mcp_server_name=mcp_server_name,
            auth_state=auth_state,
            binary_path=binary,
            status_detail=status_detail,
            default_model=default_model,
            install_command=spec["installCommand"],
            login_command=spec["loginCommand"],
        )

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        raw = None
        binary = resolve_cli_binary("codex")
        if binary:
            try:
                probe = run_probe_command(binary, ["debug", "models"], 8.0)
            except (OSError, SubprocessError):
                pass
            else:
                if probe.returncode == 0:
                    raw = probe.stdout
        if raw is None:
            cache_path = _codex_home_dir() / "models_cache.json"
            if not cache_path.is_file():
                raise RuntimeError("Codex model catalog unavailable from CLI and local cache")
            raw = cache_path.read_text("utf-8")
        val = json.loads(raw)
        arr = val.get("models") if isinstance(val, dict) else None
        if not isinstance(arr, list):
            raise RuntimeError("Codex model catalog missing `models` array")
        out: list[tuple[int, AgentModelOption]] = []
        for item in arr:
            if not isinstance(item, dict):
                continue
            if item.get("visibility") and item.get("visibility") != "list":
                continue
            slug = item["slug"].strip() if isinstance(item.get("slug"), str) else ""
            if not slug:
                continue
            levels = item.get("supported_reasoning_levels")
            efforts = []
            if isinstance(levels, list):
                for level in levels:
                    effort = level.get("effort") if isinstance(level, dict) else None
                    if isinstance(effort, str) and effort.strip():
                        efforts.append(effort.strip())
            priority = item.get("priority")
            label = item.get("display_name")
            description = item.get("description")
            option = AgentModelOption(
                id=slug,
                label=(label.strip() if isinstance(label, str) else "") or slug,
                description=(description.strip() or None) if isinstance(description, str) else None,
                effort_levels=efforts,
            )
            out.append((priority if type(priority) is int else 2**63 - 1, option))
        if not out:
            raise RuntimeError("Codex model catalog returned no visible models")
        out.sort(key=lambda pair: pair[0])
        out[0][1].is_default = True
        return [model for _, model in out]

    def inspect_quota(self, cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | None = None) -> AgentQuotaSnapshot:
        if cached is not None and cached.has_telemetry():
            return cached
        return AgentQuotaSnapshot.unavailable(
            "codex",
            cfg.model,
            "provider_api",
            "Codex quota telemetry is currently unavailable.",
        )

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        binary = require_cli_binary_for_turn("codex", "Codex CLI", on_event)
        prompt = compose_turn_prompt(req.system_context, req.prompt)
        args = ["exec", "--json", "--skip-git-repo-check"]
        if req.auto_approve_tools:
            args.append("--dangerously-bypass-approvals-and-sandbox")
        else:
            args.extend(["--sandbox", "workspace-write"])

        requested_thread_id = (req.session_id or "").strip()
        if requested_thread_id:
            args.append("resume")
        if req.model and req.model.strip():
            args.extend(["-m", req.model.strip()])
        if req.effort and req.effort.strip() and req.effort.strip() != "default":
            args.extend(["-c", f'model_reasoning_effort="{req.effort.strip()}"'])
        if requested_thread_id:
            args.append(requested_thread_id)
        args.append(prompt)

        state: dict[str, Any] = {"session_id": None, "latest_message": "", "turn_error": None}

        def _on_line(line: str) -> None:
            try:
                val = json.loads(line)
                if not isinstance(val, dict) or state["turn_error"]:
                    return
                if val.get("type") == "thread.started" and isinstance(val.get("thread_id"), str):
                    thread_id = val["thread_id"].strip()
                    if not thread_id:
                        return
                    expected_id = requested_thread_id or state["session_id"]
                    if expected_id and thread_id != expected_id:
                        state["turn_error"] = "Codex returned a different thread ID"
                        return
                    if not state["session_id"]:
                        state["session_id"] = thread_id
                        on_event(SessionStartedEvent(session_id=thread_id))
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
        session_id = state["session_id"] or requested_thread_id
        if not session_id:
            fail_cli_turn("codex", req.model, "Codex finished without returning a thread ID", on_event)
        on_event(CompletedEvent(answer=state["latest_message"], session_id=session_id))
