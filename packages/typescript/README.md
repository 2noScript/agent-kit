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
  upsertTomlMcpSection,
} from '@2noscript/agent-kit'

const client = new AgentClient('my-app')
const providers = await client.listProviders({
  provider: 'claude-code',
  baseUrl: '',
  model: '',
  effort: '',
  apiKey: '',
  maxSteps: 12,
  autoApproveTools: false,
})

const grok = client.provider('grok-cli')
const toml = upsertTomlMcpSection('grok-cli', '', 'my-app', 'http://127.0.0.1:4100/mcp/token')
const keystrokes = planHumanTyping('hello', 75)
AgentConsoleService.reportProgress('Ready', 1, 1)
```
