mod input;
pub mod queries;
mod sessions;
mod steering;

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, TransactionBehavior};
use tokio::sync::watch;
use uuid::Uuid;

use crate::managed::types::Failure;

pub use input::{input_closed, PendingInput};
pub use sessions::{HistoryTurn, ProviderSession, Turn};
pub use steering::SteerStatus;

const DATABASE_FILE: &str = "agkit.sqlite3";
const SCHEMA_VERSION: i64 = 8;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

fn validate_page(limit: u16) -> Result<(), Failure> {
    if !(1..=100).contains(&limit) {
        return Err(Failure::new(
            "invalid_request",
            "Limit must be between 1 and 100",
        ));
    }
    Ok(())
}

fn unsupported_schema() -> Failure {
    Failure::new(
        "unsupported_schema",
        "The agkit database was created by a newer version",
    )
}

pub struct Store {
    pub(crate) connection: Connection,
    root: PathBuf,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self, Failure> {
        create_private_dir(root).map_err(Failure::storage)?;
        let root = root.canonicalize().map_err(Failure::storage)?;
        create_private_dir(&root.join("locks")).map_err(Failure::storage)?;
        let database = root.join(DATABASE_FILE);
        // Set private permissions before SQLite creates journal sidecars.
        open_private_file(&database).map_err(Failure::storage)?;
        let mut connection = Connection::open(database).map_err(Failure::storage)?;
        connection
            .busy_timeout(BUSY_TIMEOUT)
            .map_err(Failure::storage)?;
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .map_err(Failure::storage)?;
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(Failure::storage)?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(Failure::storage)?;
        let version: i64 = transaction
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(Failure::storage)?;
        if !(0..=SCHEMA_VERSION).contains(&version) {
            return Err(unsupported_schema());
        }
        if version == 0 {
            transaction
                .execute_batch(include_str!(
                    "../../../migrations/001_create_session_tables.sql"
                ))
                .map_err(Failure::storage)?;
        }
        if version < 2 {
            transaction
                .execute_batch(include_str!(
                    "../../../migrations/002_create_session_deletions.sql"
                ))
                .map_err(Failure::storage)?;
        }
        if version < 3 {
            transaction
                .execute_batch(include_str!(
                    "../../../migrations/003_create_turn_steering.sql"
                ))
                .map_err(Failure::storage)?;
        }
        if version < 4 {
            transaction
                .execute_batch(include_str!(
                    "../../../migrations/004_create_turn_input.sql"
                ))
                .map_err(Failure::storage)?;
        }
        if version < 5 {
            transaction
                .execute_batch(include_str!(
                    "../../../migrations/005_create_session_imports.sql"
                ))
                .map_err(Failure::storage)?;
        }
        if version < 6 {
            transaction
                .execute_batch(include_str!(
                    "../../../migrations/006_create_session_mcp_approvals.sql"
                ))
                .map_err(Failure::storage)?;
        }
        if version < 7 {
            transaction
                .execute_batch(include_str!("../../../migrations/007_register_clients.sql"))
                .map_err(Failure::storage)?;
        }
        if version < 8 {
            transaction
                .execute_batch(include_str!("../../../migrations/008_track_mcp_installations.sql"))
                .map_err(Failure::storage)?;
        }
        if version < SCHEMA_VERSION {
            transaction
                .pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(Failure::storage)?;
        }
        transaction.commit().map_err(Failure::storage)?;
        Ok(Self { connection, root })
    }

    pub fn working_dir(&self, session_id: Uuid, provider: &str) -> Result<PathBuf, Failure> {
        let directory = self.workspace(session_id).join(provider);
        create_private_dir(&directory).map_err(Failure::storage)?;
        Ok(directory)
    }

    fn workspace(&self, id: Uuid) -> PathBuf {
        self.root.join("workspaces").join(id.to_string())
    }

    pub fn validate_deletion_workspace(&self, id: Uuid) -> Result<(), Failure> {
        for path in [self.root.join("workspaces"), self.workspace(id)] {
            match fs::symlink_metadata(path) {
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => {
                    return Err(Failure::new(
                        "storage_error",
                        "The session workspace path is not a local directory",
                    ))
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(Failure::storage(error)),
            }
        }
        Ok(())
    }

    pub fn try_lock_session(&self, id: Uuid) -> Result<File, Failure> {
        let lock = open_private_file(&self.root.join("locks").join(id.to_string()))
            .map_err(Failure::storage)?;
        match lock.try_lock() {
            Ok(()) => Ok(lock),
            Err(TryLockError::WouldBlock) => {
                Err(Failure::new("session_busy", "The session is in use"))
            }
            Err(TryLockError::Error(error)) => Err(Failure::storage(error)),
        }
    }

    pub fn session_is_locked(&self, id: Uuid) -> Result<bool, Failure> {
        match self.try_lock_session(id) {
            Ok(_) => Ok(false),
            Err(error) if error.code == "session_busy" => Ok(true),
            Err(error) => Err(error),
        }
    }

    pub async fn lock_session(
        &self,
        session_id: Uuid,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<File, Failure> {
        let lock = open_private_file(&self.root.join("locks").join(session_id.to_string()))
            .map_err(Failure::storage)?;
        let wait = async {
            loop {
                match lock.try_lock() {
                    Ok(()) => return Ok(()),
                    Err(TryLockError::WouldBlock) => {
                        tokio::time::sleep(Duration::from_millis(40)).await
                    }
                    Err(TryLockError::Error(err)) => return Err(Failure::storage(err)),
                }
            }
        };
        tokio::select! {
            biased;
            _ = cancel.wait_for(|stopped| *stopped) =>
                return Err(Failure::new("cancelled", "The turn was cancelled")),
            outcome = tokio::time::timeout(Duration::from_secs(30), wait) =>
                outcome.map_err(|_| Failure::new("session_busy", "Another turn is still running in this session"))??,
        }
        Ok(lock)
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn open_private_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
