# agent-kit

`agkit` runs chat turns across local agent CLIs. Reuse one session ID when
switching providers or models.

```mermaid
---
config:
  flowchart:
    nodeSpacing: 24
    rankSpacing: 32
---
flowchart LR
    accTitle: agkit chat flow
    accDescr: agkit uses one session ID across local agent CLIs and stores chat history in SQLite.

    Client("Terminal or app") <-->|Text / JSONL| CLI

    subgraph Kit["<span style='font-size:24px;font-weight:700;line-height:1.25'>agkit</span>"]
        CLI("CLI interface") <--> Sessions("Session manager<br/>One agkit session ID")
        Sessions <--> Adapters("Provider adapters")
        Sessions <--> Store[("Local SQLite<br/>Chat history")]
    end

    Adapters <-->|One per turn| Agents

    subgraph Agents["Local agent CLIs"]
        direction TB
        Codex("Codex") ~~~ OpenCode("OpenCode") ~~~ Agy("Antigravity (agy)") ~~~ More("… more via Rust library")
    end

    classDef entry fill:#E0F2FE,stroke:#0284C7,color:#0C4A6E
    classDef layer fill:#EFF6FF,stroke:#60A5FA,color:#172554
    classDef session fill:#1E3A8A,stroke:#60A5FA,color:#FFFFFF,stroke-width:2px
    classDef storage fill:#ECFDF5,stroke:#10B981,color:#064E3B
    classDef provider fill:#F5F3FF,stroke:#A78BFA,color:#4C1D95
    classDef more fill:#F8FAFC,stroke:#94A3B8,stroke-dasharray:4 3,color:#334155
    class Client entry
    class CLI,Adapters layer
    class Sessions session
    class Store storage
    class Codex,OpenCode,Agy provider
    class More more
    style Kit fill:none,stroke:#94A3B8,stroke-width:1px
    style Agents fill:none,stroke:#A78BFA,stroke-width:1px
    linkStyle 0,1,2,3,4 stroke:#64748B,stroke-width:1.5px
```

## Install

### macOS via Homebrew

`agkit` is published in the [project's Homebrew tap](https://github.com/2noScript/homebrew-agent-kit).
Use the fully qualified formula name to install it.

```sh
brew install 2noScript/agent-kit/agkit
```

To find the formula with `brew search` before installing, add the tap and trust
the `agkit` formula.

```sh
brew tap 2noScript/agent-kit
brew trust --formula 2noScript/agent-kit/agkit
brew search 2noScript/agent-kit/agkit
```

### Linux via tarball

Download the Linux x64 or ARM64 `.tar.gz` and `SHA256SUMS` from the
[latest release](https://github.com/2noScript/agent-kit/releases/latest).
Verify the archive with `sha256sum --ignore-missing -c SHA256SUMS`, then extract
it and run the following in the extracted directory.

```sh
install -Dm755 agkit "$HOME/.local/bin/agkit"
```

Add `$HOME/.local/bin` to your `PATH` if needed.

### Windows

#### ZIP

Download the Windows x64 `.zip` and `SHA256SUMS` from the
[latest release](https://github.com/2noScript/agent-kit/releases/latest).
Compare the hash from `Get-FileHash -Algorithm SHA256 <zip-file>` with
`SHA256SUMS`, then extract the archive and open PowerShell in that directory.

```powershell
.\agkit.exe --version
```

Add the extracted directory to your `PATH` to run `agkit` from any terminal.

#### WinGet

The [WinGet submission](https://github.com/microsoft/winget-pkgs/pull/496070)
is pending. Once the package appears in the `winget` source, install it with:

```powershell
winget install --id 2noScript.Agkit --exact --source winget
```

## Development quick start

Install Rust and your provider CLI, then sign in to the provider. Run these
commands from the repository root. `agkit.sh` rebuilds the debug binary when
the source changes.

```sh
./agkit.sh -v
./agkit.sh chat --help
./agkit.sh chat -p codex -m "<model-id>" "Remember cedar."
```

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

Output is readable text by default. Use `--json` to receive `status`, `code`,
`message`, and `data`. Chat accepts one JSON request on stdin and returns one
response per line.

```sh
printf '%s\n' '{"providerId":"codex","prompt":"Remember cedar."}' | agkit --json chat
```

Use `data.sessionId` from the `completed` event in later requests. See the
[CLI API reference](docs/cli-api.md) for all flags, events, and exit codes.

## Build from source

With Rust installed, run the following from the repository root.

```sh
cargo build --release --locked --bin agkit
./target/release/agkit --help
```

Dual-licensed under [MIT or Apache-2.0](LICENSE).
