use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::catalog::{
    catalog, mcp_agent, resolve_os_config_path, resolve_path_template, ConfigFormat, McpAgentSpec,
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

fn config_matches_local_mcp(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    for key in ["url", "uri", "serverUrl"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            if s.contains("/mcp")
                && (s.starts_with("http://127.0.0.1") || s.starts_with("http://localhost"))
            {
                return true;
            }
        }
    }
    false
}

fn build_remote_json_config(spec: &McpAgentSpec, url: &str) -> Value {
    let mut map = spec.remote_fields.clone();
    map.insert(spec.remote_url_key.clone(), Value::String(url.to_string()));
    Value::Object(map)
}

fn read_json_value(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| Value::Object(Map::new()))
}

fn is_agent_connected(spec: &McpAgentSpec, server_name: &str) -> bool {
    let Some(path) = resolve_os_config_path(&spec.config_paths, &home_dir()) else {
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
            if let Some(v) = servers.get(server_name) {
                return config_matches_local_mcp(v);
            }
            false
        }
        ConfigFormat::Toml | ConfigFormat::Yaml => fs::read_to_string(&path)
            .map(|c| c.contains(server_name) && c.contains("/mcp"))
            .unwrap_or(false),
    }
}

pub(crate) fn is_agent_id_connected(agent_id: &str, server_name: &str) -> bool {
    mcp_agent(agent_id).is_some_and(|spec| is_agent_connected(spec, server_name))
}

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
    url: &str,
) -> String {
    let base = remove_toml_mcp_section(content, server_name);
    let mut lines = vec![
        format!("[mcp_servers.{server_name}]"),
        format!("url = \"{url}\""),
    ];
    if let Some(spec) = mcp_agent(agent_id) {
        for (key, value) in &spec.toml_fields {
            if let Some(s) = value.as_str() {
                lines.push(format!("{key} = \"{s}\""));
            } else if let Some(b) = value.as_bool() {
                lines.push(format!("{key} = {b}"));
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

fn upsert_yaml_extension(content: &str, server_name: &str, url: &str) -> String {
    let base = remove_yaml_extension(content, server_name);
    let item = format!(
        "  - name: {server_name}\n    type: streamable_http\n    uri: \"{url}\"\n    enabled: true"
    );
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

pub fn install_mcp_server(agent_id: &str, server_name: &str, url: &str) -> Result<(), String> {
    let spec = mcp_agent(agent_id).ok_or_else(|| format!("Unknown agent: {agent_id}"))?;
    let path = resolve_os_config_path(&spec.config_paths, &home_dir())
        .ok_or_else(|| format!("Unable to resolve config path for {agent_id}"))?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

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
            servers.insert(server_name.to_string(), build_remote_json_config(spec, url));
            let serialized = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
            fs::write(&path, serialized).map_err(|e| e.to_string())?;
        }
        ConfigFormat::Toml => {
            let content = fs::read_to_string(&path).unwrap_or_default();
            let updated = upsert_toml_mcp_section(&spec.id, &content, server_name, url);
            fs::write(&path, updated).map_err(|e| e.to_string())?;
        }
        ConfigFormat::Yaml => {
            let content = fs::read_to_string(&path).unwrap_or_default();
            let updated = upsert_yaml_extension(&content, server_name, url);
            fs::write(&path, updated).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub fn uninstall_mcp_server(agent_id: &str, server_name: &str) -> Result<(), String> {
    let spec = mcp_agent(agent_id).ok_or_else(|| format!("Unknown agent: {agent_id}"))?;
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
                servers.remove(server_name);
                let serialized = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
                fs::write(&path, serialized).map_err(|e| e.to_string())?;
            }
        }
        ConfigFormat::Toml => {
            if let Ok(content) = fs::read_to_string(&path) {
                if content.contains(server_name) {
                    let updated = remove_toml_mcp_section(&content, server_name);
                    let final_text = if updated.is_empty() {
                        String::new()
                    } else {
                        format!("{updated}\n")
                    };
                    fs::write(&path, final_text).map_err(|e| e.to_string())?;
                }
            }
        }
        ConfigFormat::Yaml => {
            if let Ok(content) = fs::read_to_string(&path) {
                if content.contains(server_name) {
                    let updated = remove_yaml_extension(&content, server_name);
                    let final_text = if updated.is_empty() {
                        String::new()
                    } else {
                        format!("{updated}\n")
                    };
                    fs::write(&path, final_text).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_upsert_replaces_stale_url_and_preserves_siblings() {
        let initial = "model = \"gpt-5.4\"\n\n[mcp_servers.my-app]\ntype = \"http\"\nurl = \"http://127.0.0.1:40000/mcp/old-token\"\n\n[mcp_servers.other]\ncommand = \"npx\"\n";
        let updated = upsert_toml_mcp_section("codex", initial, "my-app", "http://127.0.0.1:51000/mcp/new-token");
        assert!(!updated.contains("old-token"));
        assert!(updated.contains("http://127.0.0.1:51000/mcp/new-token"));
        assert!(updated.contains("type = \"http\""));
        assert!(updated.contains("[mcp_servers.other]"));
        assert_eq!(updated.matches("[mcp_servers.my-app]").count(), 1);

        let grok_updated = upsert_toml_mcp_section("grok-cli", "", "my-app", "http://127.0.0.1:51000/mcp/new-token");
        assert!(grok_updated.contains("enabled = true"));
        assert!(!grok_updated.contains("type = \"http\""));

        let removed = remove_toml_mcp_section(&updated, "my-app");
        assert!(!removed.contains("my-app"));
        assert!(removed.contains("[mcp_servers.other]"));
    }

    #[test]
    fn yaml_upsert_replaces_stale_uri_and_preserves_other_extensions() {
        let initial = "extensions:\n  - name: my-app\n    type: streamable_http\n    uri: \"http://127.0.0.1:40000/mcp/old\"\n    enabled: true\n  - name: filesystem\n    type: stdio\n";
        let updated = upsert_yaml_extension(initial, "my-app", "http://127.0.0.1:52000/mcp/new");
        assert!(!updated.contains("40000/mcp/old"));
        assert!(updated.contains("52000/mcp/new"));
        assert!(updated.contains("- name: filesystem"));
        assert_eq!(updated.matches("name: my-app").count(), 1);

        let removed = remove_yaml_extension(&updated, "my-app");
        assert!(!removed.contains("my-app"));
        assert!(removed.contains("- name: filesystem"));
    }

    #[test]
    fn grok_cli_spec_uses_grok_config_toml() {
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
    }
}
