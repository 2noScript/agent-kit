use std::{
    fs::File,
    io::{self, BufRead, IsTerminal, Read, Write},
    path::Path,
};

use agent_kit::mcp_agents::{
    list_mcp_targets, validate_mcp_http_url, validate_mcp_server_name, McpConfigError,
    McpConfigTarget, McpInstallChanges, McpTarget,
};
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    cli::{McpCommand, MAX_REQUEST_BYTES},
    output::{write_table, Output, WriteText},
    protocol::Failure,
};

pub fn run(command: McpCommand, output: &mut Output<impl Write>) -> Result<(), Failure> {
    match command {
        McpCommand::List => output.query(&TargetList {
            targets: list_mcp_targets(),
        }),
        McpCommand::Status(args) => {
            let target = McpConfigTarget::new(&args.target).map_err(config_error)?;
            let name = args.name.trim();
            let configured = target.status(name).map_err(config_error)?;
            output.query(&ServerStatus {
                target_id: target.id(),
                name,
                configured,
            })
        }
        McpCommand::Install {
            target,
            file,
            json_input,
            replace,
        } => {
            let target = McpConfigTarget::new(&target).map_err(config_error)?;
            let config = install_input(file.as_deref(), json_input)?;
            let changes = target.install(&config, replace).map_err(config_error)?;
            output.query(&InstallResult {
                target_id: target.id(),
                changes,
            })
        }
        McpCommand::Remove(args) => {
            let target = McpConfigTarget::new(&args.target).map_err(config_error)?;
            let name = args.name.trim();
            let removed = target.remove(name).map_err(config_error)?;
            output.query(&RemoveResult {
                target_id: target.id(),
                name,
                removed,
            })
        }
    }
}

fn config_error(error: McpConfigError) -> Failure {
    Failure::new(error.code(), error.to_string())
}

fn install_input(path: Option<&Path>, json_input: bool) -> Result<Value, Failure> {
    let stdin = io::stdin();
    if json_input || path == Some(Path::new("-")) {
        return read_json(stdin.lock());
    }
    if let Some(path) = path {
        let file = File::open(path).map_err(|error| {
            Failure::new(
                "invalid_request",
                format!("Could not open MCP input file: {error}"),
            )
        })?;
        return read_json(file);
    }
    if !stdin.is_terminal() {
        return Err(Failure::new(
            "invalid_request",
            "Pass --file <PATH> or --json-input when stdin is not a terminal",
        ));
    }
    interactive_input(&mut stdin.lock(), &mut io::stderr().lock())
}

fn read_json(input: impl Read) -> Result<Value, Failure> {
    let mut bytes = Vec::new();
    input
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            Failure::new(
                "invalid_request",
                format!("Could not read MCP input: {error}"),
            )
        })?;
    if bytes.len() as u64 > MAX_REQUEST_BYTES {
        return Err(Failure::new("invalid_request", "MCP input exceeds 1 MiB"));
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        Failure::new(
            "invalid_request",
            format!(
                "Invalid MCP JSON at line {}, column {}",
                error.line(),
                error.column()
            ),
        )
    })
}

fn interactive_input(input: &mut impl BufRead, prompts: &mut impl Write) -> Result<Value, Failure> {
    let name = ask(input, prompts, "MCP server name: ", |answer| {
        validate_mcp_server_name(answer)
            .map(str::to_owned)
            .map_err(|error| error.to_string())
    })?;
    let http = ask(
        input,
        prompts,
        "Connection type [http/stdio]: ",
        |answer| match answer.trim().to_ascii_lowercase().as_str() {
            "http" => Ok(true),
            "stdio" => Ok(false),
            _ => Err("Enter http or stdio".to_string()),
        },
    )?;
    let entry = if http {
        let url = ask(input, prompts, "Server URL: ", |answer| {
            let url = answer.trim();
            validate_mcp_http_url(url)
                .map(|()| url.to_owned())
                .map_err(|error| error.to_string())
        })?;
        json!({"url": url})
    } else {
        let command = ask(input, prompts, "Command: ", |answer| {
            let command = answer.trim();
            if command.is_empty() || command.contains('\0') {
                return Err("Enter a valid command".to_string());
            }
            Ok(command.to_owned())
        })?;
        let mut args = Vec::new();
        loop {
            let arg = ask(input, prompts, "Argument (Enter to finish): ", |answer| {
                if answer.contains('\0') {
                    return Err("Arguments cannot contain a NUL character".to_string());
                }
                Ok(answer.to_owned())
            })?;
            if arg.is_empty() {
                break;
            }
            args.push(arg);
        }
        json!({"command": command, "args": args})
    };
    Ok(json!({"mcpServers": { (name): entry }}))
}

fn ask<T>(
    input: &mut impl BufRead,
    prompts: &mut impl Write,
    prompt: &str,
    validate: impl Fn(&str) -> Result<T, String>,
) -> Result<T, Failure> {
    let mut answer = String::new();
    loop {
        write!(prompts, "{prompt}")
            .and_then(|()| prompts.flush())
            .map_err(Failure::output)?;
        answer.clear();
        let read = input.read_line(&mut answer).map_err(|error| {
            Failure::new(
                "input_unavailable",
                format!("Could not read MCP input: {error}"),
            )
        })?;
        if read == 0 {
            return Err(Failure::new("cancelled", "MCP setup was cancelled"));
        }
        match validate(answer.trim_end_matches(['\r', '\n'])) {
            Ok(value) => return Ok(value),
            Err(message) => writeln!(prompts, "{message}").map_err(Failure::output)?,
        }
    }
}

#[derive(Serialize)]
struct TargetList {
    targets: Vec<McpTarget>,
}

impl WriteText for TargetList {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        let rows: Vec<_> = self
            .targets
            .iter()
            .map(|target| {
                [
                    target.id,
                    target.name,
                    target.category,
                    if target.detected { "yes" } else { "no" },
                ]
            })
            .collect();
        write_table(output, ["ID", "NAME", "CATEGORY", "DETECTED"], &rows)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerStatus<'a> {
    target_id: &'a str,
    name: &'a str,
    configured: bool,
}

impl WriteText for ServerStatus<'_> {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        let status = if self.configured {
            "configured"
        } else {
            "missing"
        };
        write_table(
            output,
            ["TARGET ID", "NAME", "STATUS"],
            &[[self.target_id, self.name, status]],
        )
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InstallResult<'a> {
    target_id: &'a str,
    #[serde(flatten)]
    changes: McpInstallChanges,
}

impl WriteText for InstallResult<'_> {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        let rows: Vec<_> = [
            ("installed", &self.changes.installed),
            ("overwritten", &self.changes.overwritten),
            ("unchanged", &self.changes.unchanged),
        ]
        .into_iter()
        .flat_map(|(status, names)| {
            names
                .iter()
                .map(move |name| [self.target_id, name.as_str(), status])
        })
        .collect();
        write_table(output, ["TARGET ID", "NAME", "STATUS"], &rows)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoveResult<'a> {
    target_id: &'a str,
    name: &'a str,
    removed: bool,
}

impl WriteText for RemoveResult<'_> {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        let status = if self.removed { "removed" } else { "missing" };
        write_table(
            output,
            ["TARGET ID", "NAME", "STATUS"],
            &[[self.target_id, self.name, status]],
        )
    }
}
