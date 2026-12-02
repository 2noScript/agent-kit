import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { dirname, join } from 'node:path'

export interface McpAgentInfo {
  id: string
  displayName: string
  category: string
  connected: boolean
  detected: boolean
}

type ConfigFormat = 'json' | 'toml' | 'yaml'

interface AgentSpec {
  id: string
  displayName: string
  category: string
  configKey: string
  format: ConfigFormat
}

export const MCP_AGENT_SPECS: readonly AgentSpec[] = [
  { id: 'claude-desktop', displayName: 'Claude Desktop', category: 'desktop-app', configKey: 'mcpServers', format: 'json' },
  { id: 'claude-code', displayName: 'Claude Code', category: 'cli', configKey: 'mcpServers', format: 'json' },
  { id: 'cursor', displayName: 'Cursor', category: 'editor', configKey: 'mcpServers', format: 'json' },
  { id: 'vscode', displayName: 'VS Code', category: 'editor', configKey: 'servers', format: 'json' },
  { id: 'zed', displayName: 'Zed', category: 'editor', configKey: 'context_servers', format: 'json' },
  { id: 'cline-cli', displayName: 'Cline CLI', category: 'cli', configKey: 'mcpServers', format: 'json' },
  { id: 'cline', displayName: 'Cline VSCode', category: 'editor-ext', configKey: 'mcpServers', format: 'json' },
  { id: 'codex', displayName: 'Codex', category: 'cli', configKey: 'mcp_servers', format: 'toml' },
  { id: 'gemini-cli', displayName: 'Gemini CLI', category: 'cli', configKey: 'mcpServers', format: 'json' },
  { id: 'github-copilot-cli', displayName: 'GitHub Copilot CLI', category: 'cli', configKey: 'mcpServers', format: 'json' },
  { id: 'goose', displayName: 'Goose', category: 'cli', configKey: 'extensions', format: 'yaml' },
  { id: 'antigravity', displayName: 'Antigravity', category: 'editor', configKey: 'mcpServers', format: 'json' },
  { id: 'opencode', displayName: 'OpenCode', category: 'cli', configKey: 'mcp', format: 'json' },
  { id: 'grok-cli', displayName: 'Grok CLI', category: 'cli', configKey: 'mcp_servers', format: 'toml' },
  { id: 'mcporter', displayName: 'MCPorter', category: 'cli', configKey: 'mcpServers', format: 'json' },
]

function xdgConfigHome(home: string): string {
  return process.env.XDG_CONFIG_HOME?.trim() || join(home, '.config')
}

function platformAppConfigDir(home: string, macSubpath: string, winSubpath: string, linuxSubpath: string): string | null {
  if (process.platform === 'darwin') return join(home, 'Library/Application Support', macSubpath)
  if (process.platform === 'win32') {
    const appData = process.env.APPDATA
    return appData ? join(appData, winSubpath) : null
  }
  return join(xdgConfigHome(home), linuxSubpath)
}

export function configPathFor(agentId: string): string | null {
  const h = homedir()
  switch (agentId) {
    case 'antigravity':
      return join(h, '.gemini/antigravity/mcp_config.json')
    case 'cline': {
      const dir = platformAppConfigDir(h, 'Code/User', 'Code/User', 'Code/User')
      return dir ? join(dir, 'globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json') : null
    }
    case 'cline-cli':
      return join(process.env.CLINE_DIR || join(h, '.cline'), 'data/settings/cline_mcp_settings.json')
    case 'claude-code':
      return join(h, '.claude.json')
    case 'claude-desktop':
      return platformAppConfigDir(h, 'Claude/claude_desktop_config.json', 'Claude/claude_desktop_config.json', 'Claude/claude_desktop_config.json')
    case 'codex':
      return join(process.env.CODEX_HOME || join(h, '.codex'), 'config.toml')
    case 'cursor':
      return join(h, '.cursor/mcp.json')
    case 'gemini-cli':
      return join(h, '.gemini/settings.json')
    case 'goose':
      if (process.platform === 'win32') {
        return process.env.APPDATA ? join(process.env.APPDATA, 'Block/goose/config/config.yaml') : null
      }
      return join(xdgConfigHome(h), 'goose/config.yaml')
    case 'grok-cli':
      return join(process.env.GROK_HOME || join(h, '.grok'), 'config.toml')
    case 'github-copilot-cli':
      return join(process.env.XDG_CONFIG_HOME || join(h, '.copilot'), 'mcp-config.json')
    case 'mcporter':
      return join(h, '.mcporter/mcporter.json')
    case 'opencode':
      return join(h, '.config/opencode/opencode.json')
    case 'vscode': {
      const dir = platformAppConfigDir(h, 'Code/User', 'Code/User', 'Code/User')
      return dir ? join(dir, 'mcp.json') : null
    }
    case 'zed':
      return platformAppConfigDir(h, 'Zed/settings.json', 'Zed/settings.json', 'zed/settings.json')
    default:
      return null
  }
}

