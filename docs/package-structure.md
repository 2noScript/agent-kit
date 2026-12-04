# Package Directory Standard

The root Rust crate provides `AgentClient` and the managed chat API. External applications can use the generated SDKs or the [CLI contract](cli-api.md).

See the [library build guide](library-bindings.md) for the Rust-only source layout and generated Python and TypeScript packages.

## 1. Repository Layout

```text
agent-kit/
├── Cargo.toml                 # Rust library and agkit binary
├── agkit.sh                   # Development launcher
├── src/
│   ├── catalog.json           # Canonical catalog embedded at build time
│   ├── lib.rs                 # Rust library exports
│   ├── main.rs                # CLI entry point
│   ├── cli.rs                 # Argument parsing
│   ├── managed/               # Shared chat, SDK types, steering and SQLite sessions
│   ├── api/                   # Command handlers and the SDK JSON protocol
│   ├── protocol.rs            # CLI requests, results, and events
│   ├── output.rs              # Text and JSON output
│   ├── mcp_agents.rs          # MCP client configuration
│   └── providers/             # Provider registry, shared types, and adapters
├── migrations/                # SQLite schema migrations
├── bindings/typescript/       # npm configuration for generated bindings
├── xtask/                     # SDK build and smoke-test commands
├── tests/                     # Rust and CLI integration tests
├── scripts/test-fixtures/     # Provider CLI fixtures used by Rust tests
└── docs/                      # CLI contract and Rust library documentation
```

## 2. Module Boundaries

- Keep CLI parsing and rendering in the CLI layer. SDK bindings expose the same core operations to application code. The core owns session storage and provider selection. Both entry points use the same data directory by default.
- Keep each provider in its own directory under `src/providers/adapters/`, with a `mod.rs` entry point. Keep provider-specific flags, configuration, event parsing, and cancellation in that directory.
- Use `gemini/` for provider ID `gemini-cli` and `grok/` for provider ID `grok-cli`.
- Edit [src/catalog.json](../src/catalog.json) for provider IDs, binaries, OS paths, and MCP targets. Rust embeds this file directly.
- Use `snake_case` for Rust module filenames and lower-case directory names.

## 3. Shared Canonical Rules

- **Canonical provider IDs (zero aliases, zero cross-provider fallback)**:
  - External CLIs: `claude-code`, `codex`, `antigravity`, `opencode`, `gemini-cli`, `grok-cli`
  - Built-in HTTP LLM (`builtin_http`, OpenAI-compatible): `custom`
  - Lookup must fail fast with a clear error when given an unknown provider ID.
- **Canonical MCP client IDs**:
  - `claude-desktop`, `claude-code`, `cursor`, `vscode`, `zed`, `cline-cli`, `cline`, `codex`, `gemini-cli`, `github-copilot-cli`, `goose`, `antigravity`, `agy`, `opencode`, `grok-cli`, `mcporter`
- **Serialized wire keys**: Use `camelCase` for cross-process JSON contracts (`providerId`, `defaultModel`, `remainingPercent`, `displayName`, `sessionId`, `settleMs`).
- **Canonical session propagation**: Public request/event/result types use one field name — `session_id` (serialized as `sessionId`). Each adapter maps it to the transport requirement internally: CLI adapters forward it as resume flags (`--resume` / `resume` / `--session`), while HTTP `custom` sends it as the `X-Session-Id` header when non-empty.
- **OpenCode**: Model discovery lists active chat models under `opencode/`. To continue a chat, save the CLI session ID from `SessionStarted` or the turn result and pass it back on the next turn. A new model or effort can be passed independently of the session. A new turn must report its OpenCode session ID. On resume, the adapter retains the requested ID if the CLI omits it and reports an error if the CLI returns a different ID.
- **Antigravity**: Model discovery uses `agy models` for the active account and groups the listed effort variants under their base model. A conversation ID from the CLI can be passed on the next turn independently of model or effort. The adapter uses `--conversation` to resume; it retains the requested ID if the CLI omits it and reports an error if the CLI returns a different ID.
- **Codex**: Model discovery lists visible entries from the CLI model catalog. Save the CLI `thread_id` as the SDK session ID. Pass it on the next turn to use `codex exec resume`; model and effort can be selected separately. On resume, the adapter retains the requested ID if the CLI omits it and reports an error if the CLI returns a different ID.
- **Canonical `AgentClient` API contract**:
  - Provider discovery & readiness: `provider`, `inspect_provider` / `inspectProvider`, `list_providers` / `listProviders`, `list_models` / `listModels`, `inspect_quota` / `inspectQuota`
  - External MCP config management (single `.mcp.json` `{ "mcpServers": { ... } }` format across 16 CLI/IDE/App targets; the Rust `install_mcp_server` method overwrites matching keys and returns `McpInstallResult` `{ installed, overwritten, warning }`): `list_mcp_agents`, `has_mcp_server`, `install_mcp_server`, `uninstall_mcp_server`
  - Execution & streaming (all return unified `AgentTurnResult` with guaranteed `session_id` / `sessionId`):
    - `complete_json`
    - `stream_llm`, `run_llm` (OpenAI-compatible `custom` SSE + native `AgentToolExecutor`)
    - `execute_turn`, `run_turn` (CLI turns reading configured MCP servers)
  - Session console: `console` (`AgentConsole` per-client instance, or `AgentConsoleService` singleton)
