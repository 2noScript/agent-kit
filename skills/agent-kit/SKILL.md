---
name: agent-kit
description: Install, configure, and integrate the agent-kit SDK (Rust, TypeScript/Bun, or Python/uv) using AgentClient, canonical provider IDs, streaming events, session propagation, and structured AgentError handling.
---

# agent-kit Integration Guide

Use `AgentClient` as the single entry point across Rust (`agent-kit`), TypeScript (`@2noscript/agent-kit`), and Python (`agent-kit`) for local AI CLI orchestration, OpenAI-compatible HTTP LLM loops, session consoles, humanized input planning, and MCP registration.

## 1. Installation & Setup

### Rust (`Cargo.toml`)
```toml
[dependencies]
agent-kit = { git = "https://github.com/2noScript/agent-kit", branch = "main" }
# Or inside a monorepo workspace:
# agent-kit = { path = "../agent-kit/packages/rust" }
```

### TypeScript (Bun)
Reference `packages/typescript` via workspace/path dependency or git URL in `package.json`, then import from `@2noscript/agent-kit`.

### Python (`uv` / `pyproject.toml`)
Add `packages/python` via path/git dependency and run with Python `>=3.11`:
```bash
PYTHONPATH=packages/python/src python -m unittest discover -s packages/python/tests
```

---

## 2. Canonical Rules (Strict, Zero Fallback)

- **Only use canonical provider IDs** — lookups fail fast on unknown IDs or legacy aliases (`openai`, `anthropic`, `gemini`, `grok`):
  - External CLIs (`external_cli`): `claude-code`, `codex`, `antigravity`, `opencode`, `gemini-cli`, `grok-cli`
  - Built-in HTTP LLM (`builtin_http`, OpenAI-compatible): `custom`
- **Session propagation**: Pass `session_id` (Rust/Python) or `sessionId` (TS) in requests. HTTP `custom` automatically forwards it in the `X-Session-Id` header; CLI adapters map it to `--resume` / `resume` / `--session`. Never duplicate it in JSON bodies.
- **Per-client vs global console**:
  - `AgentClient::new("my-app")` / `new AgentClient('my-app')` / `AgentClient("my-app")` owns an isolated `AgentConsole`.
  - Use `AgentConsoleService` when a process-wide singleton console is explicitly desired.

---

## 3. Unified `AgentClient` Surface

| Capability | Rust (`agent_kit`) | TypeScript (`@2noscript/agent-kit`) | Python (`agent_kit`) |
| --- | --- | --- | --- |
| Inspect provider readiness | `client.inspect_provider(id, &cfg)` | `client.inspectProvider(id, cfg)` | `client.inspect_provider(id, cfg)` |
| List all providers | `client.list_providers(&cfg)` | `client.listProviders(cfg)` | `client.list_providers(cfg)` |
| Discover models | `client.list_models(id, &cfg)` | `client.listModels(id, cfg)` | `client.list_models(id, cfg)` |
| Inspect quota | `client.inspect_quota(id, &cfg, cached)` | `client.inspectQuota(id, cfg, cached)` | `client.inspect_quota(id, cfg, cached)` |
| JSON completion | `client.complete_json(&cfg, sys, usr, sid)` | `client.completeJson(cfg, sys, usr, sid)` | `client.complete_json(cfg, sys, usr, sid)` |
| Streaming HTTP LLM + tools | `client.stream_llm(&cfg, req, exec, tx, cancel)` | `client.streamLlm(cfg, req, exec, onEvent, signal)` | `client.stream_llm(cfg, req, on_event, exec)` |
| Single-shot HTTP LLM | `client.run_llm(&cfg, req, exec)` | `client.runLlm(cfg, req, exec, signal)` | `client.run_llm(cfg, req, exec)` |
| Streaming CLI turn | `client.execute_turn(id, req, tx, cancel)` | `client.executeTurn(id, req, onEvent, signal)` | `client.execute_turn(id, req, on_event)` |
| Single-shot CLI turn | `client.run_turn(id, req)` | `client.runTurn(id, req, signal)` | `client.run_turn(id, req)` |

---

## 4. Handling Errors & Stream Failures (`AgentError`)

Every request error across HTTP (`list_models`, `complete_json`, `stream_llm`, `run_llm`) and CLI turns (`execute_turn`, `run_turn`) returns or raises a structured **`AgentError`**:

- **Fields**:
  - `code` (`AgentErrorCode`): `invalid_request` | `authentication` | `not_installed` | `quota_exhausted` | `not_found` | `timeout` | `network` | `tool_execution` | `cancelled` | `upstream`
  - `message`: Clean client-facing summary (HTTP errors automatically extract `error.message` / `message` / `detail` / `error_description` instead of dropping non-2xx bodies or exposing raw JSON blobs)
  - `provider`: Canonical provider ID if scoped
  - `status_code` / `statusCode`: HTTP status code when applicable
  - `detail`: Raw body snippet or CLI `stderr` tail for logging/debugging
  - `retryable`: `true` for transient errors (`quota_exhausted`, `timeout`, `network`, HTTP 502/503)

- **Stream failure events**:
  Every turn failure—including pre-stream setup failures such as missing CLI binary or missing API key—emits a normalized failure event before returning/throwing:
  - Rust: `AgentStreamEvent::Failed { error, code, message, status_code, provider, detail, retryable }` (use `ev.into_agent_error()`)
  - TypeScript: `{ type: 'failed', error, code, message, statusCode, provider, detail, retryable }`
  - Python: `FailedEvent(error, code, message, status_code, provider, detail, retryable)` (call `ev.to_agent_error()`)

### Example: Inspecting `AgentError` in Client Code

**Rust**
```rust
match client.complete_json(&cfg, sys, usr, Some(&session_id)).await {
    Ok((json, quota)) => { /* ... */ }
    Err(err) => eprintln!("[{:?}] {} (retryable={})", err.code, err.message, err.retryable),
}
```

**TypeScript**
```ts
import { AgentError } from '@2noscript/agent-kit'

try {
  await client.runTurn('claude-code', { prompt: 'Summarize changes' })
} catch (err) {
  if (err instanceof AgentError) {
    console.error(`[${err.code}] ${err.message}`, { statusCode: err.statusCode, retryable: err.retryable })
  }
}
```

**Python**
```python
from agent_kit import AgentError

try:
    client.complete_json(cfg, sys_prompt, user_prompt, session_id)
except AgentError as err:
    print(f"[{err.code}] {err.message} (status={err.status_code}, retryable={err.retryable})")
```

---

## 5. Minimal Quickstart Patterns

- Always instantiate one `AgentClient` scoped to your host app's MCP server identifier (`"my-app"`).
- Check `inspect_provider` / `inspectProvider` before launching CLI turns so UI callers can surface `installCommand` (`not_installed`) or `loginCommand` (`not_authenticated`).
- For MCP setup across external coding agents, load the `agent-kit-mcp` skill.
- When modifying `agent-kit` itself, load the `agent-kit-contributing` skill.
