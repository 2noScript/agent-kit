use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigFormat {
    Json,
    Toml,
    Yaml,
}

#[derive(Debug, Clone, Copy)]
struct AgentSpec {
    id: &'static str,
    display_name: &'static str,
    category: &'static str,
    config_key: &'static str,
    format: ConfigFormat,
}

const AGENT_SPECS: &[AgentSpec] = &[
    AgentSpec { id: "claude-desktop", display_name: "Claude Desktop", category: "desktop-app", config_key: "mcpServers", format: ConfigFormat::Json },
    AgentSpec { id: "claude-code", display_name: "Claude Code", category: "cli", config_key: "mcpServers", format: ConfigFormat::Json },
    AgentSpec { id: "cursor", display_name: "Cursor", category: "editor", config_key: "mcpServers", format: ConfigFormat::Json },
    AgentSpec { id: "vscode", display_name: "VS Code", category: "editor", config_key: "servers", format: ConfigFormat::Json },
    AgentSpec { id: "zed", display_name: "Zed", category: "editor", config_key: "context_servers", format: ConfigFormat::Json },
    AgentSpec { id: "cline-cli", display_name: "Cline CLI", category: "cli", config_key: "mcpServers", format: ConfigFormat::Json },
    AgentSpec { id: "cline", display_name: "Cline VSCode", category: "editor-ext", config_key: "mcpServers", format: ConfigFormat::Json },
    AgentSpec { id: "codex", display_name: "Codex", category: "cli", config_key: "mcp_servers", format: ConfigFormat::Toml },
    AgentSpec { id: "gemini-cli", display_name: "Gemini CLI", category: "cli", config_key: "mcpServers", format: ConfigFormat::Json },
    AgentSpec { id: "github-copilot-cli", display_name: "GitHub Copilot CLI", category: "cli", config_key: "mcpServers", format: ConfigFormat::Json },
    AgentSpec { id: "goose", display_name: "Goose", category: "cli", config_key: "extensions", format: ConfigFormat::Yaml },
    AgentSpec { id: "antigravity", display_name: "Antigravity", category: "editor", config_key: "mcpServers", format: ConfigFormat::Json },
    AgentSpec { id: "opencode", display_name: "OpenCode", category: "cli", config_key: "mcp", format: ConfigFormat::Json },
    AgentSpec { id: "grok-cli", display_name: "Grok CLI", category: "cli", config_key: "mcp_servers", format: ConfigFormat::Toml },
    AgentSpec { id: "mcporter", display_name: "MCPorter", category: "cli", config_key: "mcpServers", format: ConfigFormat::Json },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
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

fn xdg_config_home(home: &Path) -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
}

fn vscode_user_dir(home: &Path) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(home.join("Library/Application Support/Code/User"))
    } else if cfg!(target_os = "windows") {
        env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Code/User"))
    } else {
        Some(xdg_config_home(home).join("Code/User"))
    }
}

fn zed_config_dir(home: &Path) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(home.join("Library/Application Support/Zed"))
    } else if cfg!(target_os = "windows") {
        env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Zed"))
    } else {
        Some(xdg_config_home(home).join("zed"))
    }
}

fn claude_desktop_path(home: &Path) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(home.join("Library/Application Support/Claude/claude_desktop_config.json"))
    } else if cfg!(target_os = "windows") {
        env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Claude/claude_desktop_config.json"))
    } else {
        Some(xdg_config_home(home).join("Claude/claude_desktop_config.json"))
    }
}

fn goose_config_path(home: &Path) -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Block/goose/config/config.yaml"))
    } else {
        Some(xdg_config_home(home).join("goose/config.yaml"))
    }
}

pub fn config_path_for(agent_id: &str) -> Option<PathBuf> {
    let h = home_dir();
    match agent_id {
        "antigravity" => Some(h.join(".gemini/antigravity/mcp_config.json")),
        "cline" => vscode_user_dir(&h).map(|d| {
            d.join("globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json")
        }),
        "cline-cli" => {
            let base = env::var_os("CLINE_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| h.join(".cline"));
            Some(base.join("data/settings/cline_mcp_settings.json"))
        }
        "claude-code" => Some(h.join(".claude.json")),
        "claude-desktop" => claude_desktop_path(&h),
        "codex" => {
            let base = env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| h.join(".codex"));
            Some(base.join("config.toml"))
        }
        "cursor" => Some(h.join(".cursor/mcp.json")),
        "gemini-cli" => Some(h.join(".gemini/settings.json")),
        "goose" => goose_config_path(&h),
        "grok-cli" => {
            let base = env::var_os("GROK_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| h.join(".grok"));
            Some(base.join("config.toml"))
        }
        "github-copilot-cli" => {
            let base = env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| h.join(".copilot"));
            Some(base.join("mcp-config.json"))
        }
        "mcporter" => Some(h.join(".mcporter/mcporter.json")),
        "opencode" => Some(h.join(".config/opencode/opencode.json")),
        "vscode" => vscode_user_dir(&h).map(|d| d.join("mcp.json")),
        "zed" => zed_config_dir(&h).map(|d| d.join("settings.json")),
        _ => None,
    }
}