export function detectAgentDirectory(agentId: string): boolean {
  const h = homedir()
  switch (agentId) {
    case 'antigravity':
    case 'gemini-cli':
      return existsSync(join(h, '.gemini'))
    case 'claude-code':
      return existsSync(join(h, '.claude')) || existsSync(join(h, '.claude.json'))
    case 'codex':
      return existsSync(join(h, '.codex'))
    case 'grok-cli':
      return existsSync(process.env.GROK_HOME || join(h, '.grok'))
    case 'cursor':
      return existsSync(join(h, '.cursor'))
    case 'mcporter':
      return existsSync(join(h, '.mcporter'))
    case 'opencode':
      return existsSync(join(h, '.config/opencode'))
    default: {
      const p = configPathFor(agentId)
      return Boolean(p && (existsSync(p) || existsSync(dirname(p))))
    }
  }
}

export function removeTomlMcpSection(content: string, serverName: string): string {
  const kept: string[] = []
  let skipping = false
  for (const line of content.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (trimmed.startsWith('[')) {
      const isOurs =
        trimmed === `[mcp_servers.${serverName}]` ||
        trimmed.startsWith(`[mcp_servers.${serverName}.`)
      if (isOurs) {
        skipping = true
        continue
      }
      skipping = false
    }
    if (!skipping) kept.push(line)
  }
  return kept.join('\n').trimEnd()
}

export function upsertTomlMcpSection(agentId: string, content: string, serverName: string, url: string): string {
  const base = removeTomlMcpSection(content, serverName)
  const block =
    agentId === 'grok-cli'
      ? `[mcp_servers.${serverName}]\nurl = "${url}"\nenabled = true\n`
      : `[mcp_servers.${serverName}]\ntype = "http"\nurl = "${url}"\n`
  return base ? `${base}\n\n${block}` : block
}

export function removeYamlExtension(content: string, serverName: string): string {
  const kept: string[] = []
  let skippingIndent: number | null = null
  for (const line of content.split(/\r?\n/)) {
    const trimmed = line.trim()
    const indent = line.length - line.trimStart().length
    if (skippingIndent !== null) {
      if (!trimmed) continue
      if (indent > skippingIndent && !trimmed.startsWith('-')) continue
      skippingIndent = null
    }
    if (
      trimmed === `- name: ${serverName}` ||
      trimmed === `- name: "${serverName}"` ||
      trimmed === `- name: '${serverName}'`
    ) {
      skippingIndent = indent
      continue
    }
    kept.push(line)
  }
  return kept.join('\n').trimEnd()
}

export function upsertYamlExtension(content: string, serverName: string, url: string): string {
  const base = removeYamlExtension(content, serverName)
  const item = `  - name: ${serverName}\n    type: streamable_http\n    uri: "${url}"\n    enabled: true`
  const lines = base.split(/\r?\n/)
  if (lines.some((l) => l.trim() === 'extensions:')) {
    const out: string[] = []
    let inserted = false
    for (const line of lines) {
      out.push(line)
      if (!inserted && line.trim() === 'extensions:') {
        out.push(item)
        inserted = true
      }
    }
    return `${out.join('\n').trimEnd()}\n`
  }
  return base ? `${base}\n\nextensions:\n${item}\n` : `extensions:\n${item}\n`
}

function readJsonRoot(path: string): Record<string, unknown> {
  if (!existsSync(path)) return {}
  try {
    const parsed = JSON.parse(readFileSync(path, 'utf8'))
    return typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : {}
  } catch {
    return {}
  }
}

