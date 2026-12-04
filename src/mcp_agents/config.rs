use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use jsonc_parser::{
    cst::{CstInputValue, CstObject, CstRootNode},
    parse_to_serde_value, ParseOptions,
};
use serde::Serialize;
use serde_json::{json, Map, Value};
use toml_edit::{DocumentMut, Item, Table};
use yaml_edit::{Document, YamlFile, YamlNode, YamlValue};

use super::{
    build_json_entry, catalog, detect_agent_directory, home_dir, mcp_agent,
    parse_mcp_servers_config, resolve_os_config_path, ConfigFormat, McpAgentSpec, McpTransport,
};

mod managed;
pub(crate) use managed::list_installations;
pub use managed::McpInstallation;

#[derive(Debug)]
pub enum McpConfigError {
    InvalidRequest(String),
    InvalidConfig,
    ConflictingServers(Vec<String>),
    Changed,
    Access(io::Error),
    Storage,
    ClientNotRegistered,
    NotManaged,
    ManagedConflict,
}

impl McpConfigError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::InvalidConfig => "mcp_config_invalid",
            Self::ConflictingServers(_) => "mcp_server_conflict",
            Self::Changed => "mcp_config_changed",
            Self::Access(_) => "mcp_config_io",
            Self::Storage => "storage_error",
            Self::ClientNotRegistered => "client_not_registered",
            Self::NotManaged => "mcp_not_managed",
            Self::ManagedConflict => "mcp_server_conflict",
        }
    }
}

impl fmt::Display for McpConfigError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(message) => output.write_str(message),
            Self::InvalidConfig => {
                output.write_str("The target MCP configuration has an invalid format")
            }
            Self::ConflictingServers(names) => write!(
                output,
                "MCP server configuration differs for {}. Pass --replace to update it.",
                names.join(", ")
            ),
            Self::Changed => output.write_str(
                "The target MCP configuration changed during the operation. Retry the command.",
            ),
            Self::Access(error) => write!(
                output,
                "Could not access the target MCP configuration: {error}"
            ),
            Self::Storage => output.write_str("Could not update the MCP installation store"),
            Self::ClientNotRegistered => output.write_str("Register the clientId with clients register first"),
            Self::NotManaged => output.write_str("This client does not manage the MCP server"),
            Self::ManagedConflict => output.write_str(
                "The MCP server is managed by another client or its configuration has changed outside Agent Kit",
            ),
        }
    }
}

impl std::error::Error for McpConfigError {}

impl From<io::Error> for McpConfigError {
    fn from(error: io::Error) -> Self {
        Self::Access(error)
    }
}

#[derive(Serialize)]
pub struct McpTarget {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub detected: bool,
}

pub fn list_mcp_targets() -> Vec<McpTarget> {
    catalog()
        .mcp_agents
        .iter()
        .map(|spec| McpTarget {
            id: &spec.id,
            name: &spec.display_name,
            category: &spec.category,
            detected: detect_agent_directory(spec),
        })
        .collect()
}

#[derive(Default, Serialize)]
pub struct McpInstallChanges {
    pub installed: Vec<String>,
    pub overwritten: Vec<String>,
    pub unchanged: Vec<String>,
}

#[derive(PartialEq, Eq)]
pub(crate) enum Removal {
    Absent,
    Released,
    Removed,
}

pub struct McpConfigTarget {
    spec: &'static McpAgentSpec,
    path: PathBuf,
}

impl McpConfigTarget {
    pub fn new(id: &str) -> Result<Self, McpConfigError> {
        let spec = mcp_agent(id)
            .ok_or_else(|| McpConfigError::InvalidRequest(format!("Unknown MCP target: {id}")))?;
        let path = resolve_os_config_path(&spec.config_paths, &home_dir()).ok_or_else(|| {
            McpConfigError::InvalidRequest(format!("Could not resolve configuration path for {id}"))
        })?;
        Ok(Self { spec, path })
    }

