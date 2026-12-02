export interface AgentConsoleActivity {
  id: number
  at: number
  tool: string
  profileId: string | null
  ok: boolean
  durationMs: number
  detail: string | null
}

export interface AgentThreadItem {
  id: number
  at: number
  kind: 'question' | 'help' | 'note' | 'progress'
  state: 'open' | 'answered' | 'dismissed' | 'pending' | 'delivered' | 'none'
  text: string
  profileId: string | null
  choices: string[]
  answer: string | null
  answeredAt: number | null
  done: number | null
  total: number | null
}

export interface AgentConsoleSnapshot {
  paused: boolean
  items: AgentThreadItem[]
  activity: AgentConsoleActivity[]
}

const MAX_ITEMS = 500
const DEFAULT_WAIT_MS = 45_000
const MAX_WAIT_MS = 120_000

/** Isolated human-in-the-loop console store suitable for per-session or multi-tenant isolation. */
export class AgentConsole {
  private nextId = 1
  private paused = false
  private items: AgentThreadItem[] = []
  private activity: AgentConsoleActivity[] = []
  private waiters = new Map<number, Set<() => void>>()

  private allocateId(): number {
    return this.nextId++
  }

  private pushItem(item: AgentThreadItem): void {
    this.items.unshift(item)
    if (this.items.length > MAX_ITEMS) {
      this.items.length = MAX_ITEMS
    }
  }

  private wakeWaiters(id: number): void {
    const group = this.waiters.get(id)
    if (!group) return
    for (const resolve of group) resolve()
    this.waiters.delete(id)
  }

  snapshot(): AgentConsoleSnapshot {
    return {
      paused: this.paused,
      items: this.items.map((i) => ({ ...i, choices: [...i.choices] })),
      activity: this.activity.map((a) => ({ ...a })),
    }
  }

  isPaused(): boolean {
    return this.paused
  }

  setPaused(paused: boolean): AgentConsoleSnapshot {
    this.paused = paused
    return this.snapshot()
  }

  recordActivity(
    tool: string,
    profileId: string | null,
    ok: boolean,
    durationMs: number,
    detail: string | null
  ): void {
    this.activity.unshift({
      id: this.allocateId(),
      at: Date.now(),
      tool,
      profileId,
      ok,
      durationMs,
      detail,
    })
    if (this.activity.length > MAX_ITEMS) {
      this.activity.length = MAX_ITEMS
    }
  }

  reportProgress(
    message: string,
    done: number | null = null,
    total: number | null = null,
    profileId: string | null = null
  ): AgentThreadItem {
    const item: AgentThreadItem = {
      id: this.allocateId(),
      at: Date.now(),
      kind: 'progress',
      state: 'none',
      text: message.trim(),
      profileId,
      choices: [],
      answer: null,
      answeredAt: null,
      done,
      total,
    }
    this.pushItem(item)
    return item
  }

  sendNote(text: string, profileId: string | null = null): AgentThreadItem {
    const trimmed = text.trim()
    if (!trimmed) {
      throw new Error('Operator note cannot be empty')
    }
    const item: AgentThreadItem = {
      id: this.allocateId(),
      at: Date.now(),
      kind: 'note',
      state: 'pending',
      text: trimmed,
      profileId: profileId?.trim() || null,
      choices: [],
      answer: null,
      answeredAt: null,
      done: null,
      total: null,
    }
    this.pushItem(item)
    return item
  }

  takeHumanUpdates(): { paused: boolean; notes: AgentThreadItem[] } {
    const notes: AgentThreadItem[] = []
    for (const item of this.items) {
      if (item.kind === 'note' && item.state === 'pending') {
        item.state = 'delivered'
        notes.push({ ...item, choices: [...item.choices] })
      }
    }
    notes.reverse()
    return { paused: this.paused, notes }
  }

