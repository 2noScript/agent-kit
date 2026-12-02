from __future__ import annotations

import json
import re
from collections.abc import Callable
from pathlib import Path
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


def _has_antigravity_profile() -> bool:
    root = Path.home() / ".gemini"
    return (
        (root / "antigravity-cli").exists()
        or (root / "antigravity").exists()
        or (root / "oauth_creds.json").is_file()
    )


_EFFORT_LEVELS = ("low", "medium", "high", "xhigh", "max")


def _parse_agy_models(raw: str) -> list[AgentModelOption]:
    models: dict[str, AgentModelOption] = {}
    for line in raw.splitlines():
        row = re.fullmatch(r"([a-z0-9][a-z0-9._:/-]*)(?:[ \t]*\t[ \t]*| {2,}| (?=\())(.+)", line.strip())
        if not row:
            continue
        raw_id, raw_label = row.groups()
        effort = next((level for level in _EFFORT_LEVELS if raw_id.endswith(f"-{level}")), None)
        model_id = raw_id[: -(len(effort) + 1)] if effort else raw_id
        if model_id not in models:
            label = re.sub(r"\s*\((?:low|medium|high|xhigh|max)\)$", "", raw_label, flags=re.IGNORECASE).strip()
            description = label if label.startswith("(") else None
            models[model_id] = AgentModelOption(
                id=model_id,
                label=raw_id if description else label,
                description=description,
                is_default=not models or "default" in raw_label.lower(),
            )
        model = models[model_id]
        if "default" in raw_label.lower():
            model.is_default = True
        if effort and effort not in model.effort_levels:
            model.effort_levels.append(effort)
    if not models:
        raise RuntimeError("`agy models` returned no supported models")
    for model in models.values():
        model.effort_levels.sort(key=_EFFORT_LEVELS.index)
    return list(models.values())


def _conversation_id(value: dict[str, Any]) -> str:
    for key in ("conversation_id", "conversationId", "session_id", "sessionId"):
        sid = value.get(key)
        if isinstance(sid, str) and sid.strip():
            return sid.strip()
    return ""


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
        out = run_probe_command(binary, ["models"], 20.0)
        if out.returncode != 0:
            raise RuntimeError(f"`agy models` failed: {compact_summary(out.stderr) or out.returncode}")
        return _parse_agy_models(out.stdout)

    def inspect_quota(self, cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | None = None) -> AgentQuotaSnapshot:
        if cached is not None and cached.has_telemetry():
            return cached
        return AgentQuotaSnapshot.unavailable(
            "antigravity",
            cfg.model,
            "provider_api",
            "Antigravity quota telemetry is currently unavailable.",
        )

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        binary = require_cli_binary_for_turn("antigravity", "Antigravity CLI (`agy`)", on_event)
        args = [
            "-p",
            compose_turn_prompt(req.system_context, req.prompt),
            "--output-format", "stream-json",
            "--mode", "auto" if req.auto_approve_tools else "accept-edits",
        ]
        if req.auto_approve_tools:
            args.append("--dangerously-skip-permissions")
        if req.model and req.model.strip():
            args.extend(["--model", req.model.strip()])
        effort = (req.effort or "").strip()
        if effort and effort != "default":
            args.extend(["--effort", effort])
        requested_session_id = (req.session_id or "").strip()
        if requested_session_id:
            args.extend(["--conversation", requested_session_id])

        state: dict[str, Any] = {"session_id": None, "latest_text": "", "error": None}

        def _on_line(line: str) -> None:
            try:
                val = json.loads(line)
                if not isinstance(val, dict) or state["error"]:
                    return
                event = val.get("event")
                raw_payload = val.get(event) if isinstance(event, str) else None
                payload = raw_payload if isinstance(raw_payload, dict) else {}
                sid = _conversation_id(val) or _conversation_id(payload)
                expected_id = requested_session_id or state["session_id"]
                if sid and expected_id and sid != expected_id:
                    state["error"] = "Antigravity returned a different conversation ID"
                    return
                if sid and not state["session_id"]:
                    state["session_id"] = sid
                    on_event(SessionStartedEvent(session_id=sid))
                if event == "result":
                    if payload.get("status") != "SUCCESS":
                        error = payload.get("error")
                        state["error"] = error if isinstance(error, str) and error.strip() else "Antigravity CLI returned an error"
                    elif isinstance(payload.get("response"), str) and payload["response"].strip():
                        state["latest_text"] = payload["response"]
                elif event == "step_update" and payload.get("step_type") == "agent_response":
                    if isinstance(payload.get("text_delta"), str):
                        state["latest_text"] += payload["text_delta"]
                        on_event(AnswerDeltaEvent(text=state["latest_text"]))
                elif event == "step_update" and payload.get("step_type") == "tool" and payload.get("state") == "DONE":
                    info = payload.get("tool_info")
                    parameters = info.get("parameters") if isinstance(info, dict) else None
                    url = parameters.get("url") if isinstance(parameters, dict) else None
                    on_event(StepEvent(
                        action=str(payload.get("tool_name") or "tool"),
                        text=compact_summary(json.dumps(parameters)) if parameters is not None else "",
                        url=url if isinstance(url, str) else None,
                    ))
                elif val.get("type") == "result" and isinstance(val.get("result"), str):
                    if val.get("is_error") is True:
                        state["error"] = val["result"] or "Antigravity CLI returned an error"
                    elif val["result"].strip():
                        state["latest_text"] = val["result"]
                elif val.get("type") == "assistant" and isinstance(val.get("text"), str):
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
        session_id = state["session_id"] or requested_session_id
        if not session_id:
            fail_cli_turn("antigravity", req.model, "Antigravity finished without returning a conversation ID", on_event)
        on_event(CompletedEvent(answer=state["latest_text"], session_id=session_id))
