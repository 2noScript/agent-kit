# agent-kit (Python / uv)

Python SDK managed with **uv**, mirroring the unified `agent-kit` surface: CLI/HTTP `AgentProvider` adapters, SSE chat streaming + native tool calling, per-session `AgentConsole`, `human_input` planners, and `mcp_agents` config registration.

## Development

```bash
uv run python -m unittest discover -s tests -v
```

## Examples

### 1. Inspect a provider & run a local CLI turn

```python
from agent_kit import AgentClient, AgentProviderConfig, AgentTurnRequest

client = AgentClient("my-app")
cli_cfg = AgentProviderConfig(provider="claude-code")

status = client.inspect_provider("claude-code", cli_cfg)
print(status.id, status.auth_state, status.status_detail)

result = client.run_turn("claude-code", AgentTurnRequest("Summarize the project structure."))
print(result.answer)
```

### 2. Direct HTTP LLM (OpenAI-compatible `custom` + SSE + native tool calling)

```python
import os
from agent_kit import (
    AgentClient,
    AgentLlmMessage,
    AgentLlmRequest,
    AgentProviderConfig,
    AgentStreamEvent,
    AgentToolCall,
    AgentToolDefinition,
    AgentTurnResult,
    AnswerDeltaEvent,
)


class WeatherTool:
    def execute_tool(self, call: AgentToolCall) -> str:
        city = str(call.arguments.get("city", "unknown"))
        return f"31C sunny in {city}"


client = AgentClient("my-app")
cfg = AgentProviderConfig(
    provider="custom",
    base_url="https://api.openai.com/v1",
    model="gpt-4o-mini",
    api_key=os.environ.get("OPENAI_API_KEY", ""),
)

req = AgentLlmRequest(
    messages=[AgentLlmMessage.user("Weather in Hanoi?")],
    tools=[
        AgentToolDefinition(
            name="get_weather",
            description="Get city weather",
            parameters={
                "type": "object",
                "properties": {"city": {"type": "string"}},
                "required": ["city"],
            },
        )
    ],
    system_context="Be concise.",
    max_tool_rounds=4,
)


def on_event(ev: AgentStreamEvent) -> None:
    if isinstance(ev, AnswerDeltaEvent):
        print(ev.text, end="", flush=True)


# Returns unified AgentTurnResult (always includes non-empty session_id + messages).
# Use `client.run_llm(cfg, req, tool_executor=WeatherTool())` for non-streaming calls.
result: AgentTurnResult = client.stream_llm(cfg, req, on_event, tool_executor=WeatherTool())
print(f"\nSession: {result.session_id} | Final: {result.answer}")
```

### 3. Isolated per-session console & global console

```python
from agent_kit import AgentClient, AgentConsoleService

client = AgentClient("my-app")
# Each AgentClient owns an isolated AgentConsole by default:
client.console.report_progress("Syncing", 1, 2)
# Or share the process-wide singleton via AgentConsoleService:
AgentConsoleService.report_progress("Global ready", 1, 1)
```

### 4. MCP client registration & humanized input

```python
from agent_kit import AgentClient, plan_human_typing

client = AgentClient("my-app")
mcp_agents = client.list_mcp_agents()
print("Detected MCP clients:", len(mcp_agents))

if not client.has_mcp_server("claude-code", "my-app"):
    result = client.install_mcp_server(
        "claude-code",
        {
            "mcpServers": {
                "my-app": {"url": "http://127.0.0.1:4100/mcp/token"},
            }
        },
    )
    if result.warning:
        print("Warning:", result.warning)

keystrokes = plan_human_typing("hello", 75.0)
print("Planned keystrokes:", len(keystrokes))
```
