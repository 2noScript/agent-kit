use std::env;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

/// Keep the native CLI alive when Ctrl+C tells Agent Kit to interrupt the turn.
pub(super) fn separate_cli_process_group(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    command
}

/// Give the native interrupt a chance to complete before dropping the local CLI.
pub(super) async fn finish_cli_cancel(
    provider: &str,
    interrupt: impl Future<Output = Result<(), crate::AgentError>>,
) -> crate::AgentError {
    let message = match tokio::time::timeout(Duration::from_secs(3), interrupt).await {
        Ok(Ok(())) => "The provider confirmed cancellation",
        Ok(Err(_)) | Err(_) => "Cancellation was not confirmed before stopping the local CLI",
    };
    crate::AgentError::cancelled(message).with_provider(provider)
}

pub fn resolve_cli_binary(provider_id: &str) -> Option<PathBuf> {
    let spec = crate::catalog::cli_provider(provider_id);
    let extra: Vec<&str> = spec.extra_dirs.iter().map(String::as_str).collect();
    resolve_binary(&spec.binary, &extra)
}

/// Resolve a CLI binary from PATH and standard user install locations.
///
/// Desktop GUI apps on macOS/Linux often inherit a minimal PATH, so we also check
/// Homebrew, npm global, cargo, and agent-specific directories.
pub fn resolve_binary(binary_name: &str, extra_dirs: &[&str]) -> Option<PathBuf> {
    if binary_name.trim().is_empty() {
        return None;
    }

    let candidate_names = executable_names(binary_name);

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            for name in &candidate_names {
                let candidate = dir.join(name);
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from);

    let mut fallback_dirs: Vec<PathBuf> = extra_dirs
        .iter()
        .filter_map(|raw| expand_tilde(raw, home.as_deref()))
        .collect();

    if let Some(ref h) = home {
        fallback_dirs.push(h.join(".local/bin"));
        fallback_dirs.push(h.join(".npm-global/bin"));
        fallback_dirs.push(h.join(".cargo/bin"));
        fallback_dirs.push(h.join(".bun/bin"));
    }

    if !cfg!(target_os = "windows") {
        fallback_dirs.push(PathBuf::from("/opt/homebrew/bin"));
        fallback_dirs.push(PathBuf::from("/usr/local/bin"));
        fallback_dirs.push(PathBuf::from("/usr/bin"));
    }

    for dir in fallback_dirs {
        for name in &candidate_names {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

fn executable_names(binary_name: &str) -> Vec<String> {
    if cfg!(target_os = "windows") && !binary_name.ends_with(".exe") {
        vec![
            format!("{binary_name}.exe"),
            format!("{binary_name}.cmd"),
            binary_name.to_string(),
        ]
    } else {
        vec![binary_name.to_string()]
    }
}

fn expand_tilde(raw: &str, home: Option<&Path>) -> Option<PathBuf> {
    if let Some(rest) = raw.strip_prefix("~/") {
        home.map(|h| h.join(rest))
    } else {
        Some(PathBuf::from(raw))
    }
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Build a `PATH` string that preserves both the current env PATH and common user bin folders
/// so child CLIs launched from a GUI bundle can locate node/python/mcp helpers.
pub fn augmented_path_env() -> String {
    let mut parts: Vec<PathBuf> = env::var_os("PATH")
        .map(|v| env::split_paths(&v).collect())
        .unwrap_or_default();

    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    if let Some(ref h) = home {
        for rel in [".local/bin", ".npm-global/bin", ".cargo/bin", ".bun/bin"] {
            let p = h.join(rel);
            if !parts.contains(&p) {
                parts.push(p);
            }
        }
    }
    if !cfg!(target_os = "windows") {
        for sys in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let p = PathBuf::from(sys);
            if !parts.contains(&p) {
                parts.push(p);
            }
        }
    }
    env::join_paths(parts)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Run a short status probe command with a strict timeout.
pub async fn run_probe_command(
    binary: &Path,
    args: &[&str],
    timeout_dur: Duration,
) -> Result<Output, String> {
    let mut cmd = Command::new(binary);
    cmd.args(args);
    run_cli_capture(cmd, timeout_dur).await
}

pub(super) async fn run_cli_capture(
    mut cmd: Command,
    timeout_dur: Duration,
) -> Result<Output, String> {
    let binary = PathBuf::from(cmd.as_std().get_program());
    cmd.env("PATH", augmented_path_env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    tokio::time::timeout(timeout_dur, cmd.output())
        .await
        .map_err(|_| format!("Timed out probing {}", binary.display()))?
        .map_err(|e| format!("Failed to run {}: {e}", binary.display()))
}

/// Let the native provider own the login exchange and its credential store.
pub(super) async fn run_cli_login(
    provider_id: &str,
    args: &[&str],
    stdout: Stdio,
) -> Result<(), crate::AgentError> {
    use crate::AgentError;

    let binary = resolve_cli_binary(provider_id)
        .ok_or_else(|| AgentError::not_installed(provider_id, "The provider CLI is not installed"))?;
    let status = Command::new(binary)
        .args(args)
        .env("PATH", augmented_path_env())
        .stdin(Stdio::inherit())
        .stdout(stdout)
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|error| AgentError::from_cli_message(provider_id, &error.to_string()))?;
    if status.success() {
        return Ok(());
    }

    let code = status.code();
    #[cfg(unix)]
    let code = {
        use std::os::unix::process::ExitStatusExt;
        code.or_else(|| status.signal().map(|signal| 128 + signal))
    };
    if code == Some(130) {
        return Err(AgentError::cancelled("Login was cancelled").with_provider(provider_id));
    }
    Err(AgentError::authentication(
        provider_id,
        format!("Provider login exited with {status}"),
    ))
}

/// Spawn a streaming CLI process, invoke `on_line` for each line of stdout, and terminate
/// the child process promptly when `cancel` turns true.
pub async fn run_streaming_cli<F>(
    mut cmd: Command,
    mut cancel: watch::Receiver<bool>,
    mut on_line: F,
) -> Result<(), String>
where
    F: FnMut(&str) + Send,
{
    if *cancel.borrow() {
        return Err("Turn cancelled before launch".to_string());
    }

    if let Some(cwd) = cmd.as_std().get_current_dir() {
        std::fs::create_dir_all(cwd).map_err(|e| {
            format!("Failed to prepare agent working directory {}: {e}", cwd.display())
        })?;
    }

    let mut path_env = augmented_path_env();
    let program_path = PathBuf::from(cmd.as_std().get_program());
    if let Some(parent) = program_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let mut parts: Vec<PathBuf> = vec![parent.to_path_buf()];
        parts.extend(env::split_paths(&path_env));
        if let Ok(joined) = env::join_paths(parts) {
            path_env = joined.to_string_lossy().into_owned();
        }
    }

    cmd.env("PATH", path_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let program_display = program_path.display().to_string();
    let cwd_display = cmd
        .as_std()
        .get_current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<inherit>".to_string());

    let mut child = cmd.spawn().map_err(|e| {
        format!("Failed to spawn agent CLI `{program_display}` (cwd: {cwd_display}): {e}")
    })?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Agent CLI stdout pipe missing".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Agent CLI stderr pipe missing".to_string())?;

    let stderr_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        let mut collected = Vec::new();
        while let Ok(Some(line)) = reader.next_line().await {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                collected.push(trimmed.to_string());
                if collected.len() > 25 {
                    collected.remove(0);
                }
            }
        }
        collected.join("\n")
    });

    let mut stdout_lines = BufReader::new(stdout).lines();

    loop {
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_ok() && *cancel.borrow() {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    let _ = stderr_task.await;
                    return Err("Stopped by user".to_string());
                }
            }
            next = stdout_lines.next_line() => {
                match next {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            on_line(trimmed);
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        let _ = stderr_task.await;
                        return Err(format!("Failed reading agent CLI output: {e}"));
                    }
                }
            }
        }
    }

    let status = child
        .wait()
        .await
        .map_err(|e| format!("Failed waiting for agent CLI exit: {e}"))?;
    let stderr_tail = stderr_task.await.unwrap_or_default();

    if !status.success() {
        let code = status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string());
        if stderr_tail.is_empty() {
            return Err(format!("Agent CLI exited with status {code}"));
        }
        return Err(format!(
            "Agent CLI exited with status {code}: {stderr_tail}"
        ));
    }

    Ok(())
}

