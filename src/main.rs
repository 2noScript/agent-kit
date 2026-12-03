mod chat_input;
mod cli;
mod discovery;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod mcp;
mod output;
mod protocol;

use std::{io, process::ExitCode};

use agent_kit::managed::{self, ManagedClient};
use clap::Parser;

use cli::{
    ChatCommand, Cli, Command, ModelsCommand, ProvidersCommand, QuotaCommand, SessionsCommand,
};
use output::Output;
use protocol::{Event, Failure, LoginResult};

#[tokio::main]
async fn main() -> ExitCode {
    let args = Cli::parse();
    let mut output = Output::new(io::stdout().lock(), args.json);
    let result = async {
        match args.command {
            Command::Chat(mut chat) => {
                let directory = cli::data_dir(args.data_dir)?;
                match chat.command.take() {
                    Some(ChatCommand::Steer { session_id, turn_id, prompt }) => {
                        let result = managed::steer(&directory, &session_id, turn_id.as_deref(), prompt).await?;
                        return output.query(&result);
                    }
                    Some(ChatCommand::Answer { request_id, answer, .. }) => {
                        let (id, reply) = cli::answer_request(request_id, answer)?;
                        let result = managed::submit(&directory, id, reply)?;
                        return output.query(&result);
                    }
                    None => {}
                }
                let request = chat.request()?;
                if request.stream || request.steerable || request.interactive {
                    output.enable_text_stream();
                }
                let client = ManagedClient::from_path(directory.clone())?;
                let turn = client.start_chat(request)?;
                let stop_turn = turn.clone();
                let signals = tokio::spawn(async move {
                    stop_signal().await;
                    stop_turn.cancel();
                });
                let result = chat_input::consume(&directory, &turn, &mut output).await;
                signals.abort();
                if result.is_err() {
                    turn.cancel();
                    while turn.next_event().await.is_some() {}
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
                let name = adapter.display_name();
                let confirmed = yes
                    || cli::confirm_login(name, adapter.inspect_readiness().await.auth_state)?;
                if confirmed {
                    let child_stdout = output.login_stdout()?;
                    tokio::select! {
                        biased;
                        _ = stop_signal() => return Err(Failure::new("cancelled", "Login was cancelled")),
                        result = adapter.login(child_stdout) => result.map_err(Failure::login)?,
                    }
                }
                output.query(&LoginResult {
                    provider_id: provider,
                    name,
                    completed: confirmed,
                })
            }
            Command::Models {
                command: ModelsCommand::List { provider },
            } => output.query(&discovery::list_models(provider).await?),
            Command::Quota {
                command: QuotaCommand::Show { provider },
            } => output.query(&discovery::show_quota(provider).await?),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            Command::Mcp { command } => mcp::run(command, &mut output),
            Command::Sessions { command } => {
                let directory = cli::data_dir(args.data_dir)?;
                match command {
                    SessionsCommand::List { page, cursor } => {
                        let result = managed::list_sessions(
                            &directory,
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
                            &session_id,
                            page.limit,
                            before_sequence,
                        )?;
                        output.query(&result)
                    }
                    SessionsCommand::Delete { session_id, yes } => {
                        let id = protocol::parse_session_id(&session_id)?;
                        if !managed::has_session(&directory, id)? {
                            return Err(Failure::unknown_session());
                        }
                        let confirmed = yes || cli::confirm(
                            &format!("Permanently delete session {id} and its linked provider sessions?"),
                            "Could not read deletion confirmation",
                        )?;
                        if confirmed {
                            tokio::select! {
                                biased;
                                _ = stop_signal() => return Err(Failure::new("cancelled", "Session deletion was cancelled")),
                                result = managed::delete_session(&directory, id) => result?,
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
