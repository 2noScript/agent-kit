---
name: agent-kit-mcp
description: Discover local AI coding clients and register, check, overwrite, or uninstall MCP servers across 16 supported tools using agent-kit's mcp_agents API.
---

# agent-kit MCP Registration Guide

Use `agkit mcp` or the Rust `AgentClient` MCP methods to detect local clients and write their native configuration.

## 1. Supported Target Client IDs

All canonical MCP agent IDs are defined in `src/catalog.json`:
`claude-desktop`, `claude-code`, `cursor`, `vscode`, `zed`, `cline-cli`, `cline`, `codex`, `gemini-cli`, `github-copilot-cli`, `goose`, `antigravity`, `agy`, `opencode`, `grok-cli`, `mcporter`.

Use `agy` for Antigravity CLI and `antigravity` for Antigravity Editor. The CLI rejects unknown IDs.

## 2. Standard Input Schema (`.mcp.json`)

Pass a single standard JSON object shaped `{ "mcpServers": { "<server-name>": ... } }` regardless of the client's underlying config format. Both HTTP and Stdio transports are supported:

```json
{
  "mcpServers": {
    "my-app": {
      "url": "http://127.0.0.1:4100/mcp/token",
      "headers": {
        "Authorization": "Bearer optional-token"
      }
    },
    "playwright": {
      "command": "npx",
      "args": ["-y", "@playwright/mcp@latest"],
      "env": {
        "HEADLESS": "1"
      }
    }
  }
}
```

## 3. CLI and Rust Commands

```sh
agkit mcp list
agkit --json mcp status -t codex -n my-app
agkit mcp install -t codex -f .mcp.json
agkit mcp remove -t codex -n my-app
```

Use `--json-input` to read the configuration from stdin and `--replace` to overwrite a conflicting entry.

| Action | Rust |
| --- | --- |
| List detected clients & connection status | `client.list_mcp_agents()` |
| Check if a server key is installed | `client.has_mcp_server(agent_id, Some("my-app"))` |
| Install or overwrite server entry | `client.install_mcp_server(agent_id, &cfg)` |
| Remove a server entry | `client.uninstall_mcp_server(agent_id, Some("my-app"))` |

## 4. Handling Overwrites & Errors

- **`McpInstallResult`**:
  - `installed`: all server names written from `mcpServers`
  - `overwritten`: server names that already existed and were overwritten
  - `warning`: human-readable warning when `overwritten` is non-empty — surface this to the user or logs instead of ignoring silently
- **Fail-fast validation**: Passing a non-`mcpServers` object or empty server name fails immediately with an invalid-request error.
