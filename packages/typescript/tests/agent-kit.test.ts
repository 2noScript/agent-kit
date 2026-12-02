import { describe, expect, test } from 'bun:test'
import {
  AgentClient,
  AgentConsoleService,
  detectQuotaExhaustionSnapshot,
  getProvider,
  installMcpServer,
  listMcpAgents,
  listProviders,
  planHumanHold,
  planHumanTyping,
  uninstallMcpServer,
  type AgentProviderConfig,
  type AgentToolHost,
  type HostLoopEvent,
  type McpAgentInfo,
} from '../src/index'
import * as rootExports from '../src/index'
import { MCP_AGENT_SPECS, configPathFor, upsertTomlMcpSection } from '../src/mcp-agents'
import { handleClaudeEvent } from '../src/providers/adapters/claude'
import {
  handleGrokEvent,
  parseGrokDefaultModelFromToml,
  parseGrokModelsOutput,
} from '../src/providers/adapters/grok-cli'
import { resolveProtocol } from '../src/providers/adapters/http/protocols'

describe('agent-kit TypeScript SDK', () => {
  test('resolves all canonical providers and rejects unknown without fallback', () => {
    for (const id of [
      'claude-code',
      'codex',
      'antigravity',
      'opencode',
      'gemini-cli',
      'grok-cli',
      'openai',
      'anthropic',
      'gemini',
      'grok',
      'custom',
    ]) {
      expect(getProvider(id).id()).toBe(id)
    }
    expect(getProvider('grok-cli').displayName()).toBe('Grok CLI')
    expect(() => getProvider('unknown-agent')).toThrow('Unknown agent provider')
    const sampleMcpInfo: McpAgentInfo = {
      id: 'grok-cli',
      displayName: 'Grok CLI',
      category: 'cli',
      connected: false,
      detected: false,
    }
    expect(sampleMcpInfo.id).toBe('grok-cli')
  })

  test('builds HTTP protocol requests and fails fast without API key', async () => {
    const cfg: AgentProviderConfig = {
      provider: 'grok',
      baseUrl: '',
      model: 'grok-3',
      effort: '',
      apiKey: 'xai-key',
      maxSteps: 5,
      autoApproveTools: true,
    }
    const grokProto = resolveProtocol('grok')
    expect(grokProto.completionRequest(cfg, 'sys', 'usr').url).toBe('https://api.x.ai/v1/chat/completions')
    expect(() => resolveProtocol('unknown-http')).toThrow('Unsupported HTTP LLM provider')

    const client = new AgentClient('test-app')
    await expect(
      client.completeJson({ ...cfg, apiKey: '  ' }, 'sys', 'usr')
    ).rejects.toThrow("API key is required for HTTP provider 'grok'")
  })

  test('parses Claude and Grok CLI streaming events cleanly', () => {
    const events: string[] = []
    const grokState = { sessionId: null as string | null, chunks: [] as string[], error: null as string | null }
    handleGrokEvent({ type: 'thought', data: 'Thinking' }, grokState, (e) => events.push(e.type))
    handleGrokEvent({ type: 'text', data: 'Hello' }, grokState, (e) => events.push(e.type))
    handleGrokEvent({ type: 'end', stopReason: 'EndTurn', sessionId: 'g-1' }, grokState, (e) => events.push(e.type))
    expect(grokState.sessionId).toBe('g-1')
    expect(grokState.chunks.join('')).toBe('Hello')
    expect(events).toEqual(['step', 'answer_delta', 'session_started'])

    expect(parseGrokDefaultModelFromToml('[models]\ndefault = "grok-4.6-beta"\n')).toBe('grok-4.6-beta')
    const models = parseGrokModelsOutput('Default model: grok-4.6\nAvailable models:\n  * grok-4.6 (default)\n  - grok-4.5\n')
    expect(models.map((m) => [m.id, m.isDefault])).toEqual([
      ['grok-4.6', true],
      ['grok-4.5', false],
    ])

    const claudeState = {
      sessionId: null as string | null,
      modelId: 'sonnet',
      startedMs: Date.now(),
      latestText: '',
      resultText: null as string | null,
      resultError: null as string | null,
    }
    handleClaudeEvent(
      { type: 'system', session_id: 'c-1' },
      claudeState,
      () => {}
    )
    expect(claudeState.sessionId).toBe('c-1')
  })

  test('generates grok-cli and codex TOML MCP blocks cleanly', () => {
    const grokToml = upsertTomlMcpSection('grok-cli', '', 'my-app', 'http://127.0.0.1:4100/mcp/t')
    expect(grokToml).toContain('[mcp_servers.my-app]')
    expect(grokToml).toContain('enabled = true')
    expect(grokToml).not.toContain('type = "http"')

    expect(MCP_AGENT_SPECS.some((s) => s.id === 'grok-cli')).toBe(true)
    expect(configPathFor('grok-cli')?.endsWith('config.toml')).toBe(true)
    expect(typeof listProviders).toBe('function')
    expect(typeof listMcpAgents).toBe('function')
    expect(typeof installMcpServer).toBe('function')
    expect(typeof uninstallMcpServer).toBe('function')
    expect('upsertTomlMcpSection' in rootExports).toBe(false)
    expect('configPathFor' in rootExports).toBe(false)
  })

  test('console Q&A, humanized input, and host loop work end-to-end', async () => {
    AgentConsoleService.clear()
    const waitPromise = AgentConsoleService.askAndWait('question', 'Proceed?', ['yes', 'no'], null, 2)
    const snap = AgentConsoleService.snapshot()
    const q = snap.items.find((i) => i.text === 'Proceed?')!
    AgentConsoleService.answerItem(q.id, 'yes')
    const resolved = await waitPromise
    expect(resolved.state).toBe('answered')
    expect(resolved.answer).toBe('yes')

    const steps = planHumanTyping('abc', 80)
    let buf = ''
    for (const st of steps) {
      if (st.action.type === 'char') buf += st.action.char
      else buf = buf.slice(0, -1)
    }
    expect(buf).toBe('abc')
    expect(planHumanHold(500).holdMs).toBeGreaterThanOrEqual(500)

    const client = new AgentClient('test-app')
    expect(() => client.detachMcp('grok')).toThrow('direct HTTP completions')
    const desc = await client.inspectProvider('openai', {
      provider: 'openai',
      baseUrl: '',
      model: '',
      effort: '',
      apiKey: '',
      maxSteps: 2,
      autoApproveTools: true,
    })
    expect(desc.id).toBe('openai')
    await expect(
      client.inspectProvider('nonexistent', {
        provider: 'openai',
        baseUrl: '',
        model: '',
        effort: '',
        apiKey: '',
        maxSteps: 2,
        autoApproveTools: true,
      })
    ).rejects.toThrow('Unknown agent provider')

    const host: AgentToolHost = {
      observe: async () => ({
        url: 'https://example.com',
        promptContext: 'ready',
        immediatePause: ['approval', 'Confirm?'],
      }),
      buildPrompts: () => ['sys', 'usr'],
      executePlan: async () => ({
        kind: 'finished',
        action: 'finish',
        text: 'done',
        url: null,
        answer: 'ok',
        structuredOutput: {},
        memoryUpdates: [],
      }),
    }
    const loopEvents: HostLoopEvent[] = []
    const outcome = await client.runHostLoop(
      {
        provider: 'openai',
        baseUrl: '',
        model: 'gpt-4o-mini',
        effort: '',
        apiKey: '',
        maxSteps: 2,
        autoApproveTools: true,
      },
      host,
      { goal: 'test', maxSteps: 2 },
      (ev) => loopEvents.push(ev)
    )
    expect(outcome.kind).toBe('paused_for_human')
    expect(loopEvents[0].type).toBe('step')

    const quota = detectQuotaExhaustionSnapshot('grok', 'grok-3', 'provider_api', '429 rate limit')
    expect(quota?.status).toBe('exhausted')
  })
})
