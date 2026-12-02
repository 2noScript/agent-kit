# agent-kit (Rust)

Rust crate providing the unified `AgentClient` facade, `AgentProvider` adapters (CLI + HTTP), `AgentToolHost` multi-step loop, operator `console`, `human_input` planners, and `mcp_agents` configuration management.

## Installation

Add from Git in `Cargo.toml` (Cargo discovers `packages/rust/Cargo.toml` automatically):

```toml
[dependencies]
agent-kit = { git = "https://github.com/2noScript/agent-kit", branch = "main" }
```

Or via path inside a Cargo workspace:

```toml
[dependencies]
agent-kit = { path = "../agent-kit/packages/rust" }
```

## Usage

```rust
use agent_kit::providers::types::{AgentProviderConfig, AgentTurnRequest};
use agent_kit::AgentClient;

async fn run_example() -> Result<(), String> {
    let client = AgentClient::new("my-app");
    let cfg = AgentProviderConfig::default();

    let desc = client.inspect_provider("claude-code", &cfg).await?;
    println!("{}: {:?} ({})", desc.id, desc.auth_state, desc.status_detail);

    let req = AgentTurnRequest::new("Summarize the project structure.");
    let result = client.run_turn("claude-code", req).await?;
    println!("{}", result.answer);
    Ok(())
}
```

## Tests

```bash
cargo test --lib
```
