use std::{fs, io::ErrorKind};

use chrono::Utc;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use uuid::Uuid;

use super::Store;
use crate::managed::types::{ChatRequest, Failure};

pub struct Turn {
    pub id: String,
    pub(crate) session_id: String,
    sequence: i64,
}

pub struct ProviderSession {
    pub id: String,
    pub profile_key: String,
    pub last_completed_sequence: i64,
}

pub struct PendingProviderDeletion {
    pub provider_id: String,
    pub session_id: String,
    pub profile_key: String,
}

#[derive(Serialize)]
pub struct HistoryTurn {
    pub sequence: i64,
    pub prompt: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub steering: Vec<String>,
    pub answer: String,
}

impl Store {
    pub fn provider_session(
        &self,
        id: Uuid,
        provider: &str,
    ) -> Result<Option<ProviderSession>, Failure> {
        self.connection
            .query_row(
                "SELECT provider_session_id, profile_key, last_completed_sequence
             FROM provider_sessions WHERE session_id = ?1 AND provider_id = ?2",
                params![id.to_string(), provider],
                |row| {
                    Ok(ProviderSession {
                        id: row.get(0)?,
                        profile_key: row.get(1)?,
                        last_completed_sequence: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(Failure::storage)
    }

    pub fn missing_history(
        &self,
        turn: &Turn,
        after: i64,
        byte_limit: usize,
    ) -> Result<Vec<HistoryTurn>, Failure> {
        let mut stmt = self
            .connection
            .prepare(
                "SELECT sequence, prompt, answer, turn_id FROM turns
             WHERE session_id = ?1 AND status = 'completed' AND sequence > ?2 AND sequence < ?3
             ORDER BY sequence",
            )
            .map_err(Failure::storage)?;
        let mut rows = stmt
            .query(params![turn.session_id, after, turn.sequence])
            .map_err(Failure::storage)?;
        let mut history = Vec::new();
        let mut bytes = 0usize;
        while let Some(row) = rows.next().map_err(Failure::storage)? {
            let prompt: String = row.get(1).map_err(Failure::storage)?;
            let answer: String = row.get(2).map_err(Failure::storage)?;
            let turn_id: String = row.get(3).map_err(Failure::storage)?;
            let steering = self.accepted_steering(&turn_id)?;
            bytes = bytes
                .saturating_add(prompt.len())
                .saturating_add(answer.len())
                .saturating_add(steering.iter().map(String::len).sum::<usize>());
            if bytes > byte_limit {
                return Err(Failure::new(
                    "context_too_large",
                    "The missing history exceeds the supported prompt size",
                ));
            }
            history.push(HistoryTurn {
                sequence: row.get(0).map_err(Failure::storage)?,
                prompt,
                steering,
                answer,
            });
        }
        Ok(history)
    }

    /// The caller holds the per-session lock across this transaction and the provider turn.
    pub fn begin(
        &mut self,
        client_id: &str,
        id: Uuid,
        new: bool,
        request: &ChatRequest,
        turn_id: Uuid,
    ) -> Result<Turn, Failure> {
        let now = Utc::now().timestamp_millis();
        let session_id = id.to_string();
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(Failure::storage)?;
        let turn_id = turn_id.to_string();
        if !new && !session_exists(&tx, client_id, &session_id)? {
            return Err(Failure::unknown_session());
        }
        if tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM turns WHERE turn_id = ?1)",
                [&turn_id],
                |row| row.get::<_, bool>(0),
            )
            .map_err(Failure::storage)?
        {
            return Err(Failure::new(
                "turn_exists",
                "The turn was already submitted",
            ));
        }
        if !new
            && tx
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM session_deletions WHERE session_id = ?1)",
                    [&session_id],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(Failure::storage)?
        {
            return Err(Failure::new(
                "session_deleting",
                "This session has a pending deletion. Run sessions delete again to finish it",
            ));
        }
        if new {
            if !tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM clients WHERE client_id = ?1)",
                [client_id],
                |row| row.get::<_, bool>(0),
            ).map_err(Failure::storage)? {
                return Err(super::super::clients::client_not_registered());
            }
            tx.execute(
                "INSERT INTO sessions (session_id, created_at_ms, updated_at_ms, client_id)
                 VALUES (?1, ?2, ?2, ?3)",
                params![session_id, now, client_id],
            ).map_err(Failure::storage)?;
        }
        let sequence: i64 = tx
            .query_row(
                "UPDATE sessions SET next_sequence = next_sequence + 1, updated_at_ms = ?2
             WHERE session_id = ?1 RETURNING next_sequence - 1",
                params![session_id, now],
                |row| row.get(0),
            )
            .optional()
            .map_err(Failure::storage)?
            .ok_or_else(Failure::unknown_session)?;
        // An older process died before it committed. Never replay its prompt.
        tx.execute(
            "UPDATE turns SET status = 'interrupted', error_code = 'interrupted',
                 error_message = 'The previous agkit process ended before it saved the result',
                 finished_at_ms = ?2
             WHERE session_id = ?1 AND status = 'running'",
            params![session_id, now],
        )
        .map_err(Failure::storage)?;
        tx.execute(
            "INSERT INTO turns (session_id, sequence, turn_id, provider_id, model_id, effort, prompt, status, started_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'running', ?8)",
            params![session_id, sequence, turn_id, request.provider_id.id(),
                request.model, request.effort, request.prompt, now],
        ).map_err(Failure::storage)?;
        tx.commit().map_err(Failure::storage)?;
        Ok(Turn {
            id: turn_id,
            session_id,
            sequence,
        })
    }

    pub fn exists(&self, client_id: &str, id: Uuid) -> Result<bool, Failure> {
        session_exists(&self.connection, client_id, &id.to_string())
    }

    pub fn providers_pending_deletion(
        &self,
        id: Uuid,
    ) -> Result<Vec<PendingProviderDeletion>, Failure> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT provider_id, provider_session_id, profile_key FROM provider_sessions
             WHERE session_id = ?1 ORDER BY provider_id",
            )
            .map_err(Failure::storage)?;
        let rows = statement
            .query_map([id.to_string()], |row| {
                Ok(PendingProviderDeletion {
                    provider_id: row.get(0)?,
                    session_id: row.get(1)?,
                    profile_key: row.get(2)?,
                })
            })
            .map_err(Failure::storage)?;
        rows.collect::<rusqlite::Result<_>>()
            .map_err(Failure::storage)
    }

    pub fn begin_deletion(&self, id: Uuid) -> Result<(), Failure> {
        self.connection
            .execute(
                "INSERT INTO session_deletions (session_id) VALUES (?1) ON CONFLICT DO NOTHING",
                [id.to_string()],
            )
            .map_err(Failure::storage)?;
        Ok(())
    }

    pub fn mark_provider_deleted(&self, id: Uuid, provider: &str) -> Result<(), Failure> {
        self.connection
            .execute(
                "DELETE FROM provider_sessions WHERE session_id = ?1 AND provider_id = ?2",
                params![id.to_string(), provider],
            )
            .map_err(Failure::storage)?;
        Ok(())
    }

    pub fn finish_deletion(&self, id: Uuid) -> Result<(), Failure> {
        self.validate_deletion_workspace(id)?;
        match fs::remove_dir_all(self.workspace(id)) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                return Err(Failure::storage(error));
            }
            _ => {}
        }
        self.connection
            .execute(
                "DELETE FROM sessions WHERE session_id = ?1",
                [id.to_string()],
            )
            .map_err(Failure::storage)?;
        Ok(())
    }

    pub fn complete(
        &mut self,
        turn: &Turn,
        provider: &str,
        profile: &str,
        provider_id: &str,
        answer: &str,
    ) -> Result<(), Failure> {
        let now = Utc::now().timestamp_millis();
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(Failure::storage)?;
        let mapped = tx.execute(
            "INSERT INTO provider_sessions
                 (session_id, provider_id, provider_session_id, profile_key, last_completed_sequence, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (session_id, provider_id) DO UPDATE SET
                 last_completed_sequence = excluded.last_completed_sequence, updated_at_ms = excluded.updated_at_ms
             WHERE provider_sessions.provider_session_id = excluded.provider_session_id
                 AND provider_sessions.profile_key = excluded.profile_key",
            params![turn.session_id, provider, provider_id, profile, turn.sequence, now],
        ).map_err(Failure::storage)?;
        if mapped != 1 {
            return Err(Failure::new(
                "session_id_mismatch",
                "The stored provider session no longer matches the turn",
            ));
        }
        let updated = tx
            .execute(
                "UPDATE turns SET status = 'completed', answer = ?3, finished_at_ms = ?4
             WHERE session_id = ?1 AND sequence = ?2 AND status = 'running'",
                params![turn.session_id, turn.sequence, answer, now],
            )
            .map_err(Failure::storage)?;
        if updated != 1 {
            return Err(Failure::new(
                "storage_error",
                "The turn is no longer running",
            ));
        }
        tx.execute(
            "UPDATE sessions SET updated_at_ms = ?2 WHERE session_id = ?1",
            params![turn.session_id, now],
        )
        .map_err(Failure::storage)?;
        tx.commit().map_err(Failure::storage)
    }

    pub fn fail(&self, turn: &Turn, error: &Failure) -> Result<(), Failure> {
        let status = if error.code == "cancelled" {
            "cancelled"
        } else {
            "failed"
        };
        self.connection.execute(
            "UPDATE turns SET status = ?3, error_code = ?4, error_message = ?5, finished_at_ms = ?6
             WHERE session_id = ?1 AND sequence = ?2 AND status = 'running'",
            params![turn.session_id, turn.sequence, status, error.code, error.message, Utc::now().timestamp_millis()],
        ).map_err(Failure::storage)?;
        Ok(())
    }
}

pub(super) fn session_exists(
    connection: &rusqlite::Connection,
    client_id: &str,
    id: &str,
) -> Result<bool, Failure> {
    connection
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sessions WHERE session_id = ?1 AND client_id = ?2)",
            params![id, client_id],
            |row| row.get(0),
        )
        .map_err(Failure::storage)
}
