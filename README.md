# agent-kit

Multi-language monorepo for unifying **local AI CLI agents**, **direct HTTP LLM APIs**, **MCP client registration**, **human-in-the-loop coordination**, and **humanized input planning**.

## Packages

| Package | Path | Description |
| --- | --- | --- |
| Rust crate (`agent-kit`) | [packages/rust](packages/rust) | Full `AgentClient` harness, CLI/HTTP adapters, `AgentToolHost` loop, `console`, `human_input`, `mcp_agents` |
| TypeScript SDK (`@2noscript/agent-kit`) | [packages/typescript](packages/typescript) | Shared canonical contracts, strict provider metadata catalog, quota heuristics, MCP config registration |
| Python SDK (`agent-kit`) | [packages/python](packages/python) | Shared canonical dataclasses, strict provider metadata catalog, quota heuristics, MCP config registration |

## Supported Providers

- **External CLIs (`external_cli`)**: `claude-code`, `codex`, `antigravity`, `opencode`, `gemini-cli`, `grok-cli`
- **Direct HTTP APIs (`builtin_http`)**: `openai`, `anthropic`, `gemini`, `grok`, `custom`
- **MCP Clients (`mcp_agents`)**: `claude-desktop`, `claude-code`, `cursor`, `vscode`, `zed`, `cline-cli`, `cline`, `codex`, `gemini-cli`, `github-copilot-cli`, `goose`, `antigravity`, `opencode`, `grok-cli`, `mcporter`

## Documentation

- [Package Directory Standard](docs/package-structure.md) — unified directory layout, naming rules, and checklist for adding new language packages.

## License

Dual-licensed under `MIT OR Apache-2.0`. See [packages/rust/Cargo.toml](packages/rust/Cargo.toml).
