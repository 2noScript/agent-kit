use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::catalog::{
    catalog, mcp_agent, resolve_os_config_path, resolve_path_template, ConfigFormat, McpAgentSpec,
};

mod config;
pub(crate) use config::{list_installations, Removal};
pub use config::{
    list_mcp_targets, validate_mcp_http_url, validate_mcp_server_name, McpConfigError,
    McpConfigTarget, McpInstallChanges, McpInstallation, McpTarget,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAgentInfo {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub connected: bool,
    pub detected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpInstallResult {
    pub installed: Vec<String>,
    pub overwritten: Vec<String>,
    pub warning: Option<String>,
}

fn build_install_result(
    agent_id: &str,
    installed: Vec<String>,
    overwritten: Vec<String>,
) -> McpInstallResult {
    let warning = if overwritten.is_empty() {
        None
    } else {
        Some(format!(
            "MCP server(s) already existed and were overwritten for '{}': {}",
            agent_id,
            overwritten.join(", ")
        ))
    };
    McpInstallResult {
        installed,
        overwritten,
        warning,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum McpTransport {
    Http {
        url: String,
        server_type: Option<String>,
        headers: BTreeMap<String, String>,
    },
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
}

fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
fn config_path_for(agent_id: &str) -> Option<PathBuf> {
    let spec = mcp_agent(agent_id)?;
    resolve_os_config_path(&spec.config_paths, &home_dir())
}

fn detect_agent_directory(spec: &McpAgentSpec) -> bool {
    let home = home_dir();
    if !spec.detect_paths.is_empty() {
        return spec
            .detect_paths
            .iter()
            .filter_map(|tpl| resolve_path_template(tpl, &home))
            .any(|p| p.exists());
    }
    resolve_os_config_path(&spec.config_paths, &home)
        .map(|p| p.exists() || p.parent().is_some_and(Path::exists))
        .unwrap_or(false)
}

fn parse_string_map(obj: &Map<String, Value>, field: &str, server: &str) -> Result<BTreeMap<String, String>, String> {
    let Some(raw) = obj.get(field) else {
        return Ok(BTreeMap::new());
    };
    let map = raw
        .as_object()
        .ok_or_else(|| format!("MCP server '{server}' field '{field}' must be an object"))?;
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let s = v
            .as_str()
            .ok_or_else(|| format!("MCP server '{server}' field '{field}.{k}' must be a string"))?;
        out.insert(k.clone(), s.to_string());
    }
    Ok(out)
}

fn parse_string_array(obj: &Map<String, Value>, field: &str, server: &str) -> Result<Vec<String>, String> {
    let Some(raw) = obj.get(field) else {
        return Ok(Vec::new());
    };
    let arr = raw
        .as_array()
        .ok_or_else(|| format!("MCP server '{server}' field '{field}' must be an array"))?;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, v) in arr.iter().enumerate() {
        let s = v
            .as_str()
            .ok_or_else(|| format!("MCP server '{server}' field '{field}[{idx}]' must be a string"))?;
        out.push(s.to_string());
    }
    Ok(out)
}

fn parse_mcp_servers_config(config: &Value) -> Result<Vec<(String, McpTransport)>, String> {
    let root = config
        .as_object()
        .ok_or_else(|| "MCP config must be a JSON object with 'mcpServers'".to_string())?;
    let servers = root
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "MCP config must contain a 'mcpServers' object".to_string())?;
    if servers.is_empty() {
        return Err("MCP config 'mcpServers' must contain at least one server entry".to_string());
    }

    let mut out = Vec::with_capacity(servers.len());
    for (raw_name, raw_entry) in servers {
        let name = raw_name.trim();
        if name.is_empty() {
            return Err("MCP server name in 'mcpServers' cannot be empty".to_string());
        }
        let obj = raw_entry
            .as_object()
            .ok_or_else(|| format!("MCP server '{name}' entry must be a JSON object"))?;

        let url = obj
            .get("url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let command = obj
            .get("command")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let transport = match (url, command) {
            (Some(u), None) => McpTransport::Http {
                url: u,
                server_type: obj
                    .get("type")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                headers: parse_string_map(obj, "headers", name)?,
            },
            (None, Some(cmd)) => McpTransport::Stdio {
                command: cmd,
                args: parse_string_array(obj, "args", name)?,
                env: parse_string_map(obj, "env", name)?,
            },
            (Some(_), Some(_)) => {
                return Err(format!(
                    "MCP server '{name}' cannot set both 'url' and 'command'"
                ));
            }
            (None, None) => {
                return Err(format!(
                    "MCP server '{name}' must define a non-empty 'url' (HTTP) or 'command' (Stdio)"
                ));
            }
        };
        out.push((name.to_string(), transport));
    }
    Ok(out)
}

fn is_json_server_configured(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    for key in ["url", "uri", "serverUrl", "command", "cmd"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                return true;
            }
        }
    }
    obj.get("command")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| arr.iter().any(|item| item.as_str().is_some_and(|s| !s.trim().is_empty())))
}