    pub fn id(&self) -> &'static str {
        &self.spec.id
    }

    pub fn status(&self, name: &str) -> Result<bool, McpConfigError> {
        let name = validate_mcp_server_name(name)?;
        let path = resolve_config_file(&self.path)?;
        let original = read_existing(&path)?;
        let config = Config::parse(self.spec.format, original.as_deref())?;
        Ok(config.servers(&self.spec.config_key)?.contains(name))
    }

    pub fn install(
        &self,
        input: &Value,
        replace: bool,
    ) -> Result<McpInstallChanges, McpConfigError> {
        self.install_if_current(input, replace, None)
    }

    pub(crate) fn install_if_current(
        &self,
        input: &Value,
        replace: bool,
        previous: Option<&Value>,
    ) -> Result<McpInstallChanges, McpConfigError> {
        self.install_entries(input, replace, previous, None)
    }

    pub(crate) fn install_managed(
        &self,
        root: &Path,
        client_id: &str,
        input: &Value,
        replace: bool,
    ) -> Result<McpInstallChanges, McpConfigError> {
        self.install_entries(input, replace, None, Some((root, client_id)))
    }

    fn install_entries(
        &self,
        input: &Value,
        replace: bool,
        previous: Option<&Value>,
        client: Option<(&Path, &str)>,
    ) -> Result<McpInstallChanges, McpConfigError> {
        let mut expected = BTreeMap::new();
        if let Some(previous) = previous {
            for (name, transport) in
                parse_mcp_servers_config(previous).map_err(McpConfigError::InvalidRequest)?
            {
                expected.insert(name.clone(), native_entry(self.spec, &name, &transport));
            }
        }
        let entries = parse_mcp_servers_config(input).map_err(McpConfigError::InvalidRequest)?;
        let mut names = BTreeSet::new();
        let mut requested = Vec::with_capacity(entries.len());
        for (name, transport) in entries {
            validate_mcp_server_name(&name)?;
            if !names.insert(name.clone()) {
                return Err(McpConfigError::InvalidRequest(format!(
                    "Duplicate MCP server name: {name}"
                )));
            }
            validate_transport(&transport)?;
            let payload = native_entry(self.spec, &name, &transport);
            requested.push((name, payload, transport));
        }

        let path = resolve_config_file(&self.path)?;
        fs::create_dir_all(config_parent(&path))?;
        let _lock = lock_config(&path)?;
        let original = read_existing(&path)?;
        let mut config = Config::parse(self.spec.format, original.as_deref())?;
        let key = &self.spec.config_key;
        let mut existing = config.servers(key)?;
        let mut store = managed::open_store(client)?;
        let ownership = managed::Ownership::begin(store.as_mut(), client, self, &path)?;

        let mut changes = McpInstallChanges::default();
        let mut updates = Vec::new();
        let mut conflicts = Vec::new();
        for (name, entry, transport) in requested {
            if let Some(owner) = &ownership {
                owner.record_installation(&name, &transport, &existing, &entry, replace)?;
            }
            match existing.compare(&name, &entry)? {
                Some(true) => {
                    changes.unchanged.push(name);
                    continue;
                }
                Some(false) => {
                    changes.overwritten.push(name.clone());
                    if !replace
                        && !matches!(expected.get(&name), Some(old) if existing.compare(&name, old)? == Some(true))
                    {
                        conflicts.push(name.clone());
                    }
                }
                None => changes.installed.push(name.clone()),
            }
            updates.push((name, entry));
        }
        if !conflicts.is_empty() {
            return Err(McpConfigError::ConflictingServers(conflicts));
        }
        if !updates.is_empty() {
            for (name, entry) in &updates {
                config.set(key, name, entry)?;
                existing.set(name, entry)?;
            }
            let updated = config.serialize();
            let saved = Config::parse(self.spec.format, Some(&updated))?.servers(key)?;
            if saved != existing {
                return Err(McpConfigError::InvalidConfig);
            }
            write_config(&path, original.as_deref(), &updated)?;
        }
        if let Some(owner) = ownership {
            owner.commit()?;
        }
        Ok(changes)
    }

    pub fn remove(&self, name: &str) -> Result<bool, McpConfigError> {
        Ok(self.remove_entry(name, None)? == Removal::Removed)
    }

    pub(crate) fn remove_managed(
        &self,
        root: &Path,
        client_id: &str,
        name: &str,
    ) -> Result<Removal, McpConfigError> {
        self.remove_entry(name, Some((root, client_id)))
    }

    fn remove_entry(
        &self,
        name: &str,
        client: Option<(&Path, &str)>,
    ) -> Result<Removal, McpConfigError> {
        let name = validate_mcp_server_name(name)?;
        let path = resolve_config_file(&self.path)?;
        let _lock = config_parent(&path)
            .try_exists()?
            .then(|| lock_config(&path))
            .transpose()?;
        let original = if _lock.is_some() {
            read_existing(&path)?
        } else {
            None
        };
        let mut config = Config::parse(self.spec.format, original.as_deref())?;
        let key = &self.spec.config_key;
        let mut expected = config.servers(key)?;
        let mut store = managed::open_store(client)?;
        let ownership = managed::Ownership::begin(store.as_mut(), client, self, &path)?;
        let result = match &ownership {
            Some(owner) => owner.release_installation(name, &expected)?,
            None if expected.contains(name) => Removal::Removed,
            None => Removal::Absent,
        };
        if result == Removal::Removed {
            expected.remove(name);
            config.remove(key, name)?;
            let updated = config.serialize();
            if Config::parse(self.spec.format, Some(&updated))?.servers(key)? != expected {
                return Err(McpConfigError::InvalidConfig);
            }
            write_config(&path, original.as_deref(), &updated)?;
        }
        if let Some(owner) = ownership {
            owner.commit()?;
        }
        Ok(result)
    }
}

