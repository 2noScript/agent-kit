import { CATALOG } from '../catalog'
import { AntigravityProvider } from './adapters/antigravity'
import { ClaudeCodeProvider } from './adapters/claude'
import { CodexProvider } from './adapters/codex'
import { GeminiCliProvider } from './adapters/gemini-cli'
import { GrokCliProvider } from './adapters/grok-cli'
import { HttpProvider } from './adapters/http'
import { OpenCodeProvider } from './adapters/opencode'
import type { AgentProvider } from './provider'
import type {
  AgentModelOption,
  AgentProviderConfig,
  AgentProviderDescriptor,
  AgentQuotaSnapshot,
} from './types'

export * from './types'
export * from './provider'

const REGISTRY: readonly AgentProvider[] = [
  new ClaudeCodeProvider(),
  new CodexProvider(),
  new AntigravityProvider(),
  new OpenCodeProvider(),
  new GeminiCliProvider(),
  new GrokCliProvider(),
  ...CATALOG.httpProviders.map(
    (spec) => new HttpProvider(spec.id, spec.displayName, spec.defaultModel, spec.requiresApiKey)
  ),
]

/** Resolve a registered provider strictly by canonical ID (zero fallback across providers). */
export function getProvider(id: string): AgentProvider {
  const target = id.trim()
  const found = REGISTRY.find((p) => p.id() === target)
  if (!found) {
    throw new Error(`Unknown agent provider: ${id}`)
  }
  return found
}

export async function inspectProvider(
  id: string,
  cfg: AgentProviderConfig,
  mcpServerName: string
): Promise<AgentProviderDescriptor> {
  return await getProvider(id).inspectStatus(cfg, mcpServerName)
}

export async function listProviders(
  cfg: AgentProviderConfig,
  mcpServerName: string
): Promise<AgentProviderDescriptor[]> {
  return await Promise.all(REGISTRY.map((p) => p.inspectStatus(cfg, mcpServerName)))
}

export function attachProviderMcp(id: string, mcpServerName: string, mcpUrl: string): void {
  getProvider(id).attachMcp(mcpServerName, mcpUrl)
}

export function detachProviderMcp(id: string, mcpServerName: string): void {
  getProvider(id).detachMcp(mcpServerName)
}

export async function listProviderModels(id: string, cfg: AgentProviderConfig): Promise<AgentModelOption[]> {
  return await getProvider(id).listModels(cfg)
}

export async function inspectProviderQuota(
  id: string,
  cfg: AgentProviderConfig,
  cached: AgentQuotaSnapshot | null = null
): Promise<AgentQuotaSnapshot | null> {
  return await getProvider(id).inspectQuota(cfg, cached)
}
