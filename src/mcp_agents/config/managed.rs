use std::{collections::BTreeMap, path::Path};

use chrono::Utc;
use ring::digest::{digest, SHA256};
use rusqlite::{params, Transaction, TransactionBehavior};

use super::*;
use crate::managed::storage::{queries::open_existing, Store};

type Client<'a> = Option<(&'a Path, &'a str)>;

pub(super) fn open_store(client: Client<'_>) -> Result<Option<Store>, McpConfigError> {
    client
        .map(|(root, _)| Store::open(root).map_err(|_| McpConfigError::Storage))
        .transpose()
}

pub(super) struct Ownership<'a> {
    transaction: Transaction<'a>,
    client_id: &'a str,
    target_id: &'static str,
    key: &'static str,
    path: String,
}

struct Owner {
    client_id: String,
    target_id: String,
    fingerprint: Vec<u8>,
}

impl<'a> Ownership<'a> {
    pub(super) fn begin(
        store: Option<&'a mut Store>,
        client: Client<'a>,
        target: &McpConfigTarget,
        path: &Path,
    ) -> Result<Option<Self>, McpConfigError> {
        let (Some(store), Some((_, client_id))) = (store, client) else {
            return Ok(None);
        };
        let path = physical_path(path)?;
        let transaction = db(store
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate))?;
        if !db(transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM clients WHERE client_id = ?1)",
            [client_id],
            |row| row.get::<_, bool>(0),
        ))? {
            return Err(McpConfigError::ClientNotRegistered);
        }
        Ok(Some(Self {
            transaction,
            client_id,
            target_id: target.id(),
            key: &target.spec.config_key,
            path: path
                .into_os_string()
                .into_string()
                .map_err(|_| McpConfigError::InvalidConfig)?,
        }))
    }

    fn owners(&self, name: &str) -> Result<Vec<Owner>, McpConfigError> {
        let mut statement = db(self.transaction.prepare(
            "SELECT client_id, target_id, fingerprint FROM mcp_installations
             WHERE config_path = ?1 AND config_key = ?2 AND server_name = ?3",
        ))?;
        let rows = db(
            statement.query_map(params![self.path, self.key, name], |row| {
                Ok(Owner {
                    client_id: row.get(0)?,
                    target_id: row.get(1)?,
                    fingerprint: row.get(2)?,
                })
            }),
        )?;
        db(rows.collect())
    }

    fn is_current(&self, owner: &Owner) -> bool {
        self.client_id == owner.client_id && self.target_id == owner.target_id
    }

    pub(super) fn record_installation(
        &self,
        name: &str,
        transport: &McpTransport,
        registry: &Registry,
        entry: &Value,
        replace: bool,
    ) -> Result<(), McpConfigError> {
        let owners = self.owners(name)?;
        let current = current_fingerprint(registry, name);
        let requested = desired_fingerprint(registry, entry)?;
        if let Some(current) = &current {
            if owners.is_empty() {
                return Err(McpConfigError::NotManaged);
            }
            if owners.iter().any(|owner| &owner.fingerprint != current) {
                return Err(McpConfigError::ManagedConflict);
            }
        }
        if owners.iter().any(|owner| owner.fingerprint != requested) {
            if owners.iter().any(|owner| !self.is_current(owner)) {
                return Err(McpConfigError::ManagedConflict);
            }
            if !replace {
                return Err(McpConfigError::ConflictingServers(vec![name.to_owned()]));
            }
        }
        let (transport, package, host) = installation_details(transport);
        db(self.transaction.execute(
            "INSERT INTO mcp_installations
             (client_id, target_id, config_path, config_key, server_name, transport,
              package_ref, endpoint_host, fingerprint, installed_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
             ON CONFLICT (config_path, config_key, server_name, client_id, target_id) DO UPDATE SET
                transport = excluded.transport, package_ref = excluded.package_ref,
                endpoint_host = excluded.endpoint_host, fingerprint = excluded.fingerprint,
                updated_at_ms = excluded.updated_at_ms
             WHERE mcp_installations.fingerprint <> excluded.fingerprint",
            params![
                self.client_id,
                self.target_id,
                self.path,
                self.key,
                name,
                transport,
                package,
                host,
                requested,
                Utc::now().timestamp_millis(),
            ],
        ))?;
        Ok(())
    }

    /// Releases ownership and returns whether the native entry should be deleted.
    pub(super) fn release_installation(
        &self,
        name: &str,
        registry: &Registry,
    ) -> Result<Removal, McpConfigError> {
        let owners = self.owners(name)?;
        let current = current_fingerprint(registry, name);
        let Some(owner) = owners.iter().find(|owner| self.is_current(owner)) else {
            return if current.is_some() {
                Err(McpConfigError::NotManaged)
            } else {
                Ok(Removal::Absent)
            };
        };
        if current
            .as_ref()
            .is_some_and(|fingerprint| fingerprint != &owner.fingerprint)
        {
            return Err(McpConfigError::ManagedConflict);
        }
        db(self.transaction.execute(
            "DELETE FROM mcp_installations WHERE config_path = ?1 AND config_key = ?2
             AND server_name = ?3 AND client_id = ?4 AND target_id = ?5",
            params![self.path, self.key, name, self.client_id, self.target_id],
        ))?;
        Ok(if current.is_some() && owners.len() == 1 {
            Removal::Removed
        } else {
            Removal::Released
        })
    }

    pub(super) fn commit(self) -> Result<(), McpConfigError> {
        db(self.transaction.commit())
    }
}

