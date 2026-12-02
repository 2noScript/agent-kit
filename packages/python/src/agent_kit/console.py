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


class AgentConsoleService:
    _lock = threading.Lock()
    _next_id = 1
    _paused = False
    _items: deque[AgentThreadItem] = deque(maxlen=_MAX_ITEMS)
    _activity: deque[AgentConsoleActivity] = deque(maxlen=_MAX_ITEMS)
    _waiters: dict[int, threading.Event] = {}

    @classmethod
    def _alloc_id(cls) -> int:
        val = cls._next_id
        cls._next_id += 1
        return val

    @classmethod
    def _now_ms(cls) -> int:
        return int(time.time() * 1000)

    @classmethod
    def snapshot(cls) -> AgentConsoleSnapshot:
        with cls._lock:
            return AgentConsoleSnapshot(
                paused=cls._paused,
                items=list(cls._items),
                activity=list(cls._activity),
            )

    @classmethod
    def is_paused(cls) -> bool:
        with cls._lock:
            return cls._paused

    @classmethod
    def set_paused(cls, paused: bool) -> AgentConsoleSnapshot:
        with cls._lock:
            cls._paused = paused
            return AgentConsoleSnapshot(
                paused=cls._paused,
                items=list(cls._items),
                activity=list(cls._activity),
            )

    @classmethod
    def record_activity(
        cls,
        tool: str,
        profile_id: str | None,
        ok: bool,
        duration_ms: int,
        detail: str | None,
    ) -> None:
        with cls._lock:
            cls._activity.appendleft(
                AgentConsoleActivity(
                    id=cls._alloc_id(),
                    at=cls._now_ms(),
                    tool=tool,
                    profile_id=profile_id,
                    ok=ok,
                    duration_ms=duration_ms,
                    detail=detail,
                )
            )

    @classmethod
    def report_progress(
        cls,
        message: str,
        done: int | None = None,
        total: int | None = None,
        profile_id: str | None = None,
    ) -> AgentThreadItem:
        with cls._lock:
            item = AgentThreadItem(
                id=cls._alloc_id(),
                at=cls._now_ms(),
                kind="progress",
                state="none",
                text=message.strip(),
                profile_id=profile_id,
                done=done,
                total=total,
            )
            cls._items.appendleft(item)
            return item

    @classmethod
    def send_note(cls, text: str, profile_id: str | None = None) -> AgentThreadItem:
        trimmed = text.strip()
        if not trimmed:
            raise ValueError("Operator note cannot be empty")
        with cls._lock:
            item = AgentThreadItem(
                id=cls._alloc_id(),
                at=cls._now_ms(),
                kind="note",
                state="pending",
                text=trimmed,
                profile_id=profile_id.strip() if profile_id and profile_id.strip() else None,
            )
            cls._items.appendleft(item)
            return item

    @classmethod
    def take_human_updates(cls) -> tuple[bool, list[AgentThreadItem]]:
        with cls._lock:
            notes: list[AgentThreadItem] = []
            for item in cls._items:
                if item.kind == "note" and item.state == "pending":
                    item.state = "delivered"
                    notes.append(item)
            notes.reverse()
            return cls._paused, notes

    @classmethod
    def ask_and_wait(
        cls,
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
        with cls._lock:
            item_id = cls._alloc_id()
            item = AgentThreadItem(
                id=item_id,
                at=cls._now_ms(),
                kind=kind,
                state="open",
                text=trimmed,
                profile_id=profile_id.strip() if profile_id and profile_id.strip() else None,
                choices=list(choices or []),
            )
            cls._items.appendleft(item)
            cls._waiters[item_id] = event

        timeout = max(1.0, min(_MAX_WAIT_SECS, wait_secs if wait_secs is not None else _DEFAULT_WAIT_SECS))
        event.wait(timeout=timeout)
        with cls._lock:
            cls._waiters.pop(item_id, None)
            for it in cls._items:
                if it.id == item_id:
                    return it
            return item

    @classmethod
    def answer_item(cls, item_id: int, answer: str) -> AgentThreadItem:
        trimmed = answer.strip()
        with cls._lock:
            for item in cls._items:
                if item.id == item_id:
                    item.state = "answered"
                    item.answer = trimmed or "Resolved by operator"
                    item.answered_at = cls._now_ms()
                    ev = cls._waiters.get(item_id)
                    if ev is not None:
                        ev.set()
                    return item
        raise KeyError(f"Agent console item not found: {item_id}")

    @classmethod
    def dismiss_item(cls, item_id: int) -> AgentThreadItem:
        with cls._lock:
            for item in cls._items:
                if item.id == item_id:
                    item.state = "dismissed"
                    item.answered_at = cls._now_ms()
                    ev = cls._waiters.get(item_id)
                    if ev is not None:
                        ev.set()
                    return item
        raise KeyError(f"Agent console item not found: {item_id}")

    @classmethod
    def clear(cls) -> AgentConsoleSnapshot:
        with cls._lock:
            cls._items.clear()
            cls._activity.clear()
            for ev in cls._waiters.values():
                ev.set()
            return AgentConsoleSnapshot(paused=cls._paused, items=[], activity=[])
