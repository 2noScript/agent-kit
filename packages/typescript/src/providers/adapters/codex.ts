import { existsSync, readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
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
  type AgentModelOption,
  type AgentProviderConfig,
  type AgentProviderDescriptor,
  type AgentQuotaSnapshot,
  type AgentStreamEvent,
  type AgentTurnRequest,
} from '../types'

function codexHomeDir(): string {
  return process.env.CODEX_HOME?.trim() || join(homedir(), '.codex')
}

export class CodexProvider implements AgentProvider {
  id = () => 'codex'
  displayName = () => getCliProviderSpec('codex').displayName
  kind = () => 'external_cli' as const
  capabilities = () => CLI_CAPABILITIES

  async inspectStatus(_cfg: AgentProviderConfig, mcpServerName: string): Promise<AgentProviderDescriptor> {
    const spec = getCliProviderSpec('codex')
    const binary = resolveCliBinary('codex')
    if (!binary) {
      return makeCliDescriptor({
        id: 'codex',
        displayName: spec.displayName,
        mcpServerName,
        authState: 'not_installed',
        binaryPath: null,
        statusDetail: 'Codex CLI not found on this machine',
        defaultModel: spec.defaultModel,
        installCommand: spec.installCommand,
        loginCommand: spec.loginCommand,
      })
    }
    let authState: AgentProviderDescriptor['authState'] = 'not_authenticated'
    let statusDetail = 'Run `codex login` in terminal'
    try {
      const out = await runProbeCommand(binary, ['login', 'status'], 4_000)
      const combined = `${out.stdout}\n${out.stderr}`.trim()
      if (out.ok && !combined.toLowerCase().includes('not logged in')) {
        authState = 'ready'
        statusDetail = combined || 'Codex authenticated'
      } else if (process.env.OPENAI_API_KEY?.trim()) {
        authState = 'ready'
        statusDetail = 'Using OPENAI_API_KEY environment variable'
      }
    } catch (err) {
      authState = 'unavailable'
      statusDetail = err instanceof Error ? err.message : String(err)
    }
    const models = authState === 'ready' ? await this.listModels().catch(() => []) : []
    return makeCliDescriptor({
      id: 'codex',
      displayName: spec.displayName,
      mcpServerName,
      authState,
      binaryPath: binary,
      statusDetail,
      defaultModel: models.find((model) => model.isDefault)?.id ?? spec.defaultModel,
      installCommand: spec.installCommand,
      loginCommand: spec.loginCommand,
    })
  }

  async listModels(): Promise<AgentModelOption[]> {
    let raw: string | undefined
    const binary = resolveCliBinary('codex')
    if (binary) {
      const probe = await runProbeCommand(binary, ['debug', 'models'], 8_000).catch(() => null)
      if (probe?.ok) raw = probe.stdout
    }
    if (raw === undefined) {
      const cachePath = join(codexHomeDir(), 'models_cache.json')
      if (!existsSync(cachePath)) {
        throw new Error('Codex model catalog unavailable from CLI and local cache')
      }
      raw = readFileSync(cachePath, 'utf8')
    }
    const val = JSON.parse(raw) as { models?: unknown } | null
    if (!Array.isArray(val?.models)) throw new Error('Codex model catalog missing `models` array')
    const out: { priority: number; model: AgentModelOption }[] = []
    for (const item of val.models) {
      if (typeof item !== 'object' || item === null) continue
      const rec = item as Record<string, unknown>
      if (rec.visibility && rec.visibility !== 'list') continue
      const slug = typeof rec.slug === 'string' ? rec.slug.trim() : ''
      if (!slug) continue
      const efforts = Array.isArray(rec.supported_reasoning_levels)
        ? rec.supported_reasoning_levels
            .map((e) => e && typeof e.effort === 'string' ? e.effort.trim() : '')
            .filter(Boolean)
        : []
      out.push({
        priority: typeof rec.priority === 'number' && Number.isInteger(rec.priority) ? rec.priority : Number.MAX_SAFE_INTEGER,
        model: {
          id: slug,
          label: typeof rec.display_name === 'string' && rec.display_name.trim() ? rec.display_name.trim() : slug,
          description: typeof rec.description === 'string' ? rec.description.trim() || null : null,
          isDefault: false,
          effortLevels: efforts,
          quota: null,
        },
      })
    }
    if (out.length === 0) throw new Error('Codex model catalog returned no visible models')
    out.sort((a, b) => a.priority - b.priority)
    out[0].model.isDefault = true
    return out.map(({ model }) => model)
  }

