mod chat;
mod cli;
mod protocol;
mod storage;

use std::{io, process::ExitCode};

use clap::Parser;
use tokio::sync::watch;

use cli::{Cli, Command};
use protocol::{write_event, Event};

#[tokio::main]
async fn main() -> ExitCode {
    let args = Cli::parse();
    let mut output = io::stdout().lock();
    let result = match args.command {
        Command::Chat(chat) => {
            async {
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
            .await
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = write_event(
                &mut output,
                Event::Failed {
                    code: error.code,
                    message: &error.message,
                },
            );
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