pub fn validate_mcp_server_name(name: &str) -> Result<&str, McpConfigError> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(McpConfigError::InvalidRequest(
            "Enter a non-empty MCP server name without control characters".to_owned(),
        ));
    }
    Ok(name)
}

pub fn validate_mcp_http_url(url: &str) -> Result<(), McpConfigError> {
    if !url.chars().any(char::is_whitespace)
        && reqwest::Url::parse(url)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
    {
        return Ok(());
    }
    Err(McpConfigError::InvalidRequest(
        "Enter a valid HTTP or HTTPS URL".to_owned(),
    ))
}

fn validate_transport(transport: &McpTransport) -> Result<(), McpConfigError> {
    match transport {
        McpTransport::Http { url, .. } => validate_mcp_http_url(url),
        McpTransport::Stdio { command, args, env } => {
            if command.contains('\0')
                || args.iter().any(|arg| arg.contains('\0'))
                || env.iter().any(|(key, value)| {
                    key.is_empty() || key.contains(['=', '\0']) || value.contains('\0')
                })
            {
                return Err(McpConfigError::InvalidRequest(
                    "Invalid MCP stdio command, arguments, or environment".to_owned(),
                ));
            }
            Ok(())
        }
    }
}

fn native_entry(spec: &McpAgentSpec, name: &str, transport: &McpTransport) -> Value {
    match spec.format {
        ConfigFormat::Json => build_json_entry(spec, transport),
        ConfigFormat::Toml => {
            let mut entry = spec.toml_fields.clone();
            match transport {
                McpTransport::Http { url, headers, .. } => {
                    entry.insert("url".to_owned(), json!(url));
                    if !headers.is_empty() {
                        entry.insert("http_headers".to_owned(), json!(headers));
                    }
                }
                McpTransport::Stdio { command, args, env } => {
                    entry.shift_remove("type");
                    entry.insert("command".to_owned(), json!(command));
                    if !args.is_empty() {
                        entry.insert("args".to_owned(), json!(args));
                    }
                    if !env.is_empty() {
                        entry.insert("env".to_owned(), json!(env));
                    }
                }
            }
            Value::Object(entry)
        }
        ConfigFormat::Yaml => {
            let mut entry = match transport {
                McpTransport::Http { url, headers, .. } => {
                    let mut entry = json!({"name": name, "type": "streamable_http", "uri": url});
                    if !headers.is_empty() {
                        entry["headers"] = json!(headers);
                    }
                    entry
                }
                McpTransport::Stdio { command, args, env } => {
                    let mut entry =
                        json!({"name": name, "type": "stdio", "cmd": command, "args": args});
                    if !env.is_empty() {
                        entry["envs"] = json!(env);
                    }
                    entry
                }
            };
            entry["enabled"] = json!(true);
            entry
        }
    }
}

