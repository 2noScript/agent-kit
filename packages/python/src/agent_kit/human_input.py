from __future__ import annotations

import math
import random
from dataclasses import dataclass

MIN_HOLD_MS = 100
MAX_HOLD_MS = 30_000
DEFAULT_HOLD_MS = 3_000
TREMOR_RADIUS_PX = 1.4
_MOVE_RESERVE_MS = 260

_QWERTY_ROWS = ("`1234567890-=", "qwertyuiop[]\\", "asdfghjkl;'", "zxcvbnm,./")
_QWERTY_POS = {
    ch: (r, c)
    for r, row in enumerate(_QWERTY_ROWS)
    for c, ch in enumerate(row)
}
_COMMON_DIGRAPHS = {"th", "he", "in", "er", "an", "re", "on", "en", "at", "ou"}


@dataclass(frozen=True, slots=True)
class TypingStep:
    delay_ms: int
    action: str  # "char" | "backspace"
    char: str | None = None


@dataclass(frozen=True, slots=True)
class TremorMove:
    at_ms: int
    dx: float
    dy: float


@dataclass(frozen=True, slots=True)
class HoldPlan:
    settle_ms: int
    hold_ms: int
    moves: list[TremorMove]


def _qwerty_neighbors(ch: str) -> list[str]:
    pos = _QWERTY_POS.get(ch.lower())
    if pos is None:
        return []
    r, c = pos
    out: list[str] = []
    for dr in (-1, 0, 1):
        for dc in (-1, 0, 1):
            if dr == 0 and dc == 0:
                continue
            nr, nc = r + dr, c + dc
            if 0 <= nr < len(_QWERTY_ROWS) and 0 <= nc < len(_QWERTY_ROWS[nr]):
                out.append(_QWERTY_ROWS[nr][nc])
    return out


def plan_human_typing(text: str, wpm: float = 75.0) -> list[TypingStep]:
    base_wpm = max(25.0, min(140.0, wpm))
    base_char_ms = 60_000.0 / (base_wpm * 5.0)
    steps: list[TypingStep] = []
    prev: str | None = None

    for ch in text:
        factor = random.uniform(0.75, 1.35)
        if ch == " ":
            factor *= 1.35
        elif ch.isupper() or not ch.isalnum():
            factor *= 1.25
        if prev is not None and f"{prev.lower()}{ch.lower()}" in _COMMON_DIGRAPHS:
            factor *= 0.72

        if ch.isascii() and ch.isalpha() and random.random() < 0.025:
            nbrs = _qwerty_neighbors(ch)
            if nbrs:
                steps.append(
                    TypingStep(
                        delay_ms=max(20, int(base_char_ms * factor)),
                        action="char",
                        char=random.choice(nbrs),
                    )
                )
                steps.append(
                    TypingStep(
                        delay_ms=random.randint(120, 259),
                        action="backspace",
                    )
                )

        steps.append(
            TypingStep(
                delay_ms=max(22, int(base_char_ms * factor)),
                action="char",
                char=ch,
            )
        )
        prev = ch

    return steps


def plan_human_hold(requested_ms: int) -> HoldPlan:
    clamped = max(MIN_HOLD_MS, min(MAX_HOLD_MS, requested_ms))
    settle_ms = random.randint(90, 259)
    hold_ms = round(clamped * random.uniform(1.02, 1.09) + random.uniform(0.0, 45.0))

    moves: list[TremorMove] = []
    x, y = 0.0, 0.0
    at = random.uniform(70.0, 260.0)
    while int(at) + _MOVE_RESERVE_MS <= hold_ms:
        heading = random.uniform(0.0, math.tau)
        step = random.uniform(0.35, 1.1)
        nx = x * 0.55 + math.cos(heading) * step
        ny = y * 0.55 + math.sin(heading) * step
        reach = math.hypot(nx, ny)
        if reach > TREMOR_RADIUS_PX:
            scale = TREMOR_RADIUS_PX * random.uniform(0.85, 1.0) / reach
            nx *= scale
            ny *= scale
        moves.append(
            TremorMove(
                at_ms=round(at),
                dx=round(nx, 2),
                dy=round(ny, 2),
            )
        )
        x, y = nx, ny
        at += random.uniform(160.0, 340.0)

    return HoldPlan(settle_ms=settle_ms, hold_ms=hold_ms, moves=moves)


def plan_human_mouse_move(x0: float, y0: float, x1: float, y1: float) -> list[tuple[int, int]]:
    dist = math.hypot(x1 - x0, y1 - y0)
    steps = max(6, min(22, round(dist / 25.0)))
    ctrl_x = (x0 + x1) * 0.5 + random.uniform(-28.0, 28.0)
    ctrl_y = (y0 + y1) * 0.5 + random.uniform(-28.0, 28.0)
    points: list[tuple[int, int]] = []
    for i in range(1, steps + 1):
        t = i / steps
        inv = 1.0 - t
        x = inv * inv * x0 + 2.0 * inv * t * ctrl_x + t * t * x1
        y = inv * inv * y0 + 2.0 * inv * t * ctrl_y + t * t * y1
        points.append((round(x), round(y)))
    return points
