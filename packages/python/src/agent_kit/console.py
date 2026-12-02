from __future__ import annotations

import threading
import time
from collections import deque
from dataclasses import dataclass, field
from typing import Literal

_MAX_ITEMS = 500
_DEFAULT_WAIT_SECS = 45.0
_MAX_WAIT_SECS = 120.0


@dataclass(slots=True)
class AgentConsoleActivity:
    id: int
    at: int
    tool: str
    profile_id: str | None
    ok: bool
    duration_ms: int
    detail: str | None


@dataclass(slots=True)
class AgentThreadItem:
    id: int
    at: int
    kind: Literal["question", "help", "note", "progress"]
    state: Literal["open", "answered", "dismissed", "pending", "delivered", "none"]
    text: str
    profile_id: str | None
    choices: list[str] = field(default_factory=list)
    answer: str | None = None
    answered_at: int | None = None
    done: int | None = None
    total: int | None = None


@dataclass(slots=True)
class AgentConsoleSnapshot:
    paused: bool
    items: list[AgentThreadItem]
    activity: list[AgentConsoleActivity]


class AgentConsole:
    """Isolated human-in-the-loop console store suitable for per-session or multi-tenant isolation."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._next_id = 1
        self._paused = False
        self._items: deque[AgentThreadItem] = deque(maxlen=_MAX_ITEMS)
        self._activity: deque[AgentConsoleActivity] = deque(maxlen=_MAX_ITEMS)
        self._waiters: dict[int, threading.Event] = {}

    def _alloc_id(self) -> int:
        val = self._next_id
        self._next_id += 1
        return val

    @staticmethod
    def _now_ms() -> int:
        return int(time.time() * 1000)

    def snapshot(self) -> AgentConsoleSnapshot:
        with self._lock:
            return AgentConsoleSnapshot(
                paused=self._paused,
                items=list(self._items),
                activity=list(self._activity),
            )

    def is_paused(self) -> bool:
        with self._lock:
            return self._paused

    def set_paused(self, paused: bool) -> AgentConsoleSnapshot:
        with self._lock:
            self._paused = paused
            return AgentConsoleSnapshot(
                paused=self._paused,
                items=list(self._items),
                activity=list(self._activity),
            )

    def record_activity(
        self,
        tool: str,
        profile_id: str | None,
        ok: bool,
        duration_ms: int,
        detail: str | None,
    ) -> None:
        with self._lock:
            self._activity.appendleft(
                AgentConsoleActivity(
                    id=self._alloc_id(),
                    at=self._now_ms(),
                    tool=tool,
                    profile_id=profile_id,
                    ok=ok,
                    duration_ms=duration_ms,
                    detail=detail,
                )
            )

    def report_progress(
        self,
        message: str,
        done: int | None = None,
        total: int | None = None,
        profile_id: str | None = None,
    ) -> AgentThreadItem:
        with self._lock:
            item = AgentThreadItem(
                id=self._alloc_id(),
                at=self._now_ms(),
                kind="progress",
                state="none",
                text=message.strip(),
                profile_id=profile_id,
                done=done,
                total=total,
            )
            self._items.appendleft(item)
            return item

    def send_note(self, text: str, profile_id: str | None = None) -> AgentThreadItem:
        trimmed = text.strip()
        if not trimmed:
            raise ValueError("Operator note cannot be empty")
        with self._lock:
            item = AgentThreadItem(
                id=self._alloc_id(),
                at=self._now_ms(),
                kind="note",
                state="pending",
                text=trimmed,
                profile_id=profile_id.strip() if profile_id and profile_id.strip() else None,
            )
            self._items.appendleft(item)
            return item

    def take_human_updates(self) -> tuple[bool, list[AgentThreadItem]]:
        with self._lock:
            notes: list[AgentThreadItem] = []
            for item in self._items:
                if item.kind == "note" and item.state == "pending":
                    item.state = "delivered"
                    notes.append(item)
            notes.reverse()
            return self._paused, notes

    def ask_and_wait(
        self,
        kind: Literal["question", "help"],
        text: str,
        choices: list[str] | None = None,
        profile_id: str | None = None,
        wait_secs: float | None = None,
    ) -> AgentThreadItem:
        trimmed = text.strip()
        if not trimmed:
            raise ValueError("Prompt text cannot be empty")
        event = threading.Event()
        with self._lock:
            item_id = self._alloc_id()
            item = AgentThreadItem(
                id=item_id,
                at=self._now_ms(),
                kind=kind,
                state="open",
                text=trimmed,
                profile_id=profile_id.strip() if profile_id and profile_id.strip() else None,
                choices=list(choices or []),
            )
            self._items.appendleft(item)
            self._waiters[item_id] = event

        timeout = max(1.0, min(_MAX_WAIT_SECS, wait_secs if wait_secs is not None else _DEFAULT_WAIT_SECS))
        event.wait(timeout=timeout)
        with self._lock:
            self._waiters.pop(item_id, None)
            for it in self._items:
                if it.id == item_id:
                    return it
            return item

    def answer_item(self, item_id: int, answer: str) -> AgentThreadItem:
        trimmed = answer.strip()
        with self._lock:
            for item in self._items:
                if item.id == item_id:
                    item.state = "answered"
                    item.answer = trimmed or "Resolved by operator"
                    item.answered_at = self._now_ms()
                    ev = self._waiters.get(item_id)
                    if ev is not None:
                        ev.set()
                    return item
        raise KeyError(f"Agent console item not found: {item_id}")

    def dismiss_item(self, item_id: int) -> AgentThreadItem:
        with self._lock:
            for item in self._items:
                if item.id == item_id:
                    item.state = "dismissed"
                    item.answered_at = self._now_ms()
                    ev = self._waiters.get(item_id)
                    if ev is not None:
                        ev.set()
                    return item
        raise KeyError(f"Agent console item not found: {item_id}")

    def clear(self) -> AgentConsoleSnapshot:
        with self._lock:
            self._items.clear()
            self._activity.clear()
            for ev in self._waiters.values():
                ev.set()
            return AgentConsoleSnapshot(paused=self._paused, items=[], activity=[])


_GLOBAL_CONSOLE = AgentConsole()


class AgentConsoleService:
    """Global singleton console facade delegating to the shared process-wide `AgentConsole`."""

    @classmethod
    def global_console(cls) -> AgentConsole:
        return _GLOBAL_CONSOLE

    @classmethod
    def snapshot(cls) -> AgentConsoleSnapshot:
        return _GLOBAL_CONSOLE.snapshot()

    @classmethod
    def is_paused(cls) -> bool:
        return _GLOBAL_CONSOLE.is_paused()

    @classmethod
    def set_paused(cls, paused: bool) -> AgentConsoleSnapshot:
        return _GLOBAL_CONSOLE.set_paused(paused)

    @classmethod
    def record_activity(
        cls,
        tool: str,
        profile_id: str | None,
        ok: bool,
        duration_ms: int,
        detail: str | None,
    ) -> None:
        _GLOBAL_CONSOLE.record_activity(tool, profile_id, ok, duration_ms, detail)

    @classmethod
    def report_progress(
        cls,
        message: str,
        done: int | None = None,
        total: int | None = None,
        profile_id: str | None = None,
    ) -> AgentThreadItem:
        return _GLOBAL_CONSOLE.report_progress(message, done, total, profile_id)

    @classmethod
    def send_note(cls, text: str, profile_id: str | None = None) -> AgentThreadItem:
        return _GLOBAL_CONSOLE.send_note(text, profile_id)

    @classmethod
    def take_human_updates(cls) -> tuple[bool, list[AgentThreadItem]]:
        return _GLOBAL_CONSOLE.take_human_updates()

    @classmethod
    def ask_and_wait(
        cls,
        kind: Literal["question", "help"],
        text: str,
        choices: list[str] | None = None,
        profile_id: str | None = None,
        wait_secs: float | None = None,
    ) -> AgentThreadItem:
        return _GLOBAL_CONSOLE.ask_and_wait(kind, text, choices, profile_id, wait_secs)

    @classmethod
    def answer_item(cls, item_id: int, answer: str) -> AgentThreadItem:
        return _GLOBAL_CONSOLE.answer_item(item_id, answer)

    @classmethod
    def dismiss_item(cls, item_id: int) -> AgentThreadItem:
        return _GLOBAL_CONSOLE.dismiss_item(item_id)

    @classmethod
    def clear(cls) -> AgentConsoleSnapshot:
        return _GLOBAL_CONSOLE.clear()
