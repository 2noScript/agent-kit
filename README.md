# agent-kit

Multi-language monorepo for unifying **local AI CLI agents**, **direct HTTP LLM APIs**, **MCP client registration**, **human-in-the-loop coordination**, and **humanized input planning**.

## Packages

| Package | Path | Runtime / Tooling | Description |
| --- | --- | --- | --- |
| Rust crate (`agent-kit`) | [packages/rust](packages/rust) | Cargo | Full `AgentClient` harness, CLI/HTTP adapters, `AgentToolHost` loop, `console`, `human_input`, `mcp_agents` |
| TypeScript SDK (`@2noscript/agent-kit`) | [packages/typescript](packages/typescript) | Bun | Shared canonical contracts, strict provider metadata catalog, quota heuristics, MCP config registration |
| Python SDK (`agent-kit`) | [packages/python](packages/python) | uv | Shared canonical dataclasses, strict provider metadata catalog, quota heuristics, MCP config registration |

## Supported Providers

- **External CLIs (`external_cli`)**: `claude-code`, `codex`, `antigravity`, `opencode`, `gemini-cli`, `grok-cli`
- **Direct HTTP APIs (`builtin_http`)**: `openai`, `anthropic`, `gemini`, `grok`, `custom`
- **MCP Clients (`mcp_agents`)**: `claude-desktop`, `claude-code`, `cursor`, `vscode`, `zed`, `cline-cli`, `cline`, `codex`, `gemini-cli`, `github-copilot-cli`, `goose`, `antigravity`, `opencode`, `grok-cli`, `mcporter`

## Quick Start

### Rust (`packages/rust`)

Add from Git in `Cargo.toml` (Cargo resolves `name = "agent-kit"` inside `packages/rust` automatically):

```toml
[dependencies]
agent-kit = { git = "https://github.com/2noScript/agent-kit", branch = "main" }
```

Run tests:

```bash
cargo test --manifest-path packages/rust/Cargo.toml --lib
```

### TypeScript (`packages/typescript`, Bun)

```bash
bun run --cwd packages/typescript test
bun run --cwd packages/typescript build
```

```ts
import { getProviderMetadata, upsertTomlMcpSection } from '@2noscript/agent-kit'

const meta = getProviderMetadata('grok-cli')
const toml = upsertTomlMcpSection('grok-cli', '', 'my-app', 'http://127.0.0.1:4100/mcp/token')
```

### Python (`packages/python`, uv)

```bash
uv run --directory packages/python python -m unittest discover -s tests -v
```

```python
from agent_kit import get_provider_metadata, upsert_toml_mcp_section

meta = get_provider_metadata("grok-cli")
toml = upsert_toml_mcp_section("grok-cli", "", "my-app", "http://127.0.0.1:4100/mcp/token")
```

## License

Dual-licensed under `MIT OR Apache-2.0`. See [packages/rust/Cargo.toml](packages/rust/Cargo.toml).
