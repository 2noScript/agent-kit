# agent-kit

Multi-language monorepo for unifying **local AI CLI agents**, **direct HTTP LLM APIs**, **MCP client registration**, **human-in-the-loop coordination**, and **humanized input planning**.

## agkit CLI

During development, use `./agkit.sh` to run the CLI. Cargo rebuilds the debug
binary when the source changes.

```sh
./agkit.sh -v
./agkit.sh chat --help
./agkit.sh chat -p codex -m "<model-id>" --data-dir ./target/agkit-dev-data "Remember cedar."
```

Build the Rust executable from the repository root:

```sh
cargo build --release --locked --bin agkit
target/release/agkit --help
target/release/agkit chat --provider codex --model "<model-id>" "Tell me what we discussed."
```

When passing a prompt on the command line, both `--provider` (`-p`) and
`--model` (`-m`) are required. Use a model ID supported by the selected provider.

An app calls `agkit chat`, writes one JSON request to stdin and closes stdin.
Stdout is JSONL. An `answer_delta` event contains the answer accumulated so far.
Each application request ends with a `completed` event containing `sessionId`
and `answer`, or a `failed` event containing `code` and `message`. The exit
code is 0 for success, 1 for a failed request, 2 for CLI usage errors, or 130
for a cancelled request. CLI help and diagnostics are separate from chat events.

```sh
printf '%s\n' '{"providerId":"codex","prompt":"Remember the word cedar."}' | agkit chat
printf '%s\n' '{"sessionId":"<id from completed>","providerId":"opencode","model":"opencode/mimo-v2.6-flash-free","prompt":"What word did I give you?"}' | agkit chat
```

Use the same `--data-dir` and provider profiles on subsequent calls. The default
store is OS-specific (`agkit` under Application Support on macOS, LOCALAPPDATA
on Windows, or XDG_DATA_HOME / ~/.local/share on other systems). Each conversation
runs at most one turn at a time. Another process waits up to 30 seconds for the
session lock. Provider CLI calls have a 300-second turn limit. The CLI returns
`context_too_large` when the full missing history cannot fit the argument
budget. See the [managed session plan](docs/cli-session-resume-plan.md).

### Calling from an existing app

For a client moving from `execute_turn` or `run_turn`, send the same provider,
model, effort, and prompt to `agkit chat`. Start without `sessionId` and store the
ID returned by `completed`, then reuse it for the next request, including after a
model or provider change. A session ID previously returned by a provider SDK
cannot be used in this field. To carry an existing conversation into a new
`agkit` session, the first prompt can include a recap. Give each app or account a
stable `--data-dir` if they need to keep their stores independent.

In Python, pass the JSON string to the child process through stdin:

```python
import json
import subprocess

request = {"providerId": "codex", "prompt": "Remember the word cedar."}
turn = subprocess.run(["agkit", "chat"], input=json.dumps(request), text=True,
                      stdout=subprocess.PIPE)
event = json.loads(turn.stdout.splitlines()[-1])
if turn.returncode != 0:
    raise RuntimeError(event["message"])
session_id = event["sessionId"]
```

The same call in Node.js:

```js
import { spawnSync } from "node:child_process";

const request = { providerId: "codex", prompt: "Remember the word cedar." };
const turn = spawnSync("agkit", ["chat"], { input: JSON.stringify(request), encoding: "utf8" });
if (turn.error) throw turn.error;
const event = JSON.parse(turn.stdout.trimEnd().split("\n").at(-1));
if (turn.status !== 0) throw new Error(event.message);
const sessionId = event.sessionId;
```

For streaming, use `subprocess.Popen` or Node's `spawn`, close stdin after
writing the request, and parse one JSON event per stdout line.

## Packages

| Package | Path | Description |
| --- | --- | --- |
| Rust crate (`agent-kit`) | [Rust library](docs/rust-library.md) | Full `AgentClient` harness, CLI/HTTP adapters, `console`, `human_input`, `mcp_agents` |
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

## Skills (AI Agent Setup)

This repository includes ready-to-use `SKILL.md` guides under [`skills/`](skills) so AI coding assistants (Claude Code, Codex, Antigravity, Cursor, Gemini CLI, OpenCode) can install and integrate `agent-kit` correctly:

- [skills/agent-kit](skills/agent-kit/SKILL.md) — SDK installation, `AgentClient` API, canonical provider IDs, sessions, and `AgentError` handling.
- [skills/agent-kit-mcp](skills/agent-kit-mcp/SKILL.md) — discovering MCP clients and registering `.mcp.json` servers across 15 targets.
- [skills/agent-kit-contributing](skills/agent-kit-contributing/SKILL.md) — keeping Rust/TS/Python packages symmetric, syncing `specs/catalog.json`, and running tests.

## Documentation

- [agkit CLI API](docs/cli-api.md) — commands, flags, JSONL events, and exit codes.
- [Package Directory Standard](docs/package-structure.md) — unified directory layout, naming rules, and checklist for adding new language packages.

## License

Dual-licensed under [MIT](LICENSE) OR [Apache-2.0](LICENSE).
