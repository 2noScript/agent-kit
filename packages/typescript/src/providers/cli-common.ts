import { accessSync, constants, existsSync, mkdirSync, statSync } from 'node:fs'
import { spawn } from 'node:child_process'
import { homedir } from 'node:os'
import { delimiter, dirname, join } from 'node:path'
import { getCliProviderSpec } from '../catalog'

export function resolveCliBinary(providerId: string): string | null {
  const spec = getCliProviderSpec(providerId)
  return resolveBinary(spec.binary, spec.extraDirs)
}

function expandTilde(raw: string, home: string): string {
  return raw.startsWith('~/') ? join(home, raw.slice(2)) : raw
}

function isExecutableFile(filePath: string): boolean {
  try {
    if (!existsSync(filePath) || !statSync(filePath).isFile()) return false
    if (process.platform === 'win32') return true
    accessSync(filePath, constants.X_OK)
    return true
  } catch {
    return false
  }
}

export function resolveBinary(binaryName: string, extraDirs: readonly string[] = []): string | null {
  const trimmed = binaryName.trim()
  if (!trimmed) return null

  const names =
    process.platform === 'win32' && !trimmed.endsWith('.exe')
      ? [`${trimmed}.exe`, `${trimmed}.cmd`, trimmed]
      : [trimmed]

  const pathDirs = (process.env.PATH ?? '').split(delimiter).filter(Boolean)
  const home = homedir()
  const fallbackDirs = [
    ...extraDirs.map((d) => expandTilde(d, home)),
    join(home, '.local/bin'),
    join(home, '.npm-global/bin'),
    join(home, '.cargo/bin'),
    join(home, '.bun/bin'),
    ...(process.platform !== 'win32' ? ['/opt/homebrew/bin', '/usr/local/bin', '/usr/bin'] : []),
  ]

  for (const dir of [...pathDirs, ...fallbackDirs]) {
    for (const name of names) {
      const candidate = join(dir, name)
      if (isExecutableFile(candidate)) return candidate
    }
  }
  return null
}

export function augmentedPathEnv(binaryPath?: string): string {
  const parts = new Set((process.env.PATH ?? '').split(delimiter).filter(Boolean))
  if (binaryPath) {
    const dir = dirname(binaryPath)
    if (dir) parts.add(dir)
  }
  const home = homedir()
  for (const rel of ['.local/bin', '.npm-global/bin', '.cargo/bin', '.bun/bin']) {
    parts.add(join(home, rel))
  }
  if (process.platform !== 'win32') {
    parts.add('/opt/homebrew/bin')
    parts.add('/usr/local/bin')
  }
  return [...parts].join(delimiter)
}

export async function runProbeCommand(
  binary: string,
  args: readonly string[],
  timeoutMs = 5_000
): Promise<{ ok: boolean; stdout: string; stderr: string; exitCode: number | null }> {
  return await new Promise((resolve, reject) => {
    const child = spawn(binary, [...args], {
      env: { ...process.env, PATH: augmentedPathEnv(binary) },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let stdout = ''
    let stderr = ''
    let settled = false
    const timer = setTimeout(() => {
      if (settled) return
      settled = true
      child.kill('SIGKILL')
      reject(new Error(`Timed out probing ${binary}`))
    }, timeoutMs)

    child.stdout.on('data', (chunk) => {
      stdout += chunk.toString('utf8')
    })
    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString('utf8')
    })
    child.on('error', (err) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      reject(new Error(`Failed to run ${binary}: ${err.message}`))
    })
    child.on('close', (code) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      resolve({ ok: code === 0, stdout, stderr, exitCode: code })
    })
  })
}

