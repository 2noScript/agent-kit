use chrono::Utc;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use uuid::Uuid;

use super::Store;
use crate::managed::types::{Failure, ImportedTurn};

impl Store {
    pub fn import_history(
        &mut self,
        source_id: String,
        turns: Vec<ImportedTurn>,
    ) -> Result<String, Failure> {
        if source_id.trim().is_empty() || source_id.len() > 256 {
            return Err(Failure::new(
                "invalid_request",
                "Expected a stable history source ID",
            ));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(Failure::storage)?;
        if let Some(id) = tx
            .query_row(
                "SELECT session_id FROM session_imports WHERE source_id = ?1",
                [&source_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Failure::storage)?
        {
            return Ok(id);
        }
        let id = Uuid::new_v4().to_string();
        let now = Utc::now().timestamp_millis();
        let created = turns.first().map_or(now, |turn| turn.started_at_ms);
        let updated = turns
            .iter()
            .map(|turn| turn.finished_at_ms)
            .max()
            .unwrap_or(created);
        let count = i64::try_from(turns.len()).map_err(Failure::storage)?;
        tx.execute(
            "INSERT INTO sessions (session_id, next_sequence, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![id, count + 1, created, updated],
        )
        .map_err(Failure::storage)?;
        tx.execute(
            "INSERT INTO session_imports (source_id, session_id) VALUES (?1, ?2)",
            params![source_id, id],
        )
        .map_err(Failure::storage)?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO turns (session_id, sequence, turn_id, provider_id, model_id, effort,
                    prompt, answer, status, error_code, error_message, started_at_ms, finished_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            ).map_err(Failure::storage)?;
            for (position, turn) in turns.into_iter().enumerate() {
                if !matches!(
                    turn.status.as_str(),
                    "completed" | "failed" | "cancelled" | "interrupted"
                ) {
                    return Err(Failure::new(
                        "invalid_request",
                        "An imported turn must be finished",
                    ));
                }
                let provider = match turn.provider_id.as_str() {
                    "agy" => "antigravity",
                    provider => provider,
                };
                let answer = if turn.status == "completed" {
                    Some(turn.answer.unwrap_or_default())
                } else {
                    turn.answer
                };
                let (code, message) = match turn.error {
                    Some(error) => (Some(error.code), Some(error.message)),
                    None => (None, None),
                };
                insert
                    .execute(params![
                        id,
                        position as i64 + 1,
                        turn.turn_id,
                        provider,
                        turn.model,
                        turn.effort,
                        turn.prompt,
                        answer,
                        turn.status,
                        code,
                        message,
                        turn.started_at_ms,
                        turn.finished_at_ms
                    ])
                    .map_err(Failure::storage)?;
                for prompt in turn.steering {
                    tx.execute(
                        "INSERT INTO turn_steering (request_id, turn_id, prompt, status) VALUES (?1, ?2, ?3, 'accepted')",
                        params![Uuid::new_v4().to_string(), turn.turn_id, prompt],
                    ).map_err(Failure::storage)?;
                }
            }
        }
        tx.commit().map_err(Failure::storage)?;
        Ok(id)
    }
}
