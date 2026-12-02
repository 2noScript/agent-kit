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
    get_provider_metadata,
    plan_human_typing,
    upsert_toml_mcp_section,
)

client = AgentClient("my-app")
providers = client.list_providers(AgentProviderConfig(provider="claude-code"))

meta = get_provider_metadata("grok-cli")
toml = upsert_toml_mcp_section("grok-cli", "", "my-app", "http://127.0.0.1:4100/mcp/token")
keystrokes = plan_human_typing("hello", 75.0)
AgentConsoleService.report_progress("Ready", 1, 1)
```
