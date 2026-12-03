use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

const MAX_ACTIVITY: usize = 500;
const MAX_THREAD: usize = 500;
const DEFAULT_WAIT_SECS: u64 = 45;
const MAX_WAIT_SECS: u64 = 120;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConsoleActivity {
    pub id: u64,
    pub at: i64,
    pub tool: String,
    pub profile_id: Option<String>,
    pub ok: bool,
    pub duration_ms: u64,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentThreadItem {
    pub id: u64,
    pub at: i64,
    pub kind: String,  // "question" | "help" | "note" | "progress"
    pub state: String, // "open" | "answered" | "dismissed" | "pending" | "delivered" | "none"
    pub text: String,
    pub profile_id: Option<String>,
    #[serde(default)]
    pub choices: Vec<String>,
    pub answer: Option<String>,
    pub answered_at: Option<i64>,
    pub done: Option<u64>,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConsoleSnapshot {
    pub paused: bool,
    pub items: Vec<AgentThreadItem>,
    pub activity: Vec<AgentConsoleActivity>,
}

struct WaitEntry {
    id: u64,
    notify: Arc<Notify>,
}

#[derive(Default)]
struct ConsoleStore {
    paused: bool,
    items: VecDeque<AgentThreadItem>,
    activity: VecDeque<AgentConsoleActivity>,
    waiters: Vec<WaitEntry>,
}

fn push_item(guard: &mut ConsoleStore, item: AgentThreadItem) {
    guard.items.push_front(item);
    while guard.items.len() > MAX_THREAD {
        guard.items.pop_back();
    }
}

/// Isolated human-in-the-loop console store suitable for per-session or multi-tenant isolation.
#[derive(Clone)]
pub struct AgentConsole {
    store: Arc<Mutex<ConsoleStore>>,
    next_id: Arc<AtomicU64>,
}

impl Default for AgentConsole {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for AgentConsole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentConsole").finish_non_exhaustive()
    }
}

impl AgentConsole {
    /// Creates an independent console store with empty state.
    pub fn new() -> Self {
        Self {
            store: Arc::new(Mutex::new(ConsoleStore::default())),
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> AgentConsoleSnapshot {
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        AgentConsoleSnapshot {
            paused: guard.paused,
            items: guard.items.iter().cloned().collect(),
            activity: guard.activity.iter().cloned().collect(),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.store.lock().unwrap_or_else(|e| e.into_inner()).paused
    }

    pub fn set_paused(&self, paused: bool) -> AgentConsoleSnapshot {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.paused = paused;
        AgentConsoleSnapshot {
            paused: guard.paused,
            items: guard.items.iter().cloned().collect(),
            activity: guard.activity.iter().cloned().collect(),
        }
    }

    pub fn record_activity(
        &self,
        tool: &str,
        profile_id: Option<&str>,
        ok: bool,
        duration_ms: u64,
        detail: Option<String>,
    ) {
        let id = self.alloc_id();
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.activity.push_front(AgentConsoleActivity {
            id,
            at: Utc::now().timestamp_millis(),
            tool: tool.to_string(),
            profile_id: profile_id.map(ToOwned::to_owned),
            ok,
            duration_ms,
            detail,
        });
        while guard.activity.len() > MAX_ACTIVITY {
            guard.activity.pop_back();
        }
    }

    pub fn report_progress(
        &self,
        message: &str,
        done: Option<u64>,
        total: Option<u64>,
        profile_id: Option<&str>,
    ) -> AgentThreadItem {
        let item = AgentThreadItem {
            id: self.alloc_id(),
            at: Utc::now().timestamp_millis(),
            kind: "progress".to_string(),
            state: "none".to_string(),
            text: message.trim().to_string(),
            profile_id: profile_id.map(ToOwned::to_owned),
            choices: Vec::new(),
            answer: None,
            answered_at: None,
            done,
            total,
        };
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        push_item(&mut guard, item.clone());
        item
    }

    pub fn send_note(&self, text: &str, profile_id: Option<&str>) -> Result<AgentThreadItem, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("Operator note cannot be empty".to_string());
        }
        let item = AgentThreadItem {
            id: self.alloc_id(),
            at: Utc::now().timestamp_millis(),
            kind: "note".to_string(),
            state: "pending".to_string(),
            text: trimmed.to_string(),
            profile_id: profile_id
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned),
            choices: Vec::new(),
            answer: None,
            answered_at: None,
            done: None,
            total: None,
        };
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        push_item(&mut guard, item.clone());
        Ok(item)
    }

    pub fn take_human_updates(&self) -> (bool, Vec<AgentThreadItem>) {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let mut notes = Vec::new();
        for item in &mut guard.items {
            if item.kind == "note" && item.state == "pending" {
                item.state = "delivered".to_string();
                notes.push(item.clone());
            }
        }
        notes.reverse();
        (guard.paused, notes)
    }

    pub async fn ask_and_wait(
        &self,
        kind: &str,
        text: &str,
        choices: Vec<String>,
        profile_id: Option<&str>,
        wait_secs: Option<u64>,
    ) -> Result<AgentThreadItem, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("Prompt text cannot be empty".to_string());
        }
        let id = self.alloc_id();
        let item = AgentThreadItem {
            id,
            at: Utc::now().timestamp_millis(),
            kind: kind.to_string(),
            state: "open".to_string(),
            text: trimmed.to_string(),
            profile_id: profile_id
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned),
            choices,
            answer: None,
            answered_at: None,
            done: None,
            total: None,
        };
        let notify = Arc::new(Notify::new());
        {
            let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
            push_item(&mut guard, item.clone());
            guard.waiters.push(WaitEntry {
                id,
                notify: notify.clone(),
            });
        }

        let wait = Duration::from_secs(
            wait_secs
                .unwrap_or(DEFAULT_WAIT_SECS)
                .clamp(1, MAX_WAIT_SECS),
        );
        let _ = tokio::time::timeout(wait, notify.notified()).await;

        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.waiters.retain(|w| w.id != id);
        let latest = guard
            .items
            .iter()
            .find(|it| it.id == id)
            .cloned()
            .unwrap_or(item);
        Ok(latest)
    }

    pub fn answer_item(&self, id: u64, answer: &str) -> Result<AgentThreadItem, String> {
        let trimmed = answer.trim();
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let mut updated = None;
        for item in &mut guard.items {
            if item.id == id {
                item.state = "answered".to_string();
                item.answer = if trimmed.is_empty() {
                    Some("Resolved by operator".to_string())
                } else {
                    Some(trimmed.to_string())
                };
                item.answered_at = Some(Utc::now().timestamp_millis());
                updated = Some(item.clone());
                break;
            }
        }
        let Some(result) = updated else {
            return Err(format!("Agent console item not found: {id}"));
        };
        for waiter in &guard.waiters {
            if waiter.id == id {
                waiter.notify.notify_waiters();
            }
        }
        Ok(result)
    }

    pub fn dismiss_item(&self, id: u64) -> Result<AgentThreadItem, String> {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        let mut updated = None;
        for item in &mut guard.items {
            if item.id == id {
                item.state = "dismissed".to_string();
                item.answered_at = Some(Utc::now().timestamp_millis());
                updated = Some(item.clone());
                break;
            }
        }
        let Some(result) = updated else {
            return Err(format!("Agent console item not found: {id}"));
        };
        for waiter in &guard.waiters {
            if waiter.id == id {
                waiter.notify.notify_waiters();
            }
        }
        Ok(result)
    }

    pub fn clear(&self) -> AgentConsoleSnapshot {
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        guard.items.clear();
        guard.activity.clear();
        for waiter in &guard.waiters {
            waiter.notify.notify_waiters();
        }
        AgentConsoleSnapshot {
            paused: guard.paused,
            items: Vec::new(),
            activity: Vec::new(),
        }
    }
}

