import { getCliProviderSpec } from '../../catalog'
import {
  CLI_CAPABILITIES,
  compactSummary,
  composeTurnPrompt,
  failCliTurn,
  makeCliDescriptor,
  requireCliBinaryForTurn,
  resolveCliBinary,
  runProbeCommand,
  runStreamingCli,
} from '../cli-common'
import type { AgentProvider } from '../provider'
import {
  hasQuotaTelemetry,
  unavailableQuotaSnapshot,
  usageQuotaSnapshot,
  type AgentModelOption,
  type AgentProviderConfig,
  type AgentProviderDescriptor,
  type AgentQuotaSnapshot,
  type AgentStreamEvent,
  type AgentTurnRequest,
} from '../types'

export function formatOpencodeModelArg(
  model: string | null | undefined,
  effort: string | null | undefined
): string | null {
  const raw = model?.trim()
  if (!raw) return null
  const base = raw.split('#', 1)[0]?.trim() ?? ''
  if (!base) return null
  const variant = effort?.trim()
  if (!variant) return raw
  return variant === 'default' ? base : `${base}#${variant}`
}

function trimString(value: unknown): string {
  return typeof value === 'string' ? value.trim() : ''
}

export function parseOpencodeApiModels(raw: string): AgentModelOption[] {
  const parsed = JSON.parse(raw.trim()) as { data?: unknown } | null
  if (!Array.isArray(parsed?.data)) {
    throw new Error('`opencode api GET /api/model` response missing `data` array')
  }
  const models: AgentModelOption[] = []
  for (const item of parsed.data) {
    if (typeof item !== 'object' || item === null) continue
    const rec = item as Record<string, unknown>
    if (rec.enabled === false) continue
    const mtype = typeof rec.type === 'string' ? rec.type.trim() : ''
    if (mtype && mtype !== 'chat') continue
    const rawId = trimString(rec.id) || trimString(rec.modelID)
    const providerId = trimString(rec.providerID)
    if (!rawId || (providerId && providerId !== 'opencode')) continue
    const fullId = rawId.includes('/') || providerId !== 'opencode' ? rawId : `opencode/${rawId}`
    if (!fullId.startsWith('opencode/') || !fullId.slice('opencode/'.length).trim()) continue
    const label =
      typeof rec.name === 'string' && rec.name.trim() ? rec.name.trim() : fullId
    const effortLevels: string[] = []
    if (Array.isArray(rec.variants)) {
      for (const v of rec.variants) {
        if (typeof v !== 'object' || v === null) continue
        const vid = typeof (v as Record<string, unknown>).id === 'string'
          ? ((v as Record<string, unknown>).id as string).trim()
          : ''
        if (vid && !effortLevels.includes(vid)) {
          effortLevels.push(vid)
        }
      }
    }
    models.push({
      id: fullId,
      label,
      description: null,
      isDefault: models.length === 0,
      effortLevels,
      quota: null,
    })
  }
  if (models.length === 0) {
    throw new Error('`opencode api GET /api/model` returned no active opencode/ chat models')
  }
  return models
}

export function parseOpencodeStatsSnapshot(
  raw: string,
  requestedModel: string | null
): AgentQuotaSnapshot | null {
  let parsed: Record<string, unknown>
  try {
    parsed = JSON.parse(raw.trim()) as Record<string, unknown>
  } catch {
    return null
  }
  const targetModel = requestedModel?.trim() || null
  const modelsList = Array.isArray(parsed.models) ? parsed.models : []
  const matched =
    targetModel === null
      ? undefined
      : modelsList.find((entry) => {
          if (typeof entry !== 'object' || entry === null) return false
          const modelObj = (entry as Record<string, unknown>).model as
            | Record<string, unknown>
            | undefined
          const id = typeof modelObj?.id === 'string' ? modelObj.id : ''
          const prov = typeof modelObj?.providerID === 'string' ? modelObj.providerID : ''
          const full = prov ? `${prov}/${id}` : id
          return targetModel === id || targetModel === full
        })
  const metrics = ((matched as Record<string, unknown> | undefined) ?? parsed) as Record<
    string,
    unknown
  >
  const tokObj = metrics.tokens as Record<string, unknown> | undefined
  if (!tokObj) return null
  const inputTokens = typeof tokObj.input === 'number' ? tokObj.input : null
  const outputTokens = typeof tokObj.output === 'number' ? tokObj.output : null
  const total = (inputTokens ?? 0) + (outputTokens ?? 0)
  const usedTokens = total > 0 ? total : null
  if (usedTokens === null) return null
  const totalCostUsd = typeof metrics.cost === 'number' ? metrics.cost : null
  const sessions = typeof parsed.sessions === 'number' ? parsed.sessions : 0

  const parts = [`24h: ${usedTokens} tok`]
  if (totalCostUsd !== null && totalCostUsd > 0) parts.push(`$${totalCostUsd.toFixed(4)}`)
  if (sessions > 0) parts.push(`${sessions} sessions`)

  return usageQuotaSnapshot(
    'opencode',
    targetModel,
    'local_usage',
    {
      usedTokens,
      inputTokens,
      outputTokens,
      tokensPerSec: null,
      totalCostUsd,
    },
    parts.join(' · ')
  )
}

