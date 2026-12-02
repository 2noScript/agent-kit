import { describe, expect, test } from 'bun:test'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

import {
  AgentClient,
  AgentConsole,
  AgentConsoleService,
  type AgentProviderConfig,
  type AgentStreamEvent,
  type AgentToolExecutor,
  type AgentTurnResult,
} from '../src/index'
import { createSseLlmState, finalizeSseLlmTurn, resolveProtocol } from '../src/providers/adapters/http/protocols'
import { SseDecoder } from '../src/providers/adapters/http/sse'

describe('AgentConsole isolation & OpenAI-compatible HTTP LLM / TurnResult', () => {
  test('client creates isolated consoles unless explicitly shared', () => {
    const a = new AgentClient('test-app')
    const b = new AgentClient('test-app')

    a.console.recordActivity('tap', 'p1', true, 15, null)
    b.console.setPaused(true)

    expect(a.console).toBeInstanceOf(AgentConsole)
    expect(a.console.snapshot().activity.length).toBe(1)
    expect(a.console.snapshot().paused).toBe(false)
    expect(b.console.snapshot().activity.length).toBe(0)
    expect(b.console.snapshot().paused).toBe(true)

    const shared = new AgentConsole()
    const c = new AgentClient('test-app', shared)
    c.console.reportProgress('step 1', 1, 3, null)
    expect(shared.snapshot().items.length).toBe(1)
    expect(AgentConsoleService.snapshot().items.length).toBe(0)
  })

  test('SseDecoder handles chunked multi-byte UTF-8 SSE frames and custom OpenAI tool calls', () => {
    const decoder = new SseDecoder()
    const raw = new TextEncoder().encode(
      'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c_1","function":{"name":"search","arguments":"{\\"q\\":"}}]}}]}\r\n\r\n' +
        'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\\"café\\"}"}}]}}]}\n\n' +
        'data: {"choices":[{"delta":{"content":"Xin chào"}}]}\n\n' +
        'data: [DONE]\n\n'
    )
    const mid = Math.floor(raw.length / 2)
    const events = [...decoder.push(raw.slice(0, mid)), ...decoder.push(raw.slice(mid)), ...decoder.finish()]

    const proto = resolveProtocol('custom')
    const state = createSseLlmState()
    let deltaText = ''
    for (const ev of events) {
      const piece = proto.parseLlmSse(ev.event, ev.data, state)
      if (piece) deltaText += piece
    }
    const done = finalizeSseLlmTurn(state)
    expect(deltaText).toBe('Xin chào')
    expect(done.text).toBe('Xin chào')
    expect(done.toolCalls).toEqual([{ id: 'c_1', name: 'search', arguments: { q: 'café' } }])
  })

  test('streamLlm and runLlm return unified AgentTurnResult with non-empty sessionId', async () => {
    const client = new AgentClient('test-app')
    const cfg: AgentProviderConfig = {
      provider: 'custom',
      baseUrl: 'https://mock.local/v1',
      model: 'gpt-4o-mini',
      effort: '',
      apiKey: 'sk-test',
      maxSteps: 6,
      autoApproveTools: true,
    }

    const descriptor = await client.inspectProvider('custom', cfg)
    expect(descriptor.capabilities.supportsStreaming).toBe(true)

    const originalFetch = globalThis.fetch
    let callCount = 0
    const seenPayloads: Array<Record<string, unknown>> = []
    const seenSessionHeaders: Array<string | null> = []

    const encoder = new TextEncoder()
    const sseResponse = (text: string) =>
      new Response(
        new ReadableStream({
          start(controller) {
            controller.enqueue(encoder.encode(text))
            controller.close()
          },
        }),
        {
          status: 200,
          headers: {
            'Content-Type': 'text/event-stream',
            'x-ratelimit-remaining-requests': '99',
            'x-ratelimit-limit-requests': '100',
          },
        }
      )

    globalThis.fetch = (async (_url: string | URL | Request, init?: RequestInit) => {
      callCount += 1
      seenSessionHeaders.push(new Headers(init?.headers).get('x-session-id'))
      if (typeof init?.body === 'string') {
        seenPayloads.push(JSON.parse(init.body))
      }
      if (callCount === 1) {
        return sseResponse(
          'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c_1","function":{"name":"sum","arguments":"{\\"a\\":2,"}}]}}]}\n\n' +
            'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\\"b\\":3}"}}]}}]}\n\n' +
            'data: [DONE]\n\n'
        )
      }
      return sseResponse(
        'data: {"choices":[{"delta":{"content":"Total "}}]}\n\n' +
          'data: {"choices":[{"delta":{"content":"is 5"}}]}\n\n' +
          'data: [DONE]\n\n'
      )
    }) as typeof fetch

    try {
      const executor: AgentToolExecutor = {
        async executeTool(call) {
          return String(Number(call.arguments.a) + Number(call.arguments.b))
        },
      }
      const events: AgentStreamEvent[] = []
      const res: AgentTurnResult = await client.streamLlm(
        cfg,
        {
          sessionId: 'chat-app-1',
          messages: [{ role: 'user', content: 'Add 2 and 3' }],
          tools: [
            {
              name: 'sum',
              description: 'Add two numbers',
              parameters: { type: 'object', properties: { a: { type: 'number' }, b: { type: 'number' } } },
            },
          ],
          systemContext: 'Calculator mode',
        },
        executor,
        (ev) => events.push(ev)
      )

      expect(res.sessionId).toBe('chat-app-1')
      expect(res.answer).toBe('Total is 5')
      expect(res.messages.length).toBe(5)
      expect(res.messages[0]?.role).toBe('system')
      expect(res.messages[3]?.role).toBe('tool')
      expect(res.messages[3]?.content).toBe('5')
      expect(seenPayloads.length).toBe(2)
      expect(seenPayloads[0]?.session_id).toBeUndefined()
      expect(seenSessionHeaders).toEqual(['chat-app-1', 'chat-app-1'])
      expect(events.some((e) => e.type === 'session_started' && e.sessionId === 'chat-app-1')).toBe(true)
      expect(events.some((e) => e.type === 'step' && e.action === 'tool_call')).toBe(true)
      expect(
        events.some((e) => e.type === 'completed' && e.answer === 'Total is 5' && e.sessionId === 'chat-app-1')
      ).toBe(true)

      callCount = 1
      const autoSidRes = await client.runLlm(cfg, { messages: [{ role: 'user', content: 'Hi' }] }, null)
      expect(autoSidRes.sessionId.trim().length).toBeGreaterThan(0)
      expect(autoSidRes.answer).toBe('Total is 5')

      const customQuota = await client.inspectQuota('custom', cfg)
      expect(customQuota.available).toBe(false)
      expect(customQuota.source).toBe('unsupported')
      expect(customQuota.status).toBe('unavailable')
      expect(customQuota.windows).toEqual([])
      expect(customQuota.usage).toBeNull()

      const claudeQuota = await client.inspectQuota('claude-code', cfg)
      expect(claudeQuota.available).toBe(false)
      expect(claudeQuota.source).toBe('unsupported')
      expect(claudeQuota.status).toBe('unavailable')

      callCount = 0
      const failureEvents: AgentStreamEvent[] = []
      await expect(
        client.streamLlm(
          cfg,
          { messages: [{ role: 'user', content: 'Add 2 and 3' }] },
          null,
          (ev) => failureEvents.push(ev)
        )
      ).rejects.toMatchObject({
        name: 'AgentError',
        code: 'tool_execution',
      })
      const failedEv = failureEvents.find((e) => e.type === 'failed')
      expect(failedEv?.type).toBe('failed')
      if (failedEv?.type === 'failed') {
        expect(failedEv.code).toBe('tool_execution')
        expect(failedEv.message).toContain('AgentToolExecutor')
        expect(failedEv.error).toBe(failedEv.message)
      }

      globalThis.fetch = (async () =>
        new Response(JSON.stringify({ error: { message: 'Incorrect API key provided' } }), {
          status: 401,
          headers: { 'Content-Type': 'application/json' },
        })) as typeof fetch
      await expect(client.completeJson(cfg, 'sys', 'usr')).rejects.toMatchObject({
        name: 'AgentError',
        code: 'authentication',
        statusCode: 401,
        message: 'custom HTTP 401: Incorrect API key provided',
        retryable: false,
      })

      globalThis.fetch = (async () =>
        new Response(JSON.stringify({ message: 'Rate limit exceeded' }), {
          status: 429,
          headers: { 'Content-Type': 'application/json' },
        })) as typeof fetch
      await expect(client.listModels('custom', cfg)).rejects.toMatchObject({
        name: 'AgentError',
        code: 'quota_exhausted',
        statusCode: 429,
        retryable: true,
      })
    } finally {
      globalThis.fetch = originalFetch
    }
  })

  test('hasMcpServer, installMcpServer, and uninstallMcpServer support multi-server HTTP + Stdio configs', () => {
    const tempHome = mkdtempSync(join(tmpdir(), 'agent-kit-mcp-ts-'))
    const prevHome = process.env.HOME
    process.env.HOME = tempHome
    try {
      const client = new AgentClient('my-app')
      expect(client.hasMcpServer('claude-code')).toBe(false)
      expect(client.hasMcpServer('claude-code', 'playwright')).toBe(false)

      const firstInstall = client.installMcpServer('claude-code', {
        mcpServers: {
          'my-app': { url: 'http://127.0.0.1:4100/mcp/t', headers: { Authorization: 'Bearer k' } },
          playwright: { command: 'npx', args: ['-y', '@playwright/mcp@latest'], env: { HEADLESS: '1' } },
        },
      })
      expect(firstInstall.installed).toEqual(['my-app', 'playwright'])
      expect(firstInstall.overwritten).toEqual([])
      expect(firstInstall.warning).toBeNull()

      expect(client.hasMcpServer('claude-code')).toBe(true)
      expect(client.hasMcpServer('claude-code', 'my-app')).toBe(true)
      expect(client.hasMcpServer('claude-code', 'playwright')).toBe(true)

      const secondInstall = client.installMcpServer('claude-code', {
        mcpServers: {
          'my-app': { url: 'http://127.0.0.1:4200/mcp/new-token' },
        },
      })
      expect(secondInstall.installed).toEqual(['my-app'])
      expect(secondInstall.overwritten).toEqual(['my-app'])
      expect(secondInstall.warning).toContain('my-app')

      const saved = JSON.parse(readFileSync(join(tempHome, '.claude.json'), 'utf8'))
      expect(saved.mcpServers['my-app'].url).toBe('http://127.0.0.1:4200/mcp/new-token')
      expect(saved.mcpServers.playwright.command).toBe('npx')

      client.uninstallMcpServer('claude-code', 'playwright')
      expect(client.hasMcpServer('claude-code', 'playwright')).toBe(false)
      expect(client.hasMcpServer('claude-code')).toBe(true)

      expect(() => client.installMcpServer('claude-code', { url: 'bad-shape' })).toThrow('mcpServers')
      expect(() => client.hasMcpServer('unknown-agent')).toThrow('Unknown MCP agent')
    } finally {
      if (prevHome === undefined) delete process.env.HOME
      else process.env.HOME = prevHome
      rmSync(tempHome, { recursive: true, force: true })
    }
  })

  test.each([
    ['during the model stream', true] as const,
    ['during the first tool', false] as const,
  ])('streamLlmSteerable skips pending tools when steered %s', async (_timing, duringStream) => {
    const steer = 'Stop using tools and summarize now.'
    const steerQueue: string[] = []
    const client = new AgentClient('test-app')
    const cfg: AgentProviderConfig = {
      provider: 'custom',
      baseUrl: 'https://mock.local/v1',
      model: 'gpt-4o-mini',
      effort: '',
      apiKey: '',
      maxSteps: 6,
      autoApproveTools: true,
    }
    const originalFetch = globalThis.fetch
    const seenPayloads: Array<Record<string, unknown>> = []
    let round = 0
    const encoder = new TextEncoder()

    globalThis.fetch = (async (_url: string | URL | Request, init?: RequestInit) => {
      round += 1
      if (typeof init?.body === 'string') {
        seenPayloads.push(JSON.parse(init.body))
      }
      if (round === 1) {
        if (duringStream) steerQueue.push(steer)
        const sse =
          'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c_nav","function":{"name":"navigate","arguments":"{}"}},{"index":1,"id":"c_shot","function":{"name":"screenshot","arguments":"{}"}}]}}]}\n\n' +
          'data: [DONE]\n\n'
        return new Response(
          new ReadableStream({
            start(c) {
              c.enqueue(encoder.encode(sse))
              c.close()
            },
          }),
          { status: 200, headers: { 'Content-Type': 'text/event-stream' } }
        )
      }
      return new Response(
        JSON.stringify({
          choices: [{ message: { role: 'assistant', content: 'Understood, skipped screenshot.' } }],
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } }
      )
    }) as typeof fetch

    try {
      const executed: string[] = []
      const executor: AgentToolExecutor = {
        async executeTool(call) {
          executed.push(call.name)
          if (!duringStream) steerQueue.push(steer)
          return 'navigated'
        },
      }
      const res = await client.streamLlmSteerable(
        cfg,
        {
          messages: [{ role: 'user', content: 'Open page and capture' }],
          tools: [
            { name: 'navigate', description: 'Navigate', parameters: { type: 'object' } },
            { name: 'screenshot', description: 'Capture', parameters: { type: 'object' } },
          ],
        },
        executor,
        () => steerQueue.splice(0)
      )

      expect(res.answer).toBe('Understood, skipped screenshot.')
      expect(executed).toEqual(duringStream ? [] : ['navigate'])
      expect(seenPayloads.length).toBe(2)
      const msgs = seenPayloads[1].messages as Array<Record<string, unknown>>
      expect(msgs[2]).toEqual({
        role: 'tool',
        tool_call_id: 'c_nav',
        content: duringStream ? 'Skipped: interrupted by new user instruction.' : 'navigated',
      })
      expect(msgs[3]).toEqual({
        role: 'tool',
        tool_call_id: 'c_shot',
        content: 'Skipped: interrupted by new user instruction.',
      })
      expect(msgs[4]).toEqual({ role: 'user', content: steer })
    } finally {
      globalThis.fetch = originalFetch
    }
  })
})
