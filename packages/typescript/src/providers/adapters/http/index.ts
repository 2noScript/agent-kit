import { getHttpProviderSpec } from '../../../catalog'
import { AgentError } from '../../../errors'
import type { AgentProvider } from '../../provider'
import {
  detectQuotaExhaustionSnapshot,
  failedStreamEvent,
  hasQuotaTelemetry,
  nextGeneratedSessionId,
  unavailableQuotaSnapshot,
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
  provider: string,
  label: string
): Promise<{ body: Record<string, unknown>; headers: Headers }> {
  let resp: Response
  try {
    resp = await fetch(prepared.url, {
      method: prepared.method,
      headers: prepared.headers,
      body: prepared.body,
    })
  } catch (err) {
    const wrapped = AgentError.fromUnknown(err, provider)
    throw wrapped.code === 'upstream'
      ? AgentError.network(provider, `${label} request failed: ${wrapped.message}`)
      : wrapped
  }
  if (!resp.ok) {
    const bodyText = await resp.text().catch(() => '')
    throw AgentError.fromHttpResponse(provider, label, resp.status, bodyText)
  }
  try {
    const body = (await resp.json()) as Record<string, unknown>
    return { body, headers: resp.headers }
  } catch (err) {
    throw AgentError.upstream(
      provider,
      `${label} returned invalid JSON: ${err instanceof Error ? err.message : String(err)}`
    )
  }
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
      this.providerId,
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
    cfg: AgentProviderConfig,
    cached: AgentQuotaSnapshot | null
  ): Promise<AgentQuotaSnapshot> {
    if (hasQuotaTelemetry(cached) && cached) return cached
    return unavailableQuotaSnapshot(
      this.providerId,
      cfg.model,
      'unsupported',
      'HTTP provider does not expose standalone quota; rate-limit headers and token usage are captured on responses.'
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
      req.sessionId?.trim() || req.chatId?.trim() || nextGeneratedSessionId('llm')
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

function failStreamTurn(
  err: unknown,
  providerId: string,
  onEvent: (event: AgentStreamEvent) => void
): never {
  const agentErr = AgentError.fromUnknown(err, providerId)
  onEvent(failedStreamEvent(agentErr))
  throw agentErr
}

function validateHttpApiKey(cfg: AgentProviderConfig, requiresKey: boolean): void {
  if (requiresKey && !cfg.apiKey.trim()) {
    throw AgentError.authentication(
      cfg.provider,
      `API key is required for HTTP provider '${cfg.provider}'`
    )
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
  sessionId: string,
  onEvent: (event: AgentStreamEvent) => void,
  signal?: AbortSignal
): Promise<{ text: string; toolCalls: AgentToolCall[]; quota: AgentQuotaSnapshot }> {
  const startedMs = Date.now()
  const prepared = protocol.llmRequest(cfg, messages, tools, true, sessionId)
  let resp: Response
  try {
    resp = await fetch(prepared.url, {
      method: prepared.method,
      headers: prepared.headers,
      body: prepared.body,
      signal,
    })
  } catch (err) {
    const wrapped = AgentError.fromUnknown(err, cfg.provider)
    throw wrapped.code === 'upstream'
      ? AgentError.network(cfg.provider, `${cfg.provider} request failed: ${wrapped.message}`)
      : wrapped
  }
  if (!resp.ok) {
    const bodyText = await resp.text().catch(() => '')
    const agentErr = AgentError.fromHttpResponse(cfg.provider, cfg.provider, resp.status, bodyText)
    const snap = detectQuotaExhaustionSnapshot(
      cfg.provider,
      resolvedModel(cfg),
      'provider_api',
      agentErr.message
    )
    if (snap) onEvent({ type: 'quota_updated', quota: snap })
    throw agentErr
  }

  const contentType = (resp.headers.get('content-type') ?? '').toLowerCase()
  if (contentType.includes('application/json') && !contentType.includes('text/event-stream')) {
    const rawJson = (await resp.json()) as Record<string, unknown>
    const extracted = protocol.extractNonStreamTurn(rawJson)
    if (extracted.text) {
      onEvent({ type: 'answer_delta', text: extracted.text })
    }
    const quota = buildHttpQuotaSnapshot(
      cfg.provider,
      resolvedModel(cfg),
      resp.headers,
      extracted.usagePayload,
      startedMs
    )
    return { text: extracted.text, toolCalls: extracted.toolCalls, quota }
  }

  const decoder = new SseDecoder()
  const state = createSseLlmState()
  if (resp.body) {
    const reader = resp.body.getReader()
    try {
      while (true) {
        if (signal?.aborted) throw AgentError.cancelled('Cancelled', cfg.provider)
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

export type AgentSteerDrain = () => readonly string[] | string | null | undefined

function collectSteers(drainSteers?: AgentSteerDrain | null): string[] {
  if (!drainSteers) return []
  const raw = drainSteers()
  if (!raw) return []
  const list = typeof raw === 'string' ? [raw] : raw
  return list.map((s) => s.trim()).filter((s) => s.length > 0)
}

export async function streamLlmWithTools(
  cfg: AgentProviderConfig,
  req: AgentLlmRequest,
  executor: AgentToolExecutor | null,
  onEvent: (event: AgentStreamEvent) => void,
  signal?: AbortSignal
): Promise<AgentTurnResult> {
  return await streamLlmWithToolsSteerable(cfg, req, executor, null, onEvent, signal)
}

export async function streamLlmWithToolsSteerable(
  cfg: AgentProviderConfig,
  req: AgentLlmRequest,
  executor: AgentToolExecutor | null,
  drainSteers: AgentSteerDrain | null,
  onEvent: (event: AgentStreamEvent) => void,
  signal?: AbortSignal
): Promise<AgentTurnResult> {
  let protocol: HttpProtocol
  try {
    protocol = resolveProtocol(cfg.provider)
    const requiresKey = Boolean(getHttpProviderSpec(cfg.provider).requiresApiKey)
    validateHttpApiKey(cfg, requiresKey)
  } catch (err) {
    failStreamTurn(err, cfg.provider, onEvent)
  }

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
    if (signal?.aborted) {
      failStreamTurn(AgentError.cancelled('Cancelled', cfg.provider), cfg.provider, onEvent)
    }
    for (const steer of collectSteers(drainSteers)) {
      history.push({ role: 'user', content: steer })
    }

    let turn: { text: string; toolCalls: AgentToolCall[]; quota: AgentQuotaSnapshot }
    try {
      turn = await streamLlmOnce(protocol, cfg, history, tools, sessionId, onEvent, signal)
    } catch (err) {
      failStreamTurn(err, cfg.provider, onEvent)
    }
    onEvent({ type: 'quota_updated', quota: turn.quota })

    if (turn.toolCalls.length === 0) {
      const pendingAfterText = round + 1 < maxRounds ? collectSteers(drainSteers) : []
      if (pendingAfterText.length > 0) {
        history.push({ role: 'assistant', content: turn.text })
        for (const steer of pendingAfterText) {
          history.push({ role: 'user', content: steer })
        }
        continue
      }
      history.push({ role: 'assistant', content: turn.text })
      onEvent({ type: 'completed', answer: turn.text, sessionId })
      return { sessionId, answer: turn.text, messages: history, quota: turn.quota }
    }

    if (!executor) {
      failStreamTurn(
        AgentError.toolExecution(
          cfg.provider,
          `Model requested tool call '${turn.toolCalls[0].name}' but no AgentToolExecutor was provided`
        ),
        cfg.provider,
        onEvent
      )
    }

    history.push({ role: 'assistant', content: turn.text, toolCalls: turn.toolCalls })
    const interruptedSteers: string[] = []
    for (const call of turn.toolCalls) {
      if (signal?.aborted) {
        failStreamTurn(AgentError.cancelled('Cancelled', cfg.provider), cfg.provider, onEvent)
      }
      if (interruptedSteers.length > 0) {
        history.push({
          role: 'tool',
          content: 'Skipped: interrupted by new user instruction.',
          toolCallId: call.id,
        })
        continue
      }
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
        failStreamTurn(AgentError.toolExecution(cfg.provider, msg), cfg.provider, onEvent)
      }
      history.push({ role: 'tool', content: output, toolCallId: call.id })
      const newlySteered = collectSteers(drainSteers)
      if (newlySteered.length > 0) {
        interruptedSteers.push(...newlySteered)
      }
    }
    for (const steer of interruptedSteers) {
      history.push({ role: 'user', content: steer })
    }
  }

  failStreamTurn(
    AgentError.toolExecution(
      cfg.provider,
      `Exceeded max tool rounds (${maxRounds}) without final answer`
    ),
    cfg.provider,
    onEvent
  )
}

export async function completeJson(
  cfg: AgentProviderConfig,
  systemPrompt: string,
  userPrompt: string,
  sessionId?: string | null
): Promise<{ json: Record<string, unknown>; quota: AgentQuotaSnapshot }> {
  const protocol = resolveProtocol(cfg.provider)
  const startedMs = Date.now()
  const { body, headers } = await sendJsonRequest(
    protocol.completionRequest(cfg, systemPrompt, userPrompt, sessionId),
    cfg.provider,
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
  try {
    const parsed = JSON.parse(cleaned) as Record<string, unknown>
    return { json: parsed, quota }
  } catch (err) {
    throw AgentError.upstream(
      cfg.provider,
      `Invalid JSON response from model: ${err instanceof Error ? err.message : String(err)}`
    )
  }
}
