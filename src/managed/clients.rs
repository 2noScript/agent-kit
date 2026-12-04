use std::path::Path;

use rusqlite::{params, TransactionBehavior};
use serde::Serialize;

use super::{
    storage::{queries::open_existing, Store},
    Failure,
};

pub const LOCAL_CLIENT_ID: &str = "agkit";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientRegistration {
    pub client_id: String,
    pub created: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientDeletion {
    pub client_id: String,
    pub deleted: bool,
}

pub(crate) fn validate_client_id(id: &str) -> Result<(), Failure> {
    let alphanumeric = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = id.as_bytes();
    if bytes.len() <= 64
        && bytes.first().is_some_and(alphanumeric)
        && bytes.last().is_some_and(alphanumeric)
        && bytes
            .iter()
            .all(|byte| alphanumeric(byte) || matches!(byte, b'.' | b'-' | b'_'))
    {
        Ok(())
    } else {
        Err(Failure::new(
            "invalid_request",
            "clientId must contain 1 to 64 lowercase ASCII letters, digits, dots, hyphens or underscores and start and end with a letter or digit",
        ))
    }
}

pub fn register_client(root: &Path, id: &str) -> Result<ClientRegistration, Failure> {
    validate_client_id(id)?;
    let created = Store::open(root)?
        .connection
        .execute(
            "INSERT INTO clients (client_id, registered_at_ms) VALUES (?1, ?2)
             ON CONFLICT (client_id) DO NOTHING",
            params![id, chrono::Utc::now().timestamp_millis()],
        )
        .map_err(Failure::storage)?
        != 0;
    Ok(ClientRegistration {
        client_id: id.to_owned(),
        created,
    })
}

pub fn require_client(root: &Path, id: &str) -> Result<(), Failure> {
    validate_client_id(id)?;
    if id == LOCAL_CLIENT_ID {
        return Ok(());
    }
    if let Some(connection) = open_existing(root)? {
        let registered = connection
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM clients WHERE client_id = ?1)",
                [id],
                |row| row.get::<_, bool>(0),
            )
            .map_err(Failure::storage)?;
        if registered {
            return Ok(());
        }
    }
    Err(client_not_registered())
}

pub(super) fn client_not_registered() -> Failure {
    Failure::new(
        "client_not_registered",
        "Register the clientId with clients register first",
    )
}

pub fn delete_client(root: &Path, id: &str, yes: bool) -> Result<ClientDeletion, Failure> {
    require_client(root, id)?;
    if id == LOCAL_CLIENT_ID {
        return Err(Failure::new(
            "client_reserved",
            "The local agkit client cannot be deleted",
        ));
    }
    if !yes {
        return Err(Failure::new(
            "confirmation_required",
            "Send yes: true to delete the clientId",
        ));
    }
    let mut store = Store::open(root)?;
    let tx = store
        .connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(Failure::storage)?;
    let in_use = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sessions WHERE client_id = ?1)
             OR EXISTS (SELECT 1 FROM mcp_installations WHERE client_id = ?1)",
            [id],
            |row| row.get::<_, bool>(0),
        )
        .map_err(Failure::storage)?;
    if in_use {
        return Err(Failure::new(
            "client_in_use",
            "Remove the client's sessions and MCP registrations before deleting it",
        ));
    }
    if tx
        .execute("DELETE FROM clients WHERE client_id = ?1", [id])
        .map_err(Failure::storage)?
        == 0
    {
        return Err(client_not_registered());
    }
    tx.commit().map_err(Failure::storage)?;
    Ok(ClientDeletion {
        client_id: id.to_owned(),
        deleted: true,
    })
}
