---
name: agent-kit-contributing
description: Develop and maintain agent-kit across its Rust, TypeScript/Bun, and Python/uv packages while keeping specs/catalog.json synced, AgentError parity intact, and all test suites passing.
---

# Contributing to agent-kit

Follow [docs/package-structure.md](../../docs/package-structure.md) whenever modifying or extending `agent-kit`.

## 1. Symmetric Multi-Language Rule

Every public capability, provider adapter, wire contract, and `AgentError` behavior must stay symmetric across:
- `packages/rust/` (`snake_case` filenames, `camelCase` serde JSON)
- `packages/typescript/` (`kebab-case` filenames, `camelCase` TS fields)
- `packages/python/` (`snake_case` filenames under `src/agent_kit/`)

Do not introduce silent cross-provider fallbacks or provider-specific hacks outside `providers/adapters/`.

## 2. Single Source of Truth for Catalog Metadata

When adding or editing CLI providers, HTTP providers, binaries, or MCP client config paths:

1. Edit **`specs/catalog.json`** only (never hand-edit the copies inside individual language packages).
2. Run the sync script from `agent-kit/`:
   ```bash
   ./scripts/sync-catalog.sh
   ```
3. Verify sync before committing:
   ```bash
   ./scripts/sync-catalog.sh --check
   ```

## 3. Error Standardization Requirements

When adding HTTP requests, CLI adapters, or `AgentClient` APIs:
- Never drop non-2xx HTTP response bodies—route all HTTP errors through `AgentError::from_http_response` / `AgentError.fromHttpResponse` / `AgentError.from_http_response`.
- Emit normalized `Failed` (`code`, `message`, `statusCode`, `provider`, `detail`, `retryable`) events on **every** turn failure path, including pre-stream validation (missing binary, missing API key, unknown provider, cancellation).

## 4. Required Verification Commands

Run all three toolchains plus catalog check after changes:

```bash
# 1. Catalog parity
./scripts/sync-catalog.sh --check

# 2. Rust crate
cargo test --manifest-path packages/rust/Cargo.toml

# 3. TypeScript / Bun SDK
(cd packages/typescript && bun test && bun run build)

# 4. Python / uv SDK
PYTHONPATH=packages/python/src packages/python/.venv/bin/python -m unittest discover -s packages/python/tests -v
```
