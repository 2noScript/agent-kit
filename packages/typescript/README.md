# @2noscript/agent-kit (TypeScript / Bun)

TypeScript SDK built for **Bun**, mirroring the unified `agent-kit` surface: CLI/HTTP `AgentProvider` adapters, SSE chat streaming + native tool calling, per-session `AgentConsole`, `human-input` planners, and `mcp-agents` config registration.

## Development

```bash
bun test
bun run build
```

## Examples

### 1. Inspect a provider & run a local CLI turn

```ts
import { AgentClient, type AgentProviderConfig } from '@2noscript/agent-kit'

const client = new AgentClient('my-app')
const cliCfg: AgentProviderConfig = {
  provider: 'claude-code',
  baseUrl: '',
  model: '',
  effort: '',
  apiKey: '',
  maxSteps: 12,
  autoApproveTools: false,
}

const status = await client.inspectProvider('claude-code', cliCfg)
console.log(status.id, status.authState, status.statusDetail)

const result = await client.runTurn('claude-code', {
  prompt: 'Summarize the project structure.',
})
console.log(result.answer)
```

### 2. Direct HTTP LLM (OpenAI-compatible `custom` + SSE + native tool calling)

```ts
import {
  AgentClient,
  type AgentProviderConfig,
  type AgentStreamEvent,
  type AgentToolExecutor,
  type AgentTurnResult,
} from '@2noscript/agent-kit'

const client = new AgentClient('my-app')
const cfg: AgentProviderConfig = {
  provider: 'custom',
  baseUrl: 'https://api.openai.com/v1',
  model: 'gpt-4o-mini',
  effort: '',
  apiKey: process.env.OPENAI_API_KEY ?? '',
  maxSteps: 12,
  autoApproveTools: true,
}

const weatherTool: AgentToolExecutor = {
  async executeTool(call) {
    const city = String(call.arguments.city ?? 'unknown')
    return `31C sunny in ${city}`
  },
}

const req = {
  messages: [{ role: 'user' as const, content: 'Weather in Hanoi?' }],
  tools: [
    {
      name: 'get_weather',
      description: 'Get city weather',
      parameters: {
        type: 'object',
        properties: { city: { type: 'string' } },
        required: ['city'],
      },
    },
  ],
  systemContext: 'Be concise.',
  maxToolRounds: 4,
}

// Returns unified AgentTurnResult (always includes non-empty sessionId + messages).
// Use `await client.runLlm(cfg, req, weatherTool)` for non-streaming calls.
const result: AgentTurnResult = await client.streamLlm(cfg, req, weatherTool, (ev: AgentStreamEvent) => {
  if (ev.type === 'answer_delta') process.stdout.write(ev.text)
})
console.log(`\nSession: ${result.sessionId} | Final: ${result.answer}`)
```

### 3. Isolated per-session console & global console

```ts
import { AgentClient, AgentConsoleService } from '@2noscript/agent-kit'

const client = new AgentClient('my-app')
// Each AgentClient owns an isolated AgentConsole by default:
client.console.reportProgress('Syncing', 1, 2)
// Or share the process-wide singleton via AgentConsoleService:
AgentConsoleService.reportProgress('Global ready', 1, 1)
```

### 4. MCP client registration & humanized input

```ts
import { AgentClient, planHumanTyping } from '@2noscript/agent-kit'

const client = new AgentClient('my-app')
const mcpAgents = client.listMcpAgents()
console.log('Detected MCP clients:', mcpAgents.length)

if (!client.hasMcpServer('claude-code', 'my-app')) {
  const result = client.installMcpServer('claude-code', {
    mcpServers: {
      'my-app': { url: 'http://127.0.0.1:4100/mcp/token' },
    },
  })
  if (result.warning) console.warn(result.warning)
}

const keystrokes = planHumanTyping('hello', 75)
console.log('Planned keystrokes:', keystrokes.length)
```
