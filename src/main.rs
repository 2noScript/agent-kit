mod chat;
mod chat_input;
mod cli;
mod discovery;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod mcp;
mod output;
mod protocol;
mod sessions;
mod steering;
mod storage;

use std::{io, process::ExitCode};

use clap::Parser;
use tokio::sync::watch;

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
                        let result = steering::send(&directory, &session_id, turn_id.as_deref(), prompt).await?;
                        return output.query(&result);
                    }
                    Some(ChatCommand::Answer { request_id, answer, .. }) => {
                        let (id, reply) = cli::answer_request(request_id, answer)?;
                        let result = chat_input::submit(&directory, id, reply)?;
                        return output.query(&result);
                    }
                    None => {}
                }
                let (stream, steerable) = (chat.stream, chat.steerable);
                let request = chat.request()?;
                let mode = chat::Mode {
                    stream: stream || steerable || request.interactive,
                    steerable,
                    interactive: request.interactive,
                };
                if mode.stream {
                    output.enable_text_stream();
                }
                let (stop, cancelled) = watch::channel(false);
                let signals = tokio::spawn(async move {
                    stop_signal().await;
                    let _ = stop.send(true);
                });
                let result = chat::run(&directory, request, &mut output, mode, cancelled).await;
                signals.abort();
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
                        let result = storage::queries::list_sessions(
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
                        let result = storage::queries::session_history(
                            &directory,
                            &session_id,
                            page.limit,
                            before_sequence,
                        )?;
                        output.query(&result)
                    }
                    SessionsCommand::Delete { session_id, yes } => {
                        let id = protocol::parse_session_id(&session_id)?;
                        if !storage::queries::has_session(&directory, id)? {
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
                                result = sessions::delete(&directory, id) => result?,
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
            let _ = output.event(Event::Failed {
                code: error.code,
                message: &error.message,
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
