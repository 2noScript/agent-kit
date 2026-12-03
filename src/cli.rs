use std::{
    env,
    io::{self, IsTerminal, Read},
    path::PathBuf,
};

use clap::{Arg, ArgAction, Args, Parser, Subcommand};

use crate::protocol::{ChatRequest, Failure, Provider};

const MAX_REQUEST_BYTES: u64 = 1024 * 1024;

#[derive(Parser)]
#[command(
    name = "agkit",
    version,
    disable_version_flag = true,
    arg(Arg::new("version")
        .short('V')
        .visible_short_alias('v')
        .long("version")
        .action(ArgAction::Version)
        .help("Print version")),
    about = "Run a shared chat across local agent CLIs"
)]
pub struct Cli {
    /// Directory holding the SQLite store, locks and working directories.
    #[arg(long, global = true, value_name = "PATH")]
    pub data_dir: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Run one turn. With no arguments, read the request as JSON from stdin.
    #[command(
        override_usage = "agkit chat [OPTIONS] --provider <PROVIDER> --model <MODEL> <PROMPT>\n       agkit chat [--data-dir <PATH>] < request.json"
    )]
    Chat(ChatArgs),
}

#[derive(Args)]
pub struct ChatArgs {
    /// Provider to use for this turn.
    #[arg(short = 'p', long, requires_all = ["model", "prompt"])]
    provider: Option<Provider>,
    #[arg(long, requires = "provider")]
    session_id: Option<String>,
    /// Model ID to use with the selected provider.
    #[arg(short = 'm', long, requires = "provider")]
    model: Option<String>,
    #[arg(long, requires = "provider")]
    effort: Option<String>,
    #[arg(requires = "provider")]
    prompt: Option<String>,
}

impl ChatArgs {
    pub fn request(self) -> Result<ChatRequest, Failure> {
        if let (Some(provider_id), Some(model), Some(prompt)) =
            (self.provider, self.model, self.prompt)
        {
            return Ok(ChatRequest {
                session_id: self.session_id,
                provider_id,
                model: Some(model),
                effort: self.effort,
                prompt,
            });
        }
        if io::stdin().is_terminal() {
            return Err(Failure::new(
                "invalid_request",
                "Send a JSON request through stdin or pass --provider, --model and a prompt",
            ));
        }
        let mut request = Vec::new();
        io::stdin()
            .lock()
            .take(MAX_REQUEST_BYTES + 1)
            .read_to_end(&mut request)
            .map_err(|_| Failure::new("invalid_request", "Could not read JSON from stdin"))?;
        if request.len() as u64 > MAX_REQUEST_BYTES {
            return Err(Failure::new(
                "invalid_request",
                "JSON request exceeds 1 MiB",
            ));
        }
        serde_json::from_slice(&request).map_err(|err| {
            Failure::new(
                "invalid_request",
                format!(
                    "Invalid chat request at line {}, column {}",
                    err.line(),
                    err.column()
                ),
            )
        })
    }
}

pub fn data_dir(explicit: Option<PathBuf>) -> Result<PathBuf, Failure> {
    if let Some(path) = explicit {
        return if path.as_os_str().is_empty() {
            Err(Failure::new(
                "invalid_request",
                "--data-dir cannot be empty",
            ))
        } else {
            Ok(path)
        };
    }
    #[cfg(target_os = "windows")]
    let root = env_path("LOCALAPPDATA");
    #[cfg(target_os = "macos")]
    let root = env_path("HOME").map(|p| p.join("Library/Application Support"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let root =
        env_path("XDG_DATA_HOME").or_else(|| env_path("HOME").map(|p| p.join(".local/share")));
    root.map(|p| p.join("agkit")).ok_or_else(|| {
        Failure::new(
            "storage_error",
            "Cannot locate a default agkit data directory; pass --data-dir",
        )
    })
}

pub fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}
