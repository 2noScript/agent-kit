import { getHttpProviderSpec } from '../../../catalog'
import { AgentError, looksLikeQuotaExhaustion } from '../../../errors'
import type {
  AgentLlmMessage,
  AgentModelOption,
  AgentProviderConfig,
  AgentToolCall,
  AgentToolDefinition,
} from '../../types'

export interface PreparedHttpRequest {
  url: string
  method: 'GET' | 'POST'
  headers: Record<string, string>
  body?: string
}

export interface PartialToolCall {
  id: string
  name: string
  rawArguments: string
}

export interface SseLlmState {
  text: string
  toolCalls: PartialToolCall[]
  usagePayload: Record<string, unknown>
}

export function createSseLlmState(): SseLlmState {
  return { text: '', toolCalls: [], usagePayload: {} }
}

export function finalizeSseLlmTurn(state: SseLlmState): {
  text: string
  toolCalls: AgentToolCall[]
  usagePayload: Record<string, unknown>
} {
  const toolCalls: AgentToolCall[] = []
  for (let i = 0; i < state.toolCalls.length; i += 1) {
    const tc = state.toolCalls[i]
    if (!tc || !tc.name.trim()) continue
    const raw = tc.rawArguments.trim()
    let args: Record<string, unknown> = {}
    if (raw) {
      const parsed = JSON.parse(raw)
      if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
        throw AgentError.upstream(
          'custom',
          `Tool '${tc.name}' arguments must decode to a JSON object`
        )
      }
      args = parsed as Record<string, unknown>
    }
    toolCalls.push({
      id: tc.id.trim() || `call_${i + 1}`,
      name: tc.name,
      arguments: args,
    })
  }
  return { text: state.text, toolCalls, usagePayload: state.usagePayload }
}

function slotFor(state: SseLlmState, idx: number): PartialToolCall {
  while (state.toolCalls.length <= idx) {
    state.toolCalls.push({ id: '', name: '', rawArguments: '' })
  }
  return state.toolCalls[idx]
}

export interface HttpProtocol {
  modelsRequest(cfg: AgentProviderConfig): PreparedHttpRequest
  parseModels(val: Record<string, unknown>, defaultModel: string, providerId: string): AgentModelOption[]
  completionRequest(
    cfg: AgentProviderConfig,
    systemPrompt: string,
    userPrompt: string,
    sessionId?: string | null
  ): PreparedHttpRequest
  extractCompletionText(val: Record<string, unknown>): string
  llmRequest(
    cfg: AgentProviderConfig,
    messages: readonly AgentLlmMessage[],
    tools: readonly AgentToolDefinition[],
    stream: boolean,
    sessionId?: string | null
  ): PreparedHttpRequest
  parseLlmSse(eventName: string | null, data: string, state: SseLlmState): string | null
  extractNonStreamTurn(val: Record<string, unknown>): {
    text: string
    toolCalls: AgentToolCall[]
    usagePayload: Record<string, unknown>
  }
}

export function resolvedModel(cfg: AgentProviderConfig): string {
  const trimmed = cfg.model.trim()
  if (trimmed) return trimmed
  return getHttpProviderSpec('custom').defaultModel
}

export function effortLevelsForHttpModel(_providerId: string, modelId: string): string[] {
  if (
    modelId.startsWith('o1') ||
    modelId.startsWith('o3') ||
    modelId.startsWith('o4') ||
    modelId.startsWith('gpt-5')
  ) {
    return ['low', 'medium', 'high']
  }
  return []
}

function normalizedBaseUrl(raw: string, defaultBase: string): string {
  const trimmed = raw.trim().replace(/\/+$/, '')
  return trimmed || defaultBase
}

function parseDataArrayModels(
  val: Record<string, unknown>,
  defaultModel: string,
  providerId: string
): AgentModelOption[] {
  const arr = val.data
  if (!Array.isArray(arr)) return []
  const out: AgentModelOption[] = []
  for (const item of arr) {
    if (typeof item !== 'object' || item === null) continue
    const rec = item as Record<string, unknown>
    const id = typeof rec.id === 'string' ? rec.id.trim() : ''
    if (!id) continue
    const displayName = typeof rec.display_name === 'string' ? rec.display_name.trim() : ''
    out.push({
      id,
      label: displayName || id,
      description: null,
      isDefault: id === defaultModel,
      effortLevels: effortLevelsForHttpModel(providerId, id),
      quota: null,
    })
  }
  return out
}

