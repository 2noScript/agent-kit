# @2noscript/agent-kit (TypeScript / Bun)

TypeScript SDK built for **Bun**, mirroring the full `agent-kit` surface: `AgentClient` facade & `runHostLoop`, CLI/HTTP `providers` + `adapters`, `AgentConsoleService`, `human-input` planners, and `mcp-agents` config registration.

## Development

```bash
bun test
bun run build
```

## Usage

```ts
import {
  AgentClient,
  AgentConsoleService,
  planHumanTyping,
} from '@2noscript/agent-kit'

const client = new AgentClient('my-app')
const status = await client.inspectProvider('claude-code', {
  provider: 'claude-code',
  baseUrl: '',
  model: '',
  effort: '',
  apiKey: '',
  maxSteps: 12,
  autoApproveTools: false,
})
console.log(status.id, status.authState)

// Simple one-shot CLI turn (or use client.executeTurn(...) for streaming events)
// const result = await client.runTurn('claude-code', { prompt: 'Summarize the project structure.' })

const mcpAgents = client.listMcpAgents()
// client.installMcpServer('cursor', 'http://127.0.0.1:4100/mcp/token')
const keystrokes = planHumanTyping('hello', 75)
AgentConsoleService.reportProgress('Ready', 1, 1)
```
