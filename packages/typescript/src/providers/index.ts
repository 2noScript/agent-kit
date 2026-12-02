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
  AgentProviderCapabilities,
  AgentProviderConfig,
  AgentProviderDescriptor,
  AgentQuotaSnapshot,
  ProviderKind,
} from './types'

export * from './types'
export * from './provider'

export interface ProviderMetadata {
  id: string
  displayName: string
  kind: ProviderKind
  defaultModel: string
  defaultBaseUrl: string | null
  capabilities: AgentProviderCapabilities
}

const DEFAULT_BASE_URLS: Record<string, string | null> = {
  openai: 'https://api.openai.com/v1',
  anthropic: 'https://api.anthropic.com',
  gemini: 'https://generativelanguage.googleapis.com/v1beta',
  grok: 'https://api.x.ai/v1',
  custom: null,
}

const DEFAULT_MODELS: Record<string, string> = {
  'claude-code': 'sonnet',
  codex: 'gpt-5.4',
  antigravity: '',
  opencode: '',
  'gemini-cli': 'gemini-2.5-pro',
  'grok-cli': 'grok-4.6',
  openai: 'gpt-4o-mini',
  anthropic: 'claude-3-5-sonnet-latest',
  gemini: 'gemini-2.0-flash',
  grok: 'grok-3',
  custom: 'gpt-4o-mini',
}

const REGISTRY: readonly AgentProvider[] = [
  new ClaudeCodeProvider(),
  new CodexProvider(),
  new AntigravityProvider(),
  new OpenCodeProvider(),
  new GeminiCliProvider(),
  new GrokCliProvider(),
  new HttpProvider('openai', 'OpenAI API', 'gpt-4o-mini', true),
  new HttpProvider('anthropic', 'Anthropic API', 'claude-3-5-sonnet-latest', true),
  new HttpProvider('gemini', 'Google Gemini API', 'gemini-2.0-flash', true),
  new HttpProvider('grok', 'xAI Grok API', 'grok-3', true),
  new HttpProvider('custom', 'Custom OpenAI-Compatible', 'gpt-4o-mini', false),
]

export const PROVIDER_CATALOG: readonly ProviderMetadata[] = REGISTRY.map((p) => ({
  id: p.id(),
  displayName: p.displayName(),
  kind: p.kind(),
  defaultModel: DEFAULT_MODELS[p.id()] ?? '',
  defaultBaseUrl: DEFAULT_BASE_URLS[p.id()] ?? null,
  capabilities: p.capabilities(),
}))

/** Resolve a registered provider strictly by canonical ID (zero fallback across providers). */
export function getProvider(id: string): AgentProvider {
  const target = id.trim()
  const found = REGISTRY.find((p) => p.id() === target)
  if (!found) {
    throw new Error(`Unknown agent provider: ${id}`)
  }
  return found
}

export function getProviderMetadata(id: string): ProviderMetadata {
  const target = id.trim()
  const match = PROVIDER_CATALOG.find((p) => p.id === target)
  if (!match) {
    throw new Error(`Unknown agent provider: ${id}`)
  }
  return match
}

export async function listProviderStatuses(
  cfg: AgentProviderConfig,
  mcpServerName: string,
  mcpUrl: string | null = null
): Promise<AgentProviderDescriptor[]> {
  return await Promise.all(REGISTRY.map((p) => p.inspectStatus(cfg, mcpServerName, mcpUrl)))
}

export function attachProviderMcp(id: string, mcpServerName: string, mcpUrl: string): void {
  getProvider(id).attachMcp(mcpServerName, mcpUrl)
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
