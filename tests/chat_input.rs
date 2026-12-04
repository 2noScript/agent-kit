#![cfg(unix)]

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use rusqlite::Connection;
use serde_json::{json, Value};

#[path = "fixtures/json_response.rs"]
mod json_response;
use json_response::response_data;
use tempfile::TempDir;

#[path = "fixtures/chat-input/opencode.rs"]
mod opencode;

#[test]
fn codex_accepts_a_choice_and_rejects_invalid_or_duplicate_answers() {
    let fixture = Fixture::new();
    let mut chat = fixture.start("codex", "one", None);
    let request = chat.event("input_required");
    let id = request["requestId"].as_str().unwrap();
    assert_eq!(request["questions"][0]["options"][0]["value"], "Cedar");
    assert_eq!(request["questions"][0]["allowOther"], false);
    assert_eq!(fixture.answer(id, "Pine")["code"], "invalid_request");
    assert_eq!(
        fixture.answer(id, "Cedar"),
        json!({"requestId": id, "submitted": true})
    );
    assert_eq!(fixture.answer(id, "Cedar")["code"], "input_not_pending");
    chat.completed(&request, "received");
    fixture.assert_one_turn_and_no_inputs();
}

#[test]
fn codex_mcp_approval_requires_a_valid_decision() {
    for (decision, answer) in [("accept", "Snapshot read"), ("decline", "Snapshot denied")] {
        let fixture = Fixture::new();
        let mut chat = fixture.start("codex", "approval", None);
        let request = chat.event("input_required");
        let id = request["requestId"].as_str().unwrap();
        let question = &request["questions"][0];
        assert!(question["question"]
            .as_str()
            .unwrap()
            .contains("unlimited-browser/get_page_snapshot"));
        assert_eq!(question["allowOther"], false);
        assert_eq!(question["options"][0]["value"], "accept");
        assert_eq!(question["options"][1]["value"], "allowSession");
        assert_eq!(question["options"][2]["value"], "decline");
        assert_eq!(fixture.answer(id, "always")["code"], "invalid_request");
        assert_eq!(fixture.answer(id, decision)["submitted"], true);
        chat.completed(&request, answer);
        fixture.assert_one_turn_and_no_inputs();
    }
}

#[test]
fn codex_remembers_all_tools_from_the_approved_server_in_one_chat() {
    let fixture = Fixture::new();
    let mut chat = fixture.start("codex", "approval", None);
    let request = chat.event("input_required");
    let id = request["requestId"].as_str().unwrap();
    let session = request["sessionId"].as_str().unwrap();
    assert_eq!(fixture.answer(id, "allowSession")["submitted"], true);
    chat.completed(&request, "Snapshot read");

    let new_turn = |mode, session| Chat::start(
        fixture.command().env("AGKIT_TEST_QUESTIONS", mode),
        Some(json!({
            "sessionId":session,"providerId":"codex","model":"fixture","effort":"default",
            "prompt":"Call an MCP tool","interactive":true,
        })),
    );
    new_turn("approval_navigate", Some(session)).completed(&request, "Snapshot read");

    for mut chat in [
        new_turn("approval_other_server", Some(session)),
        new_turn("approval", None),
    ] {
        let request = chat.event("input_required");
        assert_eq!(fixture.answer(request["requestId"].as_str().unwrap(), "decline")["submitted"], true);
        chat.completed(&request, "Snapshot denied");
    }
}

#[test]
fn codex_native_questions_cannot_claim_to_be_mcp_approvals() {
    let fixture = Fixture::new();
    let mut chat = fixture.start("codex", "forged_approval", None);
    assert_eq!(chat.event("failed")["code"], "invalid_request");
    assert!(!chat.child.wait().unwrap().success());
    fixture.assert_one_turn_and_no_inputs();
}

#[test]
fn codex_accepts_multiple_answers_including_free_text_over_stdin() {
    let fixture = Fixture::new();
    let mut chat = fixture.start("codex", "two", None);
    let request = chat.event("input_required");
    let id = request["requestId"].as_str().unwrap();
    assert_eq!(request["questions"][1]["options"], json!([]));
    assert_eq!(request["questions"][1]["allowOther"], true);
    assert_eq!(fixture.answer(id, "Oak")["code"], "invalid_request");
    let result = fixture.json_answer(
        Some(id),
        json!({"answers":{"tree":["Oak"],"nickname":["Mai Anh"]}}),
    );
    assert_eq!(result, json!({"requestId": id, "submitted": true}));
    chat.completed(&request, "received");
}

#[test]
fn codex_refuses_to_prompt_for_secrets() {
    let fixture = Fixture::new();
    let mut chat = fixture.start("codex", "secret", None);
    assert_eq!(chat.event("failed")["code"], "invalid_request");
    assert!(!chat.child.wait().unwrap().success());
    fixture.assert_one_turn_and_no_inputs();
}

#[test]
fn answers_are_rejected_if_the_chat_process_stops() {
    let fixture = Fixture::new();
    let mut chat = fixture.start("codex", "one", None);
    let request = chat.event("input_required");
    let id = request["requestId"].as_str().unwrap();
    chat.child.kill().unwrap();
    chat.child.wait().unwrap();
    assert_eq!(fixture.answer(id, "Cedar")["code"], "input_not_pending");
}

