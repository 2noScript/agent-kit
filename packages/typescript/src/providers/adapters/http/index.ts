import { getHttpProviderSpec } from '../../../catalog'
import type { AgentProvider } from '../../provider'
import {
  detectQuotaExhaustionSnapshot,
  nextGeneratedSessionId,
  type AgentLlmMessage,
  type AgentLlmRequest,
  type AgentModelOption,
  type AgentProviderCapabilities,
  type AgentProviderConfig,
  type AgentProviderDescriptor,
  type AgentQuotaSnapshot,
  type AgentStreamEvent,
  type AgentToolCall,
  type AgentToolDefinition,
  type AgentToolExecutor,
  type AgentTurnRequest,
  type AgentTurnResult,
  type ProviderKind,
} from '../../types'
import {
  createSseLlmState,
  effortLevelsForHttpModel,
  finalizeSseLlmTurn,
  resolveProtocol,
  resolvedModel,
  type HttpProtocol,
  type PreparedHttpRequest,
} from './protocols'
import { buildHttpQuotaSnapshot } from './quota'
import { SseDecoder } from './sse'

async function sendJsonRequest(
  prepared: PreparedHttpRequest,
  label: string
): Promise<{ body: Record<string, unknown>; headers: Headers }> {
  const resp = await fetch(prepared.url, {
    method: prepared.method,
    headers: prepared.headers,
    body: prepared.body,
  })
  if (!resp.ok) {
    throw new Error(`${label} returned HTTP ${resp.status}`)
  }
  const body = (await resp.json()) as Record<string, unknown>
  return { body, headers: resp.headers }
}

export class HttpProvider implements AgentProvider {
  constructor(
    private readonly providerId: string,
    private readonly providerDisplayName: string,
    private readonly defaultModel: string,
    private readonly needsApiKey: boolean
  ) {}

  id(): string {
    return this.providerId
  }

  displayName(): string {
    return this.providerDisplayName
  }

  kind(): ProviderKind {
    return 'builtin_http'
  }

  capabilities(): AgentProviderCapabilities {
    return {
      supportsResume: false,
      supportsMcp: false,
      supportsModelOverride: true,
      supportsStreaming: true,
      requiresApiKey: this.needsApiKey,
    }
  }

  async inspectStatus(cfg: AgentProviderConfig): Promise<AgentProviderDescriptor> {
    const configured = cfg.provider === this.providerId
    const hasBase = configured && Boolean(cfg.baseUrl.trim())

    return {
      id: this.providerId,
      displayName: this.providerDisplayName,
      kind: 'builtin_http',
      authState: 'ready',
      binaryPath: null,
      mcpAttached: false,
      statusDetail: hasBase
        ? `Endpoint: ${cfg.baseUrl}`
        : 'OpenAI-compatible endpoint (default https://api.openai.com/v1)',
      defaultModel: this.defaultModel,
      installCommand: null,
      loginCommand: null,
      capabilities: this.capabilities(),
    }
  }

  async listModels(cfg: AgentProviderConfig): Promise<AgentModelOption[]> {
    const protocol = resolveProtocol(this.providerId)
    const { body } = await sendJsonRequest(
      protocol.modelsRequest(cfg),
      `${this.providerDisplayName} /models`
    )
    const models = protocol.parseModels(body, this.defaultModel, this.providerId)
    if (models.length === 0) {
      models.push({
        id: this.defaultModel,
        label: this.defaultModel,
        description: 'Default',
        isDefault: true,
        effortLevels: effortLevelsForHttpModel(this.providerId, this.defaultModel),
        quota: null,
      })
    }
    return models
  }

  async inspectQuota(
    _cfg: AgentProviderConfig,
    cached: AgentQuotaSnapshot | null
  ): Promise<AgentQuotaSnapshot | null> {
    if (!cached) return null
    if (
      cached.remainingPercent === null &&
      cached.requestsRemaining === null &&
      cached.tokensRemaining === null
    ) {
      return null
    }
    return cached
  }

  attachMcp(): void {
    throw new Error(
      `Provider '${this.providerId}' uses direct OpenAI-compatible HTTP calls; supply tools via streamLlm/runLlm instead of MCP`
    )
  }

  detachMcp(): void {
    throw new Error(
      `Provider '${this.providerId}' uses direct OpenAI-compatible HTTP calls and does not manage external MCP config`
    )
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const cfg: AgentProviderConfig = {
      provider: this.providerId,
      baseUrl: '',
      model: req.model ?? this.defaultModel,
      effort: req.effort ?? '',
      apiKey: '',
      maxSteps: 12,
      autoApproveTools: req.autoApproveTools,
    }
    const sessionId =
      req.externalSessionId?.trim() || req.chatId?.trim() || nextGeneratedSessionId('llm')
    await streamLlmWithTools(
      cfg,
      {
        sessionId,
        messages: [{ role: 'user', content: req.prompt }],
        systemContext: req.systemContext,
      },
      null,
      onEvent,
      signal
    )
  }
}

function validateHttpApiKey(cfg: AgentProviderConfig, requiresKey: boolean): void {
  if (requiresKey && !cfg.apiKey.trim()) {
    throw new Error(`API key is required for HTTP provider '${cfg.provider}'`)
  }
}

function resolveLlmSessionId(explicit?: string | null): string {
  const trimmed = explicit?.trim()
  return trimmed ? trimmed : nextGeneratedSessionId('llm')
}

