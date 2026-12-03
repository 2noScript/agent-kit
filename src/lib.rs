mod catalog;
mod client;
pub mod console;
pub mod error;
pub mod human_input;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod mcp_agents;
pub mod providers;

pub use client::{AgentClient, AgentToolExecutor};
pub use error::{AgentError, AgentErrorCode};
