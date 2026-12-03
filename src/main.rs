mod chat;
mod cli;
mod discovery;
mod output;
mod protocol;
mod storage;

use std::{io, process::ExitCode};

use clap::Parser;
use tokio::sync::watch;

use cli::{Cli, Command, ModelsCommand, ProvidersCommand, SessionsCommand};
use output::Output;
use protocol::Event;

#[tokio::main]
async fn main() -> ExitCode {
    let args = Cli::parse();
    let mut output = Output::new(io::stdout().lock(), args.json);
    let result = async {
        match args.command {
            Command::Chat(chat) => {
                let request = chat.request()?;
                let directory = cli::data_dir(args.data_dir)?;
                let (stop, cancelled) = watch::channel(false);
                let signals = tokio::spawn(async move {
                    stop_signal().await;
                    let _ = stop.send(true);
                });
                let result = chat::run(&directory, request, &mut output, cancelled).await;
                signals.abort();
                result
            }
            Command::Providers {
                command: ProvidersCommand::List,
            } => output.query(&discovery::list_providers()?),
            Command::Models {
                command: ModelsCommand::List { provider },
            } => output.query(&discovery::list_models(provider).await?),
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
