import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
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
import {
  computeTokensPerSec,
  type AgentModelOption,
  type AgentProviderConfig,
  type AgentProviderDescriptor,
  type AgentQuotaSnapshot,
  type AgentStreamEvent,
  type AgentTurnRequest,
} from '../types'

export class ClaudeCodeProvider implements AgentProvider {
  id = () => 'claude-code'
  displayName = () => getCliProviderSpec('claude-code').displayName
  kind = () => 'external_cli' as const
  capabilities = () => CLI_CAPABILITIES

  async inspectStatus(_cfg: AgentProviderConfig, mcpServerName: string): Promise<AgentProviderDescriptor> {
    const spec = getCliProviderSpec('claude-code')
    const binary = resolveCliBinary('claude-code')
    if (!binary) {
      return makeCliDescriptor({
        id: 'claude-code',
        displayName: spec.displayName,
        mcpServerName,
        authState: 'not_installed',
        binaryPath: null,
        statusDetail: 'Claude Code CLI not found on this machine',
        defaultModel: spec.defaultModel,
        installCommand: spec.installCommand,
        loginCommand: spec.loginCommand,
      })
    }
    let authState: AgentProviderDescriptor['authState'] = 'not_authenticated'
    let statusDetail = 'Run `claude auth login` in terminal'
    try {
      const out = await runProbeCommand(binary, ['auth', 'status', '--json'], 4_000)
      const parsed = JSON.parse(out.stdout || '{}') as Record<string, unknown>
      if (parsed.loggedIn === true) {
        authState = 'ready'
        statusDetail = `Signed in (${String(parsed.authMethod ?? 'oauth')})`
      } else if (process.env.ANTHROPIC_API_KEY?.trim()) {
        authState = 'ready'
        statusDetail = 'Using ANTHROPIC_API_KEY environment variable'
      }
    } catch (err) {
      authState = 'unavailable'
      statusDetail = err instanceof Error ? err.message : String(err)
    }
    return makeCliDescriptor({
      id: 'claude-code',
      displayName: spec.displayName,
      mcpServerName,
      authState,
      binaryPath: binary,
      statusDetail,
      defaultModel: spec.defaultModel,
      installCommand: spec.installCommand,
      loginCommand: spec.loginCommand,
    })
  }

  async listModels(): Promise<AgentModelOption[]> {
    const efforts = ['low', 'medium', 'high', 'xhigh', 'max']
    return [
      { id: 'sonnet', label: 'Claude Sonnet (Default)', description: 'Fast & balanced', isDefault: true, effortLevels: efforts, quota: null },
      { id: 'opus', label: 'Claude Opus', description: 'Maximum reasoning', isDefault: false, effortLevels: efforts, quota: null },
      { id: 'haiku', label: 'Claude Haiku', description: 'Lightweight & fastest', isDefault: false, effortLevels: [], quota: null },
    ]
  }

  async inspectQuota(_cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | null): Promise<AgentQuotaSnapshot | null> {
    return cached
  }

  attachMcp(mcpServerName: string, mcpUrl: string): void {
    installMcpServer('claude-code', mcpServerName, mcpUrl)
  }

  detachMcp(mcpServerName: string): void {
    uninstallMcpServer('claude-code', mcpServerName)
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const spec = getCliProviderSpec('claude-code')
    const binary = resolveCliBinary('claude-code')
    if (!binary) {
      throw new Error(`Claude Code CLI is not installed. Run \`${spec.installCommand}\` first.`)
    }
    mkdirSync(req.workingDir, { recursive: true })
    const mcpFile = join(req.workingDir, `claude-mcp-${req.turnId}.json`)
    writeFileSync(
      mcpFile,
      JSON.stringify({ mcpServers: { [req.mcpServerName]: { type: 'http', url: req.mcpUrl } } }, null, 2)
    )

    const args = [
      '-p',
      '--verbose',
      '--output-format',
      'stream-json',
      '--mcp-config',
      mcpFile,
      '--permission-mode',
      req.autoApproveTools ? 'bypassPermissions' : 'acceptEdits',
    ]
    if (req.systemContext.trim()) args.push('--append-system-prompt', req.systemContext)
    if (req.model?.trim()) args.push('--model', req.model.trim())
    if (req.effort?.trim() && req.effort.trim() !== 'default') args.push('--effort', req.effort.trim())
    if (req.externalSessionId?.trim()) args.push('--resume', req.externalSessionId.trim())
    args.push('--', req.prompt)

    const state = {
      sessionId: null as string | null,
      modelId: req.model,
      startedMs: Date.now(),
      latestText: '',
      resultText: null as string | null,
      resultError: null as string | null,
    }

    try {
      await runStreamingCli(
        binary,
        args,
        req.workingDir,
        (line) => {
          try {
            const val = JSON.parse(line) as Record<string, unknown>
            handleClaudeEvent(val, state, onEvent)
          } catch {
            // ignore non-json stdout lines
          }
        },
        signal
      )
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      failCliTurn('claude-code', state.modelId, state.resultError ?? msg, onEvent)
    } finally {
      if (existsSync(mcpFile)) rmSync(mcpFile, { force: true })
    }

    if (state.resultError) {
      failCliTurn('claude-code', state.modelId, state.resultError, onEvent)
    }
    onEvent({
      type: 'completed',
      answer: state.resultText?.trim() ? state.resultText : state.latestText,
      sessionId: state.sessionId,
    })
  }
}

