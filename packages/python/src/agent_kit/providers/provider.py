from __future__ import annotations

from collections.abc import Callable
from typing import Protocol

from .types import (
    AgentModelOption,
    AgentProviderCapabilities,
    AgentProviderConfig,
    AgentProviderDescriptor,
    AgentQuotaSnapshot,
    AgentStreamEvent,
    AgentTurnRequest,
    ProviderKind,
)


class AgentProvider(Protocol):
    def id(self) -> str: ...
    def display_name(self) -> str: ...
    def kind(self) -> ProviderKind: ...
    def capabilities(self) -> AgentProviderCapabilities: ...

    def inspect_status(
        self,
        cfg: AgentProviderConfig,
        mcp_server_name: str,
    ) -> AgentProviderDescriptor: ...

    def list_models(self, cfg: AgentProviderConfig) -> list[AgentModelOption]: ...

    def inspect_quota(
        self,
        cfg: AgentProviderConfig,
        cached: AgentQuotaSnapshot | None = None,
    ) -> AgentQuotaSnapshot | None: ...

    def attach_mcp(self, mcp_server_name: str, mcp_url: str) -> None: ...

    def detach_mcp(self, mcp_server_name: str) -> None: ...

    def execute_turn(
        self,
        req: AgentTurnRequest,
        on_event: Callable[[AgentStreamEvent], None],
        cancelled: Callable[[], bool] | None = None,
    ) -> None: ...
