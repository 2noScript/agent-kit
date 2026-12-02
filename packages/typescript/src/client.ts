import { AgentConsole } from './console'
import { AgentError } from './errors'
import {
  hasMcpServer,
  installMcpServer,
  listMcpAgents,
  uninstallMcpServer,
  type McpAgentInfo,
  type McpInstallResult,
} from './mcp-agents'
import {
  getProvider,
  inspectProvider,
  inspectProviderQuota,
  listProviderModels,
  listProviders,
} from './providers'
import {
  completeJson,
  streamLlmWithTools,
  streamLlmWithToolsSteerable,
  type AgentSteerDrain,
} from './providers/adapters/http'

export type { AgentSteerDrain }
import type { AgentProvider } from './providers/provider'
import {
  failedStreamEvent,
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
  ): Promise<AgentQuotaSnapshot> {
    return await inspectProviderQuota(providerId, cfg, cached)
  }

  listMcpAgents(): McpAgentInfo[] {
    return listMcpAgents(this.serverName)
  }

  hasMcpServer(agentId: string, serverName?: string): boolean {
    const target = serverName?.trim() || this.serverName
    return hasMcpServer(agentId, target)
  }

  installMcpServer(agentId: string, mcpConfig: Record<string, unknown>): McpInstallResult {
    return installMcpServer(agentId, mcpConfig)
  }

  uninstallMcpServer(agentId: string, serverName?: string): void {
    const target = serverName?.trim() || this.serverName
    uninstallMcpServer(agentId, target)
  }

  async completeJson(
    cfg: AgentProviderConfig,
    systemPrompt: string,
    userPrompt: string,
    sessionId?: string | null
  ): Promise<{ json: Record<string, unknown>; quota: AgentQuotaSnapshot }> {
    return await completeJson(cfg, systemPrompt, userPrompt, sessionId)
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

  async streamLlmSteerable(
    cfg: AgentProviderConfig,
    req: AgentLlmRequest,
    executor: AgentToolExecutor | null = null,
    drainSteers: AgentSteerDrain | null = null,
    onEvent: (event: AgentStreamEvent) => void = () => {},
    signal?: AbortSignal
  ): Promise<AgentTurnResult> {
    return await streamLlmWithToolsSteerable(cfg, req, executor, drainSteers, onEvent, signal)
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
      sessionId: req.sessionId ?? null,
      workingDir: req.workingDir?.trim() ? req.workingDir : '.',
      autoApproveTools: req.autoApproveTools ?? false,
    }
    let provider: AgentProvider
    try {
      provider = this.provider(providerId)
    } catch (err) {
      const agentErr = AgentError.fromUnknown(err, providerId)
      onEvent(failedStreamEvent(agentErr))
      throw agentErr
    }
    await provider.executeTurn(normalized, onEvent, signal)
  }

  async runTurn(
    providerId: string,
    req: AgentTurnInput,
    signal?: AbortSignal
  ): Promise<AgentTurnResult> {
    const fallbackSid = req.sessionId?.trim() || req.chatId?.trim() || null
    const state: {
      sessionId: string | null
      quota: AgentQuotaSnapshot | null
      completed: { answer: string; sessionId: string | null } | null
      failure: AgentError | null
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
          state.failure = new AgentError({
            code: ev.code ?? 'upstream',
            message: ev.message ?? ev.error,
            provider: ev.provider ?? providerId,
            statusCode: ev.statusCode ?? null,
            detail: ev.detail ?? null,
            retryable: ev.retryable,
          })
        }
      },
      signal
    )

    if (state.failure) throw state.failure
    if (!state.completed) {
      throw AgentError.upstream(providerId, 'Provider turn finished without completion event')
    }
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
}