export function handleClaudeEvent(
  val: Record<string, unknown>,
  state: {
    sessionId: string | null
    modelId: string | null
    startedMs: number
    latestText: string
    resultText: string | null
    resultError: string | null
  },
  onEvent: (event: AgentStreamEvent) => void
): void {
  const kind = typeof val.type === 'string' ? val.type : ''
  if (kind === 'system') {
    if (typeof val.model === 'string') state.modelId = val.model
    const sid = typeof val.session_id === 'string' ? val.session_id.trim() : ''
    if (sid && state.sessionId !== sid) {
      state.sessionId = sid
      onEvent({ type: 'session_started', sessionId: sid })
    }
    return
  }
  if (kind === 'assistant') {
    const msg = val.message as Record<string, unknown> | undefined
    if (typeof msg?.model === 'string') state.modelId = msg.model
    const blocks = Array.isArray(msg?.content) ? msg.content : []
    const texts: string[] = []
    for (const block of blocks) {
      if (typeof block !== 'object' || block === null) continue
      const rec = block as Record<string, unknown>
      if (rec.type === 'text' && typeof rec.text === 'string' && rec.text.trim()) {
        texts.push(rec.text)
      } else if (rec.type === 'tool_use') {
        const inputObj = rec.input as Record<string, unknown> | undefined
        onEvent({
          type: 'step',
          action: typeof rec.name === 'string' ? rec.name : 'tool',
          text: inputObj ? compactSummary(JSON.stringify(inputObj)) : '',
          url: typeof inputObj?.url === 'string' ? inputObj.url : null,
        })
      } else if (rec.type === 'thinking' && typeof rec.thinking === 'string') {
        const summary = compactSummary(rec.thinking, 160)
        if (summary) onEvent({ type: 'step', action: 'thinking', text: summary, url: null })
      }
    }
    if (texts.length > 0) {
      state.latestText = texts.join('\n')
      onEvent({ type: 'answer_delta', text: state.latestText })
    }
    return
  }
  if (kind === 'result') {
    if (typeof val.session_id === 'string' && val.session_id.trim()) {
      state.sessionId = val.session_id.trim()
    }
    const usage = val.usage as Record<string, unknown> | undefined
    const inputTokens = typeof usage?.input_tokens === 'number' ? usage.input_tokens : null
    const outputTokens = typeof usage?.output_tokens === 'number' ? usage.output_tokens : null
    const usedTokens = inputTokens !== null && outputTokens !== null ? inputTokens + outputTokens : null
    const totalCostUsd = typeof val.total_cost_usd === 'number' ? val.total_cost_usd : null
    if (usedTokens !== null || totalCostUsd !== null) {
      onEvent({
        type: 'quota_updated',
        quota: {
          providerId: 'claude-code',
          modelId: state.modelId,
          source: 'cli_stream',
          status: 'ok',
          remainingPercent: null,
          windows: [],
          tokensPerSec: computeTokensPerSec(outputTokens, state.startedMs),
          summary: [
            usedTokens !== null ? `Last turn: ${usedTokens} tok` : '',
            totalCostUsd !== null ? `$${totalCostUsd.toFixed(4)}` : '',
          ]
            .filter(Boolean)
            .join(' · '),
          usedTokens,
          inputTokens,
          outputTokens,
          totalCostUsd,
          requestsRemaining: null,
          requestsLimit: null,
          tokensRemaining: null,
          tokensLimit: null,
          resetAt: null,
          updatedAt: Math.floor(Date.now() / 1_000),
        },
      })
    }
    const resStr = typeof val.result === 'string' ? val.result.trim() : ''
    if (val.is_error === true) {
      state.resultError = resStr || 'Claude Code returned an error'
    } else if (resStr) {
      state.resultText = resStr
    }
  }
}
