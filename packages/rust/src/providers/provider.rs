use futures_util::future::BoxFuture;
use tokio::sync::{mpsc, watch};

use crate::providers::types::{
    AgentModelOption, AgentProviderCapabilities, AgentProviderConfig, AgentProviderDescriptor,
    AgentQuotaSnapshot, AgentStreamEvent, AgentTurnRequest, ProviderKind,
};

/// Single interface implemented by every agent platform (`claude.rs`, `codex.rs`, `antigravity.rs`, ...).
///
/// Outside callers (`agent_runtime`, Tauri commands, UI) interact ONLY with this trait
/// and never branch on CLI-specific flags, config formats, or stream schemas.
pub trait AgentProvider: Send + Sync {
    /// Canonical provider identifier (matches `mcp_agents` / `AgentProviderConfig::provider`).
    fn id(&self) -> &'static str;

    fn display_name(&self) -> &'static str;

    fn kind(&self) -> ProviderKind;

    fn capabilities(&self) -> AgentProviderCapabilities;

    /// Inspect local binary, authentication state, and MCP attachment for this platform.
    fn inspect_status<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
        mcp_server_name: &'a str,
    ) -> BoxFuture<'a, AgentProviderDescriptor>;

    /// Discover selectable models for this platform (CLI query, HTTP `/models`, or documented aliases).
    fn list_models<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, String>>;

    /// Return real quota/usage telemetry when supported and available (None otherwise).
    fn inspect_quota<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
        cached: Option<&'a AgentQuotaSnapshot>,
    ) -> BoxFuture<'a, Option<AgentQuotaSnapshot>>;

    /// Configure the caller's MCP endpoint for this platform if it supports MCP.
    fn attach_mcp(&self, mcp_server_name: &str, mcp_url: &str) -> Result<(), String>;

    /// Remove the caller's MCP endpoint from this platform's configuration if supported.
    fn detach_mcp(&self, mcp_server_name: &str) -> Result<(), String>;

    /// Execute one chat turn through this platform and stream normalized `AgentStreamEvent`s.
    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), String>>;
}