  async askAndWait(
    kind: 'question' | 'help',
    text: string,
    choices: string[] = [],
    profileId: string | null = null,
    waitSecs?: number
  ): Promise<AgentThreadItem> {
    const trimmed = text.trim()
    if (!trimmed) {
      throw new Error('Prompt text cannot be empty')
    }
    const id = this.allocateId()
    const item: AgentThreadItem = {
      id,
      at: Date.now(),
      kind,
      state: 'open',
      text: trimmed,
      profileId: profileId?.trim() || null,
      choices: [...choices],
      answer: null,
      answeredAt: null,
      done: null,
      total: null,
    }
    this.pushItem(item)

    const waitMs = Math.min(MAX_WAIT_MS, Math.max(1_000, (waitSecs ?? 45) * 1_000)) || DEFAULT_WAIT_MS
    await new Promise<void>((resolve) => {
      let settled = false
      const done = () => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        resolve()
      }
      const timer = setTimeout(done, waitMs)
      const group = this.waiters.get(id) ?? new Set<() => void>()
      group.add(done)
      this.waiters.set(id, group)
    })

    return this.items.find((i) => i.id === id) ?? item
  }

  answerItem(id: number, answer: string): AgentThreadItem {
    const item = this.items.find((i) => i.id === id)
    if (!item) {
      throw new Error(`Agent console item not found: ${id}`)
    }
    const trimmed = answer.trim()
    item.state = 'answered'
    item.answer = trimmed || 'Resolved by operator'
    item.answeredAt = Date.now()
    this.wakeWaiters(id)
    return { ...item, choices: [...item.choices] }
  }

  dismissItem(id: number): AgentThreadItem {
    const item = this.items.find((i) => i.id === id)
    if (!item) {
      throw new Error(`Agent console item not found: ${id}`)
    }
    item.state = 'dismissed'
    item.answeredAt = Date.now()
    this.wakeWaiters(id)
    return { ...item, choices: [...item.choices] }
  }

  clear(): AgentConsoleSnapshot {
    this.items = []
    this.activity = []
    for (const id of [...this.waiters.keys()]) {
      this.wakeWaiters(id)
    }
    return this.snapshot()
  }
}

const GLOBAL_CONSOLE = new AgentConsole()

/** Global singleton console facade delegating to the shared process-wide `AgentConsole`. */
export class AgentConsoleService {
  static global(): AgentConsole {
    return GLOBAL_CONSOLE
  }

  static snapshot(): AgentConsoleSnapshot {
    return GLOBAL_CONSOLE.snapshot()
  }

  static isPaused(): boolean {
    return GLOBAL_CONSOLE.isPaused()
  }

  static setPaused(paused: boolean): AgentConsoleSnapshot {
    return GLOBAL_CONSOLE.setPaused(paused)
  }

  static recordActivity(
    tool: string,
    profileId: string | null,
    ok: boolean,
    durationMs: number,
    detail: string | null
  ): void {
    GLOBAL_CONSOLE.recordActivity(tool, profileId, ok, durationMs, detail)
  }

  static reportProgress(
    message: string,
    done: number | null = null,
    total: number | null = null,
    profileId: string | null = null
  ): AgentThreadItem {
    return GLOBAL_CONSOLE.reportProgress(message, done, total, profileId)
  }

  static sendNote(text: string, profileId: string | null = null): AgentThreadItem {
    return GLOBAL_CONSOLE.sendNote(text, profileId)
  }

  static takeHumanUpdates(): { paused: boolean; notes: AgentThreadItem[] } {
    return GLOBAL_CONSOLE.takeHumanUpdates()
  }

  static async askAndWait(
    kind: 'question' | 'help',
    text: string,
    choices: string[] = [],
    profileId: string | null = null,
    waitSecs?: number
  ): Promise<AgentThreadItem> {
    return await GLOBAL_CONSOLE.askAndWait(kind, text, choices, profileId, waitSecs)
  }

  static answerItem(id: number, answer: string): AgentThreadItem {
    return GLOBAL_CONSOLE.answerItem(id, answer)
  }

  static dismissItem(id: number): AgentThreadItem {
    return GLOBAL_CONSOLE.dismissItem(id)
  }

  static clear(): AgentConsoleSnapshot {
    return GLOBAL_CONSOLE.clear()
  }
}
