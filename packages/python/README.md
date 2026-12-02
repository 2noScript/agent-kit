# agent-kit (Python / uv)

Python SDK managed with **uv**, providing canonical `agent-kit` dataclasses, strict provider metadata lookup (`PROVIDER_CATALOG`, `get_provider_metadata`), quota exhaustion detection (`detect_quota_exhaustion_snapshot`), and MCP client configuration helpers (`mcp_agents`).

## Development

```bash
uv run python -m unittest discover -s tests -v
```

## Usage

```python
from agent_kit import (
    detect_quota_exhaustion_snapshot,
    get_provider_metadata,
    upsert_toml_mcp_section,
)

meta = get_provider_metadata("grok-cli")
print(meta.default_model)  # "grok-4.6"

toml = upsert_toml_mcp_section("grok-cli", "", "my-app", "http://127.0.0.1:4100/mcp/token")
snap = detect_quota_exhaustion_snapshot("grok", "grok-3", "provider_api", "429 rate limit")
```
