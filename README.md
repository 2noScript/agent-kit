# agent-kit

Reusable Rust library for unifying **local AI CLI agents**, **direct HTTP LLM APIs**, **MCP client registration**, **human-in-the-loop coordination**, and **humanized input planning** behind a single interface (`AgentClient`).

## Features

- **Unified `AgentClient` & `AgentProvider` trait**
  - Strict canonical provider resolution (zero cross-provider fallbacks or aliases).
  - Normalized lifecycle across status inspection, model discovery, quota/rate-limit telemetry, MCP attachment, and turn execution (`AgentStreamEvent`).
- **Built-in External CLI Adapters**
  - `claude-code` — Claude Code CLI (`claude`)
  - `codex` — OpenAI Codex CLI (`codex`)
  - `antigravity` — Antigravity CLI (`agy`)
  - `opencode` — OpenCode CLI (`opencode`)
  - `gemini-cli` — Google Gemini CLI (`gemini`)
  - `grok-cli` — xAI Grok CLI (`grok`)
- **Built-in Direct HTTP LLM Providers**
  - `openai` — OpenAI Chat Completions (`https://api.openai.com/v1`)
  - `anthropic` — Anthropic Messages (`https://api.anthropic.com`)
  - `gemini` — Google Gemini (`https://generativelanguage.googleapis.com/v1beta`)
  - `grok` — xAI Grok API (`https://api.x.ai/v1`)
  - `custom` — Custom OpenAI-compatible endpoints
- **Host-Driven Multi-Step Loop (`AgentToolHost`)**
  - Implement `AgentToolHost` (`observe`, `build_prompts`, `execute_plan`) to run structured JSON action loops via `AgentClient::run_host_loop`.
- **MCP Client Config Management (`mcp_agents`)**
  - Registers and removes local HTTP MCP endpoints across JSON, TOML, and YAML configs (`claude-desktop`, `claude-code`, `cursor`, `vscode`, `zed`, `cline-cli`, `cline`, `codex`, `gemini-cli`, `github-copilot-cli`, `goose`, `antigravity`, `opencode`, `grok-cli`, `mcporter`).
- **Human-in-the-Loop Console (`console`) & Humanized Input (`human_input`)**
  - Pause/resume state, operator Q&A wait queues, activity logs, QWERTY-aware typing plans, and natural hold tremor schedules.

## Installation

Add `agent-kit` from Git in your `Cargo.toml`:

```toml
[dependencies]
agent-kit = { git = "https://github.com/2noScript/agent-kit", branch = "main" }
```

Or use a local path dependency inside a Cargo workspace:

```toml
[dependencies]
agent-kit = { path = "../agent-kit" }
```

## Quick Start

```rust
use agent_kit::providers::types::{AgentProviderConfig, AgentTurnRequest, AgentStreamEvent};
use agent_kit::AgentClient;
use tokio::sync::{mpsc, watch};

async fn run_example() -> Result<(), String> {
    let client = AgentClient::new("my-app");
    let cfg = AgentProviderConfig::default();

    // Inspect all CLI and HTTP providers
    let providers = client.list_providers(&cfg, None).await;
    for p in providers {
        println!("{}: {:?} ({})", p.id, p.auth_state, p.status_detail);
    }

    // Stream a turn from a local CLI adapter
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

## Crate Structure

```text
src/
├── lib.rs                 # Public exports (AgentClient, AgentToolHost, console, human_input, mcp_agents, providers)
├── client.rs              # AgentClient facade and run_host_loop orchestration
├── console.rs             # Operator Q&A, pause/resume, and activity feed
├── human_input.rs         # Typing and hold tremor planners
├── mcp_agents.rs          # External MCP client detection and JSON/TOML/YAML registration
└── providers/
    ├── mod.rs             # Canonical provider registry
    ├── provider.rs        # AgentProvider trait
    ├── types.rs           # Shared descriptors, requests, quota snapshots, stream events
    ├── cli_common.rs      # Binary discovery, augmented PATH, probe & streaming CLI helpers
    └── adapters/
        ├── antigravity.rs
        ├── claude.rs
        ├── codex.rs
        ├── gemini_cli.rs
        ├── grok_cli.rs
        ├── opencode.rs
        └── http/          # Direct HTTP OpenAI / Anthropic / Gemini / Grok protocol & quota handlers
```

## Development

```bash
cargo test --lib
```

## License

Dual-licensed under `MIT OR Apache-2.0`. See [Cargo.toml](Cargo.toml).
