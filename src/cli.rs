use std::{
    env,
    fmt::Write as _,
    io::{self, IsTerminal, Read, Write as _},
    path::PathBuf,
};

use agent_kit::{managed, providers::types::ProviderAuthState};
use clap::{Arg, ArgAction, Args, Parser, Subcommand};
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::protocol::{ChatRequest, Failure, InputAnswerRequest, InputReply, Provider};

pub(crate) const MAX_REQUEST_BYTES: u64 = 1024 * 1024;

#[derive(Parser)]
#[command(
    name = "agkit",
    version,
    disable_version_flag = true,
    after_help = command_shortcuts(),
    arg(Arg::new("version")
        .short('v')
        .short_alias('V')
        .long("version")
        .action(ArgAction::Version)
        .help("Print version")),
    about = "Run a shared chat across local agent CLIs"
)]
pub struct Cli {
    /// Directory holding the SQLite store, locks and working directories.
    #[arg(long, global = true, value_name = "PATH")]
    pub data_dir: Option<PathBuf>,
    /// Print JSON results or JSONL events for chat.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

fn command_shortcuts() -> String {
    let root = Command::augment_subcommands(clap::Command::new("agkit"));
    let mut help = String::from("Command shortcuts:\n");
    for command in root.get_subcommands() {
        let Some(short) = command.get_visible_aliases().next() else {
            continue;
        };
        let name = command.get_name();
        if !command.has_subcommands() || command.get_positionals().next().is_some() {
            let full = format!("agkit {name}");
            writeln!(help, "  {full:<24} agkit {short}").unwrap();
        }
        for subcommand in command.get_subcommands() {
            if let Some(sub_short) = subcommand.get_visible_aliases().next() {
                let full = format!("agkit {name} {}", subcommand.get_name());
                writeln!(help, "  {full:<24} agkit {short} {sub_short}").unwrap();
            }
        }
    }
    help
}

#[derive(Subcommand)]
pub enum Command {
    /// Run one turn. With no arguments, read the request as JSON from stdin.
    #[command(
        visible_alias = "c",
        override_usage = "agkit chat [OPTIONS] --provider <PROVIDER> --model <MODEL> <PROMPT>\n       agkit chat [OPTIONS] < request.json\n       agkit chat steer --session-id <ID> [--turn-id <ID>] <PROMPT>\n       agkit chat answer --request-id <ID> <ANSWER>\n       agkit chat answer [--request-id <ID>] --stdin"
    )]
    Chat(ChatArgs),
    /// Discover providers supported by chat.
    #[command(visible_alias = "p")]
    Providers {
        #[command(subcommand)]
        command: ProvidersCommand,
    },
    /// Discover models for a provider.
    #[command(visible_alias = "m")]
    Models {
        #[command(subcommand)]
        command: ModelsCommand,
    },
    /// Read provider quota or usage.
    #[command(visible_alias = "q")]
    Quota {
        #[command(subcommand)]
        command: QuotaCommand,
    },
    /// Manage MCP server registrations in local clients.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[command(visible_alias = "mc")]
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },
    /// Read sessions and chat history.
    #[command(visible_alias = "s")]
    Sessions {
        #[command(subcommand)]
        command: SessionsCommand,
    },
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Subcommand)]
pub enum McpCommand {
    /// List supported MCP targets and local detection status.
    #[command(visible_alias = "l")]
    List,
    /// Check whether an MCP server is registered in the target configuration.
    #[command(visible_alias = "s")]
    Status(McpServerArgs),
    /// Register MCP servers from a file, JSON stdin, or interactive prompts.
    #[command(visible_alias = "i")]
    Install {
        /// MCP client ID from `agkit mcp list`.
        #[arg(short = 't', long, value_name = "ID")]
        target: String,
        /// Read a .mcp.json file. Use - to read JSON from stdin.
        #[arg(short = 'f', long, value_name = "PATH", conflicts_with = "json_input")]
        file: Option<PathBuf>,
        /// Read one JSON configuration from stdin.
        #[arg(long)]
        json_input: bool,
        /// Replace an existing server when its configuration differs.
        #[arg(long)]
        replace: bool,
    },
    /// Remove a named MCP server from the target configuration.
    #[command(visible_alias = "r")]
    Remove(McpServerArgs),
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Args)]
pub struct McpServerArgs {
    /// MCP client ID from `agkit mcp list`.
    #[arg(short = 't', long, value_name = "ID")]
    pub target: String,
    /// Name of the MCP server in the client configuration.
    #[arg(short = 'n', long)]
    pub name: String,
}

