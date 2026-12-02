from __future__ import annotations

from dataclasses import dataclass

from .types import AgentProviderCapabilities, ProviderKind


@dataclass(frozen=True, slots=True)
class ProviderMetadata:
    id: str
    display_name: str
    kind: ProviderKind
    default_model: str
    default_base_url: str | None
    capabilities: AgentProviderCapabilities


_CLI_CAPABILITIES = AgentProviderCapabilities(
    supports_resume=True,
    supports_mcp=True,
    supports_model_override=True,
    supports_streaming=True,
    requires_api_key=False,
)

_HTTP_CAPABILITIES = AgentProviderCapabilities(
    supports_resume=False,
    supports_mcp=False,
    supports_model_override=True,
    supports_streaming=False,
    requires_api_key=True,
)

PROVIDER_CATALOG: tuple[ProviderMetadata, ...] = (
    ProviderMetadata("claude-code", "Claude Code", ProviderKind.EXTERNAL_CLI, "sonnet", None, _CLI_CAPABILITIES),
    ProviderMetadata("codex", "Codex", ProviderKind.EXTERNAL_CLI, "gpt-5.4", None, _CLI_CAPABILITIES),
    ProviderMetadata("antigravity", "Antigravity", ProviderKind.EXTERNAL_CLI, "", None, _CLI_CAPABILITIES),
    ProviderMetadata("opencode", "OpenCode", ProviderKind.EXTERNAL_CLI, "", None, _CLI_CAPABILITIES),
    ProviderMetadata("gemini-cli", "Gemini CLI", ProviderKind.EXTERNAL_CLI, "gemini-2.5-pro", None, _CLI_CAPABILITIES),
    ProviderMetadata("grok-cli", "Grok CLI", ProviderKind.EXTERNAL_CLI, "grok-4.6", None, _CLI_CAPABILITIES),
    ProviderMetadata("openai", "OpenAI API", ProviderKind.BUILTIN_HTTP, "gpt-4o-mini", "https://api.openai.com/v1", _HTTP_CAPABILITIES),
    ProviderMetadata("anthropic", "Anthropic API", ProviderKind.BUILTIN_HTTP, "claude-3-5-sonnet-latest", "https://api.anthropic.com", _HTTP_CAPABILITIES),
    ProviderMetadata("gemini", "Google Gemini API", ProviderKind.BUILTIN_HTTP, "gemini-2.0-flash", "https://generativelanguage.googleapis.com/v1beta", _HTTP_CAPABILITIES),
    ProviderMetadata("grok", "xAI Grok API", ProviderKind.BUILTIN_HTTP, "grok-3", "https://api.x.ai/v1", _HTTP_CAPABILITIES),
    ProviderMetadata(
        "custom",
        "Custom OpenAI-Compatible",
        ProviderKind.BUILTIN_HTTP,
        "gpt-4o-mini",
        None,
        AgentProviderCapabilities(
            supports_resume=False,
            supports_mcp=False,
            supports_model_override=True,
            supports_streaming=False,
            requires_api_key=False,
        ),
    ),
)


def get_provider_metadata(provider_id: str) -> ProviderMetadata:
    """Resolve provider metadata strictly by canonical ID (zero fallback or aliases)."""
    target = provider_id.strip()
    for provider in PROVIDER_CATALOG:
        if provider.id == target:
            return provider
    raise KeyError(f"Unknown agent provider: {provider_id}")
