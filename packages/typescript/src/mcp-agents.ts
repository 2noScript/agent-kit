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

export interface McpInstallResult {
  installed: string[]
  overwritten: string[]
  warning: string | null
}

function buildInstallResult(
  agentId: string,
  installed: string[],
  overwritten: string[]
): McpInstallResult {
  return {
    installed,
    overwritten,
    warning:
      overwritten.length > 0
        ? `MCP server(s) already existed and were overwritten for '${agentId}': ${overwritten.join(', ')}`
        : null,
  }
}

export type McpTransport =
  | { kind: 'http'; url: string; serverType: string | null; headers: Record<string, string> }
  | { kind: 'stdio'; command: string; args: string[]; env: Record<string, string> }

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

function parseStringMap(
  obj: Record<string, unknown>,
  field: string,
  server: string
): Record<string, string> {
  const raw = obj[field]
  if (raw === undefined) return {}
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new Error(`MCP server '${server}' field '${field}' must be an object`)
  }
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (typeof v !== 'string') {
      throw new Error(`MCP server '${server}' field '${field}.${k}' must be a string`)
    }
    out[k] = v
  }
  return out
}

function parseStringArray(obj: Record<string, unknown>, field: string, server: string): string[] {
  const raw = obj[field]
  if (raw === undefined) return []
  if (!Array.isArray(raw)) {
    throw new Error(`MCP server '${server}' field '${field}' must be an array`)
  }
  return raw.map((item, idx) => {
    if (typeof item !== 'string') {
      throw new Error(`MCP server '${server}' field '${field}[${idx}]' must be a string`)
    }
    return item
  })
}

export function parseMcpServersConfig(
  config: Record<string, unknown>
): Array<[string, McpTransport]> {
  if (typeof config !== 'object' || config === null || Array.isArray(config)) {
    throw new Error("MCP config must be a JSON object with 'mcpServers'")
  }
  const rawServers = config.mcpServers
  if (typeof rawServers !== 'object' || rawServers === null || Array.isArray(rawServers)) {
    throw new Error("MCP config must contain a 'mcpServers' object")
  }
  const entries = Object.entries(rawServers as Record<string, unknown>)
  if (entries.length === 0) {
    throw new Error("MCP config 'mcpServers' must contain at least one server entry")
  }

  const out: Array<[string, McpTransport]> = []
  for (const [rawName, rawEntry] of entries) {
    const name = rawName.trim()
    if (!name) {
      throw new Error("MCP server name in 'mcpServers' cannot be empty")
    }
    if (typeof rawEntry !== 'object' || rawEntry === null || Array.isArray(rawEntry)) {
      throw new Error(`MCP server '${name}' entry must be a JSON object`)
    }
    const obj = rawEntry as Record<string, unknown>
    const url = typeof obj.url === 'string' && obj.url.trim() ? obj.url.trim() : null
    const command = typeof obj.command === 'string' && obj.command.trim() ? obj.command.trim() : null

    if (url && command) {
      throw new Error(`MCP server '${name}' cannot set both 'url' and 'command'`)
    }
    if (url) {
      const serverType =
        typeof obj.type === 'string' && obj.type.trim() ? obj.type.trim() : null
      out.push([
        name,
        {
          kind: 'http',
          url,
          serverType,
          headers: parseStringMap(obj, 'headers', name),
        },
      ])
    } else if (command) {
      out.push([
        name,
        {
          kind: 'stdio',
          command,
          args: parseStringArray(obj, 'args', name),
          env: parseStringMap(obj, 'env', name),
        },
      ])
    } else {
      throw new Error(
        `MCP server '${name}' must define a non-empty 'url' (HTTP) or 'command' (Stdio)`
      )
    }
  }
  return out
}

function isJsonServerConfigured(entry: unknown): boolean {
  if (typeof entry !== 'object' || entry === null || Array.isArray(entry)) return false
  const obj = entry as Record<string, unknown>
  for (const key of ['url', 'uri', 'serverUrl', 'command', 'cmd']) {
    const v = obj[key]
    if (typeof v === 'string' && v.trim()) return true
  }
  return (
    Array.isArray(obj.command) &&
    obj.command.some((item) => typeof item === 'string' && item.trim().length > 0)
  )
}

function isTomlServerConfigured(content: string, serverName: string): boolean {
  const target = `[mcp_servers.${serverName}]`
  let inTarget = false
  for (const line of content.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (trimmed.startsWith('[')) {
      inTarget = trimmed === target
      continue
    }
    if (
      inTarget &&
      (trimmed.startsWith('url') ||
        trimmed.startsWith('command') ||
        trimmed.startsWith('uri')) &&
      trimmed.includes('=')
    ) {
      return true
    }
  }
  return false
}