#[derive(Subcommand)]
pub enum ProvidersCommand {
    /// List the providers supported by this binary.
    #[command(visible_alias = "l")]
    List,
    /// Check installation and sign-in state.
    #[command(visible_alias = "s")]
    Status {
        /// Restrict the result to one provider.
        #[arg(short = 'p', long)]
        provider: Option<Provider>,
    },
    /// Start the provider's interactive sign-in.
    #[command(visible_alias = "log")]
    Login {
        /// Provider to sign in to.
        #[arg(short = 'p', long)]
        provider: Provider,
        /// Proceed with sign-in without asking for confirmation.
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

pub fn confirm_login(name: &str, auth_state: Option<ProviderAuthState>) -> Result<bool, Failure> {
    let question = match auth_state {
        Some(ProviderAuthState::Ready) => {
            format!("{name} already has credentials. Sign in again and possibly replace them?")
        }
        Some(ProviderAuthState::Unavailable) | None => {
            format!("{name} sign-in state is unverified. Sign in and possibly replace existing credentials?")
        }
        Some(
            ProviderAuthState::NotInstalled
            | ProviderAuthState::NotAuthenticated
            | ProviderAuthState::NeedsApiKey,
        ) => return Ok(true),
    };

    confirm(&question, "Could not read login confirmation")
}

pub fn confirm(question: &str, input_error: &str) -> Result<bool, Failure> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Err(Failure::new(
            "confirmation_required",
            format!("{question} Pass --yes to confirm without a terminal."),
        ));
    }

    let mut stderr = io::stderr().lock();
    let mut response = String::new();
    loop {
        write!(stderr, "{question} [y/N] ")
            .and_then(|()| stderr.flush())
            .map_err(Failure::output)?;
        response.clear();
        stdin
            .read_line(&mut response)
            .map_err(|_| Failure::new("input_unavailable", input_error))?;
        match response.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "" | "n" | "no" => return Ok(false),
            _ => continue,
        }
    }
}

#[derive(Subcommand)]
pub enum QuotaCommand {
    /// Show quota or available usage data for one provider.
    #[command(visible_alias = "s")]
    Show {
        /// Provider whose quota or usage should be read.
        #[arg(short = 'p', long)]
        provider: Provider,
    },
}

#[derive(Subcommand)]
pub enum ModelsCommand {
    /// List selectable models for a provider.
    #[command(visible_alias = "l")]
    List {
        /// Provider whose models should be listed.
        #[arg(short = 'p', long)]
        provider: Provider,
    },
}

#[derive(Subcommand)]
pub enum SessionsCommand {
    /// List sessions by creation time, newest first.
    #[command(visible_alias = "l")]
    List {
        #[command(flatten)]
        page: PageArgs,
        /// Cursor returned by the previous page.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// List finished turns in a session, newest first.
    #[command(visible_alias = "hist")]
    History {
        /// Session ID returned by chat.
        #[arg(long)]
        session_id: String,
        #[command(flatten)]
        page: PageArgs,
        /// Return only turns with a lower sequence number.
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        before_sequence: Option<i64>,
    },
    /// Delete a session and its linked provider sessions.
    #[command(visible_alias = "d")]
    Delete {
        /// Session ID returned by chat.
        #[arg(long)]
        session_id: String,
        /// Confirm deletion without prompting.
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

#[derive(Args)]
pub struct PageArgs {
    /// Maximum number of results to return.
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..=100))]
    pub limit: u16,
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
    /// Reasoning effort for this turn. Uses the lowest known level if omitted.
    #[arg(long, requires = "provider")]
    effort: Option<String>,
    /// Stream answer text as it arrives from the provider.
    #[arg(long)]
    pub stream: bool,
    /// Stream and allow steering from another agkit process.
    #[arg(long)]
    pub steerable: bool,
    /// Stream and allow the provider to ask for user input.
    #[arg(long)]
    interactive: bool,
    #[arg(requires = "provider")]
    prompt: Option<String>,
    #[command(subcommand)]
    pub command: Option<ChatCommand>,
}