function catalogBaseUrl(providerId: string): string {
  const baseUrl = getHttpProviderSpec(providerId).defaultBaseUrl
  if (!baseUrl) throw new Error(`HTTP provider '${providerId}' missing defaultBaseUrl in catalog.json`)
  return baseUrl
}

function checkOpenAiErrorPayload(val: Record<string, unknown>, raw: string): void {
  const err = (val.error as Record<string, unknown> | undefined)?.message
  if (typeof err === 'string' && err.trim()) {
    throw AgentError.fromHttpResponse(
      'custom',
      'custom',
      looksLikeQuotaExhaustion(err) ? 429 : 502,
      raw
    )
  }
}

class OpenAiCompatProtocol implements HttpProtocol {
  private readonly defaultBaseUrl = catalogBaseUrl('custom')

  modelsRequest(cfg: AgentProviderConfig): PreparedHttpRequest {
    const base = normalizedBaseUrl(cfg.baseUrl, this.defaultBaseUrl)
    const headers: Record<string, string> = {}
    if (cfg.apiKey.trim()) headers.Authorization = `Bearer ${cfg.apiKey}`
    return { url: `${base}/models`, method: 'GET', headers }
  }

  parseModels(val: Record<string, unknown>, defaultModel: string, providerId: string): AgentModelOption[] {
    return parseDataArrayModels(val, defaultModel, providerId)
  }

  completionRequest(
    cfg: AgentProviderConfig,
    systemPrompt: string,
    userPrompt: string,
    sessionId?: string | null
  ): PreparedHttpRequest {
    const base = normalizedBaseUrl(cfg.baseUrl, this.defaultBaseUrl)
    const payload: Record<string, unknown> = {
      model: resolvedModel(cfg),
      response_format: { type: 'json_object' },
      messages: [
        { role: 'system', content: systemPrompt },
        { role: 'user', content: userPrompt },
      ],
    }
    const effort = cfg.effort.trim()
    if (effort && effort !== 'default') {
      payload.reasoning_effort = effort
    }
    const headers: Record<string, string> = { 'Content-Type': 'application/json' }
    if (cfg.apiKey.trim()) headers.Authorization = `Bearer ${cfg.apiKey}`
    const sid = sessionId?.trim()
    if (sid) headers['X-Session-Id'] = sid
    return {
      url: `${base}/chat/completions`,
      method: 'POST',
      headers,
      body: JSON.stringify(payload),
    }
  }

  extractCompletionText(val: Record<string, unknown>): string {
    const choices = val.choices
    if (!Array.isArray(choices) || choices.length === 0) return ''
    const first = choices[0] as Record<string, unknown> | undefined
    const msg = first?.message as Record<string, unknown> | undefined
    return typeof msg?.content === 'string' ? msg.content : ''
  }

  llmRequest(
    cfg: AgentProviderConfig,
    messages: readonly AgentLlmMessage[],
    tools: readonly AgentToolDefinition[],
    stream: boolean,
    sessionId?: string | null
  ): PreparedHttpRequest {
    const base = normalizedBaseUrl(cfg.baseUrl, this.defaultBaseUrl)
    const wireMessages = messages.map((m) => {
      if (m.role === 'tool') {
        return { role: 'tool', tool_call_id: m.toolCallId ?? '', content: m.content }
      }
      if (m.role === 'assistant' && m.toolCalls && m.toolCalls.length > 0) {
        return {
          role: 'assistant',
          content: m.content || null,
          tool_calls: m.toolCalls.map((tc) => ({
            id: tc.id,
            type: 'function',
            function: { name: tc.name, arguments: JSON.stringify(tc.arguments) },
          })),
        }
      }
      return { role: m.role, content: m.content }
    })

    const payload: Record<string, unknown> = {
      model: resolvedModel(cfg),
      messages: wireMessages,
      stream,
    }
    if (tools.length > 0) {
      payload.tools = tools.map((t) => ({
        type: 'function',
        function: {
          name: t.name,
          description: t.description,
          parameters: t.parameters,
        },
      }))
    }
    const effort = cfg.effort.trim()
    if (effort && effort !== 'default') {
      payload.reasoning_effort = effort
    }
    const headers: Record<string, string> = { 'Content-Type': 'application/json' }
    if (cfg.apiKey.trim()) headers.Authorization = `Bearer ${cfg.apiKey}`
    const sid = sessionId?.trim()
    if (sid) headers['X-Session-Id'] = sid
    return {
      url: `${base}/chat/completions`,
      method: 'POST',
      headers,
      body: JSON.stringify(payload),
    }
  }

