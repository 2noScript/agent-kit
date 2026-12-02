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
use agent_kit::providers::types::{AgentProviderConfig, AgentStreamEvent, AgentTurnRequest};
use agent_kit::AgentClient;
use tokio::sync::{mpsc, watch};

async fn run_example() -> Result<(), String> {
    let client = AgentClient::new("my-app");
    let cfg = AgentProviderConfig::default();

    let providers = client.list_providers(&cfg, None).await;
    for p in providers {
        println!("{}: {:?} ({})", p.id, p.auth_state, p.status_detail);
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);

    let req = AgentTurnRequest {
        chat_id: "chat-1".into(),
        turn_id: "turn-1".into(),
        context_id: "ctx-1".into(),
        context_name: "Workspace".into(),
        prompt: "Summarize the project structure.".into(),
        system_context: String::new(),
        model: None,
        effort: None,
        external_session_id: None,
        mcp_url: "http://127.0.0.1:4100/mcp/token".into(),
        mcp_server_name: "my-app".into(),
        working_dir: std::env::current_dir().map_err(|e| e.to_string())?,
        auto_approve_tools: false,
    };

    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if let AgentStreamEvent::AnswerDelta { text } = ev {
                print!("{text}");
            }
        }
    });

    client.execute_turn("claude-code", req, tx, cancel_rx).await
}
```

## Tests

```bash
cargo test --lib
```
