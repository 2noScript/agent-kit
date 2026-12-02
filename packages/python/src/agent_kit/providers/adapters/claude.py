from __future__ import annotations

import json
import os
import time
from collections.abc import Callable
from dataclasses import dataclass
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
    QuotaUpdatedEvent,
    SessionStartedEvent,
    StepEvent,
    compute_tokens_per_sec,
)


@dataclass(slots=True)
class ClaudeParseState:
    session_id: str | None = None
    model_id: str | None = None
    started_monotonic: float = 0.0
    latest_text: str = ""
    result_text: str | None = None
    result_error: str | None = None


def handle_claude_event(
    val: dict[str, Any],
    state: ClaudeParseState,
    on_event: Callable[[AgentStreamEvent], None],
) -> None:
    kind = val.get("type") if isinstance(val.get("type"), str) else ""
    if kind == "system":
        if isinstance(val.get("model"), str):
            state.model_id = val["model"]
        sid = str(val.get("session_id") or "").strip()
        if sid and state.session_id != sid:
            state.session_id = sid
            on_event(SessionStartedEvent(session_id=sid))
        return
    if kind == "assistant":
        msg = val.get("message") if isinstance(val.get("message"), dict) else {}
        if isinstance(msg.get("model"), str):
            state.model_id = msg["model"]
        blocks = msg.get("content") if isinstance(msg.get("content"), list) else []
        texts: list[str] = []
        for block in blocks:
            if not isinstance(block, dict):
                continue
            btype = block.get("type")
            if btype == "text" and isinstance(block.get("text"), str) and block["text"].strip():
                texts.append(block["text"])
            elif btype == "tool_use":
                inp = block.get("input") if isinstance(block.get("input"), dict) else None
                on_event(
                    StepEvent(
                        action=str(block.get("name") or "tool"),
                        text=compact_summary(json.dumps(inp)) if inp else "",
                        url=str(inp["url"]) if inp and isinstance(inp.get("url"), str) else None,
                    )
                )
            elif btype == "thinking" and isinstance(block.get("thinking"), str):
                summary = compact_summary(block["thinking"], 160)
                if summary:
                    on_event(StepEvent(action="thinking", text=summary))
        if texts:
            state.latest_text = "\n".join(texts)
            on_event(AnswerDeltaEvent(text=state.latest_text))
        return
    if kind == "result":
        if isinstance(val.get("session_id"), str) and val["session_id"].strip():
            state.session_id = val["session_id"].strip()
        usage = val.get("usage") if isinstance(val.get("usage"), dict) else {}
        inp_tok = usage.get("input_tokens") if isinstance(usage.get("input_tokens"), int) else None
        out_tok = usage.get("output_tokens") if isinstance(usage.get("output_tokens"), int) else None
        used_tok = (inp_tok + out_tok) if (inp_tok is not None and out_tok is not None) else None
        cost = val.get("total_cost_usd") if isinstance(val.get("total_cost_usd"), (int, float)) else None
        if used_tok is not None or cost is not None:
            parts = []
            if used_tok is not None:
                parts.append(f"Last turn: {used_tok} tok")
            if cost is not None:
                parts.append(f"${cost:.4f}")
            on_event(
                QuotaUpdatedEvent(
                    quota=AgentQuotaSnapshot(
                        provider_id="claude-code",
                        model_id=state.model_id,
                        source="cli_stream",
                        status="ok",
                        remaining_percent=None,
                        tokens_per_sec=compute_tokens_per_sec(out_tok, state.started_monotonic),
                        summary=" · ".join(parts),
                        used_tokens=used_tok,
                        input_tokens=inp_tok,
                        output_tokens=out_tok,
                        total_cost_usd=float(cost) if cost is not None else None,
                    )
                )
            )
        res_str = str(val.get("result") or "").strip()
        if val.get("is_error") is True:
            state.result_error = res_str or "Claude Code returned an error"
        elif res_str:
            state.result_text = res_str


