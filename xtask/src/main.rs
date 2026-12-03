mod fixture;
mod sdk;
mod smoke;

use std::{
    error::Error,
    path::Path,
    process::{Command, ExitCode, Stdio},
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

fn main() -> ExitCode {
    let is_fixture = std::env::args_os()
        .next()
        .as_deref()
        .and_then(|name| Path::new(name).file_stem())
        .is_some_and(|name| name.eq_ignore_ascii_case("codex"));
    let result = if is_fixture {
        fixture::run()
    } else {
        sdk::run()
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: &mut Command) -> Result {
    let status = command.stdin(Stdio::null()).status()?;
    if !status.success() {
        return Err(format!(
            "{} exited with {status}",
            command.get_program().to_string_lossy()
        )
        .into());
    }
    Ok(())
}

fn capture(command: &mut Command) -> Result<String> {
    let output = command.stdin(Stdio::null()).output()?;
    if !output.status.success() {
        return Err(format!("{command:?}: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn python() -> Command {
    Command::new(std::env::var_os("AGKIT_SDK_PYTHON").unwrap_or_else(|| {
        if cfg!(windows) {
            "python".into()
        } else {
            "python3".into()
        }
    }))
}

fn npm() -> Command {
    Command::new(if cfg!(windows) { "npm.cmd" } else { "npm" })
}
