# agent-kit

`agkit` runs chat turns across local agent CLIs. Reuse one session ID when
switching providers or models.

## Quick start

With Rust and your provider CLI installed, run from the repository root.
`agkit.sh` rebuilds the debug binary when the source changes.

```sh
./agkit.sh -v
./agkit.sh chat --help
./agkit.sh chat -p codex -m "<model-id>" "Remember cedar."
```

Pass both `-p` and `-m` when entering a prompt on the command line. To
continue a chat, pass `--session-id <id>` using the ID from `completed`.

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

## JSON input

Send one JSON request through stdin. The CLI prints one JSON event per line.

```sh
printf '%s\n' '{"providerId":"codex","prompt":"Remember cedar."}' | ./agkit.sh chat
```

Use `sessionId` from the `completed` event in later requests. See the
[CLI API reference](docs/cli-api.md) for all flags, events, and exit codes.

## Release binary

```sh
cargo build --release --locked --bin agkit
./target/release/agkit --help
```

Dual-licensed under [MIT or Apache-2.0](LICENSE).