  async inspectQuota(cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | null): Promise<AgentQuotaSnapshot> {
    if (hasQuotaTelemetry(cached) && cached) return cached
    return unavailableQuotaSnapshot(
      'codex',
      cfg.model,
      'provider_api',
      'Codex quota telemetry is currently unavailable.'
    )
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const binary = requireCliBinaryForTurn('codex', 'Codex CLI', onEvent)
    const prompt = composeTurnPrompt(req.systemContext, req.prompt)
    const args = ['exec', '--json', '--skip-git-repo-check']
    if (req.autoApproveTools) args.push('--dangerously-bypass-approvals-and-sandbox')
    else args.push('--sandbox', 'workspace-write')

    const requestedThreadId = req.sessionId?.trim() ?? ''
    if (requestedThreadId) args.push('resume')
    if (req.model?.trim()) args.push('-m', req.model.trim())
    if (req.effort?.trim() && req.effort.trim() !== 'default') {
      args.push('-c', `model_reasoning_effort="${req.effort.trim()}"`)
    }
    if (requestedThreadId) args.push(requestedThreadId)
    args.push(prompt)

    const state = { sessionId: null as string | null, latestMessage: '', turnError: null as string | null }
    try {
      await runStreamingCli(
        binary,
        args,
        req.workingDir,
        (line) => {
          try {
            const val = JSON.parse(line) as Record<string, unknown>
            if (!val || state.turnError) return
            if (val.type === 'thread.started' && typeof val.thread_id === 'string') {
              const threadId = val.thread_id.trim()
              if (!threadId) return
              const expectedId = requestedThreadId || state.sessionId
              if (expectedId && threadId !== expectedId) {
                state.turnError = 'Codex returned a different thread ID'
                return
              }
              if (!state.sessionId) {
                state.sessionId = threadId
                onEvent({ type: 'session_started', sessionId: threadId })
              }
            } else if (val.type === 'item.completed') {
              const item = val.item as Record<string, unknown> | undefined
              if (item?.type === 'agent_message' && typeof item.text === 'string') {
                state.latestMessage = item.text
                onEvent({ type: 'answer_delta', text: item.text })
              } else if (item?.type === 'mcp_tool_call' || item?.type === 'command_execution') {
                onEvent({
                  type: 'step',
                  action: String(item.tool ?? item.command ?? item.type),
                  text: compactSummary(JSON.stringify(item)),
                  url: null,
                })
              }
            } else if (val.type === 'turn.failed' || val.type === 'error') {
              state.turnError = String((val.error as Record<string, unknown> | undefined)?.message ?? val.message ?? 'Codex turn failed')
            }
          } catch {
            // ignore non-json stdout
          }
        },
        signal
      )
    } catch (err) {
      failCliTurn('codex', req.model, state.turnError ?? (err instanceof Error ? err.message : String(err)), onEvent)
    }

    if (state.turnError) failCliTurn('codex', req.model, state.turnError, onEvent)
    const sessionId = state.sessionId || requestedThreadId
    if (!sessionId) failCliTurn('codex', req.model, 'Codex finished without returning a thread ID', onEvent)
    onEvent({ type: 'completed', answer: state.latestMessage, sessionId })
  }
}
