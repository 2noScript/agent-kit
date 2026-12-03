# agent-kit Development Guide

Read [docs/package-structure.md](docs/package-structure.md) before modifying layout, public APIs, or shared contracts.

## Repository Layout

- `src/catalog.json` — source of truth for providers, binaries, OS paths, and MCP client targets, embedded by the Rust crate.
- `Cargo.toml`, `src/`, `migrations/` and `tests/` — Rust library and the `agkit` binary.
- `skills/` — installable `SKILL.md` guides (`agent-kit`, `agent-kit-mcp`, `agent-kit-contributing`).

## Core Engineering Rules

- **Managed chat**: implement storage and provider orchestration once in Rust. The CLI uses the JSON contract and Python and TypeScript bindings are generated from the same managed Rust API. Preserve the Rust `AgentClient` contract.
- **Zero aliases, zero fallback**: support only canonical provider IDs (`claude-code`, `codex`, `antigravity`, `opencode`, `gemini-cli`, `grok-cli`, `custom`) and canonical MCP client IDs; fail fast on unknown IDs or invalid payloads.
- **Session propagation**: use `session_id` / `sessionId` (`X-Session-Id` header on HTTP `custom`, resume flags on CLIs); do not duplicate `session_id` in JSON request bodies.
- **Structured errors (`AgentError`)**: retain non-2xx HTTP bodies and parse the server's `message` and `code`. Emit `AgentStreamEvent::Failed` in Rust and `failed` in CLI JSON for pre-stream and in-stream turn failures.
- **Catalog changes**: edit `src/catalog.json` directly. Run the Rust tests to verify the embedded catalog.

## Verification

Run from `agent-kit/`:

```bash
cargo test --locked
```
