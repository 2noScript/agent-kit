---
name: agent-kit-contributing
description: Develop and maintain the Rust agent-kit library and agkit CLI, including the embedded catalog, adapters, and tests.
---

# Contributing to agent-kit

Follow [docs/package-structure.md](../../docs/package-structure.md) whenever modifying or extending `agent-kit`.

## 1. Rust and CLI Boundaries

Keep provider-specific logic under `src/providers/adapters/`. Use `snake_case` for Rust filenames and `camelCase` for CLI JSON. External applications should use the [CLI contract](../../docs/cli-api.md).

## 2. Single Source of Truth for Catalog Metadata

Update `src/catalog.json` for provider metadata, binaries, and MCP client paths. Rust embeds the catalog at build time.

## 3. Error Standardization Requirements

When adding HTTP requests, CLI adapters, or `AgentClient` APIs:
- Preserve non-2xx HTTP response bodies using `AgentError::from_http_response`.
- Emit normalized `Failed` (`code`, `message`, `statusCode`, `provider`, `detail`, `retryable`) events on **every** turn failure path, including pre-stream validation (missing binary, missing API key, unknown provider, cancellation).

## 4. Required Verification Commands

Run the Rust suite from the repository root.

```bash
cargo test --locked
```