fn is_toml_server_configured(content: &str, server_name: &str) -> bool {
    let target = format!("[mcp_servers.{server_name}]");
    let mut in_target = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_target = trimmed == target;
            continue;
        }
        if in_target
            && (trimmed.starts_with("url")
                || trimmed.starts_with("command")
                || trimmed.starts_with("uri"))
            && trimmed.contains('=')
        {
            return true;
        }
    }
    false
}

fn is_yaml_server_configured(content: &str, server_name: &str) -> bool {
    let mut in_item_indent: Option<usize> = None;
    for line in content.lines() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if let Some(item_indent) = in_item_indent {
            if trimmed.is_empty() {
                continue;
            }
            if indent <= item_indent || trimmed.starts_with('-') {
                in_item_indent = None;
            } else if trimmed.starts_with("uri:") || trimmed.starts_with("cmd:") {
                return true;
            }
        }
        if yaml_item_matches_server(trimmed, server_name) {
            in_item_indent = Some(indent);
        }
    }
    false
}

fn read_json_value(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| Value::Object(Map::new()))
}

fn is_agent_connected_with_home(spec: &McpAgentSpec, server_name: &str, home: &Path) -> bool {
    let Some(path) = resolve_os_config_path(&spec.config_paths, home) else {
        return false;
    };
    if !path.exists() {
        return false;
    }
    match spec.format {
        ConfigFormat::Json => {
            let root = read_json_value(&path);
            let Some(servers) = root.get(&spec.config_key).and_then(|v| v.as_object()) else {
                return false;
            };
            servers.get(server_name).is_some_and(is_json_server_configured)
        }
        ConfigFormat::Toml => fs::read_to_string(&path)
            .map(|c| is_toml_server_configured(&c, server_name))
            .unwrap_or(false),
        ConfigFormat::Yaml => fs::read_to_string(&path)
            .map(|c| is_yaml_server_configured(&c, server_name))
            .unwrap_or(false),
    }
}

fn is_agent_connected(spec: &McpAgentSpec, server_name: &str) -> bool {
    is_agent_connected_with_home(spec, server_name, &home_dir())
}

pub(crate) fn is_agent_id_connected(agent_id: &str, server_name: &str) -> bool {
    has_mcp_server(agent_id, server_name).unwrap_or(false)
}

/// Lists all supported external MCP agents along with install detection and MCP connection state.
pub fn list_mcp_agents(server_name: &str) -> Vec<McpAgentInfo> {
    catalog()
        .mcp_agents
        .iter()
        .map(|spec| McpAgentInfo {
            id: spec.id.clone(),
            display_name: spec.display_name.clone(),
            category: spec.category.clone(),
            connected: is_agent_connected(spec, server_name),
            detected: detect_agent_directory(spec),
        })
        .collect()
}

