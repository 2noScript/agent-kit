use std::path::{Path, PathBuf};

use futures_util::future::BoxFuture;
use tokio::sync::{mpsc, watch};

use crate::providers::types::{
    AgentError, AgentModelOption, AgentProviderCapabilities, AgentProviderConfig,
    AgentProviderDescriptor, AgentQuotaSnapshot, AgentStreamEvent, AgentTurnRequest, ProviderKind,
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
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, AgentError>>;

    /// The model ID shown in a human-readable selection list.
    fn model_id_for_display<'a>(&self, model_id: &'a str) -> &'a str {
        model_id
    }

    /// Identifies the local profile that owns managed sessions for this provider.
    fn managed_profile_path(&self, _home: &Path) -> Option<PathBuf> {
        None
    }

    /// Return unified quota/usage telemetry (always returns `AgentQuotaSnapshot`, with `available: false` when absent).
    fn inspect_quota<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
        cached: Option<&'a AgentQuotaSnapshot>,
    ) -> BoxFuture<'a, AgentQuotaSnapshot>;

    /// Execute one turn through this platform and stream normalized `AgentStreamEvent`s.
    fn execute_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>>;

    /// Run a turn whose provider session ID is managed by Agent Kit.
    fn execute_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.execute_turn(req, events, cancel)
    }
}
