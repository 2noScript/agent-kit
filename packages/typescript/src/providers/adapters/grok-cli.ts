import { existsSync, readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { getCliProviderSpec } from '../../catalog'
import { installMcpServer, uninstallMcpServer } from '../../mcp-agents'
import {
  CLI_CAPABILITIES,
  compactSummary,
  failCliTurn,
  makeCliDescriptor,
  resolveCliBinary,
  runProbeCommand,
  runStreamingCli,
} from '../cli-common'
import type { AgentProvider } from '../provider'
import type {
  AgentModelOption,
  AgentProviderConfig,
  AgentProviderDescriptor,
  AgentQuotaSnapshot,
  AgentStreamEvent,
  AgentTurnRequest,
} from '../types'

function grokHomeDir(): string {
  return process.env.GROK_HOME?.trim() || join(homedir(), '.grok')
}

export function parseGrokDefaultModelFromToml(raw: string): string | null {
  let inModels = false
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (!trimmed || trimmed.startsWith('#')) continue
    if (trimmed.startsWith('[')) {
      inModels = trimmed === '[models]'
      continue
    }
    if (!inModels || !trimmed.startsWith('default')) continue
    const eqIdx = trimmed.indexOf('=')
    if (eqIdx < 0) continue
    if (trimmed.slice(0, eqIdx).trim() !== 'default') continue
    const rhs = trimmed.slice(eqIdx + 1).trim().replace(/^['"]|['"]$/g, '')
    if (rhs) return rhs
  }
  return null
}

function readConfiguredGrokDefaultModel(): string | null {
  const path = join(grokHomeDir(), 'config.toml')
  if (!existsSync(path)) return null
  try {
    return parseGrokDefaultModelFromToml(readFileSync(path, 'utf8'))
  } catch {
    return null
  }
}

export function parseGrokModelsOutput(raw: string): AgentModelOption[] {
  const models: AgentModelOption[] = []
  let cliDefault: string | null = null
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (trimmed.startsWith('Default model:')) {
      const candidate = trimmed.slice('Default model:'.length).trim()
      if (candidate) cliDefault = candidate
      continue
    }
    let body = ''
    if (trimmed.startsWith('* ')) body = trimmed.slice(2).trim()
    else if (trimmed.startsWith('- ')) body = trimmed.slice(2).trim()
    else continue
    const tokens = body.split(/\s+/)
    const id = tokens[0]
    if (!id) continue
    const markedDefault = tokens.includes('(default)')
    models.push({
      id,
      label: id,
      description: null,
      isDefault: markedDefault || cliDefault === id,
      effortLevels: [],
      quota: null,
    })
  }
  if (models.length === 0) throw new Error('`grok models` returned no model entries')
  if (!models.some((m) => m.isDefault)) models[0].isDefault = true
  return models
}

export class GrokCliProvider implements AgentProvider {
  id = () => 'grok-cli'
  displayName = () => getCliProviderSpec('grok-cli').displayName
  kind = () => 'external_cli' as const
  capabilities = () => CLI_CAPABILITIES

  async inspectStatus(_cfg: AgentProviderConfig, mcpServerName: string): Promise<AgentProviderDescriptor> {
    const spec = getCliProviderSpec('grok-cli')
    const defaultModel = readConfiguredGrokDefaultModel() ?? spec.defaultModel
    const binary = resolveCliBinary('grok-cli')
    if (!binary) {
      return makeCliDescriptor({
        id: 'grok-cli',
        displayName: spec.displayName,
        mcpServerName,
        authState: 'not_installed',
        binaryPath: null,
        statusDetail: 'Grok CLI not found on this machine',
        defaultModel,
        installCommand: spec.installCommand,
        loginCommand: spec.loginCommand,
      })
    }
    const hasAuthFile = existsSync(join(grokHomeDir(), 'auth.json'))
    const hasKey = Boolean(process.env.XAI_API_KEY?.trim())
    return makeCliDescriptor({
      id: 'grok-cli',
      displayName: spec.displayName,
      mcpServerName,
      authState: hasAuthFile || hasKey ? 'ready' : 'not_authenticated',
      binaryPath: binary,
      statusDetail: hasAuthFile
        ? 'Signed in (~/.grok/auth.json)'
        : hasKey
          ? 'Using XAI_API_KEY environment variable'
          : 'Installed, sign in via `grok login` or set XAI_API_KEY',
      defaultModel,
      installCommand: spec.installCommand,
      loginCommand: spec.loginCommand,
    })
  }

  async listModels(): Promise<AgentModelOption[]> {
    const binary = resolveCliBinary('grok-cli')
    if (!binary) throw new Error('Grok CLI is not installed')
    const out = await runProbeCommand(binary, ['models'], 5_000)
    if (!out.ok) {
      throw new Error(out.stderr.trim() || `\`grok models\` exited with status ${out.exitCode ?? 'unknown'}`)
    }
    const models = parseGrokModelsOutput(out.stdout)
    const cachePath = join(grokHomeDir(), 'models_cache.json')
    if (existsSync(cachePath)) {
      const cache = JSON.parse(readFileSync(cachePath, 'utf8')) as Record<string, unknown>
      const entries = (cache.models as Record<string, Record<string, unknown>> | undefined) ?? {}
      for (const m of models) {
        const info = entries[m.id]?.info as Record<string, unknown> | undefined
        if (!info) continue
        if (typeof info.name === 'string' && info.name.trim()) m.label = info.name.trim()
        if (typeof info.description === 'string' && info.description.trim()) m.description = info.description.trim()
        if (Array.isArray(info.reasoning_efforts)) {
          m.effortLevels = info.reasoning_efforts
            .map((e) => (typeof e === 'object' && e !== null ? String((e as Record<string, unknown>).value ?? '') : ''))
            .filter(Boolean)
        }
      }
    }
    return models
  }

  async inspectQuota(_cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | null): Promise<AgentQuotaSnapshot | null> {
    return cached
  }

  attachMcp(mcpServerName: string, mcpUrl: string): void {
    installMcpServer('grok-cli', mcpServerName, mcpUrl)
  }

  detachMcp(mcpServerName: string): void {
    uninstallMcpServer('grok-cli', mcpServerName)
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const spec = getCliProviderSpec('grok-cli')
    const binary = resolveCliBinary('grok-cli')
    if (!binary) throw new Error(`Grok CLI is not installed. Run \`${spec.installCommand}\` first.`)
    if (req.mcpUrl.trim()) this.attachMcp(req.mcpServerName, req.mcpUrl)

    const args = ['--cwd', req.workingDir, '--output-format', 'streaming-json']
    if (req.autoApproveTools) args.push('--always-approve')
    else args.push('--permission-mode', 'acceptEdits')
    if (req.systemContext.trim()) args.push('--rules', req.systemContext)
    if (req.model?.trim()) args.push('--model', req.model.trim())
    if (req.effort?.trim() && req.effort.trim() !== 'default') args.push('--reasoning-effort', req.effort.trim())
    if (req.externalSessionId?.trim()) args.push('--resume', req.externalSessionId.trim())
    args.push('-p', req.prompt)

    const state = { sessionId: null as string | null, chunks: [] as string[], error: null as string | null }
    try {
      await runStreamingCli(
        binary,
        args,
        req.workingDir,
        (line) => {
          try {
            handleGrokEvent(JSON.parse(line) as Record<string, unknown>, state, onEvent)
          } catch {
            // ignore
          }
        },
        signal
      )
    } catch (err) {
      failCliTurn('grok-cli', req.model, state.error ?? (err instanceof Error ? err.message : String(err)), onEvent)
    }
    if (state.error) failCliTurn('grok-cli', req.model, state.error, onEvent)
    onEvent({ type: 'completed', answer: state.chunks.join(''), sessionId: state.sessionId })
  }
}

export function handleGrokEvent(
  val: Record<string, unknown>,
  state: { sessionId: string | null; chunks: string[]; error: string | null },
  onEvent: (event: AgentStreamEvent) => void
): void {
  const sid = typeof val.sessionId === 'string' ? val.sessionId.trim() : ''
  if (sid && state.sessionId !== sid) {
    state.sessionId = sid
    onEvent({ type: 'session_started', sessionId: sid })
  }
  const acpUpdate = ((val.params as Record<string, unknown> | undefined)?.update ?? val) as Record<string, unknown>
  if (typeof acpUpdate.sessionUpdate === 'string') {
    const u = acpUpdate.sessionUpdate
    if (u === 'agent_message_chunk') {
      const text = (acpUpdate.content as Record<string, unknown> | undefined)?.text
      if (typeof text === 'string' && text) {
        state.chunks.push(text)
        onEvent({ type: 'answer_delta', text: state.chunks.join('') })
      }
    } else if (u === 'agent_thought_chunk') {
      const text = (acpUpdate.content as Record<string, unknown> | undefined)?.text
      if (typeof text === 'string' && text.trim()) {
        onEvent({ type: 'step', action: 'thinking', text: compactSummary(text, 160), url: null })
      }
    } else if (u === 'tool_call') {
      const args = acpUpdate.arguments as Record<string, unknown> | undefined
      onEvent({
        type: 'step',
        action: String(acpUpdate.tool ?? 'tool'),
        text: args ? compactSummary(JSON.stringify(args)) : '',
        url: typeof args?.url === 'string' ? args.url : null,
      })
    }
    return
  }

  if (val.type === 'text' && typeof val.data === 'string' && val.data) {
    state.chunks.push(val.data)
    onEvent({ type: 'answer_delta', text: state.chunks.join('') })
  } else if (val.type === 'thought' && typeof val.data === 'string') {
    const summary = compactSummary(val.data, 160)
    if (summary) onEvent({ type: 'step', action: 'thinking', text: summary, url: null })
  } else if (val.type === 'end' && typeof val.stopReason === 'string' && val.stopReason.toLowerCase() === 'error') {
    state.error = typeof val.message === 'string' ? val.message : 'Grok CLI stopped with error'
  } else if (val.type === 'error') {
    state.error = typeof val.message === 'string' ? val.message : 'Grok CLI error'
  }
}