#[derive(PartialEq)]
enum Registry {
    Json(Map<String, Value>),
    Yaml(BTreeMap<String, YamlValue>),
}

impl Registry {
    fn contains(&self, name: &str) -> bool {
        match self {
            Self::Json(entries) => entries.contains_key(name),
            Self::Yaml(entries) => entries.contains_key(name),
        }
    }

    fn compare(&self, name: &str, entry: &Value) -> Result<Option<bool>, McpConfigError> {
        match self {
            Self::Json(entries) => Ok(entries.get(name).map(|current| current == entry)),
            Self::Yaml(entries) => entries
                .get(name)
                .map(|current| {
                    let expected = yaml_value(entry)?;
                    Ok(current == &expected)
                })
                .transpose(),
        }
    }

    fn set(&mut self, name: &str, entry: &Value) -> Result<(), McpConfigError> {
        match self {
            Self::Json(entries) => {
                entries.insert(name.to_owned(), entry.clone());
            }
            Self::Yaml(entries) => {
                entries.insert(name.to_owned(), yaml_value(entry)?);
            }
        }
        Ok(())
    }

    fn remove(&mut self, name: &str) -> bool {
        match self {
            Self::Json(entries) => entries.shift_remove(name).is_some(),
            Self::Yaml(entries) => entries.remove(name).is_some(),
        }
    }
}

enum Config {
    Json(CstRootNode),
    Toml(DocumentMut),
    Yaml(YamlFile),
}

impl Config {
    fn parse(format: ConfigFormat, input: Option<&str>) -> Result<Self, McpConfigError> {
        match format {
            ConfigFormat::Json => CstRootNode::parse(input.unwrap_or("{}"), &JSONC_OPTIONS)
                .map(Self::Json)
                .map_err(|_| McpConfigError::InvalidConfig),
            ConfigFormat::Toml => input
                .unwrap_or("")
                .parse::<DocumentMut>()
                .map(Self::Toml)
                .map_err(|_| McpConfigError::InvalidConfig),
            ConfigFormat::Yaml => input
                .unwrap_or("")
                .parse::<YamlFile>()
                .map(Self::Yaml)
                .map_err(|_| McpConfigError::InvalidConfig),
        }
    }

    fn servers(&self, key: &str) -> Result<Registry, McpConfigError> {
        let entries = match self {
            Self::Json(root) => {
                let object = root.object_value().ok_or(McpConfigError::InvalidConfig)?;
                validate_json_keys(&object)?;
                let Some(entry) = object.get(key) else {
                    return Ok(Registry::Json(Map::new()));
                };
                let object = entry.object_value().ok_or(McpConfigError::InvalidConfig)?;
                validate_json_keys(&object)?;
                parse_to_serde_value(&object.to_string(), &JSONC_OPTIONS)
                    .map_err(|_| McpConfigError::InvalidConfig)?
            }
            Self::Toml(root) => root
                .get(key)
                .map(|item| {
                    let mut value = DocumentMut::new();
                    value.insert(key, item.clone());
                    toml_edit::de::from_document::<Map<String, Value>>(value)
                        .map_err(|_| McpConfigError::InvalidConfig)
                        .map(|mut value| value.remove(key))
                })
                .transpose()?
                .flatten(),
            Self::Yaml(file) => return yaml_registry(file, key).map(Registry::Yaml),
        };
        match entries {
            Some(Value::Object(entries)) => Ok(Registry::Json(entries)),
            None => Ok(Registry::Json(Map::new())),
            _ => Err(McpConfigError::InvalidConfig),
        }
    }

