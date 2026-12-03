# Package Directory Standard

The root Rust crate owns the `agkit` CLI and managed chat. The packages under `packages/` are legacy SDKs.

## 1. Repository Layout

```text
agent-kit/
├── Cargo.toml                 # Rust library and agkit binary
├── src/                       # CLI, managed chat, and provider adapters
├── migrations/                # SQLite schema migrations
├── tests/                     # Rust and CLI integration tests
├── README.md                  # Repository overview, package index, supported providers
├── specs/
│   └── catalog.json           # Single source of truth for MCP agents, OS paths, & provider metadata
├── scripts/
│   └── sync-catalog.sh        # Syncs specs/catalog.json into each package (`--check` for CI)
├── docs/
│   └── package-structure.md   # This standard
└── packages/
    ├── typescript/            # Bun package (`@2noscript/agent-kit`)
    └── python/                # uv package (`agent-kit`)
```

Build artifacts, dependencies, and virtual environments (`target/`, `dist/`, `node_modules/`, `.venv/`, `__pycache__/`) are excluded globally in the root `.gitignore`.

## 2. Package Shell (`packages/<lang>/`)

Every language directory under `packages/` must provide:

```text
packages/<lang>/
├── README.md                  # Install instructions, usage examples, and test commands
├── <manifest>                 # Cargo.toml | package.json (+ tsconfig.json) | pyproject.toml
├── src/                       # Source code (Python uses `src/agent_kit/` per PEP/uv convention)
└── tests/                     # Package tests (Rust puts unit tests inline in `src/`, integration tests in `tests/`)
```

Optional directories (`examples/`, `benches/`) may be added at the package root when needed.

## 3. Symmetric `src/` Module Layout

Legacy SDKs and the root Rust library share the provider boundaries below. New managed chat is Rust-only and exposed through `agkit`:

```text
src/                           # (`src/agent_kit/` for Python)
├── <entry>                    # lib.rs | index.ts | __init__.py (public re-exports only)
├── catalog.json               # Embedded copy synced from `specs/catalog.json`
├── catalog.*                  # Catalog loader and OS path template resolver
├── client.*                   # AgentClient facade, CLI turns, and HTTP LLM streaming/tool loop
├── console.*                  # AgentConsole (isolated) & AgentConsoleService (global) Q&A/activity
├── human_input.*              # Typing and hold tremor planners
├── mcp_agents.*               # External MCP client detection and config registration (`mcp-agents.ts` in TS)
└── providers/
    ├── <entry>                # mod.rs | index.ts | __init__.py (canonical provider registry)
    ├── types.*                # Shared contracts, chat/tool types, quota helpers, stream events
    ├── provider.*             # AgentProvider trait / interface / Protocol
    ├── cli_common.*           # Binary discovery, PATH helper, streaming process runner
    └── adapters/              # Concrete CLI and HTTP adapters
        ├── antigravity.*
        ├── claude.*
        ├── codex.*
        ├── gemini_cli.*
        ├── grok_cli.*
        ├── opencode.*
        └── http/
            ├── <entry>
            ├── protocols.*
            ├── quota.*
            └── sse.*
```

### Rules for Incremental Implementations

- **Keep `providers/` across every language** so shared types (`providers/types.*`) and catalog/registry (`providers/<entry>`) stay in the same place in Rust, TypeScript, Python, and any future SDK.
- **No empty placeholder files**: Only add `client`, `console`, `human_input`, `cli_common`, or `adapters/` modules in a language package once actual implementation exists.
- **Language-native file casing**:
  - Rust & Python: `snake_case` (`mcp_agents.rs`, `mcp_agents.py`, `grok_cli.rs`)
  - TypeScript: `kebab-case` (`mcp-agents.ts`, `grok-cli.ts`)
  - Directories: lowercase without separators where possible (`providers/`, `adapters/`, `http/`, `tests/`)

## 4. Shared Canonical Rules