/// Checks whether a specific MCP server entry is already configured for `agent_id`.
pub fn has_mcp_server(agent_id: &str, server_name: &str) -> Result<bool, String> {
    let spec = mcp_agent(agent_id).ok_or_else(|| format!("Unknown MCP agent: {agent_id}"))?;
    let trimmed = server_name.trim();
    if trimmed.is_empty() {
        return Err("MCP server name cannot be empty".to_string());
    }
    Ok(is_agent_connected(spec, trimmed))
}

fn build_json_entry(spec: &McpAgentSpec, transport: &McpTransport) -> Value {
    if spec.id == "opencode" {
        let mut map = Map::new();
        map.insert("enabled".to_string(), Value::Bool(true));
        match transport {
            McpTransport::Http { url, headers, .. } => {
                map.insert("type".to_string(), Value::String("remote".to_string()));
                map.insert("url".to_string(), Value::String(url.clone()));
                if !headers.is_empty() {
                    let h = headers
                        .iter()
                        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                        .collect();
                    map.insert("headers".to_string(), Value::Object(h));
                }
            }
            McpTransport::Stdio { command, args, env } => {
                map.insert("type".to_string(), Value::String("local".to_string()));
                let mut cmd_parts = vec![Value::String(command.clone())];
                cmd_parts.extend(args.iter().cloned().map(Value::String));
                map.insert("command".to_string(), Value::Array(cmd_parts));
                if !env.is_empty() {
                    let e = env
                        .iter()
                        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                        .collect();
                    map.insert("environment".to_string(), Value::Object(e));
                }
            }
        }
        return Value::Object(map);
    }

    match transport {
        McpTransport::Http {
            url,
            server_type,
            headers,
        } => {
            let mut map = spec.remote_fields.clone();
            if let Some(t) = server_type {
                map.insert("type".to_string(), Value::String(t.clone()));
            }
            map.insert(spec.remote_url_key.clone(), Value::String(url.clone()));
            if !headers.is_empty() {
                let h = headers
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect();
                map.insert("headers".to_string(), Value::Object(h));
            }
            Value::Object(map)
        }
        McpTransport::Stdio { command, args, env } => {
            let mut map = Map::new();
            if spec.id == "vscode" {
                map.insert("type".to_string(), Value::String("stdio".to_string()));
            }
            if let Some(tools) = spec.remote_fields.get("tools") {
                map.insert("tools".to_string(), tools.clone());
            }
            map.insert("command".to_string(), Value::String(command.clone()));
            if !args.is_empty() {
                map.insert(
                    "args".to_string(),
                    Value::Array(args.iter().cloned().map(Value::String).collect()),
                );
            }
            if !env.is_empty() {
                let e = env
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect();
                map.insert("env".to_string(), Value::Object(e));
            }
            Value::Object(map)
        }
    }
}

fn toml_quote(val: &str) -> String {
    serde_json::to_string(val).unwrap_or_else(|_| format!("\"{val}\""))
}

fn toml_string_array(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|s| toml_quote(s)).collect();
    format!("[{}]", quoted.join(", "))
}

fn remove_toml_mcp_section(content: &str, server_name: &str) -> String {
    let mut kept = Vec::new();
    let mut skipping = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            let is_ours = trimmed == format!("[mcp_servers.{server_name}]")
                || trimmed.starts_with(&format!("[mcp_servers.{server_name}."));
            if is_ours {
                skipping = true;
                continue;
            }
            skipping = false;
        }
        if !skipping {
            kept.push(line);
        }
    }
    kept.join("\n").trim_end().to_string()
}

