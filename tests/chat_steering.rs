#![cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]

use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

use rusqlite::Connection;
use serde_json::{json, Value};

#[path = "fixtures/json_response.rs"]
mod json_response;
use json_response::response_data;
use tempfile::TempDir;
use uuid::Uuid;

#[path = "fixtures/chat-steering/opencode.rs"]
mod opencode;

use opencode::OpenCodeServer;

const WAIT: Duration = Duration::from_secs(8);
const INSTRUCTION: &str = "Say cedar";

#[test]
fn codex_steers_the_active_native_turn() {
    let fixture = Fixture::new();
    let mut chat = fixture.start("codex", false, None);
    let ids = chat.started();

    assert_accepted(&ids, fixture.steer(&ids, &ids.turn).output().unwrap());
    chat.assert_completed(&ids, "cedar");
    fixture.assert_one_turn_with_steering(&ids);
}

#[test]
fn codex_rejects_a_stale_turn_id_and_a_finished_turn() {
    let fixture = Fixture::new();
    let mut chat = fixture.start("codex", false, None);
    let ids = chat.started();

    let stale = Uuid::new_v4().to_string();
    assert_failed(
        fixture.steer(&ids, &stale).output().unwrap(),
        "turn_id_mismatch",
    );
    assert_accepted(&ids, fixture.steer(&ids, &ids.turn).output().unwrap());
    chat.assert_completed(&ids, "cedar");
    assert_failed(
        fixture.steer(&ids, &ids.turn).output().unwrap(),
        "no_active_turn",
    );
}

#[test]
fn antigravity_accepts_steering_when_the_original_prompt_stays_open() {
    test_antigravity(false);
}

#[test]
fn antigravity_keeps_streaming_after_steering_moves_to_a_new_rpc() {
    test_antigravity(true);
}

fn test_antigravity(handoff: bool) {
    let fixture = Fixture::new();
    let mut chat = fixture.start("agy", handoff, None);
    let ids = chat.started();

    assert_accepted(&ids, fixture.steer(&ids, &ids.turn).output().unwrap());
    chat.assert_completed(&ids, "cedar");
    fixture.assert_one_turn_with_steering(&ids);
}

#[test]
fn opencode_confirms_only_the_matching_inbox_delivery() {
    let fixture = Fixture::new();
    let server = OpenCodeServer::start(fixture.root().to_owned());
    let mut chat = fixture.start("opencode", false, Some(&server.url));
    let ids = chat.started();
    let mut steer = fixture.spawn_steer(&ids);

    let submitted = server.submitted.recv_timeout(WAIT).unwrap();
    assert_eq!(submitted["text"], INSTRUCTION);
    assert_eq!(submitted["delivery"], "steer");
    assert_eq!(submitted["resume"], false);
    assert!(submitted["id"].as_str().unwrap().starts_with("msg_"));
    // HTTP 200 and the unrelated SSE event are insufficient to acknowledge this request.
    thread::sleep(Duration::from_millis(250));
    assert!(steer.try_wait().unwrap().is_none());

    server.deliver.send(true).unwrap();
    assert_accepted(&ids, steer.wait_with_output().unwrap());
    fixture.finish_opencode("cedar");
    chat.assert_completed(&ids, "cedar");
    fixture.assert_one_turn_with_steering(&ids);
    server.finish();
}

#[test]
fn opencode_removes_undelivered_input_when_the_turn_finishes() {
    let fixture = Fixture::new();
    let server = OpenCodeServer::start(fixture.root().to_owned());
    let mut chat = fixture.start("opencode", false, Some(&server.url));
    let ids = chat.started();
    let steer = fixture.spawn_steer(&ids);

    server.submitted.recv_timeout(WAIT).unwrap();
    server.deliver.send(false).unwrap();
    fixture.finish_opencode("oak");
    assert_failed(steer.wait_with_output().unwrap(), "no_active_turn");
    chat.assert_completed(&ids, "oak");
    server.finish();
}

