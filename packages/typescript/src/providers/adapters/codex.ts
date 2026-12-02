import { existsSync, readFileSync } from 'node:fs'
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
        defaultModel: 'gpt-5.4',
        installCommand: spec.installCommand,
        loginCommand: spec.loginCommand,
      })
    }
    let authState: AgentProviderDescriptor['authState'] = 'not_authenticated'
    let statusDetail = 'Run `codex login` in terminal'
    try {
      const out = await runProbeCommand(binary, ['login', 'status'], 4_000)
      const combined = `${out.stdout}\n${out.stderr}`.trim()
      if (out.ok || combined.toLowerCase().includes('logged in')) {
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
    return makeCliDescriptor({
      id: 'codex',
      displayName: spec.displayName,
      mcpServerName,
      authState,
      binaryPath: binary,
      statusDetail,
      defaultModel: 'gpt-5.4',
      installCommand: spec.installCommand,
      loginCommand: spec.loginCommand,
    })
  }

  async listModels(): Promise<AgentModelOption[]> {
    const cachePath = join(codexHomeDir(), 'models_cache.json')
    if (!existsSync(cachePath)) {
      throw new Error('Codex models cache not found; run `codex` once to populate ~/.codex/models_cache.json')
    }
    const val = JSON.parse(readFileSync(cachePath, 'utf8')) as Record<string, unknown>
    const arr = Array.isArray(val.models) ? val.models : []
    const out: AgentModelOption[] = []
    for (const item of arr) {
      if (typeof item !== 'object' || item === null) continue
      const rec = item as Record<string, unknown>
      if (rec.visibility && rec.visibility !== 'list') continue
      const slug = typeof rec.slug === 'string' ? rec.slug.trim() : ''
      if (!slug) continue
      const efforts = Array.isArray(rec.supported_reasoning_levels)
        ? rec.supported_reasoning_levels
            .map((e) => (typeof e === 'object' && e !== null ? String((e as Record<string, unknown>).effort ?? '') : ''))
            .filter(Boolean)
        : []
      out.push({
        id: slug,
        label: typeof rec.display_name === 'string' && rec.display_name.trim() ? rec.display_name.trim() : slug,
        description: typeof rec.description === 'string' ? rec.description.trim() || null : null,
        isDefault: out.length === 0,
        effortLevels: efforts,
        quota: null,
      })
    }
    if (out.length === 0) throw new Error('Codex model catalog returned no entries')
    return out
  }

  async inspectQuota(_cfg: AgentProviderConfig, cached: AgentQuotaSnapshot | null): Promise<AgentQuotaSnapshot | null> {
    return cached
  }

  attachMcp(mcpServerName: string, mcpUrl: string): void {
    installMcpServer('codex', mcpServerName, mcpUrl)
  }

  detachMcp(mcpServerName: string): void {
    uninstallMcpServer('codex', mcpServerName)
  }

  async executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const spec = getCliProviderSpec('codex')
    const binary = resolveCliBinary('codex')
    if (!binary) {
      throw new Error(`Codex CLI is not installed. Run \`${spec.installCommand}\` first.`)
    }
    const prompt = composeTurnPrompt(req.systemContext, req.prompt)
    const args = [
      'exec',
      '--json',
      '--skip-git-repo-check',
      '-c',
      `mcp_servers.${req.mcpServerName}.type="http"`,
      '-c',
      `mcp_servers.${req.mcpServerName}.url="${req.mcpUrl}"`,
      req.autoApproveTools ? '--dangerously-bypass-approvals-and-sandbox' : '--full-auto',
    ]
    if (req.model?.trim()) args.push('-m', req.model.trim())
    if (req.effort?.trim() && req.effort.trim() !== 'default') {
      args.push('-c', `model_reasoning_effort="${req.effort.trim()}"`)
    }
    if (req.externalSessionId?.trim()) {
      args.push('resume', req.externalSessionId.trim(), prompt)
    } else {
      args.push(prompt)
    }

    const state = { sessionId: null as string | null, latestMessage: '', turnError: null as string | null }
    try {
      await runStreamingCli(
        binary,
        args,
        req.workingDir,
        (line) => {
          try {
            const val = JSON.parse(line) as Record<string, unknown>
            if (val.type === 'thread.started' && typeof val.thread_id === 'string') {
              state.sessionId = val.thread_id
              onEvent({ type: 'session_started', sessionId: val.thread_id })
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
    onEvent({ type: 'completed', answer: state.latestMessage, sessionId: state.sessionId })
  }
}
