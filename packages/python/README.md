# agent-kit (Python / uv)

Python SDK managed with **uv**, mirroring the full `agent-kit` surface: `AgentClient` facade & `run_host_loop`, CLI/HTTP `providers` + `adapters`, `AgentConsoleService`, `human_input` planners, and `mcp_agents` config registration.

## Development

```bash
uv run python -m unittest discover -s tests -v
```

## Usage

```python
from agent_kit import (
    AgentClient,
    AgentConsoleService,
    AgentProviderConfig,
    AgentTurnRequest,
    plan_human_typing,
)

client = AgentClient("my-app")
status = client.inspect_provider("claude-code", AgentProviderConfig(provider="claude-code"))
print(status.id, status.auth_state)

# Simple one-shot CLI turn (or use client.execute_turn(...) for streaming events)
# result = client.run_turn("claude-code", AgentTurnRequest("Summarize the project structure."))

mcp_agents = client.list_mcp_agents()
# client.install_mcp_server("cursor", "http://127.0.0.1:4100/mcp/token")
keystrokes = plan_human_typing("hello", 75.0)
AgentConsoleService.report_progress("Ready", 1, 1)
```
