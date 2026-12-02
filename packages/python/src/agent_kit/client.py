from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass, field, replace
from typing import Any, Literal, Protocol, Union

from .console import AgentConsole
from .mcp_agents import McpAgentInfo, install_mcp_server, list_mcp_agents, uninstall_mcp_server
from .providers import (
    attach_provider_mcp,
    detach_provider_mcp,
    get_provider,
    inspect_provider,
    inspect_provider_quota,
    list_provider_models,
    list_providers,
)
from .providers.adapters.http import complete_json, stream_llm_with_tools
from .providers.provider import AgentProvider
from .providers.types import (
    AgentLlmRequest,
    AgentModelOption,
    AgentProviderConfig,
    AgentProviderDescriptor,
    AgentQuotaSnapshot,
    AgentStreamEvent,
    AgentToolExecutor,
    AgentTurnRequest,
    AgentTurnResult,
    CompletedEvent,
    FailedEvent,
    QuotaUpdatedEvent,
    SessionStartedEvent,
    detect_quota_exhaustion_snapshot,
    next_generated_session_id,
)


@dataclass(frozen=True, slots=True)
class HostObservation:
    url: str | None
    prompt_context: str
    immediate_pause: tuple[str, str] | None = None


@dataclass(frozen=True, slots=True)
class HostContinueStep:
    action: str
    text: str
    log_entry: str
    url: str | None = None
    kind: Literal["continue"] = "continue"


@dataclass(frozen=True, slots=True)
class HostPauseStep:
    action: str
    text: str
    reason: str
    question: str
    url: str | None = None
    kind: Literal["pause_for_human"] = "pause_for_human"


@dataclass(frozen=True, slots=True)
class HostFinishedStep:
    action: str
    text: str
    answer: str
    url: str | None = None
    structured_output: dict[str, str] = field(default_factory=dict)
    memory_updates: list[str] = field(default_factory=list)
    kind: Literal["finished"] = "finished"


HostStepOutcome = Union[HostContinueStep, HostPauseStep, HostFinishedStep]


class AgentToolHost(Protocol):
    def observe(self, step_idx: int) -> HostObservation: ...
    def build_prompts(self, goal: str, history: list[str], observation: HostObservation) -> tuple[str, str]: ...
    def execute_plan(self, step_idx: int, observation: HostObservation, plan: dict[str, Any]) -> HostStepOutcome: ...


@dataclass(slots=True)
class AgentHostLoopConfig:
    goal: str
    max_steps: int
    initial_history: list[str] = field(default_factory=list)


@dataclass(frozen=True, slots=True)
class HostLoopOutcome:
    kind: Literal["finished", "paused_for_human", "reached_max_steps", "cancelled"]
    answer: str = ""
    structured_output: dict[str, str] = field(default_factory=dict)
    memory_updates: list[str] = field(default_factory=list)
    reason: str = ""
    question: str = ""


@dataclass(frozen=True, slots=True)
class HostStepEvent:
    index: int
    action: str
    text: str
    url: str | None = None
    type: Literal["step"] = "step"


@dataclass(frozen=True, slots=True)
class HostQuotaEvent:
    quota: AgentQuotaSnapshot
    type: Literal["quota_updated"] = "quota_updated"


HostLoopEvent = Union[HostStepEvent, HostQuotaEvent]


