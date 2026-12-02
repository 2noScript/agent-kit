export const MIN_HOLD_MS = 100
export const MAX_HOLD_MS = 30_000
export const DEFAULT_HOLD_MS = 3_000
export const TREMOR_RADIUS_PX = 1.4
const MOVE_RESERVE_MS = 260

export type TypingAction =
  | { type: 'char'; char: string }
  | { type: 'backspace' }

export interface TypingStep {
  delayMs: number
  action: TypingAction
}

export interface TremorMove {
  atMs: number
  dx: number
  dy: number
}

export interface HoldPlan {
  settleMs: number
  holdMs: number
  moves: TremorMove[]
}

const QWERTY_ROWS = ["`1234567890-=", 'qwertyuiop[]\\', "asdfghjkl;'", 'zxcvbnm,./']
const QWERTY_POS = new Map<string, [number, number]>()
QWERTY_ROWS.forEach((row, r) => {
  for (let c = 0; c < row.length; c += 1) {
    QWERTY_POS.set(row[c], [r, c])
  }
})

const COMMON_DIGRAPHS = new Set(['th', 'he', 'in', 'er', 'an', 're', 'on', 'en', 'at', 'ou'])

function randRange(min: number, max: number): number {
  return min + Math.random() * (max - min)
}

function qwertyNeighbors(ch: string): string[] {
  const pos = QWERTY_POS.get(ch.toLowerCase())
  if (!pos) return []
  const [r, c] = pos
  const out: string[] = []
  for (let dr = -1; dr <= 1; dr += 1) {
    for (let dc = -1; dc <= 1; dc += 1) {
      if (dr === 0 && dc === 0) continue
      const row = QWERTY_ROWS[r + dr]
      if (row && c + dc >= 0 && c + dc < row.length) {
        out.push(row[c + dc])
      }
    }
  }
  return out
}

export function planHumanTyping(text: string, wpm = 75): TypingStep[] {
  const baseWpm = Math.min(140, Math.max(25, wpm))
  const baseCharMs = 60_000 / (baseWpm * 5)
  const steps: TypingStep[] = []
  let prev: string | null = null

  for (const ch of text) {
    let factor = randRange(0.75, 1.35)
    if (ch === ' ') {
      factor *= 1.35
    } else if (/[A-Z]/.test(ch) || !/[a-zA-Z0-9]/.test(ch)) {
      factor *= 1.25
    }
    if (prev && COMMON_DIGRAPHS.has(`${prev.toLowerCase()}${ch.toLowerCase()}`)) {
      factor *= 0.72
    }

    if (/[a-zA-Z]/.test(ch) && Math.random() < 0.025) {
      const nbrs = qwertyNeighbors(ch)
      if (nbrs.length > 0) {
        const wrong = nbrs[Math.floor(Math.random() * nbrs.length)]
        steps.push({
          delayMs: Math.max(20, Math.floor(baseCharMs * factor)),
          action: { type: 'char', char: wrong },
        })
        steps.push({
          delayMs: Math.floor(randRange(120, 260)),
          action: { type: 'backspace' },
        })
      }
    }

    steps.push({
      delayMs: Math.max(22, Math.floor(baseCharMs * factor)),
      action: { type: 'char', char: ch },
    })
    prev = ch
  }
  return steps
}

export function planHumanHold(requestedMs: number): HoldPlan {
  const clamped = Math.min(MAX_HOLD_MS, Math.max(MIN_HOLD_MS, requestedMs))
  const settleMs = Math.floor(randRange(90, 260))
  const holdMs = Math.round(clamped * randRange(1.02, 1.09) + randRange(0, 45))

  const moves: TremorMove[] = []
  let x = 0
  let y = 0
  let at = randRange(70, 260)
  while (Math.floor(at) + MOVE_RESERVE_MS <= holdMs) {
    const heading = randRange(0, Math.PI * 2)
    const step = randRange(0.35, 1.1)
    let nx = x * 0.55 + Math.cos(heading) * step
    let ny = y * 0.55 + Math.sin(heading) * step
    const reach = Math.hypot(nx, ny)
    if (reach > TREMOR_RADIUS_PX) {
      const scale = (TREMOR_RADIUS_PX * randRange(0.85, 1.0)) / reach
      nx *= scale
      ny *= scale
    }
    moves.push({
      atMs: Math.round(at),
      dx: Math.round(nx * 100) / 100,
      dy: Math.round(ny * 100) / 100,
    })
    x = nx
    y = ny
    at += randRange(160, 340)
  }

  return { settleMs, holdMs, moves }
}

export function planHumanMouseMove(
  x0: number,
  y0: number,
  x1: number,
  y1: number
): Array<[number, number]> {
  const dist = Math.hypot(x1 - x0, y1 - y0)
  const steps = Math.min(22, Math.max(6, Math.round(dist / 25)))
  const ctrlX = (x0 + x1) * 0.5 + randRange(-28, 28)
  const ctrlY = (y0 + y1) * 0.5 + randRange(-28, 28)
  const points: Array<[number, number]> = []
  for (let i = 1; i <= steps; i += 1) {
    const t = i / steps
    const inv = 1 - t
    const x = inv * inv * x0 + 2 * inv * t * ctrlX + t * t * x1
    const y = inv * inv * y0 + 2 * inv * t * ctrlY + t * t * y1
    points.push([Math.round(x), Math.round(y)])
  }
  return points
}
