import type { AgentProviderCapabilities, ProviderKind } from './types'

export interface ProviderMetadata {
  id: string
  displayName: string
  kind: ProviderKind
  defaultModel: string
  defaultBaseUrl: string | null
  capabilities: AgentProviderCapabilities
}

const CLI_CAPABILITIES: AgentProviderCapabilities = {
  supportsResume: true,
  supportsMcp: true,
  supportsModelOverride: true,
  supportsStreaming: true,
  requiresApiKey: false,
}

const HTTP_CAPABILITIES: AgentProviderCapabilities = {
  supportsResume: false,
  supportsMcp: false,
  supportsModelOverride: true,
  supportsStreaming: false,
  requiresApiKey: true,
}

export const PROVIDER_CATALOG: readonly ProviderMetadata[] = [
  { id: 'claude-code', displayName: 'Claude Code', kind: 'external_cli', defaultModel: 'sonnet', defaultBaseUrl: null, capabilities: CLI_CAPABILITIES },
  { id: 'codex', displayName: 'Codex', kind: 'external_cli', defaultModel: 'gpt-5.4', defaultBaseUrl: null, capabilities: CLI_CAPABILITIES },
  { id: 'antigravity', displayName: 'Antigravity', kind: 'external_cli', defaultModel: '', defaultBaseUrl: null, capabilities: CLI_CAPABILITIES },
  { id: 'opencode', displayName: 'OpenCode', kind: 'external_cli', defaultModel: '', defaultBaseUrl: null, capabilities: CLI_CAPABILITIES },
  { id: 'gemini-cli', displayName: 'Gemini CLI', kind: 'external_cli', defaultModel: 'gemini-2.5-pro', defaultBaseUrl: null, capabilities: CLI_CAPABILITIES },
  { id: 'grok-cli', displayName: 'Grok CLI', kind: 'external_cli', defaultModel: 'grok-4.6', defaultBaseUrl: null, capabilities: CLI_CAPABILITIES },
  { id: 'openai', displayName: 'OpenAI API', kind: 'builtin_http', defaultModel: 'gpt-4o-mini', defaultBaseUrl: 'https://api.openai.com/v1', capabilities: HTTP_CAPABILITIES },
  { id: 'anthropic', displayName: 'Anthropic API', kind: 'builtin_http', defaultModel: 'claude-3-5-sonnet-latest', defaultBaseUrl: 'https://api.anthropic.com', capabilities: HTTP_CAPABILITIES },
  { id: 'gemini', displayName: 'Google Gemini API', kind: 'builtin_http', defaultModel: 'gemini-2.0-flash', defaultBaseUrl: 'https://generativelanguage.googleapis.com/v1beta', capabilities: HTTP_CAPABILITIES },
  { id: 'grok', displayName: 'xAI Grok API', kind: 'builtin_http', defaultModel: 'grok-3', defaultBaseUrl: 'https://api.x.ai/v1', capabilities: HTTP_CAPABILITIES },
  {
    id: 'custom',
    displayName: 'Custom OpenAI-Compatible',
    kind: 'builtin_http',
    defaultModel: 'gpt-4o-mini',
    defaultBaseUrl: null,
    capabilities: { ...HTTP_CAPABILITIES, requiresApiKey: false },
  },
]

/** Resolve provider metadata strictly by canonical ID (zero fallback or aliases). */
export function getProviderMetadata(id: string): ProviderMetadata {
  const target = id.trim()
  const match = PROVIDER_CATALOG.find((p) => p.id === target)
  if (!match) {
    throw new Error(`Unknown agent provider: ${id}`)
  }
  return match
}
