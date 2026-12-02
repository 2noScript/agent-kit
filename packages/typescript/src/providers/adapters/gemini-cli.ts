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

export class GeminiCliProvider implements AgentProvider {
  id = () => 'gemini-cli'
  displayName = () => getCliProviderSpec('gemini-cli').displayName
  kind = () => 'external_cli' as const
  capabilities = () => CLI_CAPABILITIES

  async inspectStatus(_cfg: AgentProviderConfig, mcpServerName: string): Promise<AgentProviderDescriptor> {
    const spec = getCliProviderSpec('gemini-cli')
    const binary = resolveCliBinary('gemini-cli')
    if (!binary) {
      return makeCliDescriptor({
        id: 'gemini-cli',
        displayName: spec.displayName,
        mcpServerName,
        authState: 'not_installed',
        binaryPath: null,
        statusDetail: 'Gemini CLI not found on this machine',
        defaultModel: 'gemini-2.5-pro',
        installCommand: spec.installCommand,
        loginCommand: spec.loginCommand,
      })
    }
    const hasOauth = existsSync(join(homedir(), '.gemini/oauth_creds.json'))
    const hasKey = Boolean(process.env.GEMINI_API_KEY?.trim() || process.env.GOOGLE_API_KEY?.trim())
    return makeCliDescriptor({
      id: 'gemini-cli',
      displayName: spec.displayName,
      mcpServerName,
      authState: hasOauth || hasKey ? 'ready' : 'not_authenticated',
      binaryPath: binary,
      statusDetail: hasOauth
        ? 'Google OAuth signed in'
        : hasKey
          ? 'Using GEMINI_API_KEY environment variable'
          : 'Installed, sign in once via `gemini` in terminal',
      defaultModel: 'gemini-2.5-pro',
      installCommand: spec.installCommand,
      loginCommand: spec.loginCommand,
    })
  }

  async listModels(): Promise<AgentModelOption[]> {
    return [
      { id: 'gemini-2.5-pro', label: 'Gemini 2.5 Pro', description: 'Default complex reasoning model', isDefault: true, effortLevels: [], quota: null },
      { id: 'gemini-2.5-flash', label: 'Gemini 2.5 Flash', description: 'Fast & higher rate quota', isDefault: false, effortLevels: [], quota: null },
    ]
  }

  async inspectQuota(_cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | null): Promise<AgentQuotaSnapshot | null> {
    return cached
  }

  attachMcp(mcpServerName: string, mcpUrl: string): void {
    installMcpServer('gemini-cli', mcpServerName, mcpUrl)
  }

  detachMcp(mcpServerName: string): void {
    uninstallMcpServer('gemini-cli', mcpServerName)
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const spec = getCliProviderSpec('gemini-cli')
    const binary = resolveCliBinary('gemini-cli')
    if (!binary) throw new Error(`Gemini CLI is not installed. Run \`${spec.installCommand}\` first.`)
    if (req.mcpUrl.trim()) this.attachMcp(req.mcpServerName, req.mcpUrl)
    const args = ['-p', composeTurnPrompt(req.systemContext, req.prompt), '--output-format', 'stream-json']
    if (req.autoApproveTools) args.push('--yolo')
    if (req.model?.trim()) args.push('-m', req.model.trim())
    if (req.externalSessionId?.trim()) args.push('--resume', req.externalSessionId.trim())

    const state = { sessionId: null as string | null, assistantText: '', error: null as string | null }
    try {
      await runStreamingCli(
        binary,
        args,
        req.workingDir,
        (line) => {
          try {
            const val = JSON.parse(line) as Record<string, unknown>
            if (val.type === 'init' && typeof val.session_id === 'string' && val.session_id.trim()) {
              state.sessionId = val.session_id.trim()
              onEvent({ type: 'session_started', sessionId: state.sessionId })
            } else if (val.type === 'message' && val.role === 'assistant' && typeof val.content === 'string') {
              state.assistantText = val.delta === true ? `${state.assistantText}${val.content}` : val.content
              onEvent({ type: 'answer_delta', text: state.assistantText })
            } else if (val.type === 'tool_use') {
              const params = val.parameters as Record<string, unknown> | undefined
              onEvent({
                type: 'step',
                action: String(val.tool_name ?? 'tool'),
                text: params ? compactSummary(JSON.stringify(params)) : '',
                url: typeof params?.url === 'string' ? params.url : null,
              })
            } else if (val.type === 'error') {
              state.error = String(val.message ?? 'Gemini CLI error')
            }
          } catch {
            // ignore
          }
        },
        signal
      )
    } catch (err) {
      failCliTurn('gemini-cli', req.model, state.error ?? (err instanceof Error ? err.message : String(err)), onEvent)
    }
    if (state.error) failCliTurn('gemini-cli', req.model, state.error, onEvent)
    onEvent({ type: 'completed', answer: state.assistantText, sessionId: state.sessionId })
  }
}