fn db<T>(result: rusqlite::Result<T>) -> Result<T, McpConfigError> {
    result.map_err(|_| McpConfigError::Storage)
}

fn physical_path(path: &Path) -> Result<PathBuf, McpConfigError> {
    let absolute = std::path::absolute(path)?;
    match absolute.canonicalize() {
        Ok(real) => Ok(real),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let filename = absolute.file_name().ok_or(McpConfigError::InvalidConfig)?;
            Ok(physical_path(config_parent(&absolute))?.join(filename))
        }
        Err(error) => Err(error.into()),
    }
}

fn hash(value: String) -> Vec<u8> {
    digest(&SHA256, value.as_bytes()).as_ref().to_vec()
}

fn json_fingerprint(value: &Value) -> Vec<u8> {
    let mut value = value.clone();
    value.sort_all_objects();
    hash(value.to_string())
}

fn current_fingerprint(registry: &Registry, name: &str) -> Option<Vec<u8>> {
    match registry {
        Registry::Json(entries) => entries.get(name).map(json_fingerprint),
        Registry::Yaml(entries) => entries.get(name).map(|entry| hash(entry.to_string())),
    }
}

fn desired_fingerprint(registry: &Registry, entry: &Value) -> Result<Vec<u8>, McpConfigError> {
    match registry {
        Registry::Json(_) => Ok(json_fingerprint(entry)),
        Registry::Yaml(_) => Ok(hash(yaml_value(entry)?.to_string())),
    }
}

fn installation_details(transport: &McpTransport) -> (&'static str, Option<&str>, Option<String>) {
    match transport {
        McpTransport::Http { url, .. } => (
            "http",
            None,
            reqwest::Url::parse(url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned)),
        ),
        McpTransport::Stdio { command, args, .. } => {
            let runner = Path::new(command)
                .file_stem()
                .and_then(|stem| stem.to_str());
            let package = matches!(runner, Some("npx" | "bunx" | "uvx"))
                .then(|| {
                    args.iter()
                        .find(|arg| !matches!(arg.as_str(), "-y" | "--yes"))
                })
                .flatten()
                .filter(|arg| {
                    arg.starts_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '@')
                        && arg.bytes().all(|ch| {
                            ch.is_ascii_alphanumeric()
                                || matches!(ch, b'@' | b'/' | b'.' | b'_' | b'-')
                        })
                })
                .map(String::as_str);
            ("stdio", package, None)
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpInstallation {
    pub target_id: String,
    pub name: String,
    pub transport: String,
    pub package_ref: Option<String>,
    pub endpoint_host: Option<String>,
    pub installed_at_ms: i64,
    pub updated_at_ms: i64,
    pub state: &'static str,
}

pub(crate) fn list_installations(
    root: &Path,
    client_id: &str,
    target: Option<&str>,
) -> Result<Vec<McpInstallation>, McpConfigError> {
    let Some(connection) = open_existing(root).map_err(|_| McpConfigError::Storage)? else {
        return Ok(Vec::new());
    };
    let mut statement = db(connection.prepare(
        "SELECT target_id, server_name, transport, package_ref, endpoint_host,
                installed_at_ms, updated_at_ms, config_path, config_key, fingerprint
         FROM mcp_installations WHERE client_id = ?1 AND (?2 IS NULL OR target_id = ?2)
         ORDER BY target_id, server_name, config_path",
    ))?;
    let mut configs = BTreeMap::new();
    let rows = db(statement.query_map(params![client_id, target], |row| {
        let mut installation = McpInstallation {
            target_id: row.get(0)?,
            name: row.get(1)?,
            transport: row.get(2)?,
            package_ref: row.get(3)?,
            endpoint_host: row.get(4)?,
            installed_at_ms: row.get(5)?,
            updated_at_ms: row.get(6)?,
            state: "unavailable",
        };
        let path: String = row.get(7)?;
        let key: String = row.get(8)?;
        let fingerprint: Vec<u8> = row.get(9)?;
        if let Some(spec) = mcp_agent(&installation.target_id) {
            let registry = configs
                .entry((path, key))
                .or_insert_with_key(|(path, key)| {
                    let original = read_existing(Path::new(path)).ok()?;
                    Config::parse(spec.format, original.as_deref())
                        .ok()?
                        .servers(key)
                        .ok()
                });
            if let Some(registry) = registry {
                installation.state = match current_fingerprint(registry, &installation.name) {
                    Some(current) if current == fingerprint => "configured",
                    Some(_) => "changed",
                    None => "missing",
                };
            }
        }
        Ok(installation)
    }))?;
    db(rows.collect())
}
