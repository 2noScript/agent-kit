mod catalog;
mod client;
pub mod console;
pub mod human_input;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod mcp_agents;
pub mod providers;

pub use client::{
    AgentClient, AgentHostLoopConfig, AgentToolExecutor, AgentToolHost, HostLoopEvent,
    HostLoopOutcome, HostObservation, HostStepOutcome,
};
