use crate::AgentError;
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use super::{Store, Turn};
use crate::managed::types::Failure;

pub enum SteerStatus {
    Waiting,
    Accepted,
    Rejected(AgentError),
    Ended,
}

impl Store {
    pub fn enable_steering(&self, turn: &Turn) -> Result<(), Failure> {
        self.connection
            .execute(
                "UPDATE turns SET steerable = 1 WHERE turn_id = ?1",
                [&turn.id],
            )
            .map_err(Failure::storage)?;
        Ok(())
    }

    pub fn active_steerable_turn(&self, session: Uuid) -> Result<Option<String>, Failure> {
        self.connection
            .query_row(
                "SELECT turn_id FROM turns WHERE session_id = ?1 AND status = 'running' AND steerable = 1",
                [session.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(Failure::storage)
    }

    pub fn submit_steering(&self, turn: &str, request: &str, prompt: &str) -> Result<(), Failure> {
        let inserted = self.connection.execute(
            "INSERT INTO turn_steering (request_id, turn_id, prompt, status)
             SELECT ?1, turn_id, ?3, 'pending' FROM turns
             WHERE turn_id = ?2 AND status = 'running' AND steerable = 1
             AND NOT EXISTS (SELECT 1 FROM turn_steering WHERE turn_id = ?2 AND status IN ('pending', 'sending'))",
            params![request, turn, prompt],
        ).map_err(Failure::storage)?;
        if inserted != 1 {
            return Err(Failure::new(
                "steer_unavailable",
                "The turn ended or another steering request is in progress",
            ));
        }
        Ok(())
    }

    pub fn take_steering(&self, turn: &Turn) -> Result<Option<(String, String)>, Failure> {
        let pending = self
            .connection
            .query_row(
                "SELECT request_id FROM turn_steering WHERE turn_id = ?1 AND status = 'pending'",
                [&turn.id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(Failure::storage)?;
        let Some(request) = pending else {
            return Ok(None);
        };
        self.connection.query_row(
            "UPDATE turn_steering SET status = 'sending' WHERE request_id = ?1 AND status = 'pending'
             RETURNING request_id, prompt",
            [request], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(Failure::storage)
    }

    pub fn finish_steering(
        &self,
        request: &str,
        result: Option<Result<(), AgentError>>,
    ) -> Result<(), Failure> {
        let (status, error) = match result {
            Some(Ok(())) => ("accepted", None),
            Some(Err(error)) => (
                "rejected",
                Some(serde_json::to_string(&error).map_err(Failure::storage)?),
            ),
            None => ("ended", None),
        };
        self.connection.execute(
            "UPDATE turn_steering SET status = ?2, error = ?3 WHERE request_id = ?1 AND status = 'sending'",
            params![request, status, error],
        ).map_err(Failure::storage)?;
        Ok(())
    }

    pub fn steering_status(&self, request: &str) -> Result<SteerStatus, Failure> {
        let row = self
            .connection
            .query_row(
                "SELECT r.status, r.error, t.status FROM turn_steering r
             JOIN turns t ON t.turn_id = r.turn_id WHERE r.request_id = ?1",
                [request],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(Failure::storage)?;
        Ok(match row {
            Some((status, _, _)) if status == "accepted" => SteerStatus::Accepted,
            Some((status, Some(error), _)) if status == "rejected" => {
                SteerStatus::Rejected(serde_json::from_str(&error).map_err(Failure::storage)?)
            }
            Some((status, _, turn))
                if turn == "running" && matches!(status.as_str(), "pending" | "sending") =>
            {
                SteerStatus::Waiting
            }
            _ => SteerStatus::Ended,
        })
    }

    pub fn withdraw_steering(&self, request: &str) -> Result<bool, Failure> {
        self.connection
            .execute(
                "DELETE FROM turn_steering WHERE request_id = ?1 AND status = 'pending'",
                [request],
            )
            .map(|count| count == 1)
            .map_err(Failure::storage)
    }

    pub(super) fn accepted_steering(&self, turn: &str) -> Result<Vec<String>, Failure> {
        let mut statement = self.connection.prepare(
            "SELECT prompt FROM turn_steering WHERE turn_id = ?1 AND status = 'accepted' ORDER BY rowid",
        ).map_err(Failure::storage)?;
        let rows = statement
            .query_map([turn], |row| row.get(0))
            .map_err(Failure::storage)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(Failure::storage)
    }
}
