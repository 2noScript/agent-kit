import { existsSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { getCliProviderSpec } from '../../catalog'
import { installMcpServer, uninstallMcpServer } from '../../mcp-agents'
import {
  CLI_CAPABILITIES,
  compactSummary,
  composeTurnPrompt,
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

function hasAntigravityProfile(): boolean {
  const root = join(homedir(), '.gemini')
  return (
    existsSync(join(root, 'antigravity-cli')) ||
    existsSync(join(root, 'antigravity')) ||
    existsSync(join(root, 'oauth_creds.json'))
  )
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
    const out = await runProbeCommand(binary, ['models', 'list'], 6_000)
    const models: AgentModelOption[] = []
    for (const rawLine of out.stdout.split(/\r?\n/)) {
      const trimmed = rawLine.trim()
      if (!trimmed || trimmed.startsWith('Available') || trimmed.startsWith('---')) continue
      const id = trimmed.split(/\s+/)[0]
      if (!id || id === 'Model') continue
      models.push({
        id,
        label: id,
        description: null,
        isDefault: models.length === 0,
        effortLevels: [],
        quota: null,
      })
    }
    if (models.length === 0) throw new Error('`agy models list` returned no model entries')
    return models
  }

  async inspectQuota(_cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | null): Promise<AgentQuotaSnapshot | null> {
    return cached
  }

  attachMcp(mcpServerName: string, mcpUrl: string): void {
    installMcpServer('antigravity', mcpServerName, mcpUrl)
  }

  detachMcp(mcpServerName: string): void {
    uninstallMcpServer('antigravity', mcpServerName)
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const spec = getCliProviderSpec('antigravity')
    const binary = resolveCliBinary('antigravity')
    if (!binary) {
      throw new Error(`Antigravity CLI (\`agy\`) is not installed. Run \`${spec.installCommand}\` first.`)
    }
    if (req.mcpUrl.trim()) this.attachMcp(req.mcpServerName, req.mcpUrl)
    const args = ['-p', '--output-format', 'stream-json']
    if (req.autoApproveTools) args.push('--yolo')
    if (req.model?.trim()) args.push('-m', req.model.trim())
    if (req.externalSessionId?.trim()) args.push('--resume', req.externalSessionId.trim())
    args.push(composeTurnPrompt(req.systemContext, req.prompt))

    const state = { sessionId: null as string | null, latestText: '', error: null as string | null }
    try {
      await runStreamingCli(
        binary,
        args,
        req.workingDir,
        (line) => {
          try {
            const val = JSON.parse(line) as Record<string, unknown>
            if (typeof val.session_id === 'string' && !state.sessionId) {
              state.sessionId = val.session_id
              onEvent({ type: 'session_started', sessionId: val.session_id })
            }
            if (val.type === 'assistant' && typeof val.text === 'string') {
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
    onEvent({ type: 'completed', answer: state.latestText, sessionId: state.sessionId })
  }
}
