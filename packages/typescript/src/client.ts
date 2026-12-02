import { AgentConsole } from './console'
import {
  installMcpServer,
  listMcpAgents,
  uninstallMcpServer,
  type McpAgentInfo,
} from './mcp-agents'
import {
  attachProviderMcp,
  detachProviderMcp,
  getProvider,
  inspectProvider,
  inspectProviderQuota,
  listProviderModels,
  listProviders,
} from './providers'
import { completeJson, streamLlmWithTools } from './providers/adapters/http'
import type { AgentProvider } from './providers/provider'
import {
  detectQuotaExhaustionSnapshot,
  nextGeneratedSessionId,
  type AgentLlmRequest,
  type AgentModelOption,
  type AgentProviderConfig,
  type AgentProviderDescriptor,
  type AgentQuotaSnapshot,
  type AgentStreamEvent,
  type AgentToolExecutor,
  type AgentTurnRequest,
  type AgentTurnResult,
} from './providers/types'

export type AgentTurnInput = Pick<AgentTurnRequest, 'prompt'> &
  Partial<Omit<AgentTurnRequest, 'prompt'>>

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
  private readonly consoleStore: AgentConsole

  constructor(private readonly serverName: string, consoleInstance?: AgentConsole) {
    this.consoleStore = consoleInstance ?? new AgentConsole()
  }

  get mcpServerName(): string {
    return this.serverName
  }

  get console(): AgentConsole {
    return this.consoleStore
  }

  provider(providerId: string): AgentProvider {
    return getProvider(providerId)
  }

  async inspectProvider(providerId: string, cfg: AgentProviderConfig): Promise<AgentProviderDescriptor> {
    return await inspectProvider(providerId, cfg, this.serverName)
  }

  async listProviders(cfg: AgentProviderConfig): Promise<AgentProviderDescriptor[]> {
    return await listProviders(cfg, this.serverName)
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

  detachMcp(providerId: string): void {
    detachProviderMcp(providerId, this.serverName)
  }

  listMcpAgents(): McpAgentInfo[] {
    return listMcpAgents(this.serverName)
  }

  installMcpServer(agentId: string, mcpUrl: string): void {
    installMcpServer(agentId, this.serverName, mcpUrl)
  }

  uninstallMcpServer(agentId: string): void {
    uninstallMcpServer(agentId, this.serverName)
  }

  async completeJson(
    cfg: AgentProviderConfig,
    systemPrompt: string,
    userPrompt: string
  ): Promise<{ json: Record<string, unknown>; quota: AgentQuotaSnapshot }> {
    return await completeJson(cfg, systemPrompt, userPrompt)
  }

  async streamLlm(
    cfg: AgentProviderConfig,
    req: AgentLlmRequest,
    executor: AgentToolExecutor | null = null,
    onEvent: (event: AgentStreamEvent) => void = () => {},
    signal?: AbortSignal
  ): Promise<AgentTurnResult> {
    return await streamLlmWithTools(cfg, req, executor, onEvent, signal)
  }

  async runLlm(
    cfg: AgentProviderConfig,
    req: AgentLlmRequest,
    executor: AgentToolExecutor | null = null,
    signal?: AbortSignal
  ): Promise<AgentTurnResult> {
    return await streamLlmWithTools(cfg, req, executor, () => {}, signal)
  }

  async executeTurn(
    providerId: string,
    req: AgentTurnInput,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void> {
    const normalized: AgentTurnRequest = {
      chatId: req.chatId ?? '',
      turnId: req.turnId ?? '',
      contextId: req.contextId ?? '',
      contextName: req.contextName ?? '',
      prompt: req.prompt,
      systemContext: req.systemContext ?? '',
      model: req.model ?? null,
      effort: req.effort ?? null,
      externalSessionId: req.externalSessionId ?? null,
      mcpUrl: req.mcpUrl ?? '',
      mcpServerName: req.mcpServerName?.trim() ? req.mcpServerName : this.serverName,
      workingDir: req.workingDir?.trim() ? req.workingDir : '.',
      autoApproveTools: req.autoApproveTools ?? false,
    }
    await this.provider(providerId).executeTurn(normalized, onEvent, signal)
  }

  async runTurn(
    providerId: string,
    req: AgentTurnInput,
    signal?: AbortSignal
  ): Promise<AgentTurnResult> {
    const fallbackSid = req.externalSessionId?.trim() || req.chatId?.trim() || null
    const state: {
      sessionId: string | null
      quota: AgentQuotaSnapshot | null
      completed: { answer: string; sessionId: string | null } | null
      failure: string | null
    } = {
      sessionId: null,
      quota: null,
      completed: null,
      failure: null,
    }

    await this.executeTurn(
      providerId,
      req,
      (ev) => {
        if (ev.type === 'session_started') {
          state.sessionId = ev.sessionId
        } else if (ev.type === 'quota_updated') {
          state.quota = ev.quota
        } else if (ev.type === 'completed') {
          state.completed = { answer: ev.answer, sessionId: ev.sessionId ?? state.sessionId }
        } else if (ev.type === 'failed') {
          state.failure = ev.error
        }
      },
      signal
    )

    if (state.failure) throw new Error(state.failure)
    if (!state.completed) throw new Error('Provider turn finished without completion event')
    const finalSid =
      state.completed.sessionId?.trim() ||
      state.sessionId?.trim() ||
      fallbackSid ||
      nextGeneratedSessionId('turn')
    return {
      sessionId: finalSid,
      answer: state.completed.answer,
      messages: [],
      quota: state.quota,
    }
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
