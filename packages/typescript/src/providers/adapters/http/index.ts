import type { AgentProvider } from '../../provider'
import type {
  AgentModelOption,
  AgentProviderCapabilities,
  AgentProviderConfig,
  AgentProviderDescriptor,
  AgentQuotaSnapshot,
  AgentStreamEvent,
  AgentTurnRequest,
  ProviderKind,
} from '../../types'
import { effortLevelsForHttpModel, resolveProtocol, type PreparedHttpRequest } from './protocols'
import { buildHttpQuotaSnapshot } from './quota'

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
      supportsStreaming: false,
      requiresApiKey: this.needsApiKey,
    }
  }

  async inspectStatus(cfg: AgentProviderConfig): Promise<AgentProviderDescriptor> {
    const configured = cfg.provider === this.providerId
    const hasKey = configured && Boolean(cfg.apiKey.trim())
    const hasBase = configured && Boolean(cfg.baseUrl.trim())

    let authState: AgentProviderDescriptor['authState'] = 'needs_api_key'
    let statusDetail = 'Configure API key in AI Agent & Provider settings'
    if (!this.needsApiKey) {
      authState = 'ready'
      statusDetail = hasBase ? `Endpoint: ${cfg.baseUrl}` : 'Set Base URL in AI Agent & Provider settings'
    } else if (hasKey) {
      const activeModel = cfg.model.trim() || this.defaultModel
      authState = 'ready'
      statusDetail = `API key configured (${activeModel})`
    }

    return {
      id: this.providerId,
      displayName: this.providerDisplayName,
      kind: 'builtin_http',
      authState,
      binaryPath: null,
      mcpAttached: false,
      statusDetail,
      defaultModel: this.defaultModel,
      installCommand: null,
      loginCommand: null,
      capabilities: this.capabilities(),
    }
  }

  async listModels(cfg: AgentProviderConfig): Promise<AgentModelOption[]> {
    if (this.needsApiKey && (cfg.provider !== this.providerId || !cfg.apiKey.trim())) {
      throw new Error(`Configure your ${this.providerDisplayName} API key to fetch available models`)
    }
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
      this.providerId === 'custom' &&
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
      `Provider '${this.providerId}' uses direct HTTP completions and does not require external MCP setup`
    )
  }

  detachMcp(): void {
    throw new Error(
      `Provider '${this.providerId}' uses direct HTTP completions and does not require external MCP setup`
    )
  }

  async executeTurn(_req: AgentTurnRequest, _onEvent: (event: AgentStreamEvent) => void): Promise<void> {
    throw new Error(`Direct HTTP provider '${this.providerId}' executes via completeJson / runHostLoop`)
  }
}

export async function completeJson(
  cfg: AgentProviderConfig,
  systemPrompt: string,
  userPrompt: string
): Promise<{ json: Record<string, unknown>; quota: AgentQuotaSnapshot }> {
  const protocol = resolveProtocol(cfg.provider)
  if (cfg.provider !== 'custom' && !cfg.apiKey.trim()) {
    throw new Error(`API key is required for HTTP provider '${cfg.provider}'`)
  }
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
