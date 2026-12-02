import {
  looksLikeQuotaExhaustion,
  type AgentError,
  type AgentErrorCode,
} from '../errors'

export { type AgentErrorCode } from '../errors'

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

export type QuotaStatus = 'ok' | 'warning' | 'exhausted' | 'unavailable'
export type QuotaSource = 'provider_api' | 'cli_stream' | 'local_usage' | 'unsupported'

export interface AgentQuotaWindow {
  id: string
  label: string
  remainingPercent: number | null
  status: QuotaStatus
  resetAt: string | null
  detail: string | null
}

export interface AgentQuotaUsage {
  usedTokens: number | null
  inputTokens: number | null
  outputTokens: number | null
  tokensPerSec: number | null
  totalCostUsd: number | null
}

export interface AgentQuotaSnapshot {
  providerId: string
  modelId: string | null
  available: boolean
  source: QuotaSource
  status: QuotaStatus
  remainingPercent: number | null
  windows: AgentQuotaWindow[]
  resetAt: string | null
  usage: AgentQuotaUsage | null
  summary: string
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
  sessionId: string | null
  workingDir: string
  autoApproveTools: boolean
}

export interface AgentTurnResult {
  sessionId: string
  answer: string
  messages: AgentLlmMessage[]
  quota: AgentQuotaSnapshot | null
}

export type AgentLlmRole = 'system' | 'user' | 'assistant' | 'tool'

export interface AgentToolDefinition {
  name: string
  description: string
  parameters: Record<string, unknown>
}

export interface AgentToolCall {
  id: string
  name: string
  arguments: Record<string, unknown>
}

export interface AgentLlmMessage {
  role: AgentLlmRole
  content: string
  toolCallId?: string | null
  toolCalls?: AgentToolCall[]
}

export interface AgentLlmRequest {
  sessionId?: string | null
  messages: AgentLlmMessage[]
  tools?: AgentToolDefinition[]
  systemContext?: string
  maxToolRounds?: number
}

export interface AgentToolExecutor {
  executeTool(call: AgentToolCall): Promise<string>
}

let sessionSeq = 1
export function nextGeneratedSessionId(prefix: string): string {
  const seq = sessionSeq++
  const ts = Date.now().toString(16)
  return `${prefix}-${ts}-${seq}`
}

export type AgentStreamEvent =
  | { type: 'session_started'; sessionId: string }
  | { type: 'step'; action: string; text: string; url: string | null }
  | { type: 'answer_delta'; text: string }
  | { type: 'quota_updated'; quota: AgentQuotaSnapshot }
  | { type: 'completed'; answer: string; sessionId: string | null }
  | {
      type: 'failed'
      error: string
      code?: AgentErrorCode
      message?: string
      statusCode?: number | null
      provider?: string | null
      detail?: string | null
      retryable?: boolean
    }

export function failedStreamEvent(err: AgentError): Extract<AgentStreamEvent, { type: 'failed' }> {
  return {
    type: 'failed',
    error: err.message,
    code: err.code,
    message: err.message,
    statusCode: err.statusCode,
    provider: err.provider,
    detail: err.detail,
    retryable: err.retryable,
  }
}

export function quotaStatusForPercent(
  remainingPercent: number | null,
  explicit?: string | null
): QuotaStatus {
  if (explicit === 'rejected' || explicit === 'exhausted') return 'exhausted'
  if (explicit === 'allowed_warning' || explicit === 'warning') return 'warning'
  if (remainingPercent !== null) {
    if (remainingPercent <= 0) return 'exhausted'
    if (remainingPercent <= 20) return 'warning'
    return 'ok'
  }
  if (explicit === 'allowed') return 'ok'
  return 'unavailable'
}

export function nonEmptyQuotaUsage(usage: AgentQuotaUsage): AgentQuotaUsage | null {
  if (
    usage.usedTokens === null &&
    usage.inputTokens === null &&
    usage.outputTokens === null &&
    usage.tokensPerSec === null &&
    usage.totalCostUsd === null
  ) {
    return null
  }
  return usage
}

export function hasQuotaTelemetry(snapshot: AgentQuotaSnapshot | null | undefined): boolean {
  return Boolean(
    snapshot &&
      snapshot.available &&
      (snapshot.remainingPercent !== null || snapshot.windows.length > 0 || snapshot.usage !== null)
  )
}

export function unavailableQuotaSnapshot(
  providerId: string,
  modelId: string | null,
  source: QuotaSource,
  summary: string
): AgentQuotaSnapshot {
  const cleanModel = modelId?.trim() ? modelId.trim() : null
  return {
    providerId,
    modelId: cleanModel,
    available: false,
    source,
    status: 'unavailable',
    remainingPercent: null,
    windows: [],
    resetAt: null,
    usage: null,
    summary,
    updatedAt: Math.floor(Date.now() / 1_000),
  }
}

export function usageQuotaSnapshot(
  providerId: string,
  modelId: string | null,
  source: QuotaSource,
  usage: AgentQuotaUsage,
  summary: string
): AgentQuotaSnapshot {
  const cleanUsage = nonEmptyQuotaUsage(usage)
  return {
    providerId,
    modelId,
    available: cleanUsage !== null,
    source,
    status: 'unavailable',
    remainingPercent: null,
    windows: [],
    resetAt: null,
    usage: cleanUsage,
    summary,
    updatedAt: Math.floor(Date.now() / 1_000),
  }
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
  if (!looksLikeQuotaExhaustion(errText)) {
    return null
  }
  const now = Math.floor(Date.now() / 1000)
  return {
    providerId,
    modelId,
    available: true,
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
    resetAt: null,
    usage: null,
    summary: errText.slice(0, 160),
    updatedAt: now,
  }
}