static GLOBAL_CONSOLE: LazyLock<AgentConsole> = LazyLock::new(AgentConsole::new);

/// Global singleton console convenience facade delegating to a shared process `AgentConsole`.
pub struct AgentConsoleService;

impl AgentConsoleService {
    /// Returns the shared process-wide `AgentConsole` instance.
    pub fn global() -> &'static AgentConsole {
        &GLOBAL_CONSOLE
    }

    pub fn snapshot() -> AgentConsoleSnapshot {
        Self::global().snapshot()
    }

    pub fn is_paused() -> bool {
        Self::global().is_paused()
    }

    pub fn set_paused(paused: bool) -> AgentConsoleSnapshot {
        Self::global().set_paused(paused)
    }

    pub fn record_activity(
        tool: &str,
        profile_id: Option<&str>,
        ok: bool,
        duration_ms: u64,
        detail: Option<String>,
    ) {
        Self::global().record_activity(tool, profile_id, ok, duration_ms, detail)
    }

    pub fn report_progress(
        message: &str,
        done: Option<u64>,
        total: Option<u64>,
        profile_id: Option<&str>,
    ) -> AgentThreadItem {
        Self::global().report_progress(message, done, total, profile_id)
    }

    pub fn send_note(text: &str, profile_id: Option<&str>) -> Result<AgentThreadItem, String> {
        Self::global().send_note(text, profile_id)
    }

    pub fn take_human_updates() -> (bool, Vec<AgentThreadItem>) {
        Self::global().take_human_updates()
    }

    pub async fn ask_and_wait(
        kind: &str,
        text: &str,
        choices: Vec<String>,
        profile_id: Option<&str>,
        wait_secs: Option<u64>,
    ) -> Result<AgentThreadItem, String> {
        Self::global()
            .ask_and_wait(kind, text, choices, profile_id, wait_secs)
            .await
    }

    pub fn answer_item(id: u64, answer: &str) -> Result<AgentThreadItem, String> {
        Self::global().answer_item(id, answer)
    }

    pub fn dismiss_item(id: u64) -> Result<AgentThreadItem, String> {
        Self::global().dismiss_item(id)
    }

    pub fn clear() -> AgentConsoleSnapshot {
        Self::global().clear()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ask_and_wait_resolves_when_operator_answers_and_delivers_notes() {
        AgentConsoleService::clear();
        let task = tokio::spawn(async {
            AgentConsoleService::ask_and_wait(
                "question",
                "Which environment?",
                vec!["prod".into(), "staging".into()],
                Some("p-1"),
                Some(5),
            )
            .await
            .unwrap()
        });

        let mut item_id = None;
        for _ in 0..30 {
            let snap = AgentConsoleService::snapshot();
            if let Some(found) = snap.items.iter().find(|it| it.text == "Which environment?") {
                item_id = Some(found.id);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let id = item_id.expect("question appeared in console");
        AgentConsoleService::answer_item(id, "prod").expect("answer item");

        let resolved = task.await.unwrap();
        assert_eq!(resolved.state, "answered");
        assert_eq!(resolved.answer.as_deref(), Some("prod"));

        AgentConsoleService::send_note("Slow down requests", None).expect("send note");
        AgentConsoleService::set_paused(true);
        let (paused, notes) = AgentConsoleService::take_human_updates();
        assert!(paused);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].text, "Slow down requests");
        let (_, second_poll) = AgentConsoleService::take_human_updates();
        assert!(second_poll.is_empty());
        AgentConsoleService::set_paused(false);
    }

    #[test]
    fn independent_console_instances_remain_isolated() {
        let a = AgentConsole::new();
        let b = AgentConsole::new();
        a.send_note("Tenant A only", Some("u1")).unwrap();
        b.set_paused(true);
        assert_eq!(a.snapshot().items.len(), 1);
        assert!(b.snapshot().items.is_empty());
        assert!(!a.is_paused());
        assert!(b.is_paused());
    }
}