fn upsert_toml_mcp_section(
    agent_id: &str,
    content: &str,
    server_name: &str,
    transport: &McpTransport,
) -> String {
    let base = remove_toml_mcp_section(content, server_name);
    let mut lines = vec![format!("[mcp_servers.{server_name}]")];

    if let Some(spec) = mcp_agent(agent_id) {
        for (key, value) in &spec.toml_fields {
            if matches!(transport, McpTransport::Stdio { .. }) && key == "type" {
                continue;
            }
            if let Some(s) = value.as_str() {
                lines.push(format!("{key} = {}", toml_quote(s)));
            } else if let Some(b) = value.as_bool() {
                lines.push(format!("{key} = {b}"));
            }
        }
    }

    match transport {
        McpTransport::Http { url, headers, .. } => {
            lines.push(format!("url = {}", toml_quote(url)));
            if !headers.is_empty() {
                lines.push(String::new());
                lines.push(format!("[mcp_servers.{server_name}.http_headers]"));
                for (k, v) in headers {
                    lines.push(format!("{k} = {}", toml_quote(v)));
                }
            }
        }
        McpTransport::Stdio { command, args, env } => {
            lines.push(format!("command = {}", toml_quote(command)));
            if !args.is_empty() {
                lines.push(format!("args = {}", toml_string_array(args)));
            }
            if !env.is_empty() {
                lines.push(String::new());
                lines.push(format!("[mcp_servers.{server_name}.env]"));
                for (k, v) in env {
                    lines.push(format!("{k} = {}", toml_quote(v)));
                }
            }
        }
    }

    let block = format!("{}\n", lines.join("\n"));
    if base.is_empty() {
        block
    } else {
        format!("{base}\n\n{block}")
    }
}

fn yaml_item_matches_server(trimmed: &str, server_name: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix('-') else {
        return false;
    };
    let rest = rest.trim();
    rest == format!("name: {server_name}")
        || rest == format!("name: \"{server_name}\"")
        || rest == format!("name: '{server_name}'")
}

fn remove_yaml_extension(content: &str, server_name: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping_indent: Option<usize> = None;
    for line in content.lines() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if let Some(item_indent) = skipping_indent {
            if trimmed.is_empty() {
                continue;
            }
            if indent > item_indent && !trimmed.starts_with('-') {
                continue;
            }
            skipping_indent = None;
        }
        if yaml_item_matches_server(trimmed, server_name) {
            skipping_indent = Some(indent);
            continue;
        }
        kept.push(line);
    }
    kept.join("\n").trim_end().to_string()
}

fn upsert_yaml_extension(content: &str, server_name: &str, transport: &McpTransport) -> String {
    let base = remove_yaml_extension(content, server_name);
    let mut item_lines = vec![format!("  - name: {server_name}")];
    match transport {
        McpTransport::Http { url, headers, .. } => {
            item_lines.push("    type: streamable_http".to_string());
            item_lines.push(format!("    uri: {}", toml_quote(url)));
            if !headers.is_empty() {
                item_lines.push("    headers:".to_string());
                for (k, v) in headers {
                    item_lines.push(format!("      {k}: {}", toml_quote(v)));
                }
            }
            item_lines.push("    enabled: true".to_string());
        }
        McpTransport::Stdio { command, args, env } => {
            item_lines.push("    type: stdio".to_string());
            item_lines.push(format!("    cmd: {}", toml_quote(command)));
            if !args.is_empty() {
                item_lines.push("    args:".to_string());
                for arg in args {
                    item_lines.push(format!("      - {}", toml_quote(arg)));
                }
            } else {
                item_lines.push("    args: []".to_string());
            }
            if !env.is_empty() {
                item_lines.push("    envs:".to_string());
                for (k, v) in env {
                    item_lines.push(format!("      {k}: {}", toml_quote(v)));
                }
            }
            item_lines.push("    enabled: true".to_string());
        }
    }
    let item = item_lines.join("\n");

    let lines: Vec<&str> = base.lines().collect();
    if let Some(ext_idx) = lines.iter().position(|l| l.trim() == "extensions:") {
        let mut out = Vec::with_capacity(lines.len() + 4);
        for (i, line) in lines.iter().enumerate() {
            out.push(*line);
            if i == ext_idx {
                out.push(&item);
            }
        }
        format!("{}\n", out.join("\n").trim_end())
    } else if base.is_empty() {
        format!("extensions:\n{item}\n")
    } else {
        format!("{base}\n\nextensions:\n{item}\n")
    }
}

