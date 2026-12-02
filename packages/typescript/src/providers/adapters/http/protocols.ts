import { getHttpProviderSpec } from '../../../catalog'
import type { AgentModelOption, AgentProviderConfig } from '../../types'

export interface PreparedHttpRequest {
  url: string
  method: 'GET' | 'POST'
  headers: Record<string, string>
  body?: string
}

export interface HttpProtocol {
  modelsRequest(cfg: AgentProviderConfig): PreparedHttpRequest
  parseModels(val: Record<string, unknown>, defaultModel: string, providerId: string): AgentModelOption[]
  completionRequest(cfg: AgentProviderConfig, systemPrompt: string, userPrompt: string): PreparedHttpRequest
  extractCompletionText(val: Record<string, unknown>): string
}

export function effortLevelsForHttpModel(providerId: string, modelId: string): string[] {
  if (
    providerId === 'openai' &&
    (modelId.startsWith('o1') ||
      modelId.startsWith('o3') ||
      modelId.startsWith('o4') ||
      modelId.startsWith('gpt-5'))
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

class OpenAiProtocol implements HttpProtocol {
  constructor(private readonly defaultBaseUrl: string) {}

  modelsRequest(cfg: AgentProviderConfig): PreparedHttpRequest {
    const base = normalizedBaseUrl(cfg.baseUrl, this.defaultBaseUrl)
    const headers: Record<string, string> = {}
    if (cfg.apiKey.trim()) {
      headers.Authorization = `Bearer ${cfg.apiKey}`
    }
    return { url: `${base}/models`, method: 'GET', headers }
  }

  parseModels(val: Record<string, unknown>, defaultModel: string, providerId: string): AgentModelOption[] {
    return parseDataArrayModels(val, defaultModel, providerId)
  }

  completionRequest(cfg: AgentProviderConfig, systemPrompt: string, userPrompt: string): PreparedHttpRequest {
    const base = normalizedBaseUrl(cfg.baseUrl, this.defaultBaseUrl)
    const payload: Record<string, unknown> = {
      model: cfg.model,
      response_format: { type: 'json_object' },
      messages: [
        { role: 'system', content: systemPrompt },
        { role: 'user', content: userPrompt },
      ],
    }
    const effort = cfg.effort.trim()
    if (cfg.provider === 'openai' && effort && effort !== 'default') {
      payload.reasoning_effort = effort
    }
    const headers: Record<string, string> = { 'Content-Type': 'application/json' }
    if (cfg.apiKey.trim()) {
      headers.Authorization = `Bearer ${cfg.apiKey}`
    }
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
}

class AnthropicProtocol implements HttpProtocol {
  private baseUrl(raw: string): string {
    const stripped = raw.trim().replace(/\/+$/, '').replace(/\/v1$/, '')
    return normalizedBaseUrl(stripped, catalogBaseUrl('anthropic'))
  }

  modelsRequest(cfg: AgentProviderConfig): PreparedHttpRequest {
    return {
      url: `${this.baseUrl(cfg.baseUrl)}/v1/models`,
      method: 'GET',
      headers: {
        'x-api-key': cfg.apiKey,
        'anthropic-version': '2023-06-01',
      },
    }
  }

  parseModels(val: Record<string, unknown>, defaultModel: string, providerId: string): AgentModelOption[] {
    return parseDataArrayModels(val, defaultModel, providerId)
  }

  completionRequest(cfg: AgentProviderConfig, systemPrompt: string, userPrompt: string): PreparedHttpRequest {
    return {
      url: `${this.baseUrl(cfg.baseUrl)}/v1/messages`,
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'x-api-key': cfg.apiKey,
        'anthropic-version': '2023-06-01',
      },
      body: JSON.stringify({
        model: cfg.model,
        max_tokens: 700,
        system: systemPrompt,
        messages: [{ role: 'user', content: userPrompt }],
      }),
    }
  }

  extractCompletionText(val: Record<string, unknown>): string {
    const content = val.content
    if (!Array.isArray(content) || content.length === 0) return ''
    const first = content[0] as Record<string, unknown> | undefined
    return typeof first?.text === 'string' ? first.text : ''
  }
}

class GeminiProtocol implements HttpProtocol {
  modelsRequest(cfg: AgentProviderConfig): PreparedHttpRequest {
    const base = normalizedBaseUrl(cfg.baseUrl, catalogBaseUrl('gemini'))
    return {
      url: `${base}/models?key=${cfg.apiKey}`,
      method: 'GET',
      headers: {},
    }
  }

  parseModels(val: Record<string, unknown>, defaultModel: string): AgentModelOption[] {
    const arr = val.models
    if (!Array.isArray(arr)) return []
    const out: AgentModelOption[] = []
    for (const item of arr) {
      if (typeof item !== 'object' || item === null) continue
      const rec = item as Record<string, unknown>
      const rawName = typeof rec.name === 'string' ? rec.name : ''
      const id = rawName.replace(/^models\//, '').trim()
      if (!id) continue
      const methods = rec.supportedGenerationMethods
      const supportsGenerate = Array.isArray(methods)
        ? methods.includes('generateContent')
        : true
      if (!supportsGenerate) continue
      const displayName = typeof rec.displayName === 'string' ? rec.displayName.trim() : ''
      const desc = typeof rec.description === 'string' ? rec.description.slice(0, 80) : null
      out.push({
        id,
        label: displayName || id,
        description: desc,
        isDefault: id === defaultModel,
        effortLevels: [],
        quota: null,
      })
    }
    return out
  }

  completionRequest(cfg: AgentProviderConfig, systemPrompt: string, userPrompt: string): PreparedHttpRequest {
    const base = normalizedBaseUrl(cfg.baseUrl, catalogBaseUrl('gemini'))
    return {
      url: `${base}/models/${cfg.model}:generateContent?key=${cfg.apiKey}`,
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        contents: [{ parts: [{ text: `${systemPrompt}\n\n${userPrompt}` }] }],
        generationConfig: { responseMimeType: 'application/json' },
      }),
    }
  }

  extractCompletionText(val: Record<string, unknown>): string {
    const candidates = val.candidates
    if (!Array.isArray(candidates) || candidates.length === 0) return ''
    const first = candidates[0] as Record<string, unknown> | undefined
    const content = first?.content as Record<string, unknown> | undefined
    const parts = content?.parts
    if (!Array.isArray(parts) || parts.length === 0) return ''
    const p0 = parts[0] as Record<string, unknown> | undefined
    return typeof p0?.text === 'string' ? p0.text : ''
  }
}

function catalogBaseUrl(providerId: string): string {
  const baseUrl = getHttpProviderSpec(providerId).defaultBaseUrl
  if (!baseUrl) throw new Error(`HTTP provider '${providerId}' missing defaultBaseUrl in catalog.json`)
  return baseUrl
}

const OPENAI_PROTOCOL = new OpenAiProtocol(catalogBaseUrl('openai'))
const GROK_PROTOCOL = new OpenAiProtocol(catalogBaseUrl('grok'))
const ANTHROPIC_PROTOCOL = new AnthropicProtocol()
const GEMINI_PROTOCOL = new GeminiProtocol()

export function resolveProtocol(providerId: string): HttpProtocol {
  switch (providerId) {
    case 'anthropic':
      return ANTHROPIC_PROTOCOL
    case 'gemini':
      return GEMINI_PROTOCOL
    case 'grok':
      return GROK_PROTOCOL
    case 'openai':
    case 'custom':
      return OPENAI_PROTOCOL
    default:
      throw new Error(`Unsupported HTTP LLM provider: ${providerId}`)
  }
}