export async function runStreamingCli(
  binary: string,
  args: readonly string[],
  workingDir: string,
  onLine: (line: string) => void,
  signal?: AbortSignal
): Promise<void> {
  if (signal?.aborted) {
    throw new Error('Turn cancelled before launch')
  }
  mkdirSync(workingDir, { recursive: true })

  await new Promise<void>((resolve, reject) => {
    const child = spawn(binary, [...args], {
      cwd: workingDir,
      env: { ...process.env, PATH: augmentedPathEnv(binary) },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let stdoutBuf = ''
    let stderrBuf = ''
    let settled = false

    const abortHandler = () => {
      if (settled) return
      settled = true
      child.kill('SIGKILL')
      reject(new Error('Stopped by user'))
    }
    signal?.addEventListener('abort', abortHandler, { once: true })

    child.stdout.on('data', (chunk) => {
      stdoutBuf += chunk.toString('utf8')
      const lines = stdoutBuf.split(/\r?\n/)
      stdoutBuf = lines.pop() ?? ''
      for (const line of lines) {
        const trimmed = line.trim()
        if (trimmed) onLine(trimmed)
      }
    })
    child.stderr.on('data', (chunk) => {
      stderrBuf += chunk.toString('utf8')
    })
    child.on('error', (err) => {
      if (settled) return
      settled = true
      signal?.removeEventListener('abort', abortHandler)
      reject(new Error(`Failed to spawn agent CLI \`${binary}\`: ${err.message}`))
    })
    child.on('close', (code) => {
      if (settled) return
      settled = true
      signal?.removeEventListener('abort', abortHandler)
      const tail = stdoutBuf.trim()
      if (tail) onLine(tail)
      if (code === 0) {
        resolve()
      } else {
        const errTail = stderrBuf.trim() || `Exited with code ${code ?? 'unknown'}`
        reject(new Error(errTail))
      }
    })
  })
}

import { AgentError } from '../errors'
import { isAgentIdConnected } from '../mcp-agents'
import {
  detectQuotaExhaustionSnapshot,
  failedStreamEvent,
  type AgentProviderCapabilities,
  type AgentProviderDescriptor,
  type AgentStreamEvent,
} from './types'

export const CLI_CAPABILITIES: AgentProviderCapabilities = {
  supportsResume: true,
  supportsMcp: true,
  supportsModelOverride: true,
  supportsStreaming: true,
  requiresApiKey: false,
}

export function composeTurnPrompt(systemContext: string, prompt: string): string {
  return systemContext.trim() ? `${systemContext}\n\nUser request:\n${prompt}` : prompt
}

export function makeCliDescriptor(params: {
  id: string
  displayName: string
  mcpServerName: string
  authState: AgentProviderDescriptor['authState']
  binaryPath: string | null
  statusDetail: string
  defaultModel: string
  installCommand: string
  loginCommand: string
}): AgentProviderDescriptor {
  return {
    id: params.id,
    displayName: params.displayName,
    kind: 'external_cli',
    authState: params.authState,
    binaryPath: params.binaryPath,
    mcpAttached: isAgentIdConnected(params.id, params.mcpServerName),
    statusDetail: params.statusDetail,
    defaultModel: params.defaultModel,
    installCommand: params.installCommand,
    loginCommand: params.loginCommand,
    capabilities: CLI_CAPABILITIES,
  }
}

export function requireCliBinaryForTurn(
  providerId: string,
  label: string,
  onEvent: (event: AgentStreamEvent) => void
): string {
  const binary = resolveCliBinary(providerId)
  if (binary) return binary
  const spec = getCliProviderSpec(providerId)
  const err = AgentError.notInstalled(
    providerId,
    `${label} is not installed. Run \`${spec.installCommand}\` first.`
  )
  onEvent(failedStreamEvent(err))
  throw err
}

export function failCliTurn(
  providerId: string,
  modelId: string | null,
  error: string,
  onEvent: (event: AgentStreamEvent) => void
): never {
  const agentErr = AgentError.fromCliMessage(providerId, error)
  const quota = detectQuotaExhaustionSnapshot(providerId, modelId, 'cli_stream', agentErr.message)
  if (quota) onEvent({ type: 'quota_updated', quota })
  onEvent(failedStreamEvent(agentErr))
  throw agentErr
}

export function compactSummary(raw: string, maxLen = 140): string {
  const singleLine = raw.replace(/\s+/g, ' ').trim()
  if (singleLine.length <= maxLen) return singleLine
  return `${singleLine.slice(0, maxLen - 3)}...`
}