function isYamlServerConfigured(content: string, serverName: string): boolean {
  let inItemIndent: number | null = null
  for (const line of content.split(/\r?\n/)) {
    const trimmed = line.trim()
    const indent = line.length - line.trimStart().length
    if (inItemIndent !== null) {
      if (!trimmed) continue
      if (indent <= inItemIndent || trimmed.startsWith('-')) {
        inItemIndent = null
      } else if (trimmed.startsWith('uri:') || trimmed.startsWith('cmd:')) {
        return true
      }
    }
    if (
      trimmed === `- name: ${serverName}` ||
      trimmed === `- name: "${serverName}"` ||
      trimmed === `- name: '${serverName}'`
    ) {
      inItemIndent = indent
    }
  }
  return false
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
  transport: McpTransport
): string {
  const base = removeTomlMcpSection(content, serverName)
  const lines = [`[mcp_servers.${serverName}]`]
  const spec = getMcpAgentSpec(agentId)
  if (spec) {
    for (const [key, value] of Object.entries(spec.tomlFields)) {
      if (transport.kind === 'stdio' && key === 'type') continue
      if (typeof value === 'string') lines.push(`${key} = ${JSON.stringify(value)}`)
      else if (typeof value === 'boolean') lines.push(`${key} = ${String(value)}`)
    }
  }
  if (transport.kind === 'http') {
    lines.push(`url = ${JSON.stringify(transport.url)}`)
    const headerEntries = Object.entries(transport.headers).sort(([a], [b]) => a.localeCompare(b))
    if (headerEntries.length > 0) {
      lines.push('', `[mcp_servers.${serverName}.http_headers]`)
      for (const [k, v] of headerEntries) {
        lines.push(`${k} = ${JSON.stringify(v)}`)
      }
    }
  } else {
    lines.push(`command = ${JSON.stringify(transport.command)}`)
    if (transport.args.length > 0) {
      lines.push(`args = [${transport.args.map((a) => JSON.stringify(a)).join(', ')}]`)
    }
    const envEntries = Object.entries(transport.env).sort(([a], [b]) => a.localeCompare(b))
    if (envEntries.length > 0) {
      lines.push('', `[mcp_servers.${serverName}.env]`)
      for (const [k, v] of envEntries) {
        lines.push(`${k} = ${JSON.stringify(v)}`)
      }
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

export function upsertYamlExtension(
  content: string,
  serverName: string,
  transport: McpTransport
): string {
  const base = removeYamlExtension(content, serverName)
  const itemLines = [`  - name: ${serverName}`]
  if (transport.kind === 'http') {
    itemLines.push('    type: streamable_http', `    uri: ${JSON.stringify(transport.url)}`)
    const headerEntries = Object.entries(transport.headers).sort(([a], [b]) => a.localeCompare(b))
    if (headerEntries.length > 0) {
      itemLines.push('    headers:')
      for (const [k, v] of headerEntries) {
        itemLines.push(`      ${k}: ${JSON.stringify(v)}`)
      }
    }
    itemLines.push('    enabled: true')
  } else {
    itemLines.push('    type: stdio', `    cmd: ${JSON.stringify(transport.command)}`)
    if (transport.args.length > 0) {
      itemLines.push('    args:')
      for (const arg of transport.args) {
        itemLines.push(`      - ${JSON.stringify(arg)}`)
      }
    } else {
      itemLines.push('    args: []')
    }
    const envEntries = Object.entries(transport.env).sort(([a], [b]) => a.localeCompare(b))
    if (envEntries.length > 0) {
      itemLines.push('    envs:')
      for (const [k, v] of envEntries) {
        itemLines.push(`      ${k}: ${JSON.stringify(v)}`)
      }
    }
    itemLines.push('    enabled: true')
  }
  const item = itemLines.join('\n')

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

export function buildJsonMcpEntry(
  spec: McpAgentSpec,
  transport: McpTransport
): Record<string, unknown> {
  if (spec.id === 'opencode') {
    if (transport.kind === 'http') {
      const entry: Record<string, unknown> = {
        type: 'remote',
        url: transport.url,
        enabled: true,
      }
      if (Object.keys(transport.headers).length > 0) entry.headers = { ...transport.headers }
      return entry
    }
    const entry: Record<string, unknown> = {
      type: 'local',
      command: [transport.command, ...transport.args],
      enabled: true,
    }
    if (Object.keys(transport.env).length > 0) entry.environment = { ...transport.env }
    return entry
  }

  if (transport.kind === 'http') {
    const entry: Record<string, unknown> = {
      ...spec.remoteFields,
      [spec.remoteUrlKey]: transport.url,
    }
    if (transport.serverType) entry.type = transport.serverType
    if (Object.keys(transport.headers).length > 0) entry.headers = { ...transport.headers }
    return entry
  }

  const entry: Record<string, unknown> = {}
  if (spec.id === 'vscode') entry.type = 'stdio'
  if (spec.remoteFields.tools !== undefined) entry.tools = spec.remoteFields.tools
  entry.command = transport.command
  if (transport.args.length > 0) entry.args = [...transport.args]
  if (Object.keys(transport.env).length > 0) entry.env = { ...transport.env }
  return entry
}

function isAgentConnected(spec: McpAgentSpec, serverName: string): boolean {
  const path = resolveOsConfigPath(spec.configPaths)
  if (!path || !existsSync(path)) return false
  if (spec.format === 'json') {
    const root = readJsonRoot(path)
    const servers = root[spec.configKey]
    if (typeof servers !== 'object' || servers === null || Array.isArray(servers)) return false
    return isJsonServerConfigured((servers as Record<string, unknown>)[serverName])
  }
  const raw = readFileSync(path, 'utf8')
  if (spec.format === 'toml') return isTomlServerConfigured(raw, serverName)
  return isYamlServerConfigured(raw, serverName)
}

export function isAgentIdConnected(agentId: string, serverName: string): boolean {
  const spec = getMcpAgentSpec(agentId)
  return Boolean(spec && serverName.trim() && isAgentConnected(spec, serverName.trim()))
}

export function hasMcpServer(agentId: string, serverName: string): boolean {
  const spec = getMcpAgentSpec(agentId)
  if (!spec) throw new Error(`Unknown MCP agent: ${agentId}`)
  const trimmed = serverName.trim()
  if (!trimmed) throw new Error('MCP server name cannot be empty')
  return isAgentConnected(spec, trimmed)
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

export function installMcpServer(agentId: string, mcpConfig: Record<string, unknown>): McpInstallResult {
  const spec = getMcpAgentSpec(agentId)
  if (!spec) throw new Error(`Unknown MCP agent: ${agentId}`)
  const parsedServers = parseMcpServersConfig(mcpConfig)
  const path = resolveOsConfigPath(spec.configPaths)
  if (!path) throw new Error(`Unable to resolve config path for ${agentId}`)

  mkdirSync(dirname(path), { recursive: true })
  const installed: string[] = []
  const overwritten: string[] = []

  if (spec.format === 'toml') {
    const existing = existsSync(path) ? readFileSync(path, 'utf8') : ''
    let updated = existing
    for (const [name, transport] of parsedServers) {
      installed.push(name)
      if (isTomlServerConfigured(existing, name)) overwritten.push(name)
      updated = upsertTomlMcpSection(agentId, updated, name, transport)
    }
    if (!existsSync(path) || updated !== existing) {
      writeFileSync(path, updated)
    }
    return buildInstallResult(agentId, installed, overwritten)
  }
  if (spec.format === 'yaml') {
    const existing = existsSync(path) ? readFileSync(path, 'utf8') : ''
    let updated = existing
    for (const [name, transport] of parsedServers) {
      installed.push(name)
      if (isYamlServerConfigured(existing, name)) overwritten.push(name)
      updated = upsertYamlExtension(updated, name, transport)
    }
    if (!existsSync(path) || updated !== existing) {
      writeFileSync(path, updated)
    }
    return buildInstallResult(agentId, installed, overwritten)
  }

  const root = readJsonRoot(path)
  const existingServers = root[spec.configKey]
  const servers: Record<string, unknown> =
    typeof existingServers === 'object' && existingServers !== null && !Array.isArray(existingServers)
      ? { ...(existingServers as Record<string, unknown>) }
      : {}
  let changed = !existsSync(path)
  for (const [name, transport] of parsedServers) {
    installed.push(name)
    if (Object.prototype.hasOwnProperty.call(servers, name)) overwritten.push(name)
    const targetEntry = buildJsonMcpEntry(spec, transport)
    if (JSON.stringify(servers[name]) !== JSON.stringify(targetEntry)) {
      servers[name] = targetEntry
      changed = true
    }
  }
  if (changed) {
    root[spec.configKey] = servers
    writeFileSync(path, `${JSON.stringify(root, null, 2)}\n`)
  }
  return buildInstallResult(agentId, installed, overwritten)
}

export function uninstallMcpServer(agentId: string, serverName: string): void {
  const spec = getMcpAgentSpec(agentId)
  if (!spec) throw new Error(`Unknown MCP agent: ${agentId}`)
  const trimmed = serverName.trim()
  if (!trimmed) throw new Error('MCP server name cannot be empty')
  const path = resolveOsConfigPath(spec.configPaths)
  if (!path || !existsSync(path)) return

  if (spec.format === 'toml') {
    const raw = readFileSync(path, 'utf8')
    if (!raw.includes(trimmed)) return
    const updated = removeTomlMcpSection(raw, trimmed)
    const finalText = updated ? `${updated}\n` : ''
    if (finalText !== raw) writeFileSync(path, finalText)
    return
  }
  if (spec.format === 'yaml') {
    const raw = readFileSync(path, 'utf8')
    if (!raw.includes(trimmed)) return
    const updated = removeYamlExtension(raw, trimmed)
    const finalText = updated ? `${updated}\n` : ''
    if (finalText !== raw) writeFileSync(path, finalText)
    return
  }
  const root = readJsonRoot(path)
  const servers = root[spec.configKey]
  if (
    typeof servers === 'object' &&
    servers !== null &&
    !Array.isArray(servers) &&
    Object.prototype.hasOwnProperty.call(servers, trimmed)
  ) {
    delete (servers as Record<string, unknown>)[trimmed]
    writeFileSync(path, `${JSON.stringify(root, null, 2)}\n`)
  }
}
