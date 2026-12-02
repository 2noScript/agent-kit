import {
  installServerToAgent,
  listMcpAgents,
  uninstallServerFromAgent,
} from './mcp-agents'
import {
  attachProviderMcp,
  getProvider,
  inspectProviderQuota,
  listProviderModels,
  listProviderStatuses,
} from './providers'
import { completeJson } from './providers/adapters/http'
import type { AgentProvider } from './providers/provider'
import {
  detectQuotaExhaustionSnapshot,
  type AgentModelOption,
  type AgentProviderConfig,
  type AgentProviderDescriptor,
  type AgentQuotaSnapshot,
  type AgentStreamEvent,
  type AgentTurnRequest,
  type McpAgentInfo,
} from './providers/types'

export interface HostObservation {
  url: string | null
  promptContext: string
  immediatePause: [string, string] | null
}

export type HostStepOutcome =
  | { kind: 'continue'; action: string; text: string; url: string | null; logEntry: string }
  | { kind: 'pause_for_human'; action: string; text: string; url: string | null; reason: string; question: string }
  | {
      kind: 'finished'
      action: string
      text: string
      url: string | null
      answer: string
      structuredOutput: Record<string, string>
      memoryUpdates: string[]
    }

export interface AgentToolHost {
  observe(stepIdx: number): Promise<HostObservation>
  buildPrompts(goal: string, history: readonly string[], observation: HostObservation): [string, string]
  executePlan(
    stepIdx: number,
    observation: HostObservation,
    plan: Record<string, unknown>
  ): Promise<HostStepOutcome>
}

export interface AgentHostLoopConfig {
  goal: string
  maxSteps: number
  initialHistory?: string[]
}

export type HostLoopOutcome =
  | { kind: 'finished'; answer: string; structuredOutput: Record<string, string>; memoryUpdates: string[] }
  | { kind: 'paused_for_human'; reason: string; question: string }
  | { kind: 'reached_max_steps' }
  | { kind: 'cancelled' }

export type HostLoopEvent =
  | { type: 'step'; index: number; action: string; text: string; url: string | null }
  | { type: 'quota_updated'; quota: AgentQuotaSnapshot }

export class AgentClient {
  constructor(private readonly serverName: string) {}

  get mcpServerName(): string {
    return this.serverName
  }

  provider(providerId: string): AgentProvider {
    return getProvider(providerId)
  }

  async listProviders(
    cfg: AgentProviderConfig,
    mcpUrl: string | null = null
  ): Promise<AgentProviderDescriptor[]> {
    return await listProviderStatuses(cfg, this.serverName, mcpUrl)
  }

  async listModels(providerId: string, cfg: AgentProviderConfig): Promise<AgentModelOption[]> {
    return await listProviderModels(providerId, cfg)
  }

  async inspectQuota(
    providerId: string,
    cfg: AgentProviderConfig,
    cached: AgentQuotaSnapshot | null = null
  ): Promise<AgentQuotaSnapshot | null> {
    return await inspectProviderQuota(providerId, cfg, cached)
  }

  attachMcp(providerId: string, mcpUrl: string): void {
    attachProviderMcp(providerId, this.serverName, mcpUrl)
  }

  listMcpAgents(): McpAgentInfo[] {
    return listMcpAgents(this.serverName)
  }

  installMcpAgent(agentId: string, mcpUrl: string): void {
    installServerToAgent(agentId, this.serverName, mcpUrl)
  }

  uninstallMcpAgent(agentId: string): void {
    uninstallServerFromAgent(agentId, this.serverName)
  }

  async completeJson(
    cfg: AgentProviderConfig,
    systemPrompt: string,
    userPrompt: string
  ): Promise<{ json: Record<string, unknown>; quota: AgentQuotaSnapshot }> {
    return await completeJson(cfg, systemPrompt, userPrompt)
  }

  async executeTurn(
    providerId: string,
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const normalized: AgentTurnRequest = req.mcpServerName.trim()
      ? req
      : { ...req, mcpServerName: this.serverName }
    await this.provider(providerId).executeTurn(normalized, onEvent, signal)
  }

  async runHostLoop(
    cfg: AgentProviderConfig,
    host: AgentToolHost,
    loopCfg: AgentHostLoopConfig,
    onEvent: (event: HostLoopEvent) => void,
    signal?: AbortSignal
  ): Promise<HostLoopOutcome> {
    const history = [...(loopCfg.initialHistory ?? [])]
    const maxSteps = Math.min(50, Math.max(1, loopCfg.maxSteps))

    for (let stepIdx = 1; stepIdx <= maxSteps; stepIdx += 1) {
      if (signal?.aborted) return { kind: 'cancelled' }

      const obs = await host.observe(stepIdx)
      if (obs.immediatePause) {
        const [reason, question] = obs.immediatePause
        onEvent({ type: 'step', index: stepIdx, action: 'ask_human', text: question, url: obs.url })
        return { kind: 'paused_for_human', reason, question }
      }

      const [systemPrompt, userPrompt] = host.buildPrompts(loopCfg.goal, history, obs)
      let plan: Record<string, unknown>
      let quota: AgentQuotaSnapshot
      try {
        const res = await this.completeJson(cfg, systemPrompt, userPrompt)
        plan = res.json
        quota = res.quota
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err)
        const snap = detectQuotaExhaustionSnapshot(cfg.provider, cfg.model, 'provider_api', msg)
        if (snap) onEvent({ type: 'quota_updated', quota: snap })
        throw err
      }
      onEvent({ type: 'quota_updated', quota })

      const outcome = await host.executePlan(stepIdx, obs, plan)
      onEvent({ type: 'step', index: stepIdx, action: outcome.action, text: outcome.text, url: outcome.url })

      if (outcome.kind === 'continue') {
        history.push(outcome.logEntry)
      } else if (outcome.kind === 'pause_for_human') {
        return { kind: 'paused_for_human', reason: outcome.reason, question: outcome.question }
      } else {
        return {
          kind: 'finished',
          answer: outcome.answer,
          structuredOutput: outcome.structuredOutput,
          memoryUpdates: outcome.memoryUpdates,
        }
      }
    }

    return { kind: 'reached_max_steps' }
  }
}
