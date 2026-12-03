use serde::Serialize;
use serde_json::Value;

use crate::{
    managed::Failure,
    mcp_agents::{list_mcp_targets, McpConfigError, McpConfigTarget, McpInstallChanges, McpTarget},
};

#[derive(Serialize)]
pub struct TargetList {
    pub targets: Vec<McpTarget>,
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
}

pub fn target(id: &str) -> Result<McpConfigTarget, Failure> {
    McpConfigTarget::new(id).map_err(config_error)
}

pub fn list() -> TargetList {
    TargetList {
        targets: list_mcp_targets(),
    }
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
    target: &McpConfigTarget,
    config: &Value,
    replace: bool,
) -> Result<InstallResult, Failure> {
    Ok(InstallResult {
        target_id: target.id(),
        changes: target.install(config, replace).map_err(config_error)?,
    })
}

pub fn remove<'a>(target_id: &str, name: &'a str) -> Result<RemoveResult<'a>, Failure> {
    let target = target(target_id)?;
    let name = name.trim();
    Ok(RemoveResult {
        target_id: target.id(),
        name,
        removed: target.remove(name).map_err(config_error)?,
    })
}

fn config_error(error: McpConfigError) -> Failure {
    Failure::new(error.code(), error.to_string())
}
