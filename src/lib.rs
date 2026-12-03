mod catalog;
mod client;
pub mod api;
pub mod console;
pub mod error;
pub mod human_input;
pub mod managed;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod mcp_agents;
pub mod providers;

pub use client::{AgentClient, AgentToolExecutor};
pub use error::{AgentError, AgentErrorCode};

#[cfg(feature = "uniffi-bindings")]
uniffi::setup_scaffolding!();