export class OpenCodeProvider implements AgentProvider {
  id = () => 'opencode'
  displayName = () => getCliProviderSpec('opencode').displayName
  kind = () => 'external_cli' as const
  capabilities = () => CLI_CAPABILITIES

  async inspectStatus(_cfg: AgentProviderConfig, mcpServerName: string): Promise<AgentProviderDescriptor> {
    const spec = getCliProviderSpec('opencode')
    const binary = resolveCliBinary('opencode')
    return makeCliDescriptor({
      id: 'opencode',
      displayName: spec.displayName,
      mcpServerName,
      authState: binary ? 'ready' : 'not_installed',
      binaryPath: binary,
      statusDetail: binary ? 'OpenCode CLI ready' : 'OpenCode CLI not found on this machine',
      defaultModel: spec.defaultModel,
      installCommand: spec.installCommand,
      loginCommand: spec.loginCommand,
    })
  }

  async listModels(): Promise<AgentModelOption[]> {
    const binary = resolveCliBinary('opencode')
    if (!binary) throw new Error('OpenCode CLI is not installed')
    const out = await runProbeCommand(binary, ['api', 'GET', '/api/model'], 8_000)
    return parseOpencodeApiModels(out.stdout)
  }

  async inspectQuota(cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | null): Promise<AgentQuotaSnapshot> {
    const binary = resolveCliBinary('opencode')
    if (binary) {
      try {
        const res = await runProbeCommand(binary, ['stats', '--json', '--models', '--days', '1'], 5_000)
        const live = parseOpencodeStatsSnapshot(res.stdout, cfg.model)
        if (live) {
          if (cached?.usage?.tokensPerSec != null && live.usage) {
            live.usage.tokensPerSec = cached.usage.tokensPerSec
          }
          return live
        }
      } catch {
        // fall through to cached / unavailable
      }
    }
    if (hasQuotaTelemetry(cached) && cached) return cached
    return unavailableQuotaSnapshot(
      'opencode',
      cfg.model,
      'local_usage',
      'No OpenCode usage telemetry yet; run a turn to capture tokens.'
    )
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const binary = requireCliBinaryForTurn('opencode', 'OpenCode CLI', onEvent)
    const args = ['run', '--format', 'json']
    const modelArg = formatOpencodeModelArg(req.model, req.effort)
    if (modelArg) args.push('-m', modelArg)
    const requestedSessionId = trimString(req.sessionId)
    if (requestedSessionId) args.push('--session', requestedSessionId)
    args.push(composeTurnPrompt(req.systemContext, req.prompt))

    const state = { sessionId: null as string | null, chunks: [] as string[], error: null as string | null }
    try {
      await runStreamingCli(
        binary,
        args,
        req.workingDir,
        (line) => {
          try {
            const val = JSON.parse(line) as Record<string, unknown>
            if (state.error) return
            const sid = trimString(val.sessionID) || trimString(val.sessionId)
            if (sid && requestedSessionId && sid !== requestedSessionId) {
              state.error = 'OpenCode returned a different session than requested'
              return
            }
            if (sid && state.sessionId !== sid) {
              state.sessionId = sid
              onEvent({ type: 'session_started', sessionId: sid })
            }
            if (val.type === 'text') {
              const part = val.part as Record<string, unknown> | undefined
              const txt = typeof part?.text === 'string' ? part.text : ''
              if (txt) {
                state.chunks.push(txt)
                onEvent({ type: 'answer_delta', text: state.chunks.join('') })
              }
            } else if (val.type === 'tool_use') {
              onEvent({
                type: 'step',
                action: String((val.part as Record<string, unknown> | undefined)?.tool ?? 'tool'),
                text: compactSummary(JSON.stringify(val.part ?? {})),
                url: null,
              })
            } else if (val.type === 'error') {
              state.error = String(val.message ?? 'OpenCode CLI error')
            }
          } catch {
            // ignore
          }
        },
        signal
      )
    } catch (err) {
      failCliTurn('opencode', req.model, state.error ?? (err instanceof Error ? err.message : String(err)), onEvent)
    }
    if (state.error) failCliTurn('opencode', req.model, state.error, onEvent)
    const sessionId = state.sessionId || requestedSessionId
    if (!sessionId) {
      failCliTurn('opencode', req.model, 'OpenCode finished without returning a session ID', onEvent)
    }
    onEvent({ type: 'completed', answer: state.chunks.join(''), sessionId })
  }
}
