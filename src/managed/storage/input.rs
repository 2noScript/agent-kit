use crate::providers::input::{InputAnswers, InputQuestion};
use chrono::Utc;
use rusqlite::{params, OptionalExtension};

use super::{Store, Turn};
use crate::managed::types::Failure;

pub struct PendingInput<'a> {
    store: &'a Store,
    id: String,
}

impl Store {
    pub fn mcp_session_approved(
        &self,
        turn: &Turn,
        profile: &str,
        server: &str,
    ) -> Result<bool, Failure> {
        self.connection
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM session_mcp_approvals
                 WHERE session_id = ?1 AND profile_key = ?2 AND server_name = ?3)",
                params![turn.session_id, profile, server],
                |row| row.get(0),
            )
            .map_err(Failure::storage)
    }

    pub fn approve_mcp_session(
        &self,
        turn: &Turn,
        profile: &str,
        server: &str,
    ) -> Result<(), Failure> {
        self.connection
            .execute(
                "INSERT INTO session_mcp_approvals (session_id, profile_key, server_name)
                 VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
                params![turn.session_id, profile, server],
            )
            .map_err(Failure::storage)?;
        Ok(())
    }

    pub fn register_input(
        &self,
        id: &str,
        turn: &Turn,
        questions: &[InputQuestion],
        expires_at: i64,
    ) -> Result<PendingInput<'_>, Failure> {
        let questions = serde_json::to_string(questions).map_err(Failure::storage)?;
        self.connection
            .execute(
                "DELETE FROM turn_input WHERE expires_at_ms <= ?1",
                [Utc::now().timestamp_millis()],
            )
            .map_err(Failure::storage)?;
        self.connection.execute(
            "INSERT INTO turn_input (request_id, turn_id, questions, expires_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, turn.id, questions, expires_at],
        ).map_err(Failure::storage)?;
        Ok(PendingInput {
            store: self,
            id: id.to_owned(),
        })
    }

    pub fn input_questions(
        &self,
        client_id: &str,
        id: &str,
    ) -> Result<(String, Vec<InputQuestion>), Failure> {
        let (session, questions): (String, String) = self
            .connection
            .query_row(
                "SELECT turns.session_id, turn_input.questions
                 FROM turn_input JOIN turns USING (turn_id) JOIN sessions USING (session_id)
                 WHERE request_id = ?1 AND answers IS NULL AND expires_at_ms > ?2
                       AND turns.status = 'running' AND sessions.client_id = ?3",
                params![id, Utc::now().timestamp_millis(), client_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(Failure::storage)?
            .ok_or_else(input_closed)?;
        let questions = serde_json::from_str(&questions).map_err(Failure::storage)?;
        Ok((session, questions))
    }

    pub fn submit_input(&self, id: &str, answers: &InputAnswers) -> Result<(), Failure> {
        let answers = serde_json::to_string(answers).map_err(Failure::storage)?;
        let changed = self
            .connection
            .execute(
                "UPDATE turn_input SET answers = ?2
             WHERE request_id = ?1 AND answers IS NULL AND expires_at_ms > ?3",
                params![id, answers, Utc::now().timestamp_millis()],
            )
            .map_err(Failure::storage)?;
        if changed == 0 {
            return Err(input_closed());
        }
        Ok(())
    }
}

pub fn input_closed() -> Failure {
    Failure::new(
        "input_not_pending",
        "The input request is closed or was already answered",
    )
}

impl PendingInput<'_> {
    pub fn take_answer(&self) -> Result<Option<InputAnswers>, Failure> {
        let answers: Option<String> = self
            .store
            .connection
            .query_row(
                "SELECT answers FROM turn_input WHERE request_id = ?1",
                [&self.id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Failure::storage)?
            .ok_or_else(input_closed)?;
        answers
            .map(|answers| serde_json::from_str(&answers).map_err(Failure::storage))
            .transpose()
    }
}

impl Drop for PendingInput<'_> {
    fn drop(&mut self) {
        let _ = self
            .store
            .connection
            .execute("DELETE FROM turn_input WHERE request_id = ?1", [&self.id]);
    }
}
