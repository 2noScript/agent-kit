#![cfg(unix)]

use std::{
    fs,
    io::Write,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use rusqlite::Connection;
use serde_json::{json, Value};
use uuid::Uuid;

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("agkit-test-{}", Uuid::new_v4()));
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/provider-cli");
        for name in ["codex", "opencode", "agy"] {
            symlink(&fake, bin.join(name)).unwrap();
        }
        Self { root }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agkit"));
        let path = std::env::join_paths(std::iter::once(self.root.join("bin")).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        cmd.arg("--data-dir")
            .arg(self.root.join("data"))
            .env("HOME", &self.root)
            .env_remove("CODEX_HOME")
            .env_remove("XDG_DATA_HOME")
            .env("PATH", path)
            .env("AGKIT_CAPTURE", self.root.join("capture.tsv"));
        cmd
    }

    fn start(&self, request: Value, mode: &str) -> Child {
        let mut child = self
            .command()
            .arg("chat")
            .env("AGKIT_FIXTURE_MODE", mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        serde_json::to_writer(&mut stdin, &request).unwrap();
        stdin.flush().unwrap();
        child
    }

    fn chat(&self, request: Value, mode: &str) -> Output {
        self.start(request, mode).wait_with_output().unwrap()
    }

    fn audit(&self) -> Vec<(String, String, String, Value)> {
        fs::read_to_string(self.root.join("capture.tsv"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let parts: Vec<_> = line.splitn(4, '\t').collect();
                (
                    parts[0].into(),
                    parts[1].into(),
                    parts[2].into(),
                    serde_json::from_str(parts[3]).unwrap(),
                )
            })
            .collect()
    }

    fn database(&self) -> Connection {
        Connection::open(self.root.join("data/agkit.sqlite3")).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn terminal(output: Output, success: bool) -> Value {
    assert_eq!(
        output.status.success(),
        success,
        "stderr: {} stdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let events: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event["type"].as_str(), Some("completed" | "failed")))
            .count(),
        1
    );
    events.last().unwrap().clone()
}

fn request(id: Option<&str>, provider: &str, model: &str, prompt: &str) -> Value {
    json!({"sessionId": id, "providerId": provider, "model": model, "prompt": prompt})
}

#[test]
fn documents_cli_and_validates_requests_before_running_providers() {
    let f = Fixture::new();
    for flag in ["-h", "--help"] {
        let output = f.command().arg(flag).output().unwrap();
        assert!(output.status.success(), "{flag}");
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains("-v, --version"), "{help}");
    }
    let version = format!("agkit {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["-v", "-V", "--version"] {
        let output = f.command().arg(flag).output().unwrap();
        assert!(output.status.success(), "{flag}");
        assert_eq!(output.stdout, version.as_bytes(), "{flag}");
        assert!(output.stderr.is_empty(), "{flag}");
    }
    let help = f.command().args(["chat", "-h"]).output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("-p, --provider <PROVIDER>"));
    assert!(help.contains("-m, --model <MODEL>"));

    for (args, expected) in [
        (&["--wrong"][..], "--wrong"),
        (&["--provider", "codex", "hello"][..], "--model"),
        (&["-m", "model-a", "hello"][..], "--provider"),
        (&["-p", "codex", "-m", "model-a"][..], "<PROMPT>"),
    ] {
        let bad = f.command().arg("chat").args(args).output().unwrap();
        assert_eq!(bad.status.code(), Some(2));
        assert!(bad.stdout.is_empty());
        let stderr = String::from_utf8(bad.stderr).unwrap();
        let error = stderr.split("\n\nUsage:").next().unwrap();
        assert!(error.contains(expected), "{stderr}");
    }
    assert_eq!(
        terminal(
            f.chat(request(None, "not-a-provider", "m", "hello"), ""),
            false
        )["code"],
        "invalid_request"
    );
    assert_eq!(
        terminal(
            f.chat(request(Some("thread-fixture"), "codex", "m", "hello"), ""),
            false
        )["code"],
        "unknown_session"
    );
    assert!(f.audit().is_empty());
}

