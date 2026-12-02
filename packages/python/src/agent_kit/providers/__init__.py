from __future__ import annotations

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
    HttpProvider("openai", "OpenAI API", "gpt-4o-mini", True),
    HttpProvider("anthropic", "Anthropic API", "claude-3-5-sonnet-latest", True),
    HttpProvider("gemini", "Google Gemini API", "gemini-2.0-flash", True),
    HttpProvider("grok", "xAI Grok API", "grok-3", True),
    HttpProvider("custom", "Custom OpenAI-Compatible", "gpt-4o-mini", False),
)


def get_provider(provider_id: str) -> AgentProvider:
    """Resolve a registered provider strictly by canonical ID (zero cross-provider fallback)."""
    target = provider_id.strip()
    for provider in _REGISTRY:
        if provider.id() == target:
            return provider
    raise KeyError(f"Unknown agent provider: {provider_id}")


def list_provider_statuses(
    cfg: AgentProviderConfig,
    mcp_server_name: str,
) -> list[AgentProviderDescriptor]:
    return [p.inspect_status(cfg, mcp_server_name) for p in _REGISTRY]


def attach_provider_mcp(provider_id: str, mcp_server_name: str, mcp_url: str) -> None:
    get_provider(provider_id).attach_mcp(mcp_server_name, mcp_url)


def list_provider_models(provider_id: str, cfg: AgentProviderConfig) -> list[AgentModelOption]:
    return get_provider(provider_id).list_models(cfg)


def inspect_provider_quota(
    provider_id: str,
    cfg: AgentProviderConfig,
    cached: AgentQuotaSnapshot | None = None,
) -> AgentQuotaSnapshot | None:
    return get_provider(provider_id).inspect_quota(cfg, cached)
