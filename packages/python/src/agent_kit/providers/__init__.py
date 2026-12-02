from __future__ import annotations

from dataclasses import dataclass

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
    AgentProviderCapabilities,
    AgentProviderConfig,
    AgentProviderDescriptor,
    AgentQuotaSnapshot,
    ProviderKind,
)


@dataclass(frozen=True, slots=True)
class ProviderMetadata:
    id: str
    display_name: str
    kind: ProviderKind
    default_model: str
    default_base_url: str | None
    capabilities: AgentProviderCapabilities


_DEFAULT_BASE_URLS: dict[str, str | None] = {
    "openai": "https://api.openai.com/v1",
    "anthropic": "https://api.anthropic.com",
    "gemini": "https://generativelanguage.googleapis.com/v1beta",
    "grok": "https://api.x.ai/v1",
    "custom": None,
}

_DEFAULT_MODELS: dict[str, str] = {
    "claude-code": "sonnet",
    "codex": "gpt-5.4",
    "antigravity": "",
    "opencode": "",
    "gemini-cli": "gemini-2.5-pro",
    "grok-cli": "grok-4.6",
    "openai": "gpt-4o-mini",
    "anthropic": "claude-3-5-sonnet-latest",
    "gemini": "gemini-2.0-flash",
    "grok": "grok-3",
    "custom": "gpt-4o-mini",
}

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

PROVIDER_CATALOG: tuple[ProviderMetadata, ...] = tuple(
    ProviderMetadata(
        id=p.id(),
        display_name=p.display_name(),
        kind=p.kind(),
        default_model=_DEFAULT_MODELS.get(p.id(), ""),
        default_base_url=_DEFAULT_BASE_URLS.get(p.id()),
        capabilities=p.capabilities(),
    )
    for p in _REGISTRY
)


def get_provider(provider_id: str) -> AgentProvider:
    """Resolve a registered provider strictly by canonical ID (zero cross-provider fallback)."""
    target = provider_id.strip()
    for provider in _REGISTRY:
        if provider.id() == target:
            return provider
    raise KeyError(f"Unknown agent provider: {provider_id}")


def get_provider_metadata(provider_id: str) -> ProviderMetadata:
    target = provider_id.strip()
    for meta in PROVIDER_CATALOG:
        if meta.id == target:
            return meta
    raise KeyError(f"Unknown agent provider: {provider_id}")


def list_provider_statuses(
    cfg: AgentProviderConfig,
    mcp_server_name: str,
    mcp_url: str | None = None,
) -> list[AgentProviderDescriptor]:
    return [p.inspect_status(cfg, mcp_server_name, mcp_url) for p in _REGISTRY]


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
