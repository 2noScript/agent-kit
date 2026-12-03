use std::{fs, io::ErrorKind, path::Path};

use rusqlite::{params, Connection, OpenFlags};
use serde::Serialize;
use uuid::Uuid;

use super::{
    sessions::session_exists, unsupported_schema, BUSY_TIMEOUT, DATABASE_FILE, SCHEMA_VERSION,
};
use crate::protocol::{parse_session_id, Failure};

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPage {
    sessions: Vec<SessionSummary>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionSummary {
    session_id: String,
    created_at_ms: i64,
    updated_at_ms: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    session_id: String,
    turns: Vec<FinishedTurn>,
    next_before_sequence: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FinishedTurn {
    sequence: i64,
    provider_id: String,
    model: Option<String>,
    effort: Option<String>,
    status: String,
    prompt: String,
    answer: Option<String>,
    error: Option<TurnError>,
    started_at_ms: i64,
    finished_at_ms: i64,
}

#[derive(Serialize)]
struct TurnError {
    code: String,
    message: String,
}

pub fn list_sessions(
    root: &Path,
    limit: u16,
    cursor: Option<&str>,
) -> Result<SessionPage, Failure> {
    let cursor = cursor.map(parse_cursor).transpose()?;
    let created_at_ms = cursor.as_ref().map(|(time, _)| *time);
    let session_id = cursor.map(|(_, id)| id.to_string());
    let Some(connection) = open_existing(root)? else {
        return Ok(SessionPage::default());
    };

    let mut statement = connection
        .prepare(
            "SELECT session_id, created_at_ms, updated_at_ms FROM sessions
             WHERE ?1 IS NULL OR (created_at_ms, session_id) < (?1, ?2)
             ORDER BY created_at_ms DESC, session_id DESC LIMIT ?3",
        )
        .map_err(Failure::storage)?;
    let mut sessions = statement
        .query_map(
            params![created_at_ms, session_id, i64::from(limit) + 1],
            |row| {
                Ok(SessionSummary {
                    session_id: row.get(0)?,
                    created_at_ms: row.get(1)?,
                    updated_at_ms: row.get(2)?,
                })
            },
        )
        .map_err(Failure::storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Failure::storage)?;
    let next_cursor = if sessions.len() > usize::from(limit) {
        sessions.pop();
        sessions
            .last()
            .map(|row| format!("{}:{}", row.created_at_ms, row.session_id))
    } else {
        None
    };
    Ok(SessionPage {
        sessions,
        next_cursor,
    })
}

pub fn session_history(
    root: &Path,
    session_id: &str,
    limit: u16,
    before_sequence: Option<i64>,
) -> Result<HistoryPage, Failure> {
    let session_id = parse_session_id(session_id)?.to_string();
    let mut connection = open_existing(root)?.ok_or_else(Failure::unknown_session)?;
    let snapshot = connection.transaction().map_err(Failure::storage)?;
    if !session_exists(&snapshot, &session_id)? {
        return Err(Failure::unknown_session());
    }

    let mut statement = snapshot
        .prepare(
            "SELECT sequence, provider_id, model_id, effort, status, prompt, answer,
                    error_code, error_message, started_at_ms, finished_at_ms
             FROM turns WHERE session_id = ?1 AND sequence <= ?2 AND status <> 'running'
             ORDER BY sequence DESC LIMIT ?3",
        )
        .map_err(Failure::storage)?;
    let last_sequence = before_sequence.map_or(i64::MAX, |before| before - 1);
    let mut turns = statement
        .query_map(
            params![session_id, last_sequence, i64::from(limit) + 1],
            |row| {
                let code: Option<String> = row.get(7)?;
                let message: Option<String> = row.get(8)?;
                Ok(FinishedTurn {
                    sequence: row.get(0)?,
                    provider_id: row.get(1)?,
                    model: row.get(2)?,
                    effort: row.get(3)?,
                    status: row.get(4)?,
                    prompt: row.get(5)?,
                    answer: row.get(6)?,
                    error: code
                        .zip(message)
                        .map(|(code, message)| TurnError { code, message }),
                    started_at_ms: row.get(9)?,
                    finished_at_ms: row.get(10)?,
                })
            },
        )
        .map_err(Failure::storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Failure::storage)?;
    let next_before_sequence = if turns.len() > usize::from(limit) {
        turns.pop();
        turns.last().map(|turn| turn.sequence)
    } else {
        None
    };
    Ok(HistoryPage {
        session_id,
        turns,
        next_before_sequence,
    })
}

fn open_existing(root: &Path) -> Result<Option<Connection>, Failure> {
    let database = root.join(DATABASE_FILE);
    match fs::metadata(&database) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        metadata => metadata.map_err(Failure::storage)?,
    };
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(Failure::storage)?;
    connection
        .busy_timeout(BUSY_TIMEOUT)
        .map_err(Failure::storage)?;
    let (version, has_schema): (i64, bool) = connection
        .query_row(
            "SELECT user_version, EXISTS (SELECT 1 FROM sqlite_schema) FROM pragma_user_version",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(Failure::storage)?;
    match (version, has_schema) {
        // A concurrent first chat may have created the file before committing its schema.
        (0, false) => Ok(None),
        (0, true) => Err(Failure::new(
            "unsupported_schema",
            "The database does not have an agkit schema version",
        )),
        (SCHEMA_VERSION, _) => Ok(Some(connection)),
        _ => Err(unsupported_schema()),
    }
}

fn parse_cursor(cursor: &str) -> Result<(i64, Uuid), Failure> {
    let invalid = || Failure::new("invalid_request", "Expected a cursor from sessions list");
    let (time, id) = cursor.split_once(':').ok_or_else(invalid)?;
    let time = time.parse().map_err(|_| invalid())?;
    let id = Uuid::parse_str(id).map_err(|_| invalid())?;
    Ok((time, id))
}