class AgentClient:
    def __init__(self, mcp_server_name: str, console: AgentConsole | None = None) -> None:
        self._mcp_server_name = mcp_server_name
        self._console = console if console is not None else AgentConsole()

    @property
    def mcp_server_name(self) -> str:
        return self._mcp_server_name

    @property
    def console(self) -> AgentConsole:
        return self._console

    def provider(self, provider_id: str) -> AgentProvider:
        return get_provider(provider_id)

    def inspect_provider(self, provider_id: str, cfg: AgentProviderConfig) -> AgentProviderDescriptor:
        return inspect_provider(provider_id, cfg, self._mcp_server_name)

    def list_providers(self, cfg: AgentProviderConfig) -> list[AgentProviderDescriptor]:
        return list_providers(cfg, self._mcp_server_name)

    def list_models(self, provider_id: str, cfg: AgentProviderConfig) -> list[AgentModelOption]:
        return list_provider_models(provider_id, cfg)

    def inspect_quota(
        self,
        provider_id: str,
        cfg: AgentProviderConfig,
        cached: AgentQuotaSnapshot | None = None,
    ) -> AgentQuotaSnapshot | None:
        return inspect_provider_quota(provider_id, cfg, cached)

    def attach_mcp(self, provider_id: str, mcp_url: str) -> None:
        attach_provider_mcp(provider_id, self._mcp_server_name, mcp_url)

    def detach_mcp(self, provider_id: str) -> None:
        detach_provider_mcp(provider_id, self._mcp_server_name)

    def list_mcp_agents(self) -> list[McpAgentInfo]:
        return list_mcp_agents(self._mcp_server_name)

    def install_mcp_server(self, agent_id: str, mcp_url: str) -> None:
        install_mcp_server(agent_id, self._mcp_server_name, mcp_url)

    def uninstall_mcp_server(self, agent_id: str) -> None:
        uninstall_mcp_server(agent_id, self._mcp_server_name)

    def complete_json(
        self,
        cfg: AgentProviderConfig,
        system_prompt: str,
        user_prompt: str,
    ) -> tuple[dict[str, Any], AgentQuotaSnapshot]:
        return complete_json(cfg, system_prompt, user_prompt)

    def execute_turn(
        self,
        provider_id: str,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        mcp_server_name = req.mcp_server_name.strip() or self._mcp_server_name
        working_dir = req.working_dir.strip() or "."
        normalized = replace(req, mcp_server_name=mcp_server_name, working_dir=working_dir)
        self.provider(provider_id).execute_turn(normalized, on_event, cancelled)

    def run_turn(
        self,
        provider_id: str,
        req: AgentTurnRequest,
        cancelled: Callable[[], bool] | None = None,
    ) -> AgentTurnResult:
        fallback_sid = (
            (req.external_session_id.strip() if req.external_session_id else "")
            or req.chat_id.strip()
            or None
        )
        session_id: list[str | None] = [None]
        quota: list[AgentQuotaSnapshot | None] = [None]
        completed: list[tuple[str, str | None] | None] = [None]
        failure: list[str | None] = [None]

        def _collect(ev: AgentStreamEvent) -> None:
            if isinstance(ev, SessionStartedEvent):
                session_id[0] = ev.session_id
            elif isinstance(ev, QuotaUpdatedEvent):
                quota[0] = ev.quota
            elif isinstance(ev, CompletedEvent):
                completed[0] = (ev.answer, ev.session_id or session_id[0])
            elif isinstance(ev, FailedEvent):
                failure[0] = ev.error

        self.execute_turn(provider_id, req, _collect, cancelled)
        if failure[0] is not None:
            raise RuntimeError(failure[0])
        if completed[0] is None:
            raise RuntimeError("Provider turn finished without completion event")
        answer, raw_sid = completed[0]
        final_sid = (
            (raw_sid.strip() if raw_sid else "")
            or (session_id[0].strip() if session_id[0] else "")
            or (fallback_sid or "")
            or next_generated_session_id("turn")
        )
        return AgentTurnResult(session_id=final_sid, answer=answer, messages=[], quota=quota[0])

    def stream_llm(
        self,
        config: AgentProviderConfig,
        req: AgentLlmRequest,
        on_event: Callable[[AgentStreamEvent], None],
        tool_executor: AgentToolExecutor | None = None,
        cancelled: Callable[[], bool] | None = None,
    ) -> AgentTurnResult:
        return stream_llm_with_tools(config, req, on_event, tool_executor, cancelled)

    def run_llm(
        self,
        config: AgentProviderConfig,
        req: AgentLlmRequest,
        tool_executor: AgentToolExecutor | None = None,
        cancelled: Callable[[], bool] | None = None,
    ) -> AgentTurnResult:
        return self.stream_llm(config, req, lambda _ev: None, tool_executor, cancelled)

    def run_host_loop(
        self,
        cfg: AgentProviderConfig,
        host: AgentToolHost,
        loop_cfg: AgentHostLoopConfig,
        on_event: Callable[[HostLoopEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> HostLoopOutcome:
        history = list(loop_cfg.initial_history)
        max_steps = max(1, min(50, loop_cfg.max_steps))

        for step_idx in range(1, max_steps + 1):
            if cancelled is not None and cancelled():
                return HostLoopOutcome(kind="cancelled")
            obs = host.observe(step_idx)
            if obs.immediate_pause is not None:
                reason, question = obs.immediate_pause
                on_event(HostStepEvent(index=step_idx, action="ask_human", text=question, url=obs.url))
                return HostLoopOutcome(kind="paused_for_human", reason=reason, question=question)

            system_prompt, user_prompt = host.build_prompts(loop_cfg.goal, history, obs)
            try:
                plan, quota = self.complete_json(cfg, system_prompt, user_prompt)
            except Exception as exc:
                snap = detect_quota_exhaustion_snapshot(cfg.provider, cfg.model, "provider_api", str(exc))
                if snap is not None:
                    on_event(HostQuotaEvent(quota=snap))
                raise
            on_event(HostQuotaEvent(quota=quota))

            outcome = host.execute_plan(step_idx, obs, plan)
            on_event(HostStepEvent(index=step_idx, action=outcome.action, text=outcome.text, url=outcome.url))
            if isinstance(outcome, HostContinueStep):
                history.append(outcome.log_entry)
            elif isinstance(outcome, HostPauseStep):
                return HostLoopOutcome(kind="paused_for_human", reason=outcome.reason, question=outcome.question)
            else:
                return HostLoopOutcome(
                    kind="finished",
                    answer=outcome.answer,
                    structured_output=outcome.structured_output,
                    memory_updates=outcome.memory_updates,
                )

        return HostLoopOutcome(kind="reached_max_steps")
