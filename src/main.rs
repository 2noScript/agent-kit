mod chat_input;
mod cli;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod mcp;
mod output;
mod protocol;

use std::{env, io, process::ExitCode};

use agent_kit::{
    api::{self, discovery, Response},
    managed::{self, AgkitClient},
};
use clap::{error::ErrorKind, Parser};
use serde_json::json;

use cli::{
    ChatCommand, Cli, ClientsCommand, Command, ModelsCommand, ProvidersCommand, QuotaCommand,
    SessionsCommand,
};
use output::Output;
use protocol::{Event, Failure};

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().collect();
    let args = match Cli::try_parse_from(&arguments) {
        Ok(args) => args,
        Err(error) => {
            let json = arguments.iter().skip(1).take_while(|argument| *argument != "--")
                .any(|argument| argument == "--json");
            if json {
                return print_parse_response(error);
            }
            error.exit();
        }
    };
    let mut output = Output::new(io::stdout().lock(), args.json);
    let result = async {
        let directory = cli::data_dir(args.data_dir)?;
        let client_id = args.client_id.as_deref().unwrap_or(managed::LOCAL_CLIENT_ID);
        if !matches!(args.command, Command::Clients { command: ClientsCommand::Register }) {
            managed::require_client(&directory, client_id)?;
        }
        match args.command {
            Command::Clients { command: ClientsCommand::Register } => {
                output.query(&managed::register_client(&directory, client_id)?)
            }
            Command::Clients { command: ClientsCommand::Delete { yes } } => {
                let confirmed = if client_id == managed::LOCAL_CLIENT_ID || yes {
                    yes
                } else {
                    cli::confirm(
                        &format!("Permanently delete client {client_id}?"),
                        "Could not read client deletion confirmation",
                    )?
                };
                if !confirmed && client_id != managed::LOCAL_CLIENT_ID {
                    return output.query(&managed::ClientDeletion { client_id: client_id.to_owned(), deleted: false });
                }
                output.query(&managed::delete_client(&directory, client_id, confirmed)?)
            }
            Command::Chat(mut chat) => {
                match chat.command.take() {
                    Some(ChatCommand::Steer { session_id, turn_id, prompt }) => {
                        let result = managed::steer(&directory, client_id, &session_id, turn_id.as_deref(), prompt).await?;
                        return output.query(&result);
                    }
                    Some(ChatCommand::Answer { request_id, answer, .. }) => {
                        let (id, reply) = cli::answer_request(request_id, answer)?;
                        let result = managed::submit(&directory, client_id, id, reply)?;
                        return output.query(&result);
                    }
                    None => {}
                }
                let request = chat.request()?;
                if request.stream || request.steerable || request.interactive {
                    output.enable_text_stream();
                }
                let client = AgkitClient::from_client_path(directory.clone(), client_id.to_owned())?;
                let mut input = serde_json::to_value(request).map_err(Failure::storage)?;
                input["command"] = json!("chat");
                let turn = client.run(input);
                let stop_turn = turn.clone();
                let signals = tokio::spawn(async move {
                    stop_signal().await;
                    stop_turn.cancel();
                });
                let result = chat_input::consume(&directory, client_id, &turn, &mut output).await;
                signals.abort();
                if result.is_err() {
                    turn.cancel();
                    while turn.read_event().await.is_some() {}
                }
                result
            }
            Command::Providers {
                command: ProvidersCommand::List,
            } => output.query(&discovery::list_providers()?),
            Command::Providers {
                command: ProvidersCommand::Status { provider },
            } => output.query(&discovery::providers_status(provider).await?),
            Command::Providers {
                command: ProvidersCommand::Login { provider, yes },
            } => {
                let adapter = discovery::adapter_for(provider)?;
                let prompt = if yes {
                    None
                } else {
                    let readiness = adapter.inspect_readiness().await;
                    discovery::login_confirmation(adapter.display_name(), readiness.auth_state)
                };
                let confirmed = match prompt {
                    Some(prompt) => cli::confirm(&prompt, "Could not read login confirmation")?,
                    None => true,
                };
                let stdout = confirmed.then(|| discovery::login_stdout(args.json)).transpose()?;
                tokio::select! {
                    biased;
                    _ = stop_signal() => return Err(Failure::new("cancelled", "Login was cancelled")),
                    result = discovery::login(provider, adapter, stdout) => output.query(&result?),
                }
            }
            Command::Models {
                command: ModelsCommand::List { provider },
            } => output.query(&discovery::list_models(provider).await?),
            Command::Quota {
                command: QuotaCommand::Show { provider },
            } => output.query(&discovery::show_quota(provider).await?),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            Command::Mcp { command } => mcp::run(&directory, client_id, command, &mut output),
            Command::Sessions { command } => {
                match command {
                    SessionsCommand::List { page, cursor } => {
                        let result = managed::list_sessions(
                            &directory,
                            client_id,
                            page.limit,
                            cursor.as_deref(),
                        )?;
                        output.query(&result)
                    }
                    SessionsCommand::History {
                        session_id,
                        page,
                        before_sequence,
                    } => {
                        let result = managed::session_history(
                            &directory,
                            client_id,
                            &session_id,
                            page.limit,
                            before_sequence,
                        )?;
                        output.query(&result)
                    }
                    SessionsCommand::Delete { session_id, yes } => {
                        let id = api::session_to_delete(&directory, client_id, &session_id)?;
                        let confirmed = yes || cli::confirm(
                            &format!("Permanently delete session {id} and its linked provider sessions?"),
                            "Could not read deletion confirmation",
                        )?;
                        if confirmed {
                            tokio::select! {
                                biased;
                                _ = stop_signal() => return Err(Failure::new("cancelled", "Session deletion was cancelled")),
                                result = managed::delete_session(&directory, client_id, id) => result?,
                            }
                        }
                        output.query(&protocol::SessionDeletion { session_id: id.to_string(), deleted: confirmed })
                    }
                }
            }
        }
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = output.event(&Event::Failed {
                code: error.code.clone(),
                message: error.message,
            });
            ExitCode::from(if error.code == "cancelled" { 130 } else { 1 })
        }
    }
}

fn print_parse_response(error: clap::Error) -> ExitCode {
    let message = error.to_string();
    let (response, exit) = match error.kind() {
        ErrorKind::DisplayHelp => (Response::success(json!({"text": message})), 0),
        ErrorKind::DisplayVersion => (Response::success(json!({"version": env!("CARGO_PKG_VERSION")})), 0),
        _ => (Response::failure("invalid_request", message.trim_end()), 2),
    };
    if protocol::write_json_line(&mut io::stdout().lock(), &response).is_ok() {
        ExitCode::from(exit)
    } else {
        ExitCode::FAILURE
    }
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
