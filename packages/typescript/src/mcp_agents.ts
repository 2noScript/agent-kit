import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { dirname, join } from 'node:path'
import type { McpAgentInfo } from './types'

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

export function upsertTomlMcpSection(agentId: string, content: string, serverName: string, url: string): string {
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
  const base = kept.join('\n').trimEnd()
  const block =
    agentId === 'grok-cli'
      ? `[mcp_servers.${serverName}]\nurl = "${url}"\nenabled = true\n`
      : `[mcp_servers.${serverName}]\ntype = "http"\nurl = "${url}"\n`
  return base ? `${base}\n\n${block}` : block
}

export function installJsonMcpServer(agentId: string, serverName: string, url: string): void {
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
  if (spec.format !== 'json') {
    throw new Error(`YAML update not supported cleanly for ${agentId} without YAML parser`)
  }
  const root: Record<string, unknown> = existsSync(path)
    ? (JSON.parse(readFileSync(path, 'utf8')) as Record<string, unknown>)
    : {}
  const current = (root[spec.configKey] as Record<string, unknown> | undefined) ?? {}
  current[serverName] =
    agentId === 'opencode'
      ? { type: 'remote', url, enabled: true }
      : agentId === 'antigravity'
        ? { serverUrl: url }
        : { type: 'http', url }
  root[spec.configKey] = current
  writeFileSync(path, `${JSON.stringify(root, null, 2)}\n`)
}

export function listMcpAgents(serverName: string): McpAgentInfo[] {
  return MCP_AGENT_SPECS.map((spec) => {
    const path = configPathFor(spec.id)
    const exists = Boolean(path && existsSync(path))
    let connected = false
    if (exists && path) {
      const raw = readFileSync(path, 'utf8')
      connected = raw.includes(serverName) && raw.includes('/mcp')
    }
    return {
      id: spec.id,
      displayName: spec.displayName,
      category: spec.category,
      connected,
      detected: Boolean(path && existsSync(dirname(path))),
    }
  })
}
