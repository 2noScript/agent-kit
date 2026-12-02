# @2noscript/agent-kit (TypeScript / Bun)

TypeScript package built for **Bun**, exporting canonical `agent-kit` provider contracts, strict provider metadata lookup (`PROVIDER_CATALOG`, `getProviderMetadata`), quota exhaustion detection (`detectQuotaExhaustionSnapshot`), and MCP client configuration helpers (`mcp_agents`).

## Development

```bash
bun test
bun run build
```

## Usage

```ts
import {
  detectQuotaExhaustionSnapshot,
  getProviderMetadata,
  listMcpAgents,
  upsertTomlMcpSection,
} from '@2noscript/agent-kit'

const meta = getProviderMetadata('grok-cli')
console.log(meta.defaultModel) // "grok-4.6"

const toml = upsertTomlMcpSection('grok-cli', '', 'my-app', 'http://127.0.0.1:4100/mcp/token')
const agents = listMcpAgents('my-app')
const exhausted = detectQuotaExhaustionSnapshot('grok', 'grok-3', 'provider_api', '429 rate limit')
```
