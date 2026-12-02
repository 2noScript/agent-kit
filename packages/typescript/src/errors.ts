export type AgentErrorCode =
  | 'invalid_request'
  | 'authentication'
  | 'not_installed'
  | 'quota_exhausted'
  | 'not_found'
  | 'timeout'
  | 'network'
  | 'tool_execution'
  | 'cancelled'
  | 'upstream'

export interface AgentErrorInit {
  code: AgentErrorCode
  message: string
  provider?: string | null
  statusCode?: number | null
  detail?: string | null
  retryable?: boolean
}

export interface SerializedAgentError {
  code: AgentErrorCode
  message: string
  provider?: string
  statusCode?: number
  detail?: string
  retryable: boolean
}

const QUOTA_MARKERS = [
  'quota',
  'rate limit',
  'rate_limit',
  'usage_limit',
  'resource_exhausted',
  '429',
  'credit balance',
  'limit reached',
] as const

export function looksLikeQuotaExhaustion(text: string): boolean {
  const lower = text.toLowerCase()
  return QUOTA_MARKERS.some((marker) => lower.includes(marker))
}

function collapseWhitespace(raw: string): string {
  return raw.replace(/\s+/g, ' ').trim()
}

function truncateChars(raw: string, maxChars: number): string {
  if (raw.length <= maxChars) return raw
  return `${raw.slice(0, Math.max(0, maxChars - 1))}…`
}

/** Extracts a concise client-facing error message from JSON API bodies or plain text. */
export function extractHttpErrorMessage(rawBody: string): string | null {
  const trimmed = rawBody.trim()
  if (!trimmed) return null

  try {
    const parsed = JSON.parse(trimmed) as Record<string, unknown>
    if (parsed && typeof parsed === 'object') {
      const errObj = parsed.error
      if (errObj && typeof errObj === 'object' && !Array.isArray(errObj)) {
        const nestedMsg = (errObj as Record<string, unknown>).message
        if (typeof nestedMsg === 'string' && nestedMsg.trim()) {
          return truncateChars(collapseWhitespace(nestedMsg), 280)
        }
      }
      for (const key of ['message', 'detail', 'error_description', 'error']) {
        const val = parsed[key]
        if (typeof val === 'string' && val.trim()) {
          return truncateChars(collapseWhitespace(val), 280)
        }
      }
    }
  } catch {
    // Plain text response body.
  }

  const collapsed = collapseWhitespace(trimmed)
  return collapsed ? truncateChars(collapsed, 280) : null
}

/** Structured error thrown by `agent-kit` operations so callers always receive `code` + clean `message`. */
export class AgentError extends Error {
  readonly code: AgentErrorCode
  readonly provider: string | null
  readonly statusCode: number | null
  readonly detail: string | null
  readonly retryable: boolean

  constructor(init: AgentErrorInit) {
    const trimmed = init.message.trim()
    const message = trimmed || `Agent request failed (${init.code})`
    super(message)
    this.name = 'AgentError'
    this.code = init.code
    this.provider = init.provider?.trim() ? init.provider.trim() : null
    this.statusCode = init.statusCode ?? null
    this.detail = init.detail?.trim() ? truncateChars(init.detail.trim(), 1024) : null
    this.retryable =
      init.retryable ??
      (init.code === 'quota_exhausted' || init.code === 'timeout' || init.code === 'network')
  }

  toJSON(): SerializedAgentError {
    const out: SerializedAgentError = {
      code: this.code,
      message: this.message,
      retryable: this.retryable,
    }
    if (this.provider) out.provider = this.provider
    if (this.statusCode !== null) out.statusCode = this.statusCode
    if (this.detail) out.detail = this.detail
    return out
  }

  static invalidRequest(message: string, provider?: string | null): AgentError {
    return new AgentError({ code: 'invalid_request', message, provider })
  }

  static authentication(provider: string | null, message: string): AgentError {
    return new AgentError({ code: 'authentication', message, provider })
  }

  static notInstalled(provider: string, message: string): AgentError {
    return new AgentError({ code: 'not_installed', message, provider })
  }

  static quotaExhausted(provider: string, message: string): AgentError {
    return new AgentError({ code: 'quota_exhausted', message, provider, retryable: true })
  }

  static notFound(provider: string | null, message: string): AgentError {
    return new AgentError({ code: 'not_found', message, provider })
  }

  static timeout(provider: string | null, message: string): AgentError {
    return new AgentError({ code: 'timeout', message, provider, retryable: true })
  }

  static network(provider: string | null, message: string): AgentError {
    return new AgentError({ code: 'network', message, provider, retryable: true })
  }

  static toolExecution(provider: string | null, message: string): AgentError {
    return new AgentError({ code: 'tool_execution', message, provider })
  }

  static cancelled(message = 'Cancelled', provider?: string | null): AgentError {
    return new AgentError({ code: 'cancelled', message, provider, retryable: false })
  }

  static upstream(provider: string | null, message: string): AgentError {
    return new AgentError({ code: 'upstream', message, provider })
  }

  static fromHttpResponse(provider: string, label: string, status: number, body: string): AgentError {
    const trimmed = body.trim()
    const extracted = extractHttpErrorMessage(trimmed)
    const message = extracted ? `${label} HTTP ${status}: ${extracted}` : `${label} returned HTTP ${status}`

    let code: AgentErrorCode = 'upstream'
    let retryable = false
    if (status === 429 || looksLikeQuotaExhaustion(message) || looksLikeQuotaExhaustion(trimmed)) {
      code = 'quota_exhausted'
      retryable = true
    } else if (status === 401 || status === 403) {
      code = 'authentication'
    } else if (status === 404) {
      code = 'not_found'
    } else if (status === 408 || status === 504) {
      code = 'timeout'
      retryable = true
    } else if (status === 400 || status === 422) {
      code = 'invalid_request'
    } else if (status === 502 || status === 503) {
      code = 'upstream'
      retryable = true
    }

    return new AgentError({
      code,
      message,
      provider,
      statusCode: status,
      detail: trimmed || null,
      retryable,
    })
  }

  static fromCliMessage(provider: string, rawErr: string): AgentError {
    const trimmed = rawErr.trim()
    const lower = trimmed.toLowerCase()
    let code: AgentErrorCode = 'upstream'
    if (lower.includes('cancelled') || lower.includes('stopped by user')) {
      code = 'cancelled'
    } else if (looksLikeQuotaExhaustion(trimmed)) {
      code = 'quota_exhausted'
    } else if (lower.includes('timed out') || lower.includes('timeout')) {
      code = 'timeout'
    } else if (
      lower.includes('not logged in') ||
      lower.includes('auth login') ||
      lower.includes('unauthorized') ||
      lower.includes('authentication') ||
      lower.includes('api key')
    ) {
      code = 'authentication'
    }
    return new AgentError({ code, message: trimmed, provider })
  }

  static fromUnknown(err: unknown, fallbackProvider?: string | null): AgentError {
    if (err instanceof AgentError) return err
    if (err instanceof Error) {
      if (err.name === 'AbortError' || err.message.trim().toLowerCase() === 'cancelled') {
        return AgentError.cancelled(err.message || 'Cancelled', fallbackProvider)
      }
      if (err.name === 'TimeoutError') {
        return AgentError.timeout(fallbackProvider ?? null, err.message || 'Request timed out')
      }
      return AgentError.upstream(fallbackProvider ?? null, err.message || String(err))
    }
    return AgentError.upstream(fallbackProvider ?? null, String(err))
  }
}