    fn set(&mut self, key: &str, name: &str, entry: &Value) -> Result<(), McpConfigError> {
        match self {
            Self::Json(root) => {
                let entries = root
                    .object_value()
                    .and_then(|root| root.object_value_or_create(key))
                    .ok_or(McpConfigError::InvalidConfig)?;
                let entry = to_cst_value(entry);
                if let Some(property) = entries.get(name) {
                    property.set_value(entry);
                } else {
                    entries.append(name, entry);
                }
            }
            Self::Toml(root) => {
                let table = toml_edit::ser::to_document(entry)
                    .map_err(|_| McpConfigError::InvalidConfig)?
                    .into_table();
                root.entry(key)
                    .or_insert_with(|| Item::Table(Table::new()))
                    .as_table_like_mut()
                    .ok_or(McpConfigError::InvalidConfig)?
                    .insert(name, Item::Table(table));
            }
            Self::Yaml(file) => {
                let entry = yaml_value(entry)?;
                if file.document().is_none() {
                    file.push_document(Document::new_mapping());
                }
                let root = file
                    .document()
                    .and_then(|doc| doc.as_mapping())
                    .ok_or(McpConfigError::InvalidConfig)?;
                match root.get(key) {
                    Some(YamlNode::Mapping(entries)) => entries.set(name, entry),
                    Some(YamlNode::Sequence(entries)) => {
                        if let Some(index) = entries
                            .values()
                            .position(|entry| yaml_name_matches(&entry, name))
                        {
                            if !entries.set(index, entry) {
                                return Err(McpConfigError::InvalidConfig);
                            }
                        } else {
                            entries.push(entry);
                        }
                    }
                    None => root.set(key, BTreeMap::from([(name.to_owned(), entry)])),
                    _ => return Err(McpConfigError::InvalidConfig),
                }
            }
        }
        Ok(())
    }

    fn remove(&mut self, key: &str, name: &str) -> Result<(), McpConfigError> {
        let removed = match self {
            Self::Json(root) => {
                let entry = root
                    .object_value()
                    .and_then(|root| root.object_value(key))
                    .and_then(|entries| entries.get(name));
                if let Some(entry) = entry {
                    entry.remove();
                    true
                } else {
                    false
                }
            }
            Self::Toml(root) => root
                .get_mut(key)
                .and_then(Item::as_table_like_mut)
                .and_then(|entries| entries.remove(name))
                .is_some(),
            Self::Yaml(file) => match file.document().and_then(|doc| doc.get(key)) {
                Some(YamlNode::Mapping(entries)) => entries.remove(name).is_some(),
                Some(YamlNode::Sequence(entries)) => {
                    let index = entries
                        .values()
                        .position(|entry| yaml_name_matches(&entry, name));
                    index.and_then(|index| entries.remove(index)).is_some()
                }
                _ => false,
            },
        };
        if !removed {
            return Err(McpConfigError::InvalidConfig);
        }
        Ok(())
    }

    fn serialize(&self) -> String {
        match self {
            Self::Json(root) => root.to_string(),
            Self::Toml(doc) => doc.to_string(),
            Self::Yaml(file) => file.to_string(),
        }
    }
}

const JSONC_OPTIONS: ParseOptions = ParseOptions {
    allow_comments: true,
    allow_trailing_commas: true,
    allow_loose_object_property_names: false,
    allow_missing_commas: false,
    allow_single_quoted_strings: false,
    allow_hexadecimal_numbers: false,
    allow_unary_plus_numbers: false,
    allow_bare_decimal_point_numbers: false,
    allow_non_finite_numbers: false,
    allow_extended_string_escapes: false,
};

fn validate_json_keys(object: &CstObject) -> Result<(), McpConfigError> {
    let mut names = BTreeSet::new();
    for property in object.properties() {
        let name = property
            .decoded_name()
            .ok_or(McpConfigError::InvalidConfig)?;
        if !names.insert(name) {
            return Err(McpConfigError::InvalidConfig);
        }
    }
    Ok(())
}

fn to_cst_value(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(value) => CstInputValue::Bool(*value),
        Value::Number(value) => CstInputValue::Number(value.to_string()),
        Value::String(value) => CstInputValue::String(value.clone()),
        Value::Array(values) => CstInputValue::Array(values.iter().map(to_cst_value).collect()),
        Value::Object(fields) => CstInputValue::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), to_cst_value(value)))
                .collect(),
        ),
    }
}

