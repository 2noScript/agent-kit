import { existsSync } from 'node:fs'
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

function hasAntigravityProfile(): boolean {
  const root = join(homedir(), '.gemini')
  return (
    existsSync(join(root, 'antigravity-cli')) ||
    existsSync(join(root, 'antigravity')) ||
    existsSync(join(root, 'oauth_creds.json'))
  )
}

const effortLevels = ['low', 'medium', 'high', 'xhigh', 'max'] as const

function parseAgyModels(raw: string): AgentModelOption[] {
  const models = new Map<string, AgentModelOption>()
  for (const line of raw.split(/[\r\n]/)) {
    const row = /^([a-z0-9][a-z0-9._:/-]*)(?:[ \t]*\t[ \t]*| {2,}| (?=\())(.+)$/.exec(line.trim())
    if (!row) continue
    const [, rawId, rawLabel] = row
    const effort = effortLevels.find((level) => rawId.endsWith(`-${level}`))
    const id = effort ? rawId.slice(0, -(effort.length + 1)) : rawId
    const label = rawLabel.replace(/\s*\((?:low|medium|high|xhigh|max)\)$/i, '').trim()
    const model: AgentModelOption = models.get(id) ?? {
      id,
      label: label.startsWith('(') ? rawId : label,
      description: label.startsWith('(') ? label : null,
      isDefault: models.size === 0 || /default/i.test(rawLabel),
      effortLevels: [],
      quota: null,
    }
    if (/default/i.test(rawLabel)) model.isDefault = true
    if (effort && !model.effortLevels.includes(effort)) model.effortLevels.push(effort)
    models.set(id, model)
  }
  for (const model of models.values()) {
    model.effortLevels = effortLevels.filter((effort) => model.effortLevels.includes(effort))
  }
  if (models.size === 0) throw new Error('`agy models` returned no supported models')
  return [...models.values()]
}

function conversationId(value: Record<string, unknown> | undefined): string {
  for (const key of ['conversation_id', 'conversationId', 'session_id', 'sessionId']) {
    const id = value?.[key]
    if (typeof id === 'string' && id.trim()) return id.trim()
  }
  return ''
}

export class AntigravityProvider implements AgentProvider {
  id = () => 'antigravity'
  displayName = () => getCliProviderSpec('antigravity').displayName
  kind = () => 'external_cli' as const
  capabilities = () => CLI_CAPABILITIES

  async inspectStatus(_cfg: AgentProviderConfig, mcpServerName: string): Promise<AgentProviderDescriptor> {
    const spec = getCliProviderSpec('antigravity')
    const binary = resolveCliBinary('antigravity')
    if (!binary) {
      return makeCliDescriptor({
        id: 'antigravity',
        displayName: spec.displayName,
        mcpServerName,
        authState: 'not_installed',
        binaryPath: null,
        statusDetail: 'Antigravity CLI (`agy`) not found on this machine',
        defaultModel: spec.defaultModel,
        installCommand: spec.installCommand,
        loginCommand: spec.loginCommand,
      })
    }
    const ready = hasAntigravityProfile()
    return makeCliDescriptor({
      id: 'antigravity',
      displayName: spec.displayName,
      mcpServerName,
      authState: ready ? 'ready' : 'not_authenticated',
      binaryPath: binary,
      statusDetail: ready ? 'Antigravity profile detected' : 'Sign in via `agy acp --login`',
      defaultModel: spec.defaultModel,
      installCommand: spec.installCommand,
      loginCommand: spec.loginCommand,
    })
  }

  async listModels(): Promise<AgentModelOption[]> {
    const binary = resolveCliBinary('antigravity')
    if (!binary) throw new Error('Antigravity CLI (`agy`) is not installed')
    const out = await runProbeCommand(binary, ['models'], 20_000)
    if (!out.ok) throw new Error(`\`agy models\` failed: ${compactSummary(out.stderr) || out.exitCode}`)
    return parseAgyModels(out.stdout)
  }

  async inspectQuota(cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | null): Promise<AgentQuotaSnapshot> {
    if (hasQuotaTelemetry(cached) && cached) return cached
    return unavailableQuotaSnapshot(
      'antigravity',
      cfg.model,
      'provider_api',
      'Antigravity quota telemetry is currently unavailable.'
    )
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const binary = requireCliBinaryForTurn('antigravity', 'Antigravity CLI (`agy`)', onEvent)
    const args = [
      '-p',
      composeTurnPrompt(req.systemContext, req.prompt),
      '--output-format', 'stream-json',
      '--mode', req.autoApproveTools ? 'auto' : 'accept-edits',
    ]
    if (req.autoApproveTools) args.push('--dangerously-skip-permissions')
    if (req.model?.trim()) args.push('--model', req.model.trim())
    const effort = req.effort?.trim()
    if (effort && effort !== 'default') args.push('--effort', effort)
    const requestedSessionId = req.sessionId?.trim() ?? ''
    if (requestedSessionId) args.push('--conversation', requestedSessionId)

    const state = { sessionId: null as string | null, latestText: '', error: null as string | null }
    try {
      await runStreamingCli(
        binary,
        args,
        req.workingDir,
        (line) => {
          try {
            const val = JSON.parse(line) as Record<string, unknown>
            if (!val || state.error) return
            const payload = typeof val.event === 'string' ? val[val.event] as Record<string, unknown> | undefined : undefined
            const sid = conversationId(val) || conversationId(payload)
            const expectedId = requestedSessionId || state.sessionId
            if (sid && expectedId && sid !== expectedId) {
              state.error = 'Antigravity returned a different conversation ID'
              return
            }
            if (sid && !state.sessionId) {
              state.sessionId = sid
              onEvent({ type: 'session_started', sessionId: sid })
            }
            if (val.event === 'result' && payload) {
              if (payload.status !== 'SUCCESS') {
                state.error = typeof payload.error === 'string' && payload.error.trim() ? payload.error : 'Antigravity CLI returned an error'
              } else if (typeof payload.response === 'string' && payload.response.trim()) {
                state.latestText = payload.response
              }
            } else if (val.event === 'step_update' && payload?.step_type === 'agent_response' && typeof payload.text_delta === 'string') {
              state.latestText += payload.text_delta
              onEvent({ type: 'answer_delta', text: state.latestText })
            } else if (val.event === 'step_update' && payload?.step_type === 'tool' && payload.state === 'DONE') {
              const parameters = (payload.tool_info as { parameters?: Record<string, unknown> } | undefined)?.parameters
              onEvent({
                type: 'step',
                action: typeof payload.tool_name === 'string' ? payload.tool_name : 'tool',
                text: parameters ? compactSummary(JSON.stringify(parameters)) : '',
                url: typeof parameters?.url === 'string' ? parameters.url : null,
              })
            } else if (val.type === 'result' && typeof val.result === 'string') {
              if (val.is_error === true) state.error = val.result || 'Antigravity CLI returned an error'
              else if (val.result.trim()) state.latestText = val.result
            } else if (val.type === 'assistant' && typeof val.text === 'string') {
              state.latestText = val.text
              onEvent({ type: 'answer_delta', text: val.text })
            } else if (val.type === 'tool_use') {
              onEvent({
                type: 'step',
                action: String(val.name ?? 'tool'),
                text: compactSummary(JSON.stringify(val.input ?? {})),
                url: null,
              })
            } else if (val.type === 'error') {
              state.error = String(val.message ?? 'Antigravity CLI error')
            }
          } catch {
            // ignore glog / non-json noise
          }
        },
        signal
      )
    } catch (err) {
      failCliTurn('antigravity', req.model, state.error ?? (err instanceof Error ? err.message : String(err)), onEvent)
    }

    if (state.error) failCliTurn('antigravity', req.model, state.error, onEvent)
    const sessionId = state.sessionId || requestedSessionId
    if (!sessionId) {
      failCliTurn('antigravity', req.model, 'Antigravity finished without returning a conversation ID', onEvent)
    }
    onEvent({ type: 'completed', answer: state.latestText, sessionId })
  }
}
