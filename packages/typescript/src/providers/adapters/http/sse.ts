export interface SseEvent {
  event: string | null
  data: string
}

/** Incremental UTF-8 Server-Sent Events (SSE) frame decoder. */
export class SseDecoder {
  private buffer = ''
  private readonly textDecoder = new TextDecoder()

  push(chunk: Uint8Array | string): SseEvent[] {
    const text = (typeof chunk === 'string' ? chunk : this.textDecoder.decode(chunk, { stream: true })).replace(
      /\r\n/g,
      '\n'
    )
    this.buffer += text
    const events: SseEvent[] = []
    while (true) {
      const sep = this.buffer.indexOf('\n\n')
      if (sep < 0) break
      const rawBlock = this.buffer.slice(0, sep)
      this.buffer = this.buffer.slice(sep + 2)
      const parsed = parseBlock(rawBlock)
      if (parsed) events.push(parsed)
    }
    return events
  }

  finish(): SseEvent[] {
    const tail = this.textDecoder.decode()
    if (tail) this.buffer += tail.replace(/\r\n/g, '\n')
    const parsed = parseBlock(this.buffer)
    this.buffer = ''
    return parsed ? [parsed] : []
  }
}

function parseBlock(block: string): SseEvent | null {
  let eventName: string | null = null
  const dataLines: string[] = []
  for (const line of block.split('\n')) {
    if (!line || line.startsWith(':')) continue
    if (line.startsWith('event:')) {
      eventName = line.slice('event:'.length).trim()
    } else if (line.startsWith('data:')) {
      const rest = line.slice('data:'.length)
      dataLines.push(rest.startsWith(' ') ? rest.slice(1) : rest)
    }
  }
  if (dataLines.length === 0) return null
  return { event: eventName, data: dataLines.join('\n') }
}