fn yaml_value(value: &Value) -> Result<YamlValue, McpConfigError> {
    YamlValue::parse_raw(&value.to_string()).map_err(|_| McpConfigError::InvalidConfig)
}

fn yaml_registry(
    file: &YamlFile,
    key: &str,
) -> Result<BTreeMap<String, YamlValue>, McpConfigError> {
    let mut docs = file.documents();
    let Some(doc) = docs.next() else {
        return Ok(BTreeMap::new());
    };
    if docs.next().is_some() {
        return Err(McpConfigError::InvalidConfig);
    }
    let root = YamlValue::from_document(&doc).map_err(|_| McpConfigError::InvalidConfig)?;
    let root = root.as_mapping().ok_or(McpConfigError::InvalidConfig)?;
    match root.get(key) {
        Some(YamlValue::Mapping(entries)) => Ok(entries.clone()),
        Some(YamlValue::Sequence(entries)) => {
            let mut servers = BTreeMap::new();
            for entry in entries {
                let name = entry
                    .as_mapping()
                    .and_then(|entry| entry.get("name"))
                    .and_then(YamlValue::as_str)
                    .ok_or(McpConfigError::InvalidConfig)?;
                if servers.insert(name.to_owned(), entry.clone()).is_some() {
                    return Err(McpConfigError::InvalidConfig);
                }
            }
            Ok(servers)
        }
        None => Ok(BTreeMap::new()),
        _ => Err(McpConfigError::InvalidConfig),
    }
}

fn yaml_name_matches(entry: &YamlNode, name: &str) -> bool {
    entry.get("name").is_some_and(|value| value == name)
}

fn config_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn resolve_config_file(path: &Path) -> Result<PathBuf, McpConfigError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => Ok(path.canonicalize()?),
        Ok(_) => Ok(path.to_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(path.to_owned()),
        Err(error) => Err(error.into()),
    }
}

fn read_existing(path: &Path) -> Result<Option<String>, McpConfigError> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            Err(McpConfigError::InvalidConfig)
        }
        Err(error) => Err(error.into()),
    }
}

fn lock_config(path: &Path) -> Result<File, McpConfigError> {
    let mut lock_name = OsString::from(".");
    lock_name.push(path.file_name().ok_or(McpConfigError::InvalidConfig)?);
    lock_name.push(".agkit.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_file_name(lock_name))?;
    lock.lock()?;
    Ok(lock)
}

fn write_config(path: &Path, original: Option<&str>, updated: &str) -> Result<(), McpConfigError> {
    let mut temp = tempfile::NamedTempFile::new_in(config_parent(path))?;
    temp.write_all(updated.as_bytes())?;
    if original.is_some() {
        temp.as_file()
            .set_permissions(fs::metadata(path)?.permissions())?;
    }
    temp.as_file().sync_all()?;
    if read_existing(path)?.as_deref() != original {
        return Err(McpConfigError::Changed);
    }
    if original.is_some() {
        temp.persist(path)
            .map_err(|error| McpConfigError::Access(error.error))?;
    } else {
        temp.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == io::ErrorKind::AlreadyExists {
                McpConfigError::Changed
            } else {
                McpConfigError::Access(error.error)
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_only_the_previously_installed_mcp_configuration() {
        let root = tempfile::tempdir().unwrap();
        let target = McpConfigTarget {
            spec: mcp_agent("codex").unwrap(),
            path: root.path().join("config.toml"),
        };
        let config = |suffix: &str| {
            json!({"mcpServers": {"browser": {
                "url": format!("http://127.0.0.1:8080/mcp/{suffix}")
            }}})
        };
        let first = config("first");
        let second = config("second");
        target.install(&first, false).unwrap();
        let updated = target
            .install_if_current(&second, false, Some(&first))
            .unwrap();
        assert_eq!(updated.overwritten, ["browser"]);
        assert!(matches!(
            target.install_if_current(&config("next"), false, Some(&first)),
            Err(McpConfigError::ConflictingServers(_))
        ));
        assert_eq!(
            target.install(&second, false).unwrap().unchanged,
            ["browser"]
        );
    }
}
