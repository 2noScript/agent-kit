import { installServerToAgent } from '../../mcp-agents'
import {
  CLI_CAPABILITIES,
  compactSummary,
  composeTurnPrompt,
  failCliTurn,
  makeCliDescriptor,
  resolveBinary,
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

const OPENCODE_EXTRA_DIRS = ['~/.opencode/bin', '~/.local/bin']
const INSTALL_CMD = 'curl -fsSL https://opencode.ai/install | bash'

export class OpenCodeProvider implements AgentProvider {
  id = () => 'opencode'
  displayName = () => 'OpenCode'
  kind = () => 'external_cli' as const
  capabilities = () => CLI_CAPABILITIES

  async inspectStatus(_cfg: AgentProviderConfig, mcpServerName: string): Promise<AgentProviderDescriptor> {
    const binary = resolveBinary('opencode', OPENCODE_EXTRA_DIRS)
    return makeCliDescriptor({
      id: 'opencode',
      displayName: 'OpenCode',
      mcpServerName,
      authState: binary ? 'ready' : 'not_installed',
      binaryPath: binary,
      statusDetail: binary ? 'OpenCode CLI ready' : 'OpenCode CLI not found on this machine',
      defaultModel: '',
      installCommand: INSTALL_CMD,
      loginCommand: 'opencode auth login',
    })
  }

  async listModels(): Promise<AgentModelOption[]> {
    const binary = resolveBinary('opencode', OPENCODE_EXTRA_DIRS)
    if (!binary) throw new Error('OpenCode CLI is not installed')
    const out = await runProbeCommand(binary, ['models'], 5_000)
    const models = out.stdout
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter((l) => l && !l.startsWith('Available'))
      .map((line, idx) => {
        const id = line.split(/\s+/)[0]
        return { id, label: id, description: null, isDefault: idx === 0, effortLevels: [], quota: null }
      })
    if (models.length === 0) throw new Error('`opencode models` returned no model entries')
    return models
  }

  async inspectQuota(_cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | null): Promise<AgentQuotaSnapshot | null> {
    return cached
  }

  attachMcp(mcpServerName: string, mcpUrl: string): void {
    installServerToAgent('opencode', mcpServerName, mcpUrl)
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const binary = resolveBinary('opencode', OPENCODE_EXTRA_DIRS)
    if (!binary) throw new Error(`OpenCode CLI is not installed. Run \`${INSTALL_CMD}\` first.`)
    this.attachMcp(req.mcpServerName, req.mcpUrl)
    const args = ['run', '--format', 'json']
    if (req.model?.trim()) args.push('-m', req.model.trim())
    if (req.externalSessionId?.trim()) args.push('--session', req.externalSessionId.trim())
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
            const sid = typeof val.sessionID === 'string' ? val.sessionID.trim() : ''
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
    onEvent({ type: 'completed', answer: state.chunks.join(''), sessionId: state.sessionId })
  }
}
