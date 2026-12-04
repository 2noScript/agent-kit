# agent-kit (Rust)

Rust crate providing the unified `AgentClient` facade, CLI/HTTP `AgentProvider` adapters, SSE chat streaming + native tool calling, per-session `AgentConsole`, `human_input` planners, and `mcp_agents` configuration management.

## Installation

Add from Git in `Cargo.toml` (Cargo uses the repository root manifest):

```toml
[dependencies]
agent-kit = { git = "https://github.com/2noScript/agent-kit", branch = "main" }
```

Or via path inside a Cargo workspace:

```toml
[dependencies]
agent-kit = { path = "../agent-kit" }
```

## Examples

### Managed chat

Use `agent_kit::managed::AgkitClient` when the application needs the same persistent sessions and interactive input as the CLI. Create a `ChatRequest` and call `start_chat`. Read `ChatTurn::next_event().await` until `Completed` or `Failed`. On `InputRequired`, collect a value for each question ID and call `client.answer(request_id, answers).await`. Use the `session_id` from `Completed` to continue the session.

The same API is exported as `agent_kit.AgkitClient` in Python and `AgkitClient` from `@2noscript/agent-kit` on Node.js. [Build and install the generated packages](library-bindings.md).

Use `run` for command objects and `chat` with `read_event` for streaming event objects. `AgkitClient::open(None)` opens the same data directory as the CLI. [SDK JSON commands](cli-api.md#tích-hợp-qua-sdk-bằng-json)

An embedded Rust app can call `start_chat_with_setup` to keep application context separate from the stored prompt and submit a stable UUID. A second submission with that UUID fails with `turn_exists`. Call `read_turn` to reconcile an existing submission after an app restart and `history` to page through its transcript. `import_history` imports finished turns once per source ID. The next chat uses a newly created provider session for imported history.


### 1. Inspect a provider & run a local CLI turn

```rust
use agent_kit::providers::types::{AgentProviderConfig, AgentTurnRequest};
use agent_kit::AgentClient;

async fn run_cli_turn() -> Result<(), String> {
    let client = AgentClient::new("my-app");
    let cfg = AgentProviderConfig::default();

    let status = client.inspect_provider("claude-code", &cfg).await?;
    println!("{}: {:?} ({})", status.id, status.auth_state, status.status_detail);

    let req = AgentTurnRequest::new("Summarize the project structure.");
    let result = client.run_turn("claude-code", req).await?;
    println!("{}", result.answer);
    Ok(())
}
```

### 2. Direct HTTP LLM (OpenAI-compatible `custom` + SSE + native tool calling)

```rust
use std::future::Future;
use std::pin::Pin;

use agent_kit::providers::types::{
    AgentLlmMessage, AgentLlmRequest, AgentProviderConfig, AgentStreamEvent, AgentToolCall,
    AgentToolDefinition, AgentTurnResult,
};
use agent_kit::{AgentClient, AgentToolExecutor};
use serde_json::json;
use tokio::sync::{mpsc, watch};

struct WeatherTool;

impl AgentToolExecutor for WeatherTool {
    fn execute_tool<'a>(
        &'a self,
        call: &'a AgentToolCall,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
        Box::pin(async move {
            let city = call.arguments["city"].as_str().unwrap_or("unknown");
            Ok(format!("31C sunny in {city}"))
        })
    }
}

async fn run_http_llm() -> Result<(), String> {
    let client = AgentClient::new("my-app");
    let cfg = AgentProviderConfig {
        provider: "custom".into(),
        base_url: "https://api.openai.com/v1".into(),
        model: "gpt-4o-mini".into(),
        api_key: std::env::var("OPENAI_API_KEY").unwrap_or_default(),
        ..Default::default()
    };

    let req = AgentLlmRequest {
        session_id: None, // Optional: pass existing chatId/sessionId, or let SDK generate one
        messages: vec![AgentLlmMessage::user("Weather in Hanoi?")],
        tools: vec![AgentToolDefinition {
            name: "get_weather".into(),
            description: "Get city weather".into(),
            parameters: json!({
                "type": "object",
                "properties": { "city": { "type": "string" } },
                "required": ["city"]
            }),
        }],
        system_context: "Be concise.".into(),
        max_tool_rounds: Some(4),
    };

    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if let AgentStreamEvent::AnswerDelta { text } = ev {
                print!("{text}");
            }
        }
    });

    // Returns unified AgentTurnResult (always includes non-empty session_id + messages).
    // Use `client.run_llm(&cfg, req, Some(&WeatherTool)).await?` for non-streaming calls.
    let result: AgentTurnResult = client.stream_llm(&cfg, req, Some(&WeatherTool), tx, cancel_rx).await?;
    println!("\nSession: {} | Final: {}", result.session_id, result.answer);
    Ok(())
}
```

### 3. Isolated per-session console & global console

```rust
use agent_kit::console::AgentConsoleService;
use agent_kit::AgentClient;

fn manage_console() {
    let client = AgentClient::new("my-app");
    // Each AgentClient owns an isolated AgentConsole by default:
    client.console().report_progress("Syncing", Some(1), Some(2), None);
    // Or share the process-wide singleton via AgentConsoleService:
    AgentConsoleService::report_progress("Global ready", Some(1), Some(1), None);
}
```

### 4. MCP client registration & humanized input

```rust
use agent_kit::human_input::plan_human_typing;
use agent_kit::AgentClient;
use serde_json::json;

fn setup_mcp_and_typing() -> Result<(), String> {
    let client = AgentClient::new("my-app");
    let mcp_agents = client.list_mcp_agents();
    println!("Detected MCP clients: {}", mcp_agents.len());

    if !client.has_mcp_server("claude-code", Some("my-app"))? {
        let install = client.install_mcp_server(
            "claude-code",
            &json!({
                "mcpServers": {
                    "my-app": { "url": "http://127.0.0.1:4100/mcp/token" }
                }
            }),
        )?;
        if let Some(warning) = install.warning {
            eprintln!("Warning: {warning}");
        }
    }

    let keystrokes = plan_human_typing("hello", Some(75.0));
    println!("Planned {} keystrokes", keystrokes.len());
    Ok(())
}
```

## Tests

```bash
cargo test --manifest-path Cargo.toml
```