function transformRemoteConfig(agentId: string, url: string): Record<string, unknown> {
  switch (agentId) {
    case 'zed':
      return { source: 'custom', type: 'http', url }
    case 'opencode':
      return { type: 'remote', url, enabled: true }
    case 'antigravity':
      return { serverUrl: url }
    case 'cursor':
      return { url }
    case 'cline':
    case 'cline-cli':
      return { url, type: 'streamableHttp', disabled: false }
    case 'github-copilot-cli':
      return { type: 'http', url, tools: ['*'] }
    default:
      return { type: 'http', url }
  }
}

export function isAgentIdConnected(agentId: string, serverName: string): boolean {
  const spec = MCP_AGENT_SPECS.find((s) => s.id === agentId)
  if (!spec) return false
  const path = configPathFor(spec.id)
  if (!path || !existsSync(path)) return false
  if (spec.format === 'json') {
    const root = readJsonRoot(path)
    const servers = root[spec.configKey]
    if (typeof servers !== 'object' || servers === null) return false
    const entry = (servers as Record<string, unknown>)[serverName]
    if (typeof entry !== 'object' || entry === null) return false
    const obj = entry as Record<string, unknown>
    return ['url', 'uri', 'serverUrl'].some((key) => {
      const v = obj[key]
      return (
        typeof v === 'string' &&
        v.includes('/mcp') &&
        (v.startsWith('http://127.0.0.1') || v.startsWith('http://localhost'))
      )
    })
  }
  const raw = readFileSync(path, 'utf8')
  return raw.includes(serverName) && raw.includes('/mcp')
}

export function listMcpAgents(serverName: string): McpAgentInfo[] {
  return MCP_AGENT_SPECS.map((spec) => ({
    id: spec.id,
    displayName: spec.displayName,
    category: spec.category,
    connected: isAgentIdConnected(spec.id, serverName),
    detected: detectAgentDirectory(spec.id),
  }))
}

export function installServerToAgent(agentId: string, serverName: string, url: string): void {
  const spec = MCP_AGENT_SPECS.find((s) => s.id === agentId)
  if (!spec) throw new Error(`Unknown agent: ${agentId}`)
  const path = configPathFor(agentId)
  if (!path) throw new Error(`Unable to resolve config path for ${agentId}`)

  mkdirSync(dirname(path), { recursive: true })
  if (spec.format === 'toml') {
    const existing = existsSync(path) ? readFileSync(path, 'utf8') : ''
    writeFileSync(path, upsertTomlMcpSection(agentId, existing, serverName, url))
    return
  }
  if (spec.format === 'yaml') {
    const existing = existsSync(path) ? readFileSync(path, 'utf8') : ''
    writeFileSync(path, upsertYamlExtension(existing, serverName, url))
    return
  }
  const root = readJsonRoot(path)
  const existingServers = root[spec.configKey]
  const servers: Record<string, unknown> =
    typeof existingServers === 'object' && existingServers !== null && !Array.isArray(existingServers)
      ? { ...(existingServers as Record<string, unknown>) }
      : {}
  servers[serverName] = transformRemoteConfig(agentId, url)
  root[spec.configKey] = servers
  writeFileSync(path, `${JSON.stringify(root, null, 2)}\n`)
}

export function uninstallServerFromAgent(agentId: string, serverName: string): void {
  const spec = MCP_AGENT_SPECS.find((s) => s.id === agentId)
  if (!spec) throw new Error(`Unknown agent: ${agentId}`)
  const path = configPathFor(agentId)
  if (!path || !existsSync(path)) return

  if (spec.format === 'toml') {
    const raw = readFileSync(path, 'utf8')
    if (!raw.includes(serverName)) return
    const updated = removeTomlMcpSection(raw, serverName)
    writeFileSync(path, updated ? `${updated}\n` : '')
    return
  }
  if (spec.format === 'yaml') {
    const raw = readFileSync(path, 'utf8')
    if (!raw.includes(serverName)) return
    const updated = removeYamlExtension(raw, serverName)
    writeFileSync(path, updated ? `${updated}\n` : '')
    return
  }
  const root = readJsonRoot(path)
  const servers = root[spec.configKey]
  if (typeof servers === 'object' && servers !== null && !Array.isArray(servers)) {
    delete (servers as Record<string, unknown>)[serverName]
    writeFileSync(path, `${JSON.stringify(root, null, 2)}\n`)
  }
}
