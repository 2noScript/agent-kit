use std::env;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ConfigFormat {
    Json,
    Toml,
    Yaml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PathBase {
    Home,
    Appdata,
    XdgConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PathTemplate {
    pub base: PathBase,
    #[serde(default)]
    pub env_var: Option<String>,
    #[serde(default)]
    pub default_rel: Option<String>,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OsConfigPaths {
    pub macos: PathTemplate,
    pub windows: PathTemplate,
    pub linux: PathTemplate,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpAgentSpec {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub config_key: String,
    pub format: ConfigFormat,
    pub config_paths: OsConfigPaths,
    #[serde(default)]
    pub detect_paths: Vec<PathTemplate>,
    pub remote_url_key: String,
    #[serde(default)]
    pub remote_fields: Map<String, Value>,
    #[serde(default)]
    pub toml_fields: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HttpProviderSpec {
    pub id: String,
    pub display_name: String,
    pub default_model: String,
    #[serde(default)]
    pub default_base_url: Option<String>,
    pub requires_api_key: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliProviderSpec {
    pub id: String,
    pub display_name: String,
    pub binary: String,
    #[serde(default)]
    pub extra_dirs: Vec<String>,
    pub install_command: String,
    pub login_command: String,
    #[serde(default)]
    pub default_model: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Catalog {
    pub mcp_agents: Vec<McpAgentSpec>,
    pub http_providers: Vec<HttpProviderSpec>,
    pub cli_providers: Vec<CliProviderSpec>,
}

static CATALOG: OnceLock<Catalog> = OnceLock::new();

pub(crate) fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("catalog.json"))
            .expect("embedded catalog.json must be valid")
    })
}

pub(crate) fn mcp_agent(id: &str) -> Option<&'static McpAgentSpec> {
    catalog().mcp_agents.iter().find(|s| s.id == id)
}

pub(crate) fn http_provider(id: &str) -> Option<&'static HttpProviderSpec> {
    catalog().http_providers.iter().find(|s| s.id == id)
}

pub(crate) fn cli_provider(id: &str) -> &'static CliProviderSpec {
    catalog()
        .cli_providers
        .iter()
        .find(|s| s.id == id)
        .expect("CLI provider missing from embedded catalog.json")
}

pub(crate) fn xdg_config_home(home: &Path) -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
}

pub(crate) fn resolve_path_template(tpl: &PathTemplate, home: &Path) -> Option<PathBuf> {
    let root = if let Some(var_name) = tpl.env_var.as_deref() {
        if let Some(val) = env::var_os(var_name).filter(|v| !v.is_empty()) {
            PathBuf::from(val)
        } else if let Some(rel) = tpl.default_rel.as_deref() {
            home.join(rel)
        } else {
            return None;
        }
    } else {
        match tpl.base {
            PathBase::Home => home.to_path_buf(),
            PathBase::Appdata => env::var_os("APPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)?,
            PathBase::XdgConfig => xdg_config_home(home),
        }
    };
    Some(if tpl.path.is_empty() {
        root
    } else {
        root.join(&tpl.path)
    })
}

pub(crate) fn resolve_os_config_path(paths: &OsConfigPaths, home: &Path) -> Option<PathBuf> {
    let tpl = if cfg!(target_os = "macos") {
        &paths.macos
    } else if cfg!(target_os = "windows") {
        &paths.windows
    } else {
        &paths.linux
    };
    resolve_path_template(tpl, home)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalog_contains_expected_specs() {
        let cat = catalog();
        assert_eq!(cat.mcp_agents.len(), 15);
        assert_eq!(cat.http_providers.len(), 1);
        assert_eq!(cat.cli_providers.len(), 6);
        assert_eq!(
            http_provider("custom").and_then(|p| p.default_base_url.as_deref()),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(cli_provider("grok-cli").binary, "grok");
    }
}
