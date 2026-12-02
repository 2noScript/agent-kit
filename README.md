# agent-kit

Multi-language monorepo for unifying **local AI CLI agents**, **direct HTTP LLM APIs**, **MCP client registration**, **human-in-the-loop coordination**, and **humanized input planning**.

## Packages

| Package | Path | Description |
| --- | --- | --- |
| Rust crate (`agent-kit`) | [packages/rust](packages/rust) | Full `AgentClient` harness, CLI/HTTP adapters, `AgentToolHost` loop, `console`, `human_input`, `mcp_agents` |
| TypeScript SDK (`@2noscript/agent-kit`) | [packages/typescript](packages/typescript) | Unified `AgentClient`, Bun CLI/HTTP adapters, `AgentConsoleService`, `human-input`, `mcp-agents` |
| Python SDK (`agent-kit`) | [packages/python](packages/python) | Unified `AgentClient`, uv CLI/HTTP adapters, `AgentConsoleService`, `human_input`, `mcp_agents` |

## Supported Providers

### External CLIs (`external_cli`)

| Logo | Name | ID |
| :---: | --- | --- |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/claude-code.png" width="20" height="20" alt="Claude Code" /> | Claude Code | `claude-code` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/codex.png" width="20" height="20" alt="Codex" /> | Codex | `codex` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/antigravity.png" width="20" height="20" alt="Antigravity" /> | Antigravity | `antigravity` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/opencode.png" width="20" height="20" alt="OpenCode" /> | OpenCode | `opencode` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/gemini-cli.png" width="20" height="20" alt="Gemini CLI" /> | Gemini CLI | `gemini-cli` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/grok-cli.png" width="20" height="20" alt="Grok CLI" /> | Grok CLI | `grok-cli` |

### Direct HTTP APIs (`builtin_http`)

| Logo | Name | ID |
| :---: | --- | --- |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/openai.png" width="20" height="20" alt="OpenAI API" /> | OpenAI API | `openai` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/anthropic.png" width="20" height="20" alt="Anthropic API" /> | Anthropic API | `anthropic` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/gemini.png" width="20" height="20" alt="Google Gemini API" /> | Google Gemini API | `gemini` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/grok.png" width="20" height="20" alt="xAI Grok API" /> | xAI Grok API | `grok` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/custom.png" width="20" height="20" alt="Custom OpenAI-Compatible" /> | Custom OpenAI-Compatible | `custom` |

### MCP Clients (`mcp_agents`)

| Logo | Name | ID |
| :---: | --- | --- |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/claude-desktop.png" width="20" height="20" alt="Claude Desktop" /> | Claude Desktop | `claude-desktop` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/claude-code.png" width="20" height="20" alt="Claude Code" /> | Claude Code | `claude-code` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/cursor.png" width="20" height="20" alt="Cursor" /> | Cursor | `cursor` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/vscode.png" width="20" height="20" alt="VS Code" /> | VS Code | `vscode` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/zed.png" width="20" height="20" alt="Zed" /> | Zed | `zed` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/cline-cli.png" width="20" height="20" alt="Cline CLI" /> | Cline CLI | `cline-cli` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/cline.png" width="20" height="20" alt="Cline VSCode" /> | Cline VSCode | `cline` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/codex.png" width="20" height="20" alt="Codex" /> | Codex | `codex` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/gemini-cli.png" width="20" height="20" alt="Gemini CLI" /> | Gemini CLI | `gemini-cli` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/github-copilot-cli.png" width="20" height="20" alt="GitHub Copilot CLI" /> | GitHub Copilot CLI | `github-copilot-cli` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/goose.png" width="20" height="20" alt="Goose" /> | Goose | `goose` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/antigravity.png" width="20" height="20" alt="Antigravity" /> | Antigravity | `antigravity` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/opencode.png" width="20" height="20" alt="OpenCode" /> | OpenCode | `opencode` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/grok-cli.png" width="20" height="20" alt="Grok CLI" /> | Grok CLI | `grok-cli` |
| <img src="https://cdn.jsdelivr.net/gh/T2Bamboo/w-resources-icos@main/icos/mcporter.png" width="20" height="20" alt="MCPorter" /> | MCPorter | `mcporter` |

## Documentation

- [Package Directory Standard](docs/package-structure.md) — unified directory layout, naming rules, and checklist for adding new language packages.

## License

Dual-licensed under `MIT OR Apache-2.0`. See [packages/rust/Cargo.toml](packages/rust/Cargo.toml).
