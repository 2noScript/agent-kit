# agent-kit Development Guide

Read [docs/package-structure.md](docs/package-structure.md) before modifying layout, public APIs, or shared contracts.

## Repository Layout

- `specs/catalog.json` — single source of truth for providers, binaries, OS paths, and MCP client targets.
- `scripts/sync-catalog.sh` — syncs `specs/catalog.json` into all language packages (`--check` verifies parity).
- `packages/rust/` (`agent-kit`), `packages/typescript/` (`@2noscript/agent-kit`), `packages/python/` (`agent-kit`) — symmetric multi-language SDKs.
- `skills/` — installable `SKILL.md` guides (`agent-kit`, `agent-kit-mcp`, `agent-kit-contributing`).

## Core Engineering Rules

- **Keep all 3 SDKs symmetric**: mirror public APIs on `AgentClient`, `camelCase` serialized JSON fields, and file conventions (`snake_case` in Rust/Python, `kebab-case` in TypeScript).
- **Zero aliases, zero fallback**: support only canonical provider IDs (`claude-code`, `codex`, `antigravity`, `opencode`, `gemini-cli`, `grok-cli`, `custom`) and canonical MCP client IDs; fail fast on unknown IDs or invalid payloads.
- **Session propagation**: use `session_id` / `sessionId` (`X-Session-Id` header on HTTP `custom`, resume flags on CLIs); do not duplicate `session_id` in JSON request bodies.
- **Structured errors (`AgentError`)**: never drop non-2xx HTTP bodies; parse server error `message` + `code` via `AgentError` and always emit a normalized `failed` / `Failed` / `FailedEvent` on pre-stream or in-stream turn failures.
- **Catalog changes**: edit `specs/catalog.json` only, then run `./scripts/sync-catalog.sh`.

## Verification

Run from `agent-kit/`:

```bash
./scripts/sync-catalog.sh --check
cargo test --manifest-path packages/rust/Cargo.toml
(cd packages/typescript && bun test && bun run build)
PYTHONPATH=packages/python/src packages/python/.venv/bin/python -m unittest discover -s packages/python/tests -v
```