#[test]
fn accepts_long_and_short_chat_flags_and_stdin_without_model() {
    let f = Fixture::new();
    for (provider_flag, model_flag, model) in [
        ("--provider", "--model", "model-a"),
        ("-p", "-m", "model-b"),
    ] {
        let output = f
            .command()
            .args(["chat", provider_flag, "codex", model_flag, model, "hello"])
            .output()
            .unwrap();
        assert_eq!(terminal(output, true)["answer"], "Codex answer");
    }
    let request = json!({"providerId": "codex", "prompt": "hello"});
    assert_eq!(
        terminal(f.chat(request, ""), true)["answer"],
        "Codex answer"
    );

    let audit = f.audit();
    assert_eq!(audit.len(), 3);
    assert_eq!(audit[0].2, "model-a");
    assert_eq!(audit[1].2, "model-b");
    assert!(audit[2].2.is_empty());
}

#[test]
fn keeps_context_when_switching_models_and_skipping_multiple_providers() {
    let f = Fixture::new();
    let first = terminal(f.chat(request(None, "codex", "model-a", "first"), ""), true);
    let id = first["sessionId"].as_str().unwrap();
    assert_ne!(id, "thread-fixture");
    assert_eq!(first["answer"], "Codex answer");

    for (provider, model, prompt) in [
        ("opencode", "opencode/model-x", "second"),
        ("antigravity", "model-a", "third"),
        ("codex", "model-b", "fourth"),
        ("codex", "model-b", "fifth"),
        ("opencode", "opencode/model-y", "sixth"),
        ("antigravity", "model-b", "seventh"),
    ] {
        let result = terminal(f.chat(request(Some(id), provider, model, prompt), ""), true);
        assert_eq!(result["sessionId"], id);
    }
    let audit = f.audit();
    assert_eq!(audit.len(), 7);
    assert_eq!(
        (&*audit[0].0, &*audit[0].1, &*audit[0].2),
        ("codex", "", "model-a")
    );
    assert_eq!(
        (&*audit[3].0, &*audit[3].1, &*audit[3].2),
        ("codex", "thread-fixture", "model-b")
    );
    assert_eq!(
        (&*audit[5].0, &*audit[5].1, &*audit[5].2),
        ("opencode", "ses_fixture", "opencode/model-y")
    );
    assert_eq!(
        (&*audit[6].0, &*audit[6].1, &*audit[6].2),
        ("agy", "conversation-fixture", "model-b")
    );
    assert_eq!(
        audit[1].3["reference_history"],
        json!([{"sequence":1,"prompt":"first","answer":"Codex answer"}])
    );
    assert_eq!(audit[3].3["current_request"], "fourth");
    assert_eq!(
        audit[3].3["reference_history"],
        json!([
            {"sequence":2,"prompt":"second","answer":"OpenCode answer"},
            {"sequence":3,"prompt":"third","answer":"Antigravity answer"}
        ])
    );
    assert!(audit[4].3.get("reference_history").is_none());
    assert_eq!(audit[5].3["reference_history"].as_array().unwrap().len(), 3);
    assert_eq!(audit[6].3["reference_history"].as_array().unwrap().len(), 3);
    let db = f.database();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM turns WHERE status = 'completed'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        7
    );
    assert_eq!(
        db.query_row(
            "SELECT last_completed_sequence FROM provider_sessions WHERE provider_id='codex'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        5
    );
}

