import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname } from 'node:path'
import {
  CATALOG,
  getMcpAgentSpec,
  resolveOsConfigPath,
  resolvePathTemplate,
  type McpAgentSpec,
} from './catalog'

export interface McpAgentInfo {
  id: string
  displayName: string
  category: string
  connected: boolean
  detected: boolean
}

export const MCP_AGENT_SPECS: readonly McpAgentSpec[] = CATALOG.mcpAgents

export function configPathFor(agentId: string): string | null {
  const spec = getMcpAgentSpec(agentId)
  return spec ? resolveOsConfigPath(spec.configPaths) : null
}

function detectAgentDirectory(spec: McpAgentSpec): boolean {
  if (spec.detectPaths.length > 0) {
    return spec.detectPaths.some((tpl) => {
      const target = resolvePathTemplate(tpl)
      return Boolean(target && existsSync(target))
    })
  }
  const p = resolveOsConfigPath(spec.configPaths)
  return Boolean(p && (existsSync(p) || existsSync(dirname(p))))
}

function removeTomlMcpSection(content: string, serverName: string): string {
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

export function upsertTomlMcpSection(
  agentId: string,
  content: string,
  serverName: string,
  url: string
): string {
  const base = removeTomlMcpSection(content, serverName)
  const lines = [`[mcp_servers.${serverName}]`, `url = "${url}"`]
  const spec = getMcpAgentSpec(agentId)
  if (spec) {
    for (const [key, value] of Object.entries(spec.tomlFields)) {
      if (typeof value === 'string') lines.push(`${key} = "${value}"`)
      else if (typeof value === 'boolean') lines.push(`${key} = ${String(value)}`)
    }
  }
  const block = `${lines.join('\n')}\n`
  return base ? `${base}\n\n${block}` : block
}

function removeYamlExtension(content: string, serverName: string): string {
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

function upsertYamlExtension(content: string, serverName: string, url: string): string {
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

function buildRemoteJsonConfig(spec: McpAgentSpec, url: string): Record<string, unknown> {
  return { ...spec.remoteFields, [spec.remoteUrlKey]: url }
}

function isAgentConnected(spec: McpAgentSpec, serverName: string): boolean {
  const path = resolveOsConfigPath(spec.configPaths)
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

export function isAgentIdConnected(agentId: string, serverName: string): boolean {
  const spec = getMcpAgentSpec(agentId)
  return Boolean(spec && isAgentConnected(spec, serverName))
}

export function listMcpAgents(serverName: string): McpAgentInfo[] {
  return CATALOG.mcpAgents.map((spec) => ({
    id: spec.id,
    displayName: spec.displayName,
    category: spec.category,
    connected: isAgentConnected(spec, serverName),
    detected: detectAgentDirectory(spec),
  }))
}

export function installMcpServer(agentId: string, serverName: string, url: string): void {
  const spec = getMcpAgentSpec(agentId)
  if (!spec) throw new Error(`Unknown agent: ${agentId}`)
  const path = resolveOsConfigPath(spec.configPaths)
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
  servers[serverName] = buildRemoteJsonConfig(spec, url)
  root[spec.configKey] = servers
  writeFileSync(path, `${JSON.stringify(root, null, 2)}\n`)
}

export function uninstallMcpServer(agentId: string, serverName: string): void {
  const spec = getMcpAgentSpec(agentId)
  if (!spec) throw new Error(`Unknown agent: ${agentId}`)
  const path = resolveOsConfigPath(spec.configPaths)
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