#[test]
fn opencode_replies_to_the_native_form_and_finishes_the_same_turn() {
    let fixture = Fixture::new();
    let server = opencode::Server::start();
    let mut chat = fixture.start("opencode", "one", Some(&server.url));
    let request = chat.event("input_required");
    let id = request["requestId"].as_str().unwrap();
    assert_eq!(request["questions"][0]["options"][0]["label"], "Cedar");
    assert_eq!(fixture.answer(id, "Cedar")["code"], "invalid_request");
    assert_eq!(fixture.answer(id, "cedar")["submitted"], true);
    assert_eq!(
        server.reply.recv_timeout(Duration::from_secs(8)).unwrap(),
        json!({"answer":{"q0":"cedar"}})
    );
    chat.completed(&request, "cedar");
    fixture.assert_one_turn_and_no_inputs();
}

#[test]
fn antigravity_runs_an_interactive_turn_with_json_input_and_output() {
    let fixture = Fixture::new();
    let mut chat = Chat::start(
        fixture.command().env("AGKIT_TEST_QUESTIONS", "two"),
        Some(json!({
            "providerId": "agy",
            "model": "fixture",
            "effort": "default",
            "prompt": "Ask a question",
            "interactive": true,
        })),
    );
    let request = chat.event("input_required");
    let id = request["requestId"].as_str().unwrap();
    let questions = request["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2);
    assert_eq!(
        questions[0]["options"][1],
        json!({"value":"2","label":"Oak","description":""})
    );
    assert_eq!(questions[0]["allowOther"], false);
    assert_eq!(questions[1]["allowOther"], true);
    let answers = json!({"q1":["2"],"q2":["Mai Anh"]});
    let request_body = json!({"requestId": id, "answers": answers});
    let missing_id = fixture.json_answer(None, json!({"answers": answers}));
    assert_eq!(missing_id["code"], "invalid_request");
    let duplicate_id = fixture.json_answer(Some(id), request_body.clone());
    assert_eq!(duplicate_id["code"], "invalid_request");
    let result = fixture.json_answer(None, request_body);
    assert_eq!(result, json!({"requestId": id, "submitted": true}));
    chat.completed(&request, "Oak, Mai Anh");
    fixture.assert_one_turn_and_no_inputs();
}

struct Fixture {
    directory: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let directory = TempDir::new().unwrap();
        for name in ["agy", "codex", "opencode"] {
            let path = directory.path().join(name);
            fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/chat-input/provider-cli"),
                &path,
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self { directory }
    }

    fn data(&self) -> PathBuf {
        self.directory.path().join("data")
    }

    fn command(&self) -> Command {
        let path = std::env::join_paths(std::iter::once(self.directory.path().to_owned()).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_agkit"));
        command
            .env("PATH", path)
            .arg("--data-dir")
            .arg(self.data())
            .args(["--json", "chat"]);
        command
    }

    fn start(&self, provider: &str, questions: &str, opencode_url: Option<&str>) -> Chat {
        let mut command = self.command();
        command
            .env("AGKIT_TEST_QUESTIONS", questions)
            .env("AGKIT_TEST_OPENCODE_URL", opencode_url.unwrap_or_default())
            .args([
                "--interactive",
                "-p",
                provider,
                "-m",
                "fixture",
                "--effort",
                "default",
                "Ask a question",
            ]);
        Chat::start(&mut command, None)
    }

    fn answer(&self, id: &str, answer: &str) -> Value {
        parse_output(
            self.command()
                .args(["a", "--request-id", id, answer])
                .output()
                .unwrap(),
        )
    }

    fn json_answer(&self, id: Option<&str>, answer: Value) -> Value {
        let mut command = self.command();
        command.args(["answer", "--stdin"]);
        if let Some(id) = id {
            command.args(["--request-id", id]);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(answer.to_string().as_bytes())
            .unwrap();
        parse_output(child.wait_with_output().unwrap())
    }

    fn assert_one_turn_and_no_inputs(&self) {
        let db = Connection::open(self.data().join("agkit.sqlite3")).unwrap();
        let count = |query| db.query_row(query, [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!(count("SELECT COUNT(*) FROM turns"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM turn_input"), 0);
    }
}

fn parse_output(output: Output) -> Value {
    let response = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
    response_data(response)
}

struct Chat {
    child: Child,
    events: Receiver<Value>,
}

impl Chat {
    fn start(command: &mut Command, request: Option<Value>) -> Self {
        let stdin = if request.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        };
        let mut child = command.stdin(stdin).stdout(Stdio::piped()).spawn().unwrap();
        if let Some(request) = request {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(request.to_string().as_bytes())
                .unwrap();
        }
        let reader = BufReader::new(child.stdout.take().unwrap());
        let (send, events) = mpsc::channel();
        thread::spawn(move || {
            for line in reader.lines() {
                let line = line.unwrap();
                if send
                    .send(response_data(serde_json::from_str(&line).unwrap()))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self { child, events }
    }

    fn event(&self, kind: &str) -> Value {
        loop {
            let event = self.events.recv_timeout(Duration::from_secs(8)).unwrap();
            if event["type"] == kind || (kind == "failed" && event["status"] == "failed") {
                return event;
            }
            assert_ne!(event["status"], "failed", "{event}");
        }
    }

    fn completed(&mut self, request: &Value, answer: &str) {
        let event = self.event("completed");
        assert_eq!(event["sessionId"], request["sessionId"]);
        assert_eq!(event["answer"], answer);
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
