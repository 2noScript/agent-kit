use std::path::{Path, PathBuf};
use std::process::Stdio;

use futures_util::future::BoxFuture;
use tokio::sync::{mpsc, oneshot, watch};

use super::input::InputRequest;
use crate::providers::types::{
    AgentError, AgentModelOption, AgentProviderCapabilities, AgentProviderConfig,
    AgentProviderDescriptor, AgentProviderReadiness, AgentQuotaReading, AgentQuotaSnapshot,
    AgentStreamEvent, AgentTurnRequest, ProviderKind,
};

/// Control channel for an opt-in managed turn.
pub struct TurnSteering {
    pub ready: oneshot::Sender<()>,
    pub requests: mpsc::Receiver<SteerRequest>,
}

pub struct SteerRequest {
    pub prompt: String,
    pub reply: oneshot::Sender<Result<(), AgentError>>,
}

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

    /// Inspect binary and sign-in state for a CLI without querying models or quota.
    fn inspect_readiness(&self) -> BoxFuture<'_, AgentProviderReadiness> {
        Box::pin(async {
            AgentProviderReadiness {
                binary_path: None,
                auth_state: None,
                detail: "This provider does not report CLI readiness".to_string(),
            }
        })
    }

    /// Run the provider's interactive sign-in with the chosen prompt output stream.
    fn login(&self, _stdout: Stdio) -> BoxFuture<'_, Result<(), AgentError>> {
        Box::pin(async move {
            Err(
                AgentError::invalid_request("This provider does not expose a CLI login")
                    .with_provider(self.id()),
            )
        })
    }

    /// Discover selectable models for this platform (CLI query, HTTP `/models`, or documented aliases).
    fn list_models<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, AgentError>>;

    /// Discover the models and settings needed for selection without querying quota.
    fn list_selectable_models<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
    ) -> BoxFuture<'a, Result<Vec<AgentModelOption>, AgentError>> {
        self.list_models(cfg)
    }

    /// The model ID shown in a human-readable selection list.
    fn model_id_for_display<'a>(&self, model_id: &'a str) -> &'a str {
        model_id
    }

    /// Identifies the local profile that owns managed sessions for this provider.
    fn managed_profile_path(&self, _home: &Path) -> Option<PathBuf> {
        None
    }

    /// Delete a saved session by its native ID, or succeed if it already disappeared.
    fn delete_managed_session<'a>(
        &'a self,
        _id: &'a str,
        _cwd: &'a Path,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            Err(AgentError::invalid_request(
                "This provider does not support managed session deletion",
            )
            .with_provider(self.id()))
        })
    }

    /// Return unified quota/usage telemetry (always returns `AgentQuotaSnapshot`, with `available: false` when absent).
    fn inspect_quota<'a>(
        &'a self,
        cfg: &'a AgentProviderConfig,
        cached: Option<&'a AgentQuotaSnapshot>,
    ) -> BoxFuture<'a, AgentQuotaSnapshot>;

    /// Read provider quota or usage without a model discovery call.
    fn read_quota(&self) -> BoxFuture<'_, Result<Vec<AgentQuotaReading>, AgentError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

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

    /// Stream a managed turn using the provider's native text events when available.
    fn stream_managed_turn<'a>(
        &'a self,
        req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.execute_managed_turn(req, events, cancel)
    }

    /// Start a managed streaming turn that can receive native steering input.
    fn steerable_managed_turn<'a>(
        &'a self,
        _req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        _cancel: watch::Receiver<bool>,
        _steering: TurnSteering,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let error = AgentError::invalid_request("This provider does not support chat steering");
            let _ = events.send(AgentStreamEvent::failed(&error));
            Err(error)
        })
    }

    /// Stream a managed turn that can ask the user for input.
    fn interactive_managed_turn<'a>(
        &'a self,
        _req: AgentTurnRequest,
        events: mpsc::UnboundedSender<AgentStreamEvent>,
        _cancel: watch::Receiver<bool>,
        _steering: Option<TurnSteering>,
        _input: mpsc::Sender<InputRequest>,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let error = AgentError::invalid_request(format!(
                "{} does not support interactive chat",
                self.display_name()
            ))
            .with_provider(self.id());
            let _ = events.send(AgentStreamEvent::failed(&error));
            Err(error)
        })
    }
}
