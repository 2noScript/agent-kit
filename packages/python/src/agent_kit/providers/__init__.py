from __future__ import annotations

from ..catalog import http_providers_specs
from .adapters import (
    AntigravityProvider,
    ClaudeCodeProvider,
    CodexProvider,
    GeminiCliProvider,
    GrokCliProvider,
    HttpProvider,
    OpenCodeProvider,
)
from .provider import AgentProvider
from .types import (
    AgentModelOption,
    AgentProviderConfig,
    AgentProviderDescriptor,
    AgentQuotaSnapshot,
)

_REGISTRY: tuple[AgentProvider, ...] = (
    ClaudeCodeProvider(),
    CodexProvider(),
    AntigravityProvider(),
    OpenCodeProvider(),
    GeminiCliProvider(),
    GrokCliProvider(),
    *(
        HttpProvider(spec["id"], spec["displayName"], spec["defaultModel"], bool(spec["requiresApiKey"]))
        for spec in http_providers_specs()
    ),
)


def get_provider(provider_id: str) -> AgentProvider:
    """Resolve a registered provider strictly by canonical ID (zero cross-provider fallback)."""
    target = provider_id.strip()
    for provider in _REGISTRY:
        if provider.id() == target:
            return provider
    raise KeyError(f"Unknown agent provider: {provider_id}")


def inspect_provider(
    provider_id: str,
    cfg: AgentProviderConfig,
    mcp_server_name: str,
) -> AgentProviderDescriptor:
    return get_provider(provider_id).inspect_status(cfg, mcp_server_name)


def list_providers(
    cfg: AgentProviderConfig,
    mcp_server_name: str,
) -> list[AgentProviderDescriptor]:
    return [p.inspect_status(cfg, mcp_server_name) for p in _REGISTRY]


def attach_provider_mcp(provider_id: str, mcp_server_name: str, mcp_url: str) -> None:
    get_provider(provider_id).attach_mcp(mcp_server_name, mcp_url)


def detach_provider_mcp(provider_id: str, mcp_server_name: str) -> None:
    get_provider(provider_id).detach_mcp(mcp_server_name)


def list_provider_models(provider_id: str, cfg: AgentProviderConfig) -> list[AgentModelOption]:
    return get_provider(provider_id).list_models(cfg)


def inspect_provider_quota(
    provider_id: str,
    cfg: AgentProviderConfig,
    cached: AgentQuotaSnapshot | None = None,
) -> AgentQuotaSnapshot | None:
    return get_provider(provider_id).inspect_quota(cfg, cached)
