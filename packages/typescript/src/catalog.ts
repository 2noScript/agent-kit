import { homedir } from 'node:os'
import { join } from 'node:path'
import rawCatalog from './catalog.json'

export type ConfigFormat = 'json' | 'toml' | 'yaml'
export type PathBase = 'home' | 'appdata' | 'xdgConfig'

export interface PathTemplate {
  base: PathBase
  envVar?: string
  defaultRel?: string
  path?: string
}

export interface OsConfigPaths {
  macos: PathTemplate
  windows: PathTemplate
  linux: PathTemplate
}

export interface McpAgentSpec {
  id: string
  displayName: string
  category: string
  configKey: string
  format: ConfigFormat
  configPaths: OsConfigPaths
  detectPaths: PathTemplate[]
  remoteUrlKey: string
  remoteFields: Record<string, unknown>
  tomlFields: Record<string, unknown>
}

export interface HttpProviderSpec {
  id: string
  displayName: string
  defaultModel: string
  defaultBaseUrl: string | null
  requiresApiKey: boolean
}

export interface CliProviderSpec {
  id: string
  displayName: string
  binary: string
  extraDirs: string[]
  installCommand: string
  loginCommand: string
  defaultModel: string
}

export interface CatalogData {
  mcpAgents: McpAgentSpec[]
  httpProviders: HttpProviderSpec[]
  cliProviders: CliProviderSpec[]
}

export const CATALOG: CatalogData = rawCatalog as CatalogData

export function getMcpAgentSpec(id: string): McpAgentSpec | undefined {
  return CATALOG.mcpAgents.find((s) => s.id === id)
}

export function getHttpProviderSpec(id: string): HttpProviderSpec {
  const spec = CATALOG.httpProviders.find((s) => s.id === id)
  if (!spec) throw new Error(`Unknown HTTP provider in catalog: ${id}`)
  return spec
}

export function getCliProviderSpec(id: string): CliProviderSpec {
  const spec = CATALOG.cliProviders.find((s) => s.id === id)
  if (!spec) throw new Error(`Unknown CLI provider in catalog: ${id}`)
  return spec
}

function defaultHomeDir(): string {
  return process.env.HOME?.trim() || process.env.USERPROFILE?.trim() || homedir()
}

function xdgConfigHome(home: string): string {
  return process.env.XDG_CONFIG_HOME?.trim() || join(home, '.config')
}

export function resolvePathTemplate(tpl: PathTemplate, home = defaultHomeDir()): string | null {
  let root: string | null = null
  if (tpl.envVar) {
    const val = process.env[tpl.envVar]?.trim()
    if (val) root = val
    else if (tpl.defaultRel) root = join(home, tpl.defaultRel)
    else return null
  } else if (tpl.base === 'home') {
    root = home
  } else if (tpl.base === 'appdata') {
    const appData = process.env.APPDATA?.trim()
    if (!appData) return null
    root = appData
  } else {
    root = xdgConfigHome(home)
  }
  return tpl.path ? join(root, tpl.path) : root
}

export function resolveOsConfigPath(paths: OsConfigPaths, home = defaultHomeDir()): string | null {
  const tpl =
    process.platform === 'darwin'
      ? paths.macos
      : process.platform === 'win32'
        ? paths.windows
        : paths.linux
  return resolvePathTemplate(tpl, home)
}
