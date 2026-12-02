import {
  computeTokensPerSec,
  nonEmptyQuotaUsage,
  quotaStatusForPercent,
  type AgentQuotaSnapshot,
  type AgentQuotaWindow,
} from '../../types'

function headerInt(headers: Headers, name: string): number | null {
  const raw = headers.get(name)?.trim()
  if (!raw) return null
  const num = Number.parseInt(raw, 10)
  return Number.isFinite(num) ? num : null
}

function headerFloat(headers: Headers, name: string): number | null {
  const raw = headers.get(name)?.trim()
  if (!raw) return null
  const num = Number.parseFloat(raw)
  return Number.isFinite(num) ? num : null
}

function headerStr(headers: Headers, name: string): string | null {
  const raw = headers.get(name)?.trim()
  return raw || null
}

function pushUnifiedWindow(
  windows: AgentQuotaWindow[],
  headers: Headers,
  id: string,
  label: string,
  prefix: string
): void {
  const util = headerFloat(headers, `${prefix}-utilization`)
  if (util === null) return
  const rem = Math.min(100, Math.max(0, (1 - util) * 100))
  const st = headerStr(headers, `${prefix}-status`)
  windows.push({
    id,
    label,
    remainingPercent: rem,
    status: quotaStatusForPercent(rem, st),
    resetAt: headerStr(headers, `${prefix}-reset`),
    detail: null,
  })
}

function pushRatioWindow(
  windows: AgentQuotaWindow[],
  id: string,
  label: string,
  rem: number | null,
  lim: number | null,
  resetAt: string | null
): void {
  if (rem === null || lim === null || lim <= 0) return
  const pct = Math.min(100, Math.max(0, (rem / lim) * 100))
  windows.push({
    id,
    label,
    remainingPercent: pct,
    status: quotaStatusForPercent(pct),
    resetAt,
    detail: `${rem}/${lim}`,
  })
}

function numField(obj: unknown, key: string): number | null {
  if (typeof obj !== 'object' || obj === null) return null
  const val = (obj as Record<string, unknown>)[key]
  return typeof val === 'number' && Number.isFinite(val) ? val : null
}

export function buildHttpQuotaSnapshot(
  providerId: string,
  modelId: string,
  headers: Headers,
  body: Record<string, unknown>,
  startedMs: number
): AgentQuotaSnapshot {
  const reqRem =
    headerInt(headers, 'anthropic-ratelimit-requests-remaining') ??
    headerInt(headers, 'x-ratelimit-remaining-requests')
  const reqLim =
    headerInt(headers, 'anthropic-ratelimit-requests-limit') ??
    headerInt(headers, 'x-ratelimit-limit-requests')
  const tokRem =
    headerInt(headers, 'anthropic-ratelimit-tokens-remaining') ??
    headerInt(headers, 'x-ratelimit-remaining-tokens')
  const tokLim =
    headerInt(headers, 'anthropic-ratelimit-tokens-limit') ??
    headerInt(headers, 'x-ratelimit-limit-tokens')
  const reqReset =
    headerStr(headers, 'anthropic-ratelimit-requests-reset') ??
    headerStr(headers, 'x-ratelimit-reset-requests')
  const tokReset =
    headerStr(headers, 'anthropic-ratelimit-tokens-reset') ??
    headerStr(headers, 'x-ratelimit-reset-tokens')

  const windows: AgentQuotaWindow[] = []
  pushUnifiedWindow(windows, headers, 'five_hour', '5h', 'anthropic-ratelimit-unified-5h')
  pushUnifiedWindow(windows, headers, 'seven_day', '7d', 'anthropic-ratelimit-unified-7d')
  pushRatioWindow(windows, 'requests', 'Req', reqRem, reqLim, reqReset)
  pushRatioWindow(windows, 'tokens', 'Tok', tokRem, tokLim, tokReset)

  const resetAt = windows.find((w) => w.resetAt)?.resetAt ?? reqReset ?? tokReset
  const usage = body.usage
  const usageMeta = body.usageMetadata

  const inputTokens =
    numField(usage, 'prompt_tokens') ??
    numField(usage, 'input_tokens') ??
    numField(usageMeta, 'promptTokenCount')
  const outputTokens =
    numField(usage, 'completion_tokens') ??
    numField(usage, 'output_tokens') ??
    numField(usageMeta, 'candidatesTokenCount')
  const usedTokens =
    numField(usage, 'total_tokens') ??
    numField(usageMeta, 'totalTokenCount') ??
    (inputTokens !== null && outputTokens !== null ? inputTokens + outputTokens : null)

  let remainingPercent: number | null = null
  for (const w of windows) {
    if (w.remainingPercent !== null) {
      remainingPercent = remainingPercent === null ? w.remainingPercent : Math.min(remainingPercent, w.remainingPercent)
    }
  }
  const status = quotaStatusForPercent(remainingPercent)
  const tokensPerSec = computeTokensPerSec(outputTokens, startedMs)
  const usageSummary = nonEmptyQuotaUsage({
    usedTokens,
    inputTokens,
    outputTokens,
    tokensPerSec,
    totalCostUsd: null,
  })
  const available = remainingPercent !== null || windows.length > 0 || usageSummary !== null

  const parts: string[] = []
  for (const w of windows) {
    if (w.remainingPercent !== null) parts.push(`${w.label} ${Math.round(w.remainingPercent)}%`)
  }
  if (usedTokens !== null) parts.push(`${usedTokens} tok`)
  if (tokensPerSec !== null) parts.push(`${tokensPerSec.toFixed(1)} tok/s`)

  return {
    providerId,
    modelId,
    available,
    source: 'provider_api',
    status,
    remainingPercent,
    windows,
    resetAt,
    usage: usageSummary,
    summary:
      parts.length > 0
        ? parts.join(' · ')
        : 'Connected via API (provider did not emit rate-limit headers or usage)',
    updatedAt: Math.floor(Date.now() / 1_000),
  }
}