#[test]
fn fails_without_replaying_or_advancing_a_provider_session() {
    let f = Fixture::new();
    let first = terminal(
        f.chat(request(None, "opencode", "opencode/model-x", "first"), ""),
        true,
    );
    let id = first["sessionId"].as_str().unwrap();
    assert_eq!(
        terminal(
            f.chat(
                request(Some(id), "opencode", "opencode/model-y", "missing"),
                "missing_session"
            ),
            false
        )["code"],
        "session_not_found"
    );
    assert_eq!(
        f.audit().len(),
        1,
        "Unknown provider session must not run the prompt"
    );
    assert_eq!(
        terminal(
            f.chat(
                request(Some(id), "opencode", "opencode/model-y", "mismatch"),
                "mismatch"
            ),
            false
        )["code"],
        "session_id_mismatch"
    );
    assert_eq!(
        terminal(
            f.chat(
                request(None, "codex", "model-a", "new invalid session"),
                "missing_id"
            ),
            false
        )["code"],
        "session_id_missing"
    );
    assert_eq!(
        f.audit().len(),
        3,
        "Neither failed prompt can be retried automatically"
    );
    let db = f.database();
    let stored: (String, i64) = db.query_row(
        "SELECT provider_session_id, last_completed_sequence FROM provider_sessions WHERE provider_id='opencode'",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(stored, ("ses_fixture".to_owned(), 1));
}

#[test]
fn keeps_sqlite_private_and_rejects_oversized_missing_history() {
    let f = Fixture::new();
    let root = f.root.join("data");
    let first_prompt = "a".repeat(15 * 1024);
    let first = terminal(
        f.chat(request(None, "codex", "model-a", &first_prompt), ""),
        true,
    );
    let id = first["sessionId"].as_str().unwrap();
    for path in [
        root.clone(),
        root.join("agkit.sqlite3"),
        root.join("locks").join(id),
    ] {
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
    }

    let second_prompt = "b".repeat(12 * 1024);
    assert_eq!(
        terminal(
            f.chat(
                request(Some(id), "antigravity", "model-a", &second_prompt),
                ""
            ),
            false
        )["code"],
        "context_too_large"
    );
    assert_eq!(f.audit().len(), 1);
    let db = f.database();
    let provider_count: i64 = db
        .query_row("SELECT count(*) FROM provider_sessions", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(provider_count, 1);
    let retry = terminal(
        f.chat(request(Some(id), "codex", "model-b", "resume"), ""),
        true,
    );
    assert_eq!(retry["sessionId"], id);
    assert!(f.audit()[1].3.get("reference_history").is_none());
}

fn wait_for_count(f: &Fixture, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while f.audit().len() < count {
        assert!(Instant::now() < deadline, "provider fixture did not start");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn serializes_turns_across_two_agkit_processes() {
    let f = Fixture::new();
    let first = terminal(f.chat(request(None, "codex", "model-a", "first"), ""), true);
    let id = first["sessionId"].as_str().unwrap();
    let slow = f.start(request(Some(id), "codex", "model-a", "second"), "slow");
    wait_for_count(&f, 2);
    let other = f.start(request(Some(id), "antigravity", "model-a", "third"), "");
    terminal(slow.wait_with_output().unwrap(), true);
    terminal(other.wait_with_output().unwrap(), true);
    let audit = f.audit();
    assert_eq!(
        audit[2].3["reference_history"],
        json!([
            {"sequence":1,"prompt":"first","answer":"Codex answer"},
            {"sequence":2,"prompt":"second","answer":"Codex answer"}
        ])
    );
}

#[test]
fn cancelled_turn_does_not_advance_history() {
    let f = Fixture::new();
    let first = terminal(f.chat(request(None, "codex", "model-a", "first"), ""), true);
    let id = first["sessionId"].as_str().unwrap();
    let child = f.start(request(Some(id), "codex", "model-a", "cancelled"), "cancel");
    wait_for_count(&f, 2);
    assert!(Command::new("/bin/kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    assert_eq!(
        terminal(child.wait_with_output().unwrap(), false)["code"],
        "cancelled"
    );
    terminal(
        f.chat(
            request(Some(id), "antigravity", "model-a", "after cancellation"),
            "",
        ),
        true,
    );
    assert_eq!(
        f.audit()[2].3["reference_history"],
        json!([{"sequence":1,"prompt":"first","answer":"Codex answer"}])
    );
}
