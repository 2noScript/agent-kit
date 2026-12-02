from __future__ import annotations

import codecs
from dataclasses import dataclass


@dataclass(frozen=True, slots=True)
class SseEvent:
    event: str | None
    data: str


def _parse_block(block: str) -> SseEvent | None:
    event_name: str | None = None
    data_lines: list[str] = []
    for line in block.split("\n"):
        if not line or line.startswith(":"):
            continue
        if line.startswith("event:"):
            event_name = line[len("event:") :].strip()
        elif line.startswith("data:"):
            rest = line[len("data:") :]
            data_lines.append(rest[1:] if rest.startswith(" ") else rest)
    if not data_lines:
        return None
    return SseEvent(event=event_name, data="\n".join(data_lines))


class SseDecoder:
    """Incremental UTF-8 Server-Sent Events (SSE) frame decoder."""

    def __init__(self) -> None:
        self._buffer = ""
        self._decoder = codecs.getincrementaldecoder("utf-8")("replace")

    def push(self, chunk: bytes | str) -> list[SseEvent]:
        text = chunk if isinstance(chunk, str) else self._decoder.decode(chunk, final=False)
        self._buffer += text.replace("\r\n", "\n")
        events: list[SseEvent] = []
        while "\n\n" in self._buffer:
            sep = self._buffer.index("\n\n")
            raw_block = self._buffer[:sep]
            self._buffer = self._buffer[sep + 2 :]
            ev = _parse_block(raw_block)
            if ev is not None:
                events.append(ev)
        return events

    def finish(self) -> list[SseEvent]:
        tail = self._decoder.decode(b"", final=True)
        if tail:
            self._buffer += tail.replace("\r\n", "\n")
        ev = _parse_block(self._buffer)
        self._buffer = ""
        return [ev] if ev is not None else []