/// Resolves a CLI binary for `execute_turn`, emitting a structured `Failed` stream event
/// when missing instead of silently failing without informing stream subscribers.
pub fn require_cli_binary_for_turn(
    provider_id: &str,
    label: &str,
    events: &tokio::sync::mpsc::UnboundedSender<crate::providers::types::AgentStreamEvent>,
) -> Result<PathBuf, crate::error::AgentError> {
    let spec = crate::catalog::cli_provider(provider_id);
    match resolve_cli_binary(provider_id) {
        Some(path) => Ok(path),
        None => {
            let err = crate::error::AgentError::not_installed(
                provider_id,
                format!("{label} is not installed. Run `{}` first.", spec.install_command),
            );
            let _ = events.send(crate::providers::types::AgentStreamEvent::failed(&err));
            Err(err)
        }
    }
}

/// Normalizes a CLI turn failure into an `AgentError`, emits `QuotaUpdated` when applicable,
/// emits `AgentStreamEvent::Failed`, and returns `Err(err)`.
pub fn fail_cli_turn(
    provider_id: &str,
    model_id: Option<&str>,
    raw_err: &str,
    events: &tokio::sync::mpsc::UnboundedSender<crate::providers::types::AgentStreamEvent>,
) -> Result<(), crate::error::AgentError> {
    let err = crate::error::AgentError::from_cli_message(provider_id, raw_err);
    if let Some(snap) = crate::providers::types::detect_quota_exhaustion_snapshot(
        provider_id,
        model_id,
        "cli_stream",
        &err.message,
    ) {
        let _ = events.send(crate::providers::types::AgentStreamEvent::QuotaUpdated { quota: snap });
    }
    let _ = events.send(crate::providers::types::AgentStreamEvent::failed(&err));
    Err(err)
}

/// Truncate noisy tool output for clean UI step summaries.
pub fn compact_summary(raw: &str, max_chars: usize) -> String {
    let single_line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = single_line.chars().count();
    if count <= max_chars {
        single_line
    } else {
        let prefix: String = single_line.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_streaming_cli_creates_missing_working_directory() {
        let base = std::env::temp_dir().join(format!("ub_cli_cwd_{}", std::process::id()));
        let nested = base.join("nested").join("workspace");
        let _ = std::fs::remove_dir_all(&base);

        let mut cmd = Command::new("/bin/echo");
        cmd.current_dir(&nested).arg("ok-from-cli");
        let (_tx, rx) = watch::channel(false);
        let mut lines = Vec::new();
        run_streaming_cli(cmd, rx, |line| lines.push(line.to_string()))
            .await
            .expect("spawn should create missing cwd");

        assert!(nested.is_dir());
        assert_eq!(lines, vec!["ok-from-cli".to_string()]);
        let _ = std::fs::remove_dir_all(&base);
    }
}
