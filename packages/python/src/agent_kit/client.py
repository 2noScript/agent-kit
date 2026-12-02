from __future__ import annotations

from collections.abc import Callable
from typing import Any

from dataclasses import replace

from .console import AgentConsole
from .errors import AgentError
from .mcp_agents import (
    McpAgentInfo,
    McpInstallResult,
    has_mcp_server,
    install_mcp_server,
    list_mcp_agents,
    uninstall_mcp_server,
)
from .providers import (
    get_provider,
    inspect_provider,
    inspect_provider_quota,
    list_provider_models,
    list_providers,
)
from .providers.adapters.http import (
    AgentSteerDrain,
    complete_json,
    stream_llm_with_tools,
    stream_llm_with_tools_steerable,
)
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
    next_generated_session_id,
)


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
    ) -> AgentQuotaSnapshot:
        return inspect_provider_quota(provider_id, cfg, cached)

    def list_mcp_agents(self) -> list[McpAgentInfo]:
        return list_mcp_agents(self._mcp_server_name)

    def has_mcp_server(self, agent_id: str, server_name: str | None = None) -> bool:
        target = server_name.strip() if server_name and server_name.strip() else self._mcp_server_name
        return has_mcp_server(agent_id, target)

    def install_mcp_server(self, agent_id: str, mcp_config: dict[str, Any]) -> McpInstallResult:
        return install_mcp_server(agent_id, mcp_config)

    def uninstall_mcp_server(self, agent_id: str, server_name: str | None = None) -> None:
        target = server_name.strip() if server_name and server_name.strip() else self._mcp_server_name
        uninstall_mcp_server(agent_id, target)

    def complete_json(
        self,
        cfg: AgentProviderConfig,
        system_prompt: str,
        user_prompt: str,
        session_id: str | None = None,
    ) -> tuple[dict[str, Any], AgentQuotaSnapshot]:
        return complete_json(cfg, system_prompt, user_prompt, session_id)

    def execute_turn(
        self,
        provider_id: str,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None:
        working_dir = req.working_dir.strip() or "."
        normalized = replace(req, working_dir=working_dir)
        try:
            provider = self.provider(provider_id)
        except KeyError as exc:
            err = AgentError.not_found(provider_id, str(exc).strip("'\""))
            from .providers.types import failed_stream_event
            on_event(failed_stream_event(err))
            raise err from exc
        provider.execute_turn(normalized, on_event, cancelled)

    def run_turn(
        self,
        provider_id: str,
        req: AgentTurnRequest,
        cancelled: Callable[[], bool] | None = None,
    ) -> AgentTurnResult:
        fallback_sid = (
            (req.session_id.strip() if req.session_id else "")
            or req.chat_id.strip()
            or None
        )
        session_id: list[str | None] = [None]
        quota: list[AgentQuotaSnapshot | None] = [None]
        completed: list[tuple[str, str | None] | None] = [None]
        failure: list[AgentError | None] = [None]

        def _collect(ev: AgentStreamEvent) -> None:
            if isinstance(ev, SessionStartedEvent):
                session_id[0] = ev.session_id
            elif isinstance(ev, QuotaUpdatedEvent):
                quota[0] = ev.quota
            elif isinstance(ev, CompletedEvent):
                completed[0] = (ev.answer, ev.session_id or session_id[0])
            elif isinstance(ev, FailedEvent):
                failure[0] = ev.to_agent_error()

        self.execute_turn(provider_id, req, _collect, cancelled)
        if failure[0] is not None:
            raise failure[0]
        if completed[0] is None:
            raise AgentError.upstream(provider_id, "Provider turn finished without completion event")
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

    def stream_llm_steerable(
        self,
        config: AgentProviderConfig,
        req: AgentLlmRequest,
        on_event: Callable[[AgentStreamEvent], None],
        tool_executor: AgentToolExecutor | None = None,
        drain_steers: AgentSteerDrain | None = None,
        cancelled: Callable[[], bool] | None = None,
    ) -> AgentTurnResult:
        return stream_llm_with_tools_steerable(
            config, req, on_event, tool_executor, drain_steers, cancelled
        )

    def run_llm(
        self,
        config: AgentProviderConfig,
        req: AgentLlmRequest,
        tool_executor: AgentToolExecutor | None = None,
        cancelled: Callable[[], bool] | None = None,
    ) -> AgentTurnResult:
        return self.stream_llm(config, req, lambda _ev: None, tool_executor, cancelled)