fn detect_agent_directory(agent_id: &str) -> bool {
    let h = home_dir();
    match agent_id {
        "antigravity" | "gemini-cli" => h.join(".gemini").exists(),
        "claude-code" => h.join(".claude").exists() || h.join(".claude.json").exists(),
        "codex" => h.join(".codex").exists(),
        "grok-cli" => env::var_os("GROK_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| h.join(".grok"))
            .exists(),
        "cursor" => h.join(".cursor").exists(),
        "mcporter" => h.join(".mcporter").exists(),
        "opencode" => h.join(".config/opencode").exists(),
        "goose" => config_path_for(agent_id)
            .map(|p| p.exists() || p.parent().is_some_and(Path::exists))
            .unwrap_or(false),
        _ => config_path_for(agent_id)
            .and_then(|p| p.parent().map(Path::exists))
            .unwrap_or(false),
    }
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

fn transform_remote_config(agent_id: &str, url: &str) -> Value {
    match agent_id {
        "zed" => json!({ "source": "custom", "type": "http", "url": url }),
        "opencode" => json!({ "type": "remote", "url": url, "enabled": true }),
        "antigravity" => json!({ "serverUrl": url }),
        "cursor" => json!({ "url": url }),
        "cline" | "cline-cli" => json!({ "url": url, "type": "streamableHttp", "disabled": false }),
        "github-copilot-cli" => json!({ "type": "http", "url": url, "tools": ["*"] }),
        _ => json!({ "type": "http", "url": url }),
    }
}

fn read_json_value(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| Value::Object(Map::new()))
}

fn is_agent_connected(spec: &AgentSpec, server_name: &str) -> bool {
    let Some(path) = config_path_for(spec.id) else {
        return false;
    };
    if !path.exists() {
        return false;
    }
    match spec.format {
        ConfigFormat::Json => {
            let root = read_json_value(&path);
            let Some(servers) = root.get(spec.config_key).and_then(|v| v.as_object()) else {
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

pub fn is_agent_id_connected(agent_id: &str, server_name: &str) -> bool {
    AGENT_SPECS
        .iter()
        .find(|spec| spec.id == agent_id)
        .is_some_and(|spec| is_agent_connected(spec, server_name))
}

pub fn list_mcp_agents(server_name: &str) -> Vec<McpAgentInfo> {
    AGENT_SPECS
        .iter()
        .map(|spec| McpAgentInfo {
            id: spec.id.to_string(),
            display_name: spec.display_name.to_string(),
            category: spec.category.to_string(),
            connected: is_agent_connected(spec, server_name),
            detected: detect_agent_directory(spec.id),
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
    let block = match agent_id {
        "grok-cli" => format!("[mcp_servers.{server_name}]\nurl = \"{url}\"\nenabled = true\n"),
        _ => format!("[mcp_servers.{server_name}]\ntype = \"http\"\nurl = \"{url}\"\n"),
    };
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
    if base.lines().any(|l| l.trim() == "extensions:") {
        let mut out = Vec::new();
        let mut inserted = false;
        for line in base.lines() {
            out.push(line.to_string());
            if !inserted && line.trim() == "extensions:" {
                out.push(item.clone());
                inserted = true;
            }
        }
        return format!("{}\n", out.join("\n").trim_end());
    }
    if base.is_empty() {
        format!("extensions:\n{item}\n")
    } else {
        format!("{base}\n\nextensions:\n{item}\n")
    }
}

pub fn install_server_to_agent(
    agent_id: &str,
    server_name: &str,
    url: &str,
) -> Result<(), String> {
    let spec = AGENT_SPECS
        .iter()
        .find(|s| s.id == agent_id)
        .ok_or_else(|| format!("Unknown agent: {agent_id}"))?;
    let path = config_path_for(agent_id)
        .ok_or_else(|| format!("Unable to resolve config path for {agent_id}"))?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    match spec.format {
        ConfigFormat::Json => {
            let mut root = read_json_value(&path);
            let root_obj = root.as_object_mut().expect("object");
            let entry = root_obj
                .entry(spec.config_key.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            let servers = entry.as_object_mut().expect("object");
            servers.insert(server_name.to_string(), transform_remote_config(agent_id, url));
            let serialized = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
            fs::write(&path, serialized).map_err(|e| e.to_string())?;
        }
        ConfigFormat::Toml => {
            let content = fs::read_to_string(&path).unwrap_or_default();
            let updated = upsert_toml_mcp_section(spec.id, &content, server_name, url);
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

pub fn uninstall_server_from_agent(agent_id: &str, server_name: &str) -> Result<(), String> {
    let spec = AGENT_SPECS
        .iter()
        .find(|s| s.id == agent_id)
        .ok_or_else(|| format!("Unknown agent: {agent_id}"))?;
    let Some(path) = config_path_for(agent_id) else {
        return Ok(());
    };
    if !path.exists() {
        return Ok(());
    }
    match spec.format {
        ConfigFormat::Json => {
            let mut root = read_json_value(&path);
            if let Some(servers) = root
                .get_mut(spec.config_key)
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