class ClaudeCodeProvider:
    def id(self) -> str:
        return "claude-code"

    def display_name(self) -> str:
        return get_cli_provider_spec("claude-code")["displayName"]

    def kind(self) -> ProviderKind:
        return ProviderKind.EXTERNAL_CLI

    def capabilities(self) -> AgentProviderCapabilities:
        return CLI_CAPABILITIES

    def inspect_status(
        self,
        cfg: AgentProviderConfig,
        mcp_server_name: str,
    ) -> AgentProviderDescriptor:
        spec = get_cli_provider_spec("claude-code")
        binary = resolve_cli_binary("claude-code")
        if not binary:
            return make_cli_descriptor(
                id="claude-code",
                display_name=spec["displayName"],
                mcp_server_name=mcp_server_name,
                auth_state=ProviderAuthState.NOT_INSTALLED,
                binary_path=None,
                status_detail="Claude Code CLI not found on this machine",
                default_model=spec["defaultModel"],
                install_command=spec["installCommand"],
                login_command=spec["loginCommand"],
            )
        auth_state = ProviderAuthState.NOT_AUTHENTICATED
        status_detail = "Run `claude auth login` in terminal"
        try:
            out = run_probe_command(binary, ["auth", "status", "--json"], 4.0)
            parsed = json.loads(out.stdout or "{}")
            if isinstance(parsed, dict) and parsed.get("loggedIn") is True:
                auth_state = ProviderAuthState.READY
                status_detail = f"Signed in ({parsed.get('authMethod', 'oauth')})"
            elif os.environ.get("ANTHROPIC_API_KEY", "").strip():
                auth_state = ProviderAuthState.READY
                status_detail = "Using ANTHROPIC_API_KEY environment variable"
        except Exception as exc:
            auth_state = ProviderAuthState.UNAVAILABLE
            status_detail = str(exc)
        return make_cli_descriptor(
            id="claude-code",
            display_name=spec["displayName"],
            mcp_server_name=mcp_server_name,
            auth_state=auth_state,
            binary_path=binary,
            status_detail=status_detail,
            default_model=spec["defaultModel"],
            install_command=spec["installCommand"],
            login_command=spec["loginCommand"],
        )

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        efforts = ["low", "medium", "high", "xhigh", "max"]
        return [
            AgentModelOption("sonnet", "Claude Sonnet (Default)", "Fast & balanced", True, efforts),
            AgentModelOption("opus", "Claude Opus", "Maximum reasoning", False, efforts),
            AgentModelOption("haiku", "Claude Haiku", "Lightweight & fastest", False, []),
        ]

    def inspect_quota(
        self,
        cfg: AgentProviderConfig,
        cached: AgentQuotaSnapshot | None = None,
    ) -> AgentQuotaSnapshot | None:
        return cached

    def attach_mcp(self, mcp_server_name: str, mcp_url: str) -> None:
        install_mcp_server("claude-code", mcp_server_name, mcp_url)

    def detach_mcp(self, mcp_server_name: str) -> None:
        uninstall_mcp_server("claude-code", mcp_server_name)

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        spec = get_cli_provider_spec("claude-code")
        binary = resolve_cli_binary("claude-code")
        if not binary:
            raise RuntimeError(f"Claude Code CLI is not installed. Run `{spec['installCommand']}` first.")
        work_dir = Path(req.working_dir)
        work_dir.mkdir(parents=True, exist_ok=True)
        mcp_file = work_dir / f"claude-mcp-{req.turn_id}.json"
        mcp_file.write_text(
            json.dumps({"mcpServers": {req.mcp_server_name: {"type": "http", "url": req.mcp_url}}}, indent=2),
            "utf-8",
        )
        args = [
            "-p",
            "--verbose",
            "--output-format",
            "stream-json",
            "--mcp-config",
            str(mcp_file),
            "--permission-mode",
            "bypassPermissions" if req.auto_approve_tools else "acceptEdits",
        ]
        if req.system_context.strip():
            args.extend(["--append-system-prompt", req.system_context])
        if req.model and req.model.strip():
            args.extend(["--model", req.model.strip()])
        if req.effort and req.effort.strip() and req.effort.strip() != "default":
            args.extend(["--effort", req.effort.strip()])
        if req.external_session_id and req.external_session_id.strip():
            args.extend(["--resume", req.external_session_id.strip()])
        args.extend(["--", req.prompt])

        state = ClaudeParseState(model_id=req.model, started_monotonic=time.monotonic())

        def _on_line(line: str) -> None:
            try:
                val = json.loads(line)
                if isinstance(val, dict):
                    handle_claude_event(val, state, on_event)
            except Exception:
                pass

        try:
            run_streaming_cli(binary, args, req.working_dir, _on_line, cancelled)
        except Exception as exc:
            fail_cli_turn("claude-code", state.model_id, state.result_error or str(exc), on_event)
        finally:
            mcp_file.unlink(missing_ok=True)

        if state.result_error:
            fail_cli_turn("claude-code", state.model_id, state.result_error, on_event)
        answer = state.result_text if state.result_text and state.result_text.strip() else state.latest_text
        on_event(CompletedEvent(answer=answer, session_id=state.session_id))
