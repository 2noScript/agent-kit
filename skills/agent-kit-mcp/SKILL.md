---
name: agent-kit-mcp
description: Discover local AI coding clients and register, check, overwrite, or uninstall MCP servers across 15 supported tools using agent-kit's mcp_agents API.
---

# agent-kit MCP Registration Guide

Use `AgentClient`'s MCP helpers to detect local AI IDEs/CLIs and write your app's MCP server configuration in their native format (JSON, JSONC, TOML, or YAML) without hand-rolling config parsers.

## 1. Supported Target Client IDs

All canonical MCP agent IDs are defined in `specs/catalog.json`:
`claude-desktop`, `claude-code`, `cursor`, `vscode`, `zed`, `cline-cli`, `cline`, `codex`, `gemini-cli`, `github-copilot-cli`, `goose`, `antigravity`, `opencode`, `grok-cli`, `mcporter`.

Never invent aliases—unknown client IDs fail fast (`AgentErrorCode::NotFound` in Rust; descriptive errors in TS/Python).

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

## 3. Lifecycle Methods on `AgentClient`

| Action | Rust | TypeScript | Python |
| --- | --- | --- | --- |
| List detected clients & connection status | `client.list_mcp_agents()` | `client.listMcpAgents()` | `client.list_mcp_agents()` |
| Check if a server key is installed | `client.has_mcp_server(agent_id, Some("my-app"))` | `client.hasMcpServer(agentId, 'my-app')` | `client.has_mcp_server(agent_id, "my-app")` |
| Install or overwrite server entry | `client.install_mcp_server(agent_id, &cfg)` | `client.installMcpServer(agentId, cfg)` | `client.install_mcp_server(agent_id, cfg)` |
| Remove a server entry | `client.uninstall_mcp_server(agent_id, Some("my-app"))` | `client.uninstallMcpServer(agentId, 'my-app')` | `client.uninstall_mcp_server(agent_id, "my-app")` |

## 4. Handling Overwrites & Errors

- **`McpInstallResult`**:
  - `installed`: all server names written from `mcpServers`
  - `overwritten`: server names that already existed and were overwritten
  - `warning`: human-readable warning when `overwritten` is non-empty — surface this to the user or logs instead of ignoring silently
- **Fail-fast validation**: Passing a non-`mcpServers` object or empty server name fails immediately with an invalid-request error.