  parseLlmSse(_eventName: string | null, data: string, state: SseLlmState): string | null {
    const trimmed = data.trim()
    if (!trimmed || trimmed === '[DONE]') return null
    const val = JSON.parse(trimmed) as Record<string, unknown>
    checkOpenAiErrorPayload(val, trimmed)
    if (typeof val.usage === 'object' && val.usage !== null && !Array.isArray(val.usage)) {
      state.usagePayload = { usage: val.usage }
    }
    const choices = Array.isArray(val.choices) ? val.choices : []
    const delta = (choices[0] as Record<string, unknown> | undefined)?.delta as
      | Record<string, unknown>
      | undefined
    if (!delta) return null
    if (Array.isArray(delta.tool_calls)) {
      for (const item of delta.tool_calls) {
        if (typeof item !== 'object' || item === null) continue
        const rec = item as Record<string, unknown>
        const idx = typeof rec.index === 'number' ? rec.index : 0
        const slot = slotFor(state, idx)
        if (typeof rec.id === 'string' && rec.id) slot.id = rec.id
        const fn = rec.function as Record<string, unknown> | undefined
        if (typeof fn?.name === 'string' && fn.name) slot.name += fn.name
        if (typeof fn?.arguments === 'string') slot.rawArguments += fn.arguments
      }
    }
    if (typeof delta.content === 'string' && delta.content) {
      state.text += delta.content
      return delta.content
    }
    return null
  }

  extractNonStreamTurn(val: Record<string, unknown>): {
    text: string
    toolCalls: AgentToolCall[]
    usagePayload: Record<string, unknown>
  } {
    checkOpenAiErrorPayload(val, JSON.stringify(val))
    const state = createSseLlmState()
    if (typeof val.usage === 'object' && val.usage !== null && !Array.isArray(val.usage)) {
      state.usagePayload = { usage: val.usage }
    }
    const choices = Array.isArray(val.choices) ? val.choices : []
    const first = choices[0] as Record<string, unknown> | undefined
    const msg = first?.message as Record<string, unknown> | undefined
    if (msg) {
      if (typeof msg.content === 'string') {
        state.text = msg.content
      }
      if (Array.isArray(msg.tool_calls)) {
        msg.tool_calls.forEach((rawItem, idx) => {
          if (typeof rawItem !== 'object' || rawItem === null) return
          const rec = rawItem as Record<string, unknown>
          const slot = slotFor(state, idx)
          if (typeof rec.id === 'string') slot.id = rec.id
          const fn = rec.function as Record<string, unknown> | undefined
          if (typeof fn?.name === 'string') slot.name = fn.name
          if (typeof fn?.arguments === 'string') {
            slot.rawArguments = fn.arguments
          } else if (typeof fn?.arguments === 'object' && fn.arguments !== null) {
            slot.rawArguments = JSON.stringify(fn.arguments)
          }
        })
      }
    }
    return finalizeSseLlmTurn(state)
  }
}

const OPENAI_COMPAT_PROTOCOL = new OpenAiCompatProtocol()

export function resolveProtocol(providerId: string): HttpProtocol {
  if (providerId.trim() === 'custom') return OPENAI_COMPAT_PROTOCOL
  throw AgentError.invalidRequest(`Unsupported HTTP LLM provider: ${providerId}`, providerId)
}