async function streamLlmOnce(
  protocol: HttpProtocol,
  cfg: AgentProviderConfig,
  messages: readonly AgentLlmMessage[],
  tools: readonly AgentToolDefinition[],
  onEvent: (event: AgentStreamEvent) => void,
  signal?: AbortSignal
): Promise<{ text: string; toolCalls: AgentToolCall[]; quota: AgentQuotaSnapshot }> {
  const startedMs = Date.now()
  const prepared = protocol.llmRequest(cfg, messages, tools, true)
  const resp = await fetch(prepared.url, {
    method: prepared.method,
    headers: prepared.headers,
    body: prepared.body,
    signal,
  })
  if (!resp.ok) {
    const bodyText = await resp.text().catch(() => '')
    const msg = bodyText.trim()
      ? `${cfg.provider} returned HTTP ${resp.status}: ${bodyText.trim()}`
      : `${cfg.provider} returned HTTP ${resp.status}`
    const snap = detectQuotaExhaustionSnapshot(cfg.provider, resolvedModel(cfg), 'provider_api', msg)
    if (snap) onEvent({ type: 'quota_updated', quota: snap })
    throw new Error(msg)
  }

  const decoder = new SseDecoder()
  const state = createSseLlmState()
  if (resp.body) {
    const reader = resp.body.getReader()
    try {
      while (true) {
        if (signal?.aborted) throw new Error('Cancelled')
        const { done, value } = await reader.read()
        if (done) break
        if (!value) continue
        for (const ev of decoder.push(value)) {
          const delta = protocol.parseLlmSse(ev.event, ev.data, state)
          if (delta) onEvent({ type: 'answer_delta', text: delta })
        }
      }
    } finally {
      reader.releaseLock()
    }
  }
  for (const ev of decoder.finish()) {
    const delta = protocol.parseLlmSse(ev.event, ev.data, state)
    if (delta) onEvent({ type: 'answer_delta', text: delta })
  }

  const finalized = finalizeSseLlmTurn(state)
  const quota = buildHttpQuotaSnapshot(
    cfg.provider,
    resolvedModel(cfg),
    resp.headers,
    finalized.usagePayload,
    startedMs
  )
  return { text: finalized.text, toolCalls: finalized.toolCalls, quota }
}

export async function streamLlmWithTools(
  cfg: AgentProviderConfig,
  req: AgentLlmRequest,
  executor: AgentToolExecutor | null,
  onEvent: (event: AgentStreamEvent) => void,
  signal?: AbortSignal
): Promise<AgentTurnResult> {
  const protocol = resolveProtocol(cfg.provider)
  const requiresKey = Boolean(getHttpProviderSpec(cfg.provider).requiresApiKey)
  validateHttpApiKey(cfg, requiresKey)

  const sessionId = resolveLlmSessionId(req.sessionId)
  onEvent({ type: 'session_started', sessionId })

  const history: AgentLlmMessage[] = []
  if (req.systemContext?.trim()) {
    history.push({ role: 'system', content: req.systemContext })
  }
  history.push(...req.messages)

  const tools = req.tools ?? []
  const maxRounds = Math.min(32, Math.max(1, req.maxToolRounds ?? 8))
  for (let round = 0; round < maxRounds; round += 1) {
    if (signal?.aborted) throw new Error('Cancelled')
    let turn: { text: string; toolCalls: AgentToolCall[]; quota: AgentQuotaSnapshot }
    try {
      turn = await streamLlmOnce(protocol, cfg, history, tools, onEvent, signal)
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      onEvent({ type: 'failed', error: msg })
      throw err
    }
    onEvent({ type: 'quota_updated', quota: turn.quota })

    if (turn.toolCalls.length === 0) {
      history.push({ role: 'assistant', content: turn.text })
      onEvent({ type: 'completed', answer: turn.text, sessionId })
      return { sessionId, answer: turn.text, messages: history, quota: turn.quota }
    }

    if (!executor) {
      const err = `Model requested tool call '${turn.toolCalls[0].name}' but no AgentToolExecutor was provided`
      onEvent({ type: 'failed', error: err })
      throw new Error(err)
    }

    history.push({ role: 'assistant', content: turn.text, toolCalls: turn.toolCalls })
    for (const call of turn.toolCalls) {
      if (signal?.aborted) throw new Error('Cancelled')
      onEvent({
        type: 'step',
        action: 'tool_call',
        text: `${call.name}(${JSON.stringify(call.arguments)})`,
        url: null,
      })
      let output: string
      try {
        output = await executor.executeTool(call)
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err)
        onEvent({ type: 'failed', error: msg })
        throw err
      }
      history.push({ role: 'tool', content: output, toolCallId: call.id })
    }
  }

  const err = `Exceeded max tool rounds (${maxRounds}) without final answer`
  onEvent({ type: 'failed', error: err })
  throw new Error(err)
}

export async function completeJson(
  cfg: AgentProviderConfig,
  systemPrompt: string,
  userPrompt: string
): Promise<{ json: Record<string, unknown>; quota: AgentQuotaSnapshot }> {
  const protocol = resolveProtocol(cfg.provider)
  const startedMs = Date.now()
  const { body, headers } = await sendJsonRequest(
    protocol.completionRequest(cfg, systemPrompt, userPrompt),
    cfg.provider
  )
  const quota = buildHttpQuotaSnapshot(cfg.provider, cfg.model, headers, body, startedMs)
  const rawText = protocol.extractCompletionText(body)
  const cleaned = rawText
    .trim()
    .replace(/^```json\s*/i, '')
    .replace(/^```\s*/, '')
    .replace(/\s*```$/, '')
    .trim()
  const parsed = JSON.parse(cleaned) as Record<string, unknown>
  return { json: parsed, quota }
}