fn install_mcp_server_with_home(
    agent_id: &str,
    mcp_config: &Value,
    home: &Path,
) -> Result<McpInstallResult, String> {
    let spec = mcp_agent(agent_id).ok_or_else(|| format!("Unknown MCP agent: {agent_id}"))?;
    let parsed_servers = parse_mcp_servers_config(mcp_config)?;
    let path = resolve_os_config_path(&spec.config_paths, home)
        .ok_or_else(|| format!("Unable to resolve config path for {agent_id}"))?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let mut installed = Vec::with_capacity(parsed_servers.len());
    let mut overwritten = Vec::new();

    match spec.format {
        ConfigFormat::Json => {
            let mut root = read_json_value(&path);
            let root_obj = root.as_object_mut().expect("object");
            let entry = root_obj
                .entry(spec.config_key.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            let servers = entry.as_object_mut().expect("object");
            let mut changed = !path.exists();
            for (name, transport) in &parsed_servers {
                installed.push(name.clone());
                if servers.contains_key(name) {
                    overwritten.push(name.clone());
                }
                let target_entry = build_json_entry(spec, transport);
                if servers.get(name) != Some(&target_entry) {
                    servers.insert(name.clone(), target_entry);
                    changed = true;
                }
            }
            if changed {
                let serialized = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
                fs::write(&path, serialized).map_err(|e| e.to_string())?;
            }
        }
        ConfigFormat::Toml => {
            let existing = fs::read_to_string(&path).unwrap_or_default();
            let mut updated = existing.clone();
            for (name, transport) in &parsed_servers {
                installed.push(name.clone());
                if is_toml_server_configured(&existing, name) {
                    overwritten.push(name.clone());
                }
                updated = upsert_toml_mcp_section(&spec.id, &updated, name, transport);
            }
            if !path.exists() || updated != existing {
                fs::write(&path, updated).map_err(|e| e.to_string())?;
            }
        }
        ConfigFormat::Yaml => {
            let existing = fs::read_to_string(&path).unwrap_or_default();
            let mut updated = existing.clone();
            for (name, transport) in &parsed_servers {
                installed.push(name.clone());
                if is_yaml_server_configured(&existing, name) {
                    overwritten.push(name.clone());
                }
                updated = upsert_yaml_extension(&updated, name, transport);
            }
            if !path.exists() || updated != existing {
                fs::write(&path, updated).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(build_install_result(agent_id, installed, overwritten))
}

/// Installs or overwrites one or more MCP servers using standard `.mcp.json` (`{ "mcpServers": { ... } }`) format.
pub fn install_mcp_server(agent_id: &str, mcp_config: &Value) -> Result<McpInstallResult, String> {
    install_mcp_server_with_home(agent_id, mcp_config, &home_dir())
}

/// Removes `server_name` from the target agent's MCP configuration file if present.
pub fn uninstall_mcp_server(agent_id: &str, server_name: &str) -> Result<(), String> {
    let spec = mcp_agent(agent_id).ok_or_else(|| format!("Unknown MCP agent: {agent_id}"))?;
    let trimmed = server_name.trim();
    if trimmed.is_empty() {
        return Err("MCP server name cannot be empty".to_string());
    }
    let Some(path) = resolve_os_config_path(&spec.config_paths, &home_dir()) else {
        return Ok(());
    };
    if !path.exists() {
        return Ok(());
    }
    match spec.format {
        ConfigFormat::Json => {
            let mut root = read_json_value(&path);
            if let Some(servers) = root
                .get_mut(&spec.config_key)
                .and_then(|v| v.as_object_mut())
            {
                if servers.remove(trimmed).is_some() {
                    let serialized =
                        serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
                    fs::write(&path, serialized).map_err(|e| e.to_string())?;
                }
            }
        }
        ConfigFormat::Toml => {
            if let Ok(content) = fs::read_to_string(&path) {
                if content.contains(trimmed) {
                    let updated = remove_toml_mcp_section(&content, trimmed);
                    let final_text = if updated.is_empty() {
                        String::new()
                    } else {
                        format!("{updated}\n")
                    };
                    if final_text != content {
                        fs::write(&path, final_text).map_err(|e| e.to_string())?;
                    }
                }
            }
        }
        ConfigFormat::Yaml => {
            if let Ok(content) = fs::read_to_string(&path) {
                if content.contains(trimmed) {
                    let updated = remove_yaml_extension(&content, trimmed);
                    let final_text = if updated.is_empty() {
                        String::new()
                    } else {
                        format!("{updated}\n")
                    };
                    if final_text != content {
                        fs::write(&path, final_text).map_err(|e| e.to_string())?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_standard_mcp_servers_config_and_rejects_invalid() {
        let parsed = parse_mcp_servers_config(&json!({
            "mcpServers": {
                "my-app": {
                    "url": "http://127.0.0.1:4100/mcp/token",
                    "headers": { "Authorization": "Bearer abc" }
                },
                "playwright": {
                    "command": "npx",
                    "args": ["-y", "@playwright/mcp@latest"],
                    "env": { "HEADLESS": "true" }
                }
            }
        }))
        .unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "my-app");
        assert!(matches!(parsed[0].1, McpTransport::Http { .. }));
        assert_eq!(parsed[1].0, "playwright");
        assert!(matches!(parsed[1].1, McpTransport::Stdio { .. }));

        assert!(parse_mcp_servers_config(&json!({ "url": "http://localhost" })).is_err());
        assert!(parse_mcp_servers_config(&json!({ "mcpServers": {} })).is_err());
        assert!(parse_mcp_servers_config(&json!({ "mcpServers": { "bad": {} } })).is_err());
        assert!(parse_mcp_servers_config(&json!({
            "mcpServers": { "both": { "url": "http://a", "command": "npx" } }
        }))
        .is_err());
    }

    #[test]
    fn converts_opencode_toml_and_yaml_formats_cleanly() {
        let open_spec = mcp_agent("opencode").unwrap();
        let stdio_entry = build_json_entry(
            open_spec,
            &McpTransport::Stdio {
                command: "npx".to_string(),
                args: vec!["-y".to_string(), "@playwright/mcp".to_string()],
                env: BTreeMap::from([("A".to_string(), "1".to_string())]),
            },
        );
        assert_eq!(stdio_entry["type"], "local");
        assert_eq!(stdio_entry["command"], json!(["npx", "-y", "@playwright/mcp"]));
        assert_eq!(stdio_entry["environment"]["A"], "1");
        assert!(is_json_server_configured(&stdio_entry));

        let initial = "model = \"gpt-5.4\"\n\n[mcp_servers.my-app]\ntype = \"http\"\nurl = \"http://127.0.0.1:40000/mcp/old-token\"\n\n[mcp_servers.other]\ncommand = \"npx\"\n";
        let updated = upsert_toml_mcp_section(
            "codex",
            initial,
            "my-app",
            &McpTransport::Http {
                url: "http://127.0.0.1:51000/mcp/new-token".to_string(),
                server_type: None,
                headers: BTreeMap::new(),
            },
        );
        assert!(!updated.contains("old-token"));
        assert!(updated.contains("http://127.0.0.1:51000/mcp/new-token"));
        assert!(updated.contains("type = \"http\""));
        assert!(updated.contains("[mcp_servers.other]"));
        assert!(is_toml_server_configured(&updated, "my-app"));
        assert!(is_toml_server_configured(&updated, "other"));

        let stdio_toml = upsert_toml_mcp_section(
            "grok-cli",
            "",
            "pw",
            &McpTransport::Stdio {
                command: "npx".to_string(),
                args: vec!["@playwright/mcp".to_string()],
                env: BTreeMap::from([("MODE".to_string(), "1".to_string())]),
            },
        );
        assert!(stdio_toml.contains("command = \"npx\""));
        assert!(stdio_toml.contains("args = [\"@playwright/mcp\"]"));
        assert!(stdio_toml.contains("[mcp_servers.pw.env]"));
        assert!(is_toml_server_configured(&stdio_toml, "pw"));

        let yaml_initial = "extensions:\n  - name: my-app\n    type: streamable_http\n    uri: \"http://127.0.0.1:40000/mcp/old\"\n    enabled: true\n  - name: filesystem\n    type: stdio\n    cmd: \"npx\"\n";
        let yaml_updated = upsert_yaml_extension(
            yaml_initial,
            "my-app",
            &McpTransport::Http {
                url: "http://127.0.0.1:52000/mcp/new".to_string(),
                server_type: None,
                headers: BTreeMap::new(),
            },
        );
        assert!(!yaml_updated.contains("40000/mcp/old"));
        assert!(yaml_updated.contains("52000/mcp/new"));
        assert!(yaml_updated.contains("- name: filesystem"));
        assert!(is_yaml_server_configured(&yaml_updated, "my-app"));
        assert!(is_yaml_server_configured(&yaml_updated, "filesystem"));

        let removed = remove_yaml_extension(&yaml_updated, "my-app");
        assert!(!is_yaml_server_configured(&removed, "my-app"));
        assert!(is_yaml_server_configured(&removed, "filesystem"));
    }

    #[test]
    fn grok_cli_spec_uses_grok_config_toml_and_has_mcp_validates_unknown() {
        let agents = list_mcp_agents("my-app");
        assert!(agents.iter().any(|a| a.id == "grok-cli" && a.category == "cli"));
        let path = config_path_for("grok-cli").expect("grok-cli config path");
        assert_eq!(path.file_name().and_then(|n| n.to_str()), Some("config.toml"));
        assert_eq!(
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some(".grok")
        );
        assert!(has_mcp_server("unknown-agent", "my-app").is_err());
        assert!(has_mcp_server("codex", "  ").is_err());
    }

    #[test]
    fn install_mcp_server_overwrites_existing_keys_and_returns_warning() {
        let temp_home = std::env::temp_dir().join(format!(
            "agent-kit-mcp-rust-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&temp_home).unwrap();

        let first = install_mcp_server_with_home(
            "claude-code",
            &json!({
                "mcpServers": {
                    "my-app": { "url": "http://127.0.0.1:4100/mcp/v1" },
                    "playwright": { "command": "npx", "args": ["-y", "@playwright/mcp@latest"] }
                }
            }),
            &temp_home,
        )
        .unwrap();
        assert_eq!(first.installed, vec!["my-app", "playwright"]);
        assert!(first.overwritten.is_empty());
        assert_eq!(first.warning, None);

        let claude_spec = mcp_agent("claude-code").unwrap();
        assert!(is_agent_connected_with_home(claude_spec, "my-app", &temp_home));
        assert!(is_agent_connected_with_home(claude_spec, "playwright", &temp_home));

        let second = install_mcp_server_with_home(
            "claude-code",
            &json!({
                "mcpServers": {
                    "my-app": { "url": "http://127.0.0.1:4200/mcp/v2" }
                }
            }),
            &temp_home,
        )
        .unwrap();
        assert_eq!(second.installed, vec!["my-app"]);
        assert_eq!(second.overwritten, vec!["my-app"]);
        assert!(second
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("my-app") && w.contains("claude-code")));
        let claude_saved = fs::read_to_string(temp_home.join(".claude.json")).unwrap();
        assert!(claude_saved.contains("4200/mcp/v2"));
        assert!(!claude_saved.contains("4100/mcp/v1"));

        let codex_first = install_mcp_server_with_home(
            "codex",
            &json!({ "mcpServers": { "my-app": { "url": "http://127.0.0.1:4100/mcp/t1" } } }),
            &temp_home,
        )
        .unwrap();
        assert!(codex_first.overwritten.is_empty());
        let codex_second = install_mcp_server_with_home(
            "codex",
            &json!({ "mcpServers": { "my-app": { "url": "http://127.0.0.1:4200/mcp/t2" } } }),
            &temp_home,
        )
        .unwrap();
        assert_eq!(codex_second.overwritten, vec!["my-app"]);
        assert!(codex_second.warning.is_some());

        let _ = fs::remove_dir_all(&temp_home);
    }
}