#[test]
fn opencode_cancels_the_active_turn_through_its_cli() {
    let fixture = Fixture::new();
    fs::write(fixture.root().join("expect-cancel"), "").unwrap();
    let server = OpenCodeServer::start(fixture.root().to_owned());
    let mut chat = fixture.start("opencode", false, Some(&server.url));
    chat.started();

    // A foreground terminal sends Ctrl+C to the process group.
    assert!(Command::new("/bin/kill")
        .args(["-INT", "--", &format!("-{}", chat.child.id())])
        .status()
        .unwrap()
        .success());
    let request = fixture.root().join("cancel-request");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !request.exists() {
        assert!(Instant::now() < deadline, "Missing native CLI interrupt");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read_to_string(request).unwrap().trim(), "interrupt");
    assert!(matches!(
        chat.events.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    fs::write(fixture.root().join("finish-cancel"), "continue").unwrap();
    assert_eq!(chat.events.recv_timeout(WAIT).unwrap()["code"], "cancelled");
    assert_eq!(chat.child.wait().unwrap().code(), Some(130));
    assert!(fixture.root().join("cancel-confirmed").is_file());
    server.finish();
}

#[test]
fn opencode_reuses_the_shared_service_across_cli_processes() {
    let fixture = Fixture::new();
    fs::write(fixture.root().join("expect-reuse"), "").unwrap();
    let server = OpenCodeServer::start(fixture.root().to_owned());

    for answer in ["cedar", "oak"] {
        let mut chat = fixture.start("opencode", false, Some(&server.url));
        let ids = chat.started();
        fixture.finish_opencode(answer);
        chat.assert_completed(&ids, answer);
        fs::remove_file(fixture.root().join("finish-turn")).unwrap();
        fs::remove_file(fixture.root().join("run-dir")).unwrap();
        server.deliver.send(true).unwrap();
    }

    let connections = fs::read_to_string(fixture.root().join("service-connections")).unwrap();
    assert_eq!(
        connections.lines().collect::<Vec<_>>(),
        [&server.url, &server.url]
    );
    server.finish();
}

struct Fixture {
    directory: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::Builder::new()
            .prefix("agkit-chat-steering-")
            .tempdir()
            .unwrap();
        let bin = directory.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chat-steering/provider-cli");
        for provider in ["agy", "codex", "opencode"] {
            let path = bin.join(provider);
            fs::copy(&script, &path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self { directory }
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_agkit"));
        let path = std::env::join_paths(std::iter::once(self.root().join("bin")).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        command
            .arg("--data-dir")
            .arg(self.root().join("data"))
            .arg("--json")
            .env("AGKIT_TEST_ROOT", self.root())
            .env("HOME", self.root())
            .env_remove("CODEX_HOME")
            .env_remove("XDG_DATA_HOME")
            .env("PATH", path);
        command
    }

    fn start(&self, provider: &str, handoff: bool, server: Option<&str>) -> RunningChat {
        let mut command = self.command();
        command
            .process_group(0)
            .args([
                "chat",
                "--steerable",
                "-p",
                provider,
                "-m",
                "model-a",
                "--effort",
                "low",
                "Say oak",
            ])
            .env("AGKIT_TEST_ACP_HANDOFF", if handoff { "1" } else { "0" });
        if let Some(server) = server {
            command.env("AGKIT_TEST_OPENCODE_URL", server);
        }
        RunningChat::start(command)
    }

    fn steer(&self, ids: &TurnIds, target: &str) -> Command {
        let mut command = self.command();
        command.args([
            "c",
            "st",
            "--session-id",
            &ids.session,
            "--turn-id",
            target,
            INSTRUCTION,
        ]);
        command
    }

    fn spawn_steer(&self, ids: &TurnIds) -> Child {
        self.steer(ids, &ids.turn)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn assert_one_turn_with_steering(&self, ids: &TurnIds) {
        let path: PathBuf = self.root().join("data/agkit.sqlite3");
        let database = Connection::open(path).unwrap();
        let (prompt, count): (String, i64) = database
            .query_row(
                "SELECT prompt, (SELECT COUNT(*) FROM turns WHERE session_id = ?2)
             FROM turn_steering WHERE turn_id = ?1 AND status = 'accepted'",
                [&ids.turn, &ids.session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(prompt, INSTRUCTION);
        assert_eq!(count, 1, "Steering must not create another agkit turn");
    }

    fn finish_opencode(&self, answer: &str) {
        let ready = self.root().join("finish-turn");
        let temporary = self.root().join("finish.tmp");
        fs::write(&temporary, answer).unwrap();
        fs::rename(temporary, ready).unwrap();
    }
}

struct TurnIds {
    session: String,
    turn: String,
}

struct RunningChat {
    child: Child,
    events: Receiver<Value>,
}

impl RunningChat {
    fn start(mut command: Command) -> Self {
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (send, events) = mpsc::channel();
        thread::spawn(move || {
            for line in stdout.lines() {
                let event = response_data(serde_json::from_str(&line.unwrap()).unwrap());
                if send.send(event).is_err() {
                    return;
                }
            }
        });
        Self { child, events }
    }

    fn started(&self) -> TurnIds {
        let event = self
            .events
            .recv_timeout(WAIT)
            .expect("Missing chat started event");
        assert_eq!(event["type"], "started", "{event}");
        TurnIds {
            session: event["sessionId"].as_str().unwrap().to_owned(),
            turn: event["turnId"].as_str().unwrap().to_owned(),
        }
    }

    fn assert_completed(&mut self, ids: &TurnIds, answer: &str) {
        loop {
            let event = self
                .events
                .recv_timeout(WAIT)
                .expect("Missing terminal chat event");
            match event["type"].as_str() {
                Some("answer_delta") => continue,
                Some("completed") => {
                    assert_eq!(event["sessionId"], ids.session);
                    assert_eq!(event["answer"], answer);
                    assert!(self.child.wait().unwrap().success());
                    return;
                }
                _ => panic!("Unexpected event: {event}"),
            }
        }
    }
}

impl Drop for RunningChat {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn assert_accepted(ids: &TurnIds, output: Output) {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let result = response_data(serde_json::from_slice(&output.stdout).unwrap());
    assert_eq!(
        result,
        json!({"sessionId":ids.session,"turnId":ids.turn,"accepted":true})
    );
}

fn assert_failed(output: Output, code: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error = response_data(serde_json::from_slice(&output.stdout).unwrap());
    assert_eq!(error["status"], "failed");
    assert_eq!(error["code"], code, "{error}");
}
