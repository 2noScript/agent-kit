export type ProviderKind = 'builtin_http' | 'external_cli'

export type ProviderAuthState =
  | 'ready'
  | 'not_installed'
  | 'not_authenticated'
  | 'needs_api_key'
  | 'unavailable'

export interface AgentProviderCapabilities {
  supportsResume: boolean
  supportsMcp: boolean
  supportsModelOverride: boolean
  supportsStreaming: boolean
  requiresApiKey: boolean
}

export interface AgentQuotaWindow {
  id: string
  label: string
  remainingPercent: number | null
  status: 'ok' | 'warning' | 'exhausted'
  resetAt: string | null
  detail: string | null
}

export interface AgentQuotaSnapshot {
  providerId: string
  modelId: string | null
  source: 'provider_api' | 'cli_stream' | 'local_usage' | 'unsupported'
  status: 'ok' | 'warning' | 'exhausted'
  remainingPercent: number | null
  windows: AgentQuotaWindow[]
  tokensPerSec: number | null
  summary: string
  usedTokens: number | null
  inputTokens: number | null
  outputTokens: number | null
  totalCostUsd: number | null
  requestsRemaining: number | null
  requestsLimit: number | null
  tokensRemaining: number | null
  tokensLimit: number | null
  resetAt: string | null
  updatedAt: number
}

export interface AgentModelOption {
  id: string
  label: string
  description: string | null
  isDefault: boolean
  effortLevels: string[]
  quota: AgentQuotaSnapshot | null
}

export interface AgentProviderDescriptor {
  id: string
  displayName: string
  kind: ProviderKind
  authState: ProviderAuthState
  binaryPath: string | null
  mcpAttached: boolean
  statusDetail: string
  defaultModel: string
  installCommand: string | null
  loginCommand: string | null
  capabilities: AgentProviderCapabilities
}

export interface AgentProviderConfig {
  provider: string
  baseUrl: string
  model: string
  effort: string
  apiKey: string
  maxSteps: number
  autoApproveTools: boolean
}

export interface AgentTurnRequest {
  chatId: string
  turnId: string
  contextId: string
  contextName: string
  prompt: string
  systemContext: string
  model: string | null
  effort: string | null
  externalSessionId: string | null
  mcpUrl: string
  mcpServerName: string
  workingDir: string
  autoApproveTools: boolean
}

export type AgentStreamEvent =
  | { type: 'session_started'; sessionId: string }
  | { type: 'step'; action: string; text: string; url: string | null }
  | { type: 'answer_delta'; text: string }
  | { type: 'quota_updated'; quota: AgentQuotaSnapshot }
  | { type: 'completed'; answer: string; sessionId: string | null }
  | { type: 'failed'; error: string }

export interface McpAgentInfo {
  id: string
  displayName: string
  category: string
  connected: boolean
  detected: boolean
}

export function quotaStatusForPercent(
  remainingPercent: number | null,
  explicit?: string | null
): 'ok' | 'warning' | 'exhausted' {
  if (explicit === 'rejected' || explicit === 'exhausted') return 'exhausted'
  if (explicit === 'allowed_warning' || explicit === 'warning') return 'warning'
  if (remainingPercent !== null) {
    if (remainingPercent <= 0) return 'exhausted'
    if (remainingPercent <= 20) return 'warning'
  }
  return 'ok'
}

export function computeTokensPerSec(outputTokens: number | null, startedMs: number): number | null {
  if (!outputTokens || outputTokens <= 0) return null
  const secs = (Date.now() - startedMs) / 1_000
  if (secs < 0.05) return null
  return Math.round((outputTokens / secs) * 10) / 10
}

export function detectQuotaExhaustionSnapshot(
  providerId: string,
  modelId: string | null,
  source: AgentQuotaSnapshot['source'],
  errText: string
): AgentQuotaSnapshot | null {
  const lower = errText.toLowerCase()
  const markers = [
    'quota',
    'rate limit',
    'rate_limit',
    'usage_limit',
    'resource_exhausted',
    '429',
    'credit balance',
    'limit reached',
  ]
  if (!markers.some((m) => lower.includes(m))) {
    return null
  }
  const now = Math.floor(Date.now() / 1000)
  return {
    providerId,
    modelId,
    source,
    status: 'exhausted',
    remainingPercent: 0,
    windows: [
      {
        id: 'limit',
        label: 'Limit',
        remainingPercent: 0,
        status: 'exhausted',
        resetAt: null,
        detail: errText.slice(0, 120),
      },
    ],
    tokensPerSec: null,
    summary: errText.slice(0, 160),
    usedTokens: null,
    inputTokens: null,
    outputTokens: null,
    totalCostUsd: null,
    requestsRemaining: null,
    requestsLimit: null,
    tokensRemaining: null,
    tokensLimit: null,
    resetAt: null,
    updatedAt: now,
  }
}
