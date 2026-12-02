import { describe, expect, test } from 'bun:test'
import {
  MCP_AGENT_SPECS,
  configPathFor,
  detectQuotaExhaustionSnapshot,
  getProviderMetadata,
  upsertTomlMcpSection,
} from '../src/index'

describe('agent-kit TypeScript SDK', () => {
  test('resolves canonical providers and throws on unknown without fallback', () => {
    expect(getProviderMetadata('grok-cli').defaultModel).toBe('grok-4.6')
    expect(getProviderMetadata('grok').defaultBaseUrl).toBe('https://api.x.ai/v1')
    expect(() => getProviderMetadata('unknown-agent')).toThrow('Unknown agent provider')
  })

  test('generates grok-cli and codex TOML MCP blocks cleanly', () => {
    const grokToml = upsertTomlMcpSection('grok-cli', '', 'my-app', 'http://127.0.0.1:4100/mcp/t')
    expect(grokToml).toContain('[mcp_servers.my-app]')
    expect(grokToml).toContain('enabled = true')
    expect(grokToml).not.toContain('type = "http"')

    const codexToml = upsertTomlMcpSection('codex', '', 'my-app', 'http://127.0.0.1:4100/mcp/t')
    expect(codexToml).toContain('type = "http"')
  })

  test('registers grok-cli in MCP_AGENT_SPECS and configPathFor', () => {
    expect(MCP_AGENT_SPECS.some((s) => s.id === 'grok-cli')).toBe(true)
    expect(configPathFor('grok-cli')?.endsWith('config.toml')).toBe(true)
  })

  test('detects rate limit exhaustion cleanly', () => {
    const snap = detectQuotaExhaustionSnapshot('grok', 'grok-3', 'provider_api', 'HTTP 429 rate limit exceeded')
    expect(snap?.status).toBe('exhausted')
    expect(snap?.remainingPercent).toBe(0)
  })
})
