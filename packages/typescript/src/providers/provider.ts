import type {
  AgentModelOption,
  AgentProviderCapabilities,
  AgentProviderConfig,
  AgentProviderDescriptor,
  AgentQuotaSnapshot,
  AgentStreamEvent,
  AgentTurnRequest,
  ProviderKind,
} from './types'

export interface AgentProvider {
  id(): string
  displayName(): string
  kind(): ProviderKind
  capabilities(): AgentProviderCapabilities
  inspectStatus(
    cfg: AgentProviderConfig,
    mcpServerName: string
  ): Promise<AgentProviderDescriptor>
  listModels(cfg: AgentProviderConfig): Promise<AgentModelOption[]>
  inspectQuota(
    cfg: AgentProviderConfig,
    cached: AgentQuotaSnapshot | null
  ): Promise<AgentQuotaSnapshot | null>
  attachMcp(mcpServerName: string, mcpUrl: string): void
  detachMcp(mcpServerName: string): void
  executeTurn(
    req: AgentTurnRequest,
    onEvent: (event: AgentStreamEvent) => void,
    signal?: AbortSignal
  ): Promise<void>
}
