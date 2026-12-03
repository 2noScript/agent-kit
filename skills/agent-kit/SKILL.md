---
name: agent-kit
description: Integrate the agkit CLI or Rust AgentClient using canonical provider IDs, streaming events, session propagation, and structured errors.
---

# agent-kit Integration Guide

Use `agkit` for managed chat and MCP configuration. See the [CLI API](../../docs/cli-api.md) for JSON input, JSONL streaming, and session IDs. Rust applications can use `AgentClient` for provider adapters, OpenAI-compatible HTTP LLM loops, session consoles, humanized input planning, and MCP registration.

## 1. Installation & Setup

### Rust (`Cargo.toml`)
```toml
[dependencies]
agent-kit = { git = "https://github.com/2noScript/agent-kit", branch = "main" }
# Or inside a monorepo workspace:
# agent-kit = { path = "../agent-kit" }
```

### CLI build

```bash
cargo build --release --locked --bin agkit
```

---

## 2. Canonical Rules (Strict, Zero Fallback)

- **Only use canonical provider IDs** — lookups fail fast on unknown IDs or legacy aliases (`openai`, `anthropic`, `gemini`, `grok`):
  - External CLIs (`external_cli`): `claude-code`, `codex`, `antigravity`, `opencode`, `gemini-cli`, `grok-cli`
  - Built-in HTTP LLM (`builtin_http`, OpenAI-compatible): `custom`
- **Session propagation**: Pass `session_id` in Rust or `sessionId` in CLI JSON. HTTP `custom` automatically forwards it in the `X-Session-Id` header; CLI adapters map it to `--resume` / `resume` / `--session`. Never duplicate it in JSON bodies.
- **Per-client vs global console**:
  - `AgentClient::new("my-app")` owns an isolated `AgentConsole`.
  - Use `AgentConsoleService` when a process-wide singleton console is explicitly desired.

---

## 3. Unified `AgentClient` Surface

| Capability | Rust (`agent_kit`) |
| --- | --- |
| Inspect provider readiness | `client.inspect_provider(id, &cfg)` |
| List all providers | `client.list_providers(&cfg)` |
| Discover models | `client.list_models(id, &cfg)` |
| Inspect quota | `client.inspect_quota(id, &cfg, cached)` |
| JSON completion | `client.complete_json(&cfg, sys, usr, sid)` |
| Streaming HTTP LLM + tools | `client.stream_llm(&cfg, req, exec, tx, cancel)` |
| Single-shot HTTP LLM | `client.run_llm(&cfg, req, exec)` |
| Streaming CLI turn | `client.execute_turn(id, req, tx, cancel)` |
| Single-shot CLI turn | `client.run_turn(id, req)` |

---

## 4. Handling Errors & Stream Failures (`AgentError`)

Every request error across HTTP (`list_models`, `complete_json`, `stream_llm`, `run_llm`) and CLI turns (`execute_turn`, `run_turn`) returns or raises a structured **`AgentError`**:

- **Fields**:
  - `code` (`AgentErrorCode`): `invalid_request` | `authentication` | `not_installed` | `quota_exhausted` | `not_found` | `timeout` | `network` | `tool_execution` | `cancelled` | `upstream`
  - `message`: Clean client-facing summary (HTTP errors automatically extract `error.message` / `message` / `detail` / `error_description` instead of dropping non-2xx bodies or exposing raw JSON blobs)
  - `provider`: Canonical provider ID if scoped
  - `status_code`: HTTP status code when applicable
  - `detail`: Raw body snippet or CLI `stderr` tail for logging/debugging
  - `retryable`: `true` for transient errors (`quota_exhausted`, `timeout`, `network`, HTTP 502/503)

- **Stream failure events**:
  Every turn failure—including pre-stream setup failures such as missing CLI binary or missing API key—emits a normalized failure event before returning:
  - Rust: `AgentStreamEvent::Failed { error, code, message, status_code, provider, detail, retryable }` (use `ev.into_agent_error()`)

### Example: Inspecting `AgentError` in Client Code

**Rust**
```rust
match client.complete_json(&cfg, sys, usr, Some(&session_id)).await {
    Ok((json, quota)) => { /* ... */ }
    Err(err) => eprintln!("[{:?}] {} (retryable={})", err.code, err.message, err.retryable),
}
```

---

## 5. Minimal Quickstart Patterns

- Always instantiate one `AgentClient` scoped to your host app's MCP server identifier (`"my-app"`).
- Check `inspect_provider` before launching CLI turns so UI callers can surface `installCommand` (`not_installed`) or `loginCommand` (`not_authenticated`).
- For MCP setup across external coding agents, load the `agent-kit-mcp` skill.
- When modifying `agent-kit` itself, load the `agent-kit-contributing` skill.
