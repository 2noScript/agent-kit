import { describe, expect, test } from 'bun:test'
import { fileURLToPath } from 'node:url'
import {
  AgentClient,
  AgentConsoleService,
  detectQuotaExhaustionSnapshot,
  getProvider,
  hasMcpServer,
  installMcpServer,
  listMcpAgents,
  listProviders,
  planHumanHold,
  planHumanTyping,
  uninstallMcpServer,
  type AgentProviderConfig,
  type McpAgentInfo,
} from '../src/index'
import * as rootExports from '../src/index'
import {
  MCP_AGENT_SPECS,
  configPathFor,
  parseMcpServersConfig,
  upsertTomlMcpSection,
} from '../src/mcp-agents'
import { handleClaudeEvent } from '../src/providers/adapters/claude'
import {
  handleGrokEvent,
  parseGrokDefaultModelFromToml,
  parseGrokModelsOutput,
} from '../src/providers/adapters/grok-cli'
import {
  formatOpencodeModelArg,
  parseOpencodeApiModels,
} from '../src/providers/adapters/opencode'
import { resolveProtocol } from '../src/providers/adapters/http/protocols'

describe('agent-kit TypeScript SDK', () => {
  test.skipIf(process.platform === 'win32')('keeps the OpenCode session when switching models', async () => {
    const originalPath = process.env.PATH
    process.env.PATH = fileURLToPath(new URL('../../../scripts/test-fixtures/', import.meta.url))
    try {
      const client = new AgentClient('test')
      const initial = { chatId: 'app-chat', model: 'opencode/deepseek-v4.1-flash-free' }
      const first = await client.runTurn('opencode', { ...initial, prompt: 'start' })
      expect(first.sessionId).toBe('ses_fixture')

      const continued = { ...initial, model: 'opencode/mimo-v2.6-flash-free', sessionId: first.sessionId }
      for (const prompt of ['resume', 'confirm']) {
        const result = await client.runTurn('opencode', { ...continued, prompt })
        expect(result.sessionId).toBe(first.sessionId)
        expect(result.answer).toBe('remembered')
      }

      await expect(client.runTurn('opencode', { ...continued, prompt: 'mismatch' })).rejects.toThrow('different session')
      await expect(client.runTurn('opencode', { ...initial, prompt: 'missing' })).rejects.toThrow('without returning a session ID')
    } finally {
      if (originalPath === undefined) delete process.env.PATH
      else process.env.PATH = originalPath
    }
  })

  test.skipIf(process.platform === 'win32')('lists Antigravity models and resumes across two distinct models', async () => {
    const originalPath = process.env.PATH
    process.env.PATH = fileURLToPath(new URL('../../../scripts/test-fixtures/', import.meta.url))
    try {
      const client = new AgentClient('test')
      const models = await client.listModels('antigravity', {
        provider: 'antigravity',
        model: '',
        effort: '',
        apiKey: '',
        baseUrl: '',
        maxSteps: 6,
        autoApproveTools: false,
      })
      expect(models.map(({ id }) => id)).toEqual(['gemini-4-hydrogen', 'gemini-4-neon'])
      expect(models.map(({ effortLevels }) => effortLevels)).toEqual([['low', 'high'], ['medium']])

      const first = await client.runTurn('antigravity', {
        chatId: 'app-chat', model: 'gemini-4-hydrogen-low', prompt: 'start',
      })
      expect(first.sessionId).toBe('agy-fixture')
      expect(first.answer).toBe('ok')
      const continued = { chatId: 'app-chat', model: 'gemini-4-neon-medium', sessionId: first.sessionId }
      for (const prompt of ['resume', 'no-id']) {
        const turn = await client.runTurn('antigravity', { ...continued, prompt })
        expect(turn.sessionId).toBe(first.sessionId)
        expect(turn.answer).toBe('remembered')
      }
      for (const [prompt, error] of [
        ['mismatch', 'different conversation ID'],
        ['error', 'Antigravity fixture failed'],
      ]) {
        await expect(client.runTurn('antigravity', { ...continued, prompt })).rejects.toThrow(error)
      }
    } finally {
      if (originalPath === undefined) delete process.env.PATH
      else process.env.PATH = originalPath
    }
  })

  test.skipIf(process.platform === 'win32')('lists visible Codex models and resumes across two distinct models', async () => {
    const originalPath = process.env.PATH
    process.env.PATH = fileURLToPath(new URL('../../../scripts/test-fixtures/', import.meta.url))
    try {
      const client = new AgentClient('test')
      const models = await client.listModels('codex', {
        provider: 'codex', model: '', effort: '', apiKey: '', baseUrl: '', maxSteps: 6, autoApproveTools: false,
      })
      expect(models.map(({ id }) => id)).toEqual(['gpt-6.2-sol', 'gpt-6-luna'])
      expect(models[0].effortLevels).toEqual(['low'])

      const initial = { chatId: 'app-chat', model: 'gpt-6.2-sol' }
      const first = await client.runTurn('codex', { ...initial, prompt: 'start' })
      expect(first.sessionId).toBe('codex-fixture')
      const resumed = { ...initial, model: 'gpt-6-luna', sessionId: first.sessionId }
      for (const prompt of ['resume', 'no-id']) {
        const turn = await client.runTurn('codex', { ...resumed, prompt })
        expect(turn.sessionId).toBe(first.sessionId)
        expect(turn.answer).toBe('remembered')
      }
      await expect(client.runTurn('codex', { ...resumed, prompt: 'mismatch' })).rejects.toThrow('different thread ID')
      await expect(client.runTurn('codex', { ...initial, prompt: 'missing' })).rejects.toThrow('without returning a thread ID')
    } finally {
      if (originalPath === undefined) delete process.env.PATH
      else process.env.PATH = originalPath
    }
  })

  test('resolves all canonical providers and rejects unknown without fallback', () => {
    for (const id of [
      'claude-code',
      'codex',
      'antigravity',
      'opencode',
      'gemini-cli',
      'grok-cli',
      'custom',
    ]) {
      expect(getProvider(id).id()).toBe(id)
    }
    expect(getProvider('grok-cli').displayName()).toBe('Grok CLI')
    for (const bad of ['openai', 'anthropic', 'gemini', 'grok', 'unknown-agent']) {
      expect(() => getProvider(bad)).toThrow('Unknown agent provider')
    }
    const sampleMcpInfo: McpAgentInfo = {
      id: 'grok-cli',
      displayName: 'Grok CLI',
      category: 'cli',
      connected: false,
      detected: false,
    }
    expect(sampleMcpInfo.id).toBe('grok-cli')
  })

  test('builds custom OpenAI-compatible HTTP protocol requests and rejects unknown', async () => {
    const cfg: AgentProviderConfig = {
      provider: 'custom',
      baseUrl: 'https://api.example.com/v1',
      model: 'gpt-4o-mini',
      effort: '',
      apiKey: 'test-key',
      maxSteps: 5,
      autoApproveTools: true,
    }
    const proto = resolveProtocol('custom')
    const completionReq = proto.completionRequest(cfg, 'sys', 'usr', 'sess-json-1')
    expect(completionReq.url).toBe('https://api.example.com/v1/chat/completions')
    expect(completionReq.headers['X-Session-Id']).toBe('sess-json-1')
    for (const legacy of ['openai', 'anthropic', 'gemini', 'grok', 'unknown-http']) {
      expect(() => resolveProtocol(legacy)).toThrow('Unsupported HTTP LLM provider')
    }

    const client = new AgentClient('test-app')
    await expect(
      client.completeJson({ ...cfg, provider: 'openai' }, 'sys', 'usr')
    ).rejects.toThrow('Unsupported HTTP LLM provider')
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
    const grokToml = upsertTomlMcpSection('grok-cli', '', 'my-app', {
      kind: 'http',
      url: 'http://127.0.0.1:4100/mcp/t',
      serverType: null,
      headers: {},
    })
    expect(grokToml).toContain('[mcp_servers.my-app]')
    expect(grokToml).toContain('enabled = true')
    expect(grokToml).not.toContain('type = "http"')
    const parsedMcp = parseMcpServersConfig({
      mcpServers: {
        'my-app': { url: 'http://127.0.0.1:4100/mcp/t' },
        playwright: { command: 'npx', args: ['-y', '@playwright/mcp'] },
      },
    })
    expect(parsedMcp.length).toBe(2)

    expect(MCP_AGENT_SPECS.some((s) => s.id === 'grok-cli')).toBe(true)
    expect(configPathFor('grok-cli')?.endsWith('config.toml')).toBe(true)
    expect(typeof listProviders).toBe('function')
    expect(typeof listMcpAgents).toBe('function')
    expect(typeof hasMcpServer).toBe('function')
    expect(typeof installMcpServer).toBe('function')
    expect(typeof uninstallMcpServer).toBe('function')
    expect('upsertTomlMcpSection' in rootExports).toBe(false)
    expect('configPathFor' in rootExports).toBe(false)
  })

  test('console Q&A, humanized input, and provider inspection work end-to-end', async () => {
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
    expect(() => client.hasMcpServer('unknown-agent')).toThrow('Unknown MCP agent')
    const desc = await client.inspectProvider('custom', {
      provider: 'custom',
      baseUrl: '',
      model: '',
      effort: '',
      apiKey: '',
      maxSteps: 2,
      autoApproveTools: true,
    })
    expect(desc.id).toBe('custom')
    await expect(
      client.inspectProvider('nonexistent', {
        provider: 'custom',
        baseUrl: '',
        model: '',
        effort: '',
        apiKey: '',
        maxSteps: 2,
        autoApproveTools: true,
      })
    ).rejects.toThrow('Unknown agent provider')

    const quota = detectQuotaExhaustionSnapshot('grok', 'grok-3', 'provider_api', '429 rate limit')
    expect(quota?.status).toBe('exhausted')

    const ocModels = parseOpencodeApiModels(
      JSON.stringify({
        data: [
          { id: 'gpt-5', providerID: 'openai', type: 'chat' },
          { id: 'opencode/conflicting', providerID: 'anthropic', type: 'chat' },
          { id: 'openai/conflicting', providerID: 'opencode', type: 'chat' },
          { id: 'unqualified', type: 'chat' },
          { id: 'opencode/', type: 'chat' },
          {
            id: 'gemini-4-neon',
            providerID: 'opencode',
            type: 'chat',
            name: 'Gemini 4 Neon',
            enabled: true,
            variants: [{ id: 'low' }, { id: 'medium' }, { id: 'high' }, { id: 'xhigh' }],
          },
          { id: 'bge-m3', providerID: 'opencode', type: 'embedding', enabled: true, variants: [] },
          { id: 'opencode/disabled', enabled: false },
          { modelID: 'opencode/mimo-v2.6-flash-free' },
        ],
      })
    )
    expect(ocModels.map((model) => model.id)).toEqual([
      'opencode/gemini-4-neon',
      'opencode/mimo-v2.6-flash-free',
    ])
    expect(ocModels.map((model) => model.isDefault)).toEqual([true, false])
    expect(ocModels[0]?.label).toBe('Gemini 4 Neon')
    expect(ocModels[0]?.effortLevels).toEqual(['low', 'medium', 'high', 'xhigh'])
    expect(formatOpencodeModelArg('opencode/gemini-4-neon', 'xhigh')).toBe(
      'opencode/gemini-4-neon#xhigh'
    )
    expect(formatOpencodeModelArg('opencode/gemini-4-neon#low', 'high')).toBe(
      'opencode/gemini-4-neon#high'
    )
    expect(formatOpencodeModelArg('opencode/gemini-4-neon#low', undefined)).toBe(
      'opencode/gemini-4-neon#low'
    )
    expect(formatOpencodeModelArg('opencode/gemini-4-neon#low', ' ')).toBe(
      'opencode/gemini-4-neon#low'
    )
    expect(formatOpencodeModelArg('opencode/gemini-4-neon#low', 'default')).toBe(
      'opencode/gemini-4-neon'
    )
    expect(formatOpencodeModelArg(null, 'high')).toBeNull()
  })
})
