pub(crate) mod adapters;
pub(crate) mod cli_common;
pub mod provider;
pub mod types;

use std::sync::OnceLock;

use adapters::antigravity::AntigravityProvider;
use adapters::http::HttpProvider;
use adapters::claude::ClaudeCodeProvider;
use adapters::codex::CodexProvider;
use adapters::gemini_cli::GeminiCliProvider;
use adapters::grok_cli::GrokCliProvider;
use adapters::opencode::OpenCodeProvider;
use provider::AgentProvider;
use types::{AgentModelOption, AgentProviderConfig, AgentProviderDescriptor, AgentQuotaSnapshot};

static PROVIDERS: OnceLock<Vec<Box<dyn AgentProvider>>> = OnceLock::new();

/// Central registry of all built-in HTTP and external CLI agent adapters.
/// Adding a new platform means adding one file under `adapters/` and one entry here.
fn registry() -> &'static [Box<dyn AgentProvider>] {
    PROVIDERS.get_or_init(|| {
        let mut items: Vec<Box<dyn AgentProvider>> = vec![
            Box::new(ClaudeCodeProvider::new()),
            Box::new(CodexProvider::new()),
            Box::new(AntigravityProvider::new()),
            Box::new(OpenCodeProvider::new()),
            Box::new(GeminiCliProvider::new()),
            Box::new(GrokCliProvider::new()),
        ];
        for spec in &crate::catalog::catalog().http_providers {
            items.push(Box::new(HttpProvider::new(
                &spec.id,
                &spec.display_name,
                &spec.default_model,
                spec.requires_api_key,
            )));
        }
        items
    })
}

/// Resolve an adapter strictly by its canonical ID (zero fallback across providers).
pub fn get_provider(id: &str) -> Result<&'static dyn AgentProvider, String> {
    let target = id.trim();
    registry()
        .iter()
        .find(|p| p.id() == target)
        .map(|p| p.as_ref())
        .ok_or_else(|| format!("Unknown agent provider: {id}"))
}

/// Inspect live status for one registered platform through the unified trait.
pub async fn inspect_provider(
    id: &str,
    cfg: &AgentProviderConfig,
    mcp_server_name: &str,
) -> Result<AgentProviderDescriptor, String> {
    let provider = get_provider(id)?;
    Ok(provider.inspect_status(cfg, mcp_server_name).await)
}

/// Inspect live status for every registered platform through the unified trait.
pub async fn list_providers(
    cfg: &AgentProviderConfig,
    mcp_server_name: &str,
) -> Vec<AgentProviderDescriptor> {
    let mut out = Vec::with_capacity(registry().len());
    for provider in registry() {
        out.push(provider.inspect_status(cfg, mcp_server_name).await);
    }
    out
}

/// Attach the caller's MCP endpoint to a platform through the unified trait.
pub fn attach_provider_mcp(
    id: &str,
    mcp_server_name: &str,
    mcp_url: &str,
) -> Result<(), String> {
    let provider = get_provider(id)?;
    provider.attach_mcp(mcp_server_name, mcp_url)
}

/// Detach the caller's MCP endpoint from a platform through the unified trait.
pub fn detach_provider_mcp(id: &str, mcp_server_name: &str) -> Result<(), String> {
    let provider = get_provider(id)?;
    provider.detach_mcp(mcp_server_name)
}

/// Fetch selectable models for a platform through the unified trait.
pub async fn list_provider_models(
    id: &str,
    cfg: &AgentProviderConfig,
) -> Result<Vec<AgentModelOption>, String> {
    let provider = get_provider(id)?;
    provider.list_models(cfg).await
}

/// Inspect quota/usage telemetry for a platform through the unified trait.
pub async fn inspect_provider_quota(
    id: &str,
    cfg: &AgentProviderConfig,
    cached: Option<&AgentQuotaSnapshot>,
) -> Result<Option<AgentQuotaSnapshot>, String> {
    let provider = get_provider(id)?;
    Ok(provider.inspect_quota(cfg, cached).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_known_providers_and_rejects_unknown_without_fallback() {
        assert_eq!(get_provider("claude-code").unwrap().id(), "claude-code");
        assert_eq!(get_provider("codex").unwrap().id(), "codex");
        assert_eq!(get_provider("antigravity").unwrap().id(), "antigravity");
        assert_eq!(get_provider("opencode").unwrap().id(), "opencode");
        assert_eq!(get_provider("gemini-cli").unwrap().id(), "gemini-cli");
        assert_eq!(get_provider("grok-cli").unwrap().id(), "grok-cli");
        assert_eq!(get_provider("custom").unwrap().id(), "custom");
        assert!(get_provider("openai").is_err());
        assert!(get_provider("anthropic").is_err());
        assert!(get_provider("gemini").is_err());
        assert!(get_provider("grok").is_err());
        assert!(get_provider("nonexistent-agent").is_err());
    }
}