#[derive(Subcommand)]
pub enum ChatCommand {
    /// Send an instruction to the active turn.
    #[command(visible_alias = "st")]
    Steer {
        #[arg(long)]
        session_id: String,
        /// Require this exact active turn ID from the started event.
        #[arg(long)]
        turn_id: Option<String>,
        prompt: String,
    },
    /// Answer a pending input request from an interactive turn.
    #[command(
        visible_alias = "a",
        override_usage = "agkit chat answer [OPTIONS] --request-id <ID> <ANSWER>\n       agkit chat answer [OPTIONS] [--request-id <ID>] --stdin"
    )]
    Answer {
        /// Request ID from input_required. May be supplied in JSON with --stdin.
        #[arg(long, required_unless_present = "stdin")]
        request_id: Option<String>,
        /// Read a JSON object with requestId and answers from stdin.
        #[arg(long, conflicts_with = "answer")]
        stdin: bool,
        /// Answer to a single question.
        #[arg(required_unless_present = "stdin")]
        answer: Option<String>,
    },
}

impl ChatArgs {
    pub fn request(self) -> Result<managed::ChatRequest, Failure> {
        let request = if let (Some(provider_id), Some(model), Some(prompt)) =
            (self.provider, self.model, self.prompt)
        {
            ChatRequest {
                session_id: self.session_id,
                provider_id,
                model: Some(model),
                effort: self.effort,
                prompt,
                interactive: self.interactive,
            }
        } else {
            read_json(
                "chat request",
                "Send a JSON request through stdin or pass --provider, --model and a prompt",
            )?
        };
        Ok(managed::ChatRequest {
            session_id: request.session_id,
            provider_id: request.provider_id.managed(),
            model: request.model,
            effort: request.effort,
            prompt: request.prompt,
            stream: self.stream,
            steerable: self.steerable,
            interactive: request.interactive || self.interactive,
        })
    }
}

pub fn answer_request(
    request_id: Option<String>,
    answer: Option<String>,
) -> Result<(Uuid, InputReply), Failure> {
    let (id, reply) = match answer {
        Some(answer) => (request_id, InputReply::Text(answer)),
        None => {
            let request: InputAnswerRequest = read_json("chat answer", "Pipe the JSON answer to --stdin")?;
            if request_id.is_some() && request.request_id.is_some() {
                return Err(Failure::new(
                    "invalid_request",
                    "Supply the request ID in either --request-id or JSON requestId",
                ));
            }
            (request_id.or(request.request_id), InputReply::Answers(request.answers))
        }
    };
    let id = id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| Failure::new("invalid_request", "Expected a request ID from input_required"))?;
    Ok((id, reply))
}

fn read_json<T: DeserializeOwned>(label: &str, terminal_message: &str) -> Result<T, Failure> {
    if io::stdin().is_terminal() {
        return Err(Failure::new("invalid_request", terminal_message));
    }
    let mut request = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_end(&mut request)
        .map_err(|_| Failure::new("invalid_request", "Could not read JSON from stdin"))?;
    if request.len() as u64 > MAX_REQUEST_BYTES {
        return Err(Failure::new("invalid_request", "JSON request exceeds 1 MiB"));
    }
    serde_json::from_slice(&request).map_err(|err| {
        Failure::new(
            "invalid_request",
            format!("Invalid {label} at line {}, column {}", err.line(), err.column()),
        )
    })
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
