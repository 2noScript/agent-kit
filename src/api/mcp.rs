use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::{
    managed::Failure,
    mcp_agents::{
        list_installations, list_mcp_targets, McpConfigError, McpConfigTarget, McpInstallChanges,
        McpInstallation, McpTarget, Removal,
    },
};

#[derive(Serialize)]
pub struct TargetList {
    pub targets: Vec<McpTarget>,
}

#[derive(Serialize)]
pub struct InstallationList {
    pub servers: Vec<McpInstallation>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerStatus<'a> {
    pub target_id: &'static str,
    pub name: &'a str,
    pub configured: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallResult {
    pub target_id: &'static str,
    #[serde(flatten)]
    pub changes: McpInstallChanges,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveResult<'a> {
    pub target_id: &'static str,
    pub name: &'a str,
    pub removed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub released: Option<bool>,
}

pub fn target(id: &str) -> Result<McpConfigTarget, Failure> {
    McpConfigTarget::new(id).map_err(config_error)
}

pub fn list() -> TargetList {
    TargetList {
        targets: list_mcp_targets(),
    }
}

pub fn installed(
    data_dir: &Path,
    client_id: &str,
    target_id: Option<&str>,
) -> Result<InstallationList, Failure> {
    if let Some(id) = target_id {
        target(id)?;
    }
    Ok(InstallationList {
        servers: list_installations(data_dir, client_id, target_id).map_err(config_error)?,
    })
}

pub fn status<'a>(target_id: &str, name: &'a str) -> Result<ServerStatus<'a>, Failure> {
    let target = target(target_id)?;
    let name = name.trim();
    Ok(ServerStatus {
        target_id: target.id(),
        name,
        configured: target.status(name).map_err(config_error)?,
    })
}

pub fn install(
    data_dir: &Path,
    client_id: &str,
    target: &McpConfigTarget,
    config: &Value,
    replace: bool,
) -> Result<InstallResult, Failure> {
    Ok(InstallResult {
        target_id: target.id(),
        changes: target
            .install_managed(data_dir, client_id, config, replace)
            .map_err(config_error)?,
    })
}

pub fn remove<'a>(
    data_dir: &Path,
    client_id: &str,
    target_id: &str,
    name: &'a str,
) -> Result<RemoveResult<'a>, Failure> {
    let target = target(target_id)?;
    let name = name.trim();
    let result = target
        .remove_managed(data_dir, client_id, name)
        .map_err(config_error)?;
    Ok(RemoveResult {
        target_id: target.id(),
        name,
        removed: result == Removal::Removed,
        released: (result == Removal::Released).then_some(true),
    })
}

fn config_error(error: McpConfigError) -> Failure {
    Failure::new(error.code(), error.to_string())
}