- **Canonical provider IDs (zero aliases, zero cross-provider fallback)**:
  - External CLIs: `claude-code`, `codex`, `antigravity`, `opencode`, `gemini-cli`, `grok-cli`
  - Built-in HTTP LLM (`builtin_http`, OpenAI-compatible): `custom`
  - Lookup must fail fast with a clear error when given an unknown provider ID.
- **Canonical MCP client IDs**:
  - `claude-desktop`, `claude-code`, `cursor`, `vscode`, `zed`, `cline-cli`, `cline`, `codex`, `gemini-cli`, `github-copilot-cli`, `goose`, `antigravity`, `agy`, `opencode`, `grok-cli`, `mcporter`
- **Serialized wire keys**: Use `camelCase` for cross-process JSON contracts (`providerId`, `defaultModel`, `remainingPercent`, `displayName`, `sessionId`, `settleMs`) so payloads match cleanly across Rust, TypeScript, and Python.
- **Canonical session propagation**: Public request/event/result types use one field name — `session_id` (`sessionId` in TypeScript). Each adapter maps it to the transport requirement internally: CLI adapters forward it as resume flags (`--resume` / `resume` / `--session`), while HTTP `custom` sends it as the `X-Session-Id` header when non-empty.
- **OpenCode**: Model discovery lists active chat models under `opencode/`. To continue a chat, save the CLI session ID from `SessionStarted` or the turn result and pass it back on the next turn. A new model or effort can be passed independently of the session. A new turn must report its OpenCode session ID. On resume, the adapter retains the requested ID if the CLI omits it and reports an error if the CLI returns a different ID.
- **Antigravity**: Model discovery uses `agy models` for the active account and groups the listed effort variants under their base model. A conversation ID from the CLI can be passed on the next turn independently of model or effort. The adapter uses `--conversation` to resume; it retains the requested ID if the CLI omits it and reports an error if the CLI returns a different ID.
- **Codex**: Model discovery lists visible entries from the CLI model catalog. Save the CLI `thread_id` as the SDK session ID. Pass it on the next turn to use `codex exec resume`; model and effort can be selected separately. On resume, the adapter retains the requested ID if the CLI omits it and reports an error if the CLI returns a different ID.
- **Canonical `AgentClient` API contract** (`snake_case` in Rust/Python $\leftrightarrow$ `camelCase` in TypeScript/JS):
  - Provider discovery & readiness: `provider`, `inspect_provider` / `inspectProvider`, `list_providers` / `listProviders`, `list_models` / `listModels`, `inspect_quota` / `inspectQuota`
  - External MCP config management (single `.mcp.json` `{ "mcpServers": { ... } }` format across 16 CLI/IDE/App targets; `install_mcp_server` / `installMcpServer` overwrites matching keys and returns `McpInstallResult` `{ installed, overwritten, warning }`): `list_mcp_agents` / `listMcpAgents`, `has_mcp_server` / `hasMcpServer`, `install_mcp_server` / `installMcpServer`, `uninstall_mcp_server` / `uninstallMcpServer`
  - Execution & streaming (all return unified `AgentTurnResult` with guaranteed `session_id` / `sessionId`):
    - `complete_json` / `completeJson`
    - `stream_llm` / `streamLlm`, `run_llm` / `runLlm` (OpenAI-compatible `custom` SSE + native `AgentToolExecutor`)
    - `execute_turn` / `executeTurn`, `run_turn` / `runTurn` (CLI turns reading configured MCP servers)
  - Session console: `console` (`AgentConsole` per-client instance, or `AgentConsoleService` singleton)

## 5. Checklist for Adding a New Language Package

1. Create `packages/<lang>/` with `README.md`, toolchain manifest, `src/providers/`, `src/mcp_agents.*`, and `tests/`.
2. Mirror the canonical IDs, defaults, and strict lookup behavior from [crate Rust ở gốc](../Cargo.toml).
3. Add unit tests verifying provider lookup rejection on unknown IDs, MCP config formatting, and quota helpers.
4. Register the new package in the root [README.md](../README.md) table.
