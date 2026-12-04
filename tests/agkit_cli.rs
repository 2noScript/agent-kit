#![cfg(unix)]

use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use rusqlite::Connection;
use serde_json::{json, Value};

#[path = "fixtures/json_response.rs"]
mod json_response;
use json_response::response_data;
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

    fn json_command(&self) -> Command {
        let mut command = self.command();
        command.arg("--json");
        command
    }

    fn start(&self, request: Value, mode: &str) -> Child {
        self.start_chat("chat", request, mode, true)
    }

    fn start_chat(&self, command: &str, request: Value, mode: &str, json: bool) -> Child {
        let mut process = if json {
            self.json_command()
        } else {
            self.command()
        };
        let mut child = process
            .arg(command)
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
        .map(|line| response_data(serde_json::from_str(line).unwrap()))
        .collect();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "completed" || event["status"] == "failed")
            .count(),
        1
    );
    events.last().unwrap().clone()
}

fn request(id: Option<&str>, provider: &str, model: &str, prompt: &str) -> Value {
    json!({"sessionId": id, "providerId": provider, "model": model, "prompt": prompt})
}

fn read_json(output: Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    response_data(serde_json::from_str(&stdout).unwrap())
}

#[test]
fn prints_readable_text_by_default_for_every_command() {
    let f = Fixture::new();
    let text = |args: &[&str]| {
        let output = f.command().args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let providers = text(&["p", "l"]);
    assert_eq!(
        providers,
        concat!(
            "PROVIDER ID  NAME\n",
            "-----------  -----------\n",
            "codex        Codex\n",
            "opencode     OpenCode\n",
            "agy          Antigravity\n",
        ),
    );
    let models = text(&["m", "l", "-p", "opencode"]);
    assert!(models.contains("MODEL ID  NAME     EFFORT\n"));
    assert!(models.contains("model-x   Model X  medium\n"));
    assert!(!models.contains("opencode/model-x"));
    assert_eq!(text(&["s", "l"]), "No sessions found.\n");

    let chat = text(&["c", "-p", "codex", "-m", "model-a", "first"]);
    let (answer, id) = chat.split_once("\n\nSession ID: ").unwrap();
    assert_eq!(answer, "Codex answer");
    let id = id.trim();
    assert!(Uuid::parse_str(id).is_ok());
    let sessions = text(&["s", "l"]);
    assert!(sessions.lines().next().unwrap().contains("CREATED"));
    assert!(sessions.lines().next().unwrap().contains("UPDATED"));
    assert!(sessions.lines().any(|line| line.starts_with(id)));

    let output = f
        .start_chat(
            "chat",
            request(Some(id), "codex", "model-a", "second"),
            "",
            false,
        )
        .wait_with_output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), chat);

    let history = text(&["s", "hist", "--session-id", id, "--limit", "1"]);
    assert!(history.contains("Turn 2  codex  Model: model-a  [completed]"));
    assert!(history.contains("Prompt:\nsecond\nAnswer:\nCodex answer"));
    assert!(history.contains("Next page: --before-sequence 2"));
}

#[test]
fn selects_json_output_with_a_global_flag_and_keeps_errors_separate() {
    let f = Fixture::new();
    let args = ["s", "hist", "--session-id", "unknown"];
    let plain = f.command().args(args).output().unwrap();
    assert_eq!(plain.status.code(), Some(1));
    assert!(plain.stdout.is_empty());
    assert!(String::from_utf8(plain.stderr)
        .unwrap()
        .contains("Error [unknown_session]"));
    let json = f.command().args(args).arg("--json").output().unwrap();
    assert!(json.stderr.is_empty());
    let error = read_json(json, 1);
    assert_eq!(error["status"], "failed");
    assert_eq!(error["code"], "unknown_session");

    let invalid = f.command().args(["--json", "models", "list"]).output().unwrap();
    assert!(invalid.stderr.is_empty());
    assert_eq!(read_json(invalid, 2)["code"], "invalid_request");
    let help = f.command().args(["chat", "--help", "--json"]).output().unwrap();
    assert!(read_json(help, 0)["text"].as_str().unwrap().contains("Usage: agkit chat"));
    let version = f.command().args(["--json", "--version"]).output().unwrap();
    assert_eq!(read_json(version, 0), json!({"version":env!("CARGO_PKG_VERSION")}));

    let output = f.command().args(["p", "--json", "l"]).output().unwrap();
    assert!(output.stderr.is_empty());
    assert_eq!(
        read_json(output, 0)["providers"].as_array().unwrap().len(),
        3
    );

    let chat = f
        .command()
        .args(["c", "--json", "-p", "codex", "-m", "model-a", "hello"])
        .output()
        .unwrap();
    assert!(chat.status.success(), "{chat:?}");
    assert!(chat.stderr.is_empty());
    let stdout = String::from_utf8(chat.stdout).unwrap();
    let events: Vec<Value> = stdout
        .lines()
        .map(|line| response_data(serde_json::from_str(line).unwrap()))
        .collect();
    assert!(events.iter().any(|event| event["type"] == "answer_delta"));
    assert_eq!(events.last().unwrap()["type"], "completed");
}

#[test]
fn stream_prints_before_the_provider_finishes_without_repeating_the_final_answer() {
    let f = Fixture::new();
    for (provider, json_output) in [("agy", false), ("codex", false), ("codex", true)] {
        let gate = f.root.join(format!("stream-gate-{provider}-{json_output}"));
        let mut command = if json_output {
            f.json_command()
        } else {
            f.command()
        };
        let mut child = command
            .args(["chat", "--stream", "-p", provider, "-m", "model-a", "hello"])
            .env("AGKIT_FIXTURE_MODE", "stream")
            .env("AGKIT_STREAM_GATE", &gate)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let expected = if json_output {
            "{\"status\":\"running\",\"code\":\"in_progress\",\"message\":null,\"data\":{\"type\":\"answer_delta\",\"text\":\"Xin chào\"}}\n"
        } else {
            "Xin chào"
        };
        let (send, receive) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut first = vec![0u8; expected.len()];
            stdout.read_exact(&mut first).unwrap();
            send.send(first).unwrap();
            let mut rest = String::new();
            stdout.read_to_string(&mut rest).unwrap();
            rest
        });
        let first = receive.recv_timeout(Duration::from_secs(4));
        let waiting = child.try_wait().unwrap().is_none();
        fs::write(&gate, "continue").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(waiting);
        assert_eq!(first.unwrap(), expected.as_bytes());
        let rest = reader.join().unwrap();
        if json_output {
            let events: Vec<Value> = rest
                .lines()
                .map(|line| response_data(serde_json::from_str(line).unwrap()))
                .collect();
            assert_eq!(events.len(), 2);
            assert_eq!(
                events[0],
                json!({"type":"answer_delta","text":"Xin chào bạn"})
            );
            assert_eq!(events[1]["type"], "completed");
            assert_eq!(events[1]["answer"], "Xin chào bạn");
        } else {
            let session = rest.strip_prefix(" bạn\n\nSession ID: ").unwrap();
            assert!(Uuid::parse_str(session.trim()).is_ok());
        }
    }
}

#[test]
fn lists_supported_providers_with_short_and_mixed_commands() {
    let f = Fixture::new();
    for args in [
        ["providers", "list"],
        ["p", "l"],
        ["p", "list"],
        ["providers", "l"],
    ] {
        let providers = read_json(f.json_command().args(args).output().unwrap(), 0);
        let providers = providers["providers"].as_array().unwrap();
        assert_eq!(providers.len(), 3);
        for (row, (id, name)) in providers.iter().zip([
            ("codex", "Codex"),
            ("opencode", "OpenCode"),
            ("agy", "Antigravity"),
        ]) {
            assert_eq!(row, &json!({"providerId": id, "name": name}));
        }
    }
    assert!(!f.root.join("data").exists());
    assert!(f.audit().is_empty());
}

#[test]
fn lists_selectable_models_and_preserves_provider_errors() {
    let f = Fixture::new();
    let expected = json!({"providerId":"opencode","models":[{"id":"opencode/model-x","name":"Model X","effortLevels":["medium"]}]});
    for args in [
        ["models", "list", "--provider", "opencode"],
        ["m", "l", "-p", "opencode"],
        ["m", "list", "-p", "opencode"],
        ["models", "l", "-p", "opencode"],
    ] {
        assert_eq!(
            read_json(f.json_command().args(args).output().unwrap(), 0),
            expected
        );
    }
    for (provider, models) in [
        (
            "codex",
            json!([{"id":"model-a","name":"Model A","effortLevels":["low"]}]),
        ),
        (
            "agy",
            json!([
                {"id":"model-a","name":"Model A","effortLevels":[]},
                {"id":"model-b","name":"Model B","effortLevels":[]}
            ]),
        ),
    ] {
        assert_eq!(
            read_json(
                f.json_command()
                    .args(["m", "l", "-p", provider])
                    .output()
                    .unwrap(),
                0
            ),
            json!({"providerId":provider,"models":models})
        );
    }
    for args in [&["m", "l"][..], &["m", "l", "-p", "antigravity"][..]] {
        let invalid = f.json_command().args(args).output().unwrap();
        assert_eq!(read_json(invalid, 2)["code"], "invalid_request");
    }
    let output = f
        .json_command()
        .args(["m", "l", "-p", "opencode"])
        .env("AGKIT_FIXTURE_MODE", "models_auth_error")
        .output()
        .unwrap();
    let error = read_json(output, 1);
    assert_eq!(error["status"], "failed");
    assert_eq!(error["code"], "authentication");
    assert!(!f.root.join("data").exists());

    let model = expected["models"][0]["id"].as_str().unwrap();
    for id in [model, "model-x"] {
        let chat = f
            .json_command()
            .args(["chat", "-p", "opencode", "-m", id, "hello"])
            .output()
            .unwrap();
        assert_eq!(terminal(chat, true)["answer"], "OpenCode answer");
    }
    let turn = terminal(
        f.chat(
            json!({"providerId":"opencode","model":"model-x","effort":"medium","prompt":"hello"}),
            "",
        ),
        true,
    );
    assert_eq!(turn["answer"], "OpenCode answer");
    let audit = f.audit();
    assert_eq!(audit[0].2, "opencode/model-x#medium");
    assert_eq!(audit[1].2, "opencode/model-x#medium");
    assert_eq!(audit[2].2, "opencode/model-x#medium");
}

#[test]
fn chat_defaults_to_the_lowest_supported_effort_for_the_selected_model() {
    let f = Fixture::new();
    let calls = f.root.join("effort-calls.txt");
    for (provider, model, effort) in [
        ("codex", "model-a", None),
        ("codex", "model-a", Some("high")),
        ("codex", "model-a", Some("default")),
        ("agy", "model-a", None),
        ("agy", "model-a", Some("default")),
        ("opencode", "model-x", None),
        ("opencode", "model-x#high", None),
        ("opencode", "model-free", None),
    ] {
        let mut cmd = f.json_command();
        cmd.args(["chat", "-p", provider, "-m", model]);
        if let Some(effort) = effort {
            cmd.args(["--effort", effort]);
        }
        let output = cmd
            .arg("hello")
            .env("AGKIT_FIXTURE_MODE", "effort_catalog")
            .env("AGKIT_PROVIDER_CALLS", &calls)
            .output()
            .unwrap();
        terminal(output, true);
    }

    let log = fs::read_to_string(calls).unwrap();
    let codex: Vec<_> = log
        .lines()
        .filter(|line| line.starts_with("codex exec "))
        .collect();
    assert!(codex[0].contains(r#"model_reasoning_effort="minimal""#));
    assert!(codex[1].contains(r#"model_reasoning_effort="high""#));
    assert!(!codex[2].contains("model_reasoning_effort"));
    assert_eq!(
        log.lines()
            .filter(|line| *line == "codex debug models")
            .count(),
        1
    );
    assert_eq!(log.lines().filter(|line| *line == "agy models").count(), 2);
    assert_eq!(
        log.lines()
            .filter(|line| *line == "opencode api GET /api/model")
            .count(),
        2
    );
    let models: Vec<_> = f
        .audit()
        .into_iter()
        .map(|(_, _, model, _)| model)
        .collect();
    assert_eq!(
        models,
        [
            "model-a",
            "model-a",
            "model-a",
            "model-a-low",
            "model-a-medium",
            "opencode/model-x#none",
            "opencode/model-x#high",
            "opencode/model-free"
        ]
    );
}

#[test]
fn agy_models_list_calls_only_the_native_model_catalog() {
    let f = Fixture::new();
    let calls = f.root.join("agy-calls.txt");
    for args in [
        &["models", "list", "-p", "agy"][..],
        &["--json", "m", "l", "-p", "agy"][..],
    ] {
        let output = f
            .command()
            .args(args)
            .env("AGKIT_AGY_CALLS", &calls)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8(output.stdout)
            .unwrap()
            .contains("model-a"));
    }
    assert_eq!(fs::read_to_string(calls).unwrap(), "models\nmodels\n");
}

#[test]
fn provider_status_reports_readiness_without_loading_models_or_quota() {
    let f = Fixture::new();
    let calls = f.root.join("provider-calls.txt");
    let output = f
        .json_command()
        .args(["providers", "status"])
        .env("AGKIT_PROVIDER_CALLS", &calls)
        .output()
        .unwrap();
    let status = read_json(output, 0);
    let providers = status["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 3);
    for (entry, (id, name, auth_state)) in providers.iter().zip([
        ("codex", "Codex", json!("ready")),
        ("opencode", "OpenCode", Value::Null),
        ("agy", "Antigravity", json!("not_authenticated")),
    ]) {
        assert_eq!(
            entry,
            &json!({
                "providerId":id,"name":name,"installed":true,"authState":auth_state,
                "binaryPath":f.root.join("bin").join(id).to_str().unwrap()
            })
        );
    }
    fs::create_dir_all(f.root.join(".gemini/antigravity-cli")).unwrap();
    let output = f
        .json_command()
        .args(["p", "s", "-p", "agy"])
        .env("AGKIT_PROVIDER_CALLS", &calls)
        .output()
        .unwrap();
    let status = read_json(output, 0);
    assert_eq!(status["providers"].as_array().unwrap().len(), 1);
    assert_eq!(status["providers"][0]["providerId"], "agy");
    assert_eq!(status["providers"][0]["authState"], "ready");

    let output = f
        .command()
        .args(["p", "s", "-p", "codex"])
        .env("AGKIT_PROVIDER_CALLS", &calls)
        .env("AGKIT_FIXTURE_MODE", "signed_out")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("PROVIDER ID"));
    assert!(stdout.contains("sign-in required"));
    assert_eq!(
        fs::read_to_string(calls).unwrap(),
        "codex login status\ncodex login status\n"
    );
    assert!(!f.root.join("data").exists());
}

#[test]
fn providers_login_forwards_input_and_keeps_json_separate_from_prompts() {
    let f = Fixture::new();
    let calls = f.root.join("provider-calls.txt");
    let mut codex = f
        .command()
        .args(["providers", "login", "--provider", "codex", "--yes"])
        .env("AGKIT_PROVIDER_CALLS", &calls)
        .env("AGKIT_FIXTURE_MODE", "login_input")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    codex
        .stdin
        .take()
        .unwrap()
        .write_all(b"fixture response\n")
        .unwrap();
    let output = codex.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Follow the codex sign-in prompt\nLogin flow completed for Codex.\n"
    );
    assert!(output.stderr.is_empty());

    for (provider, name, flags) in [
        ("opencode", "OpenCode", &["-y"][..]),
        ("agy", "Antigravity", &[][..]),
    ] {
        let output = f
            .command()
            .args(["p", "log", "-p", provider, "--json"])
            .args(flags)
            .env("AGKIT_PROVIDER_CALLS", &calls)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            format!("Follow the {provider} sign-in prompt\n")
        );
        assert_eq!(
            read_json(output, 0),
            json!({"providerId":provider,"name":name,"completed":true})
        );
    }
    for args in [&["p", "log"][..], &["p", "log", "-p", "antigravity"][..]] {
        let output = f
            .json_command()
            .args(args)
            .env("AGKIT_PROVIDER_CALLS", &calls)
            .output()
            .unwrap();
        assert_eq!(read_json(output, 2)["code"], "invalid_request");
    }
    assert_eq!(
        fs::read_to_string(calls).unwrap(),
        "codex login\nopencode auth login\nagy acp --login\n"
    );
    assert!(!f.root.join("data").exists());
}

#[test]
fn providers_login_requires_confirmation_for_existing_or_unverified_auth() {
    let f = Fixture::new();
    let calls = f.root.join("provider-calls.txt");
    for (provider, detail) in [
        ("codex", "already has credentials"),
        ("opencode", "sign-in state is unverified"),
    ] {
        let output = f
            .json_command()
            .args(["p", "log", "-p", provider])
            .env("AGKIT_PROVIDER_CALLS", &calls)
            .output()
            .unwrap();
        let failure = read_json(output, 1);
        assert_eq!(failure["status"], "failed");
        assert_eq!(failure["code"], "confirmation_required");
        let message = failure["message"].as_str().unwrap();
        assert!(message.contains(detail));
        assert!(message.contains("--yes"));
    }
    assert_eq!(fs::read_to_string(&calls).unwrap(), "codex login status\n");

    let output = f
        .json_command()
        .args(["p", "log", "-p", "codex"])
        .env("AGKIT_PROVIDER_CALLS", &calls)
        .env("AGKIT_FIXTURE_MODE", "signed_out")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert_eq!(read_json(output, 0)["completed"], true);
    assert_eq!(
        fs::read_to_string(calls).unwrap(),
        "codex login status\ncodex login status\ncodex login\n"
    );
}

#[test]
fn providers_login_reports_native_failure_and_cancellation() {
    let f = Fixture::new();
    for (mode, exit, code, message) in [
        ("login_error", 1, "authentication", "Provider login failed"),
        ("login_cancel", 130, "cancelled", "Login was cancelled"),
    ] {
        let output = f
            .json_command()
            .args(["p", "log", "-p", "agy"])
            .env("AGKIT_FIXTURE_MODE", mode)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stderr).contains("Follow the agy sign-in prompt"));
        assert_eq!(
            read_json(output, exit),
            json!({"status":"failed","code":code,"message":message,"data":null})
        );
    }
}

#[test]
fn quota_show_reads_only_native_quota_or_usage() {
    let f = Fixture::new();
    let calls = f.root.join("provider-calls.txt");
    let read = |args: &[&str], mode: &str, code| {
        let output = f
            .json_command()
            .args(args)
            .env("AGKIT_PROVIDER_CALLS", &calls)
            .env("AGKIT_FIXTURE_MODE", mode)
            .output()
            .unwrap();
        let result = read_json(output, code);
        if code == 0 {
            let checked_at = result["checkedAt"].as_str().unwrap();
            assert!(checked_at.ends_with('Z'));
            chrono::DateTime::parse_from_rfc3339(checked_at).unwrap();
            assert_eq!(result.as_object().unwrap().len(), 4);
        }
        result
    };

    let agy = read(&["quota", "show", "--provider", "agy"], "", 0);
    assert_eq!(agy["providerId"], "agy");
    assert_eq!(agy["available"], true);
    let items = agy["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], "gemini/5h");
    assert_eq!(items[0]["name"], "Gemini / 5h");
    assert_eq!(items[0]["remainingPercent"], 42.0);
    assert_eq!(items[0]["resetAt"], "2026-01-01T00:00:00Z");
    assert_eq!(items[1]["id"], "third-party/5h");
    assert_eq!(items[1]["remainingPercent"], 75.0);

    for (provider, cell) in [("agy", "42%"), ("codex", "0%"), ("opencode", "0.012")] {
        let output = f
            .command()
            .args(["q", "s", "-p", provider])
            .env("AGKIT_PROVIDER_CALLS", &calls)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            text.lines()
                .nth(1)
                .unwrap()
                .split_whitespace()
                .collect::<Vec<_>>(),
            [
                "ID",
                "NAME",
                "KIND",
                "REMAINING",
                "RESET",
                "AT",
                "STATUS",
                "INPUT",
                "OUTPUT",
                "TOKENS",
                "COST",
                "USD"
            ]
        );
        assert!(text.split_whitespace().any(|value| value == cell));
        assert!(text.split_whitespace().any(|value| value == "none"));
    }

    let codex = read(&["q", "s", "-p", "codex"], "", 0);
    assert_eq!(codex["providerId"], "codex");
    assert_eq!(
        codex["items"][0],
        json!({
            "id":"5h", "name":"5 hours", "kind":"quota", "source":"provider_api",
            "periodSeconds":18000, "remainingPercent":80.0, "resetAt":"2026-01-01T00:00:00Z",
            "status":"ok", "inputTokens":null, "outputTokens":null, "usedTokens":null, "totalCostUsd":null
        })
    );
    assert_eq!(codex["items"][1]["id"], "7d");
    assert_eq!(codex["items"][1]["remainingPercent"], 0.0);
    assert_eq!(codex["items"][1]["status"], "exhausted");
    assert!(codex["items"][1]["resetAt"].is_null());

    let opencode = read(&["q", "s", "-p", "opencode"], "", 0);
    assert_eq!(opencode["providerId"], "opencode");
    assert_eq!(opencode["available"], true);
    assert_eq!(
        opencode["items"],
        json!([{
            "id":"usage/1d", "name":"1-day usage", "kind":"usage", "source":"local_usage",
            "periodSeconds":86400, "remainingPercent":null, "resetAt":null, "status":null,
            "inputTokens":150, "outputTokens":50, "usedTokens":200, "totalCostUsd":0.012
        }])
    );

    let empty = read(&["q", "s", "-p", "agy"], "quota_empty", 0);
    assert_eq!(empty["available"], false);
    assert_eq!(empty["items"], json!([]));
    let error = read(&["q", "s", "-p", "agy"], "quota_error", 1);
    assert_eq!(error["status"], "failed");
    assert_eq!(error["code"], "authentication");

    assert_eq!(
        fs::read_to_string(calls).unwrap(),
        concat!(
            "agy -p /quota --output-format json\n",
            "agy -p /quota --output-format json\n",
            "codex app-server --listen stdio://\n",
            "opencode stats --json --models --days 1\n",
            "codex app-server --listen stdio://\n",
            "opencode stats --json --models --days 1\n",
            "agy -p /quota --output-format json\n",
            "agy -p /quota --output-format json\n",
        )
    );
    assert!(!f.root.join("data").exists());
}

#[test]
fn quota_show_distinguishes_missing_values_from_zero_and_execution_errors() {
    let f = Fixture::new();
    let read = |provider, mode, code| {
        let output = f
            .json_command()
            .args(["q", "s", "-p", provider])
            .env("AGKIT_FIXTURE_MODE", mode)
            .output()
            .unwrap();
        read_json(output, code)
    };
    let partial = read("opencode", "quota_partial", 0);
    let usage = &partial["items"][0];
    assert_eq!(partial["available"], true);
    assert_eq!(usage["inputTokens"], 0);
    assert_eq!(usage["totalCostUsd"], 0.0);
    assert!(usage["outputTokens"].is_null());
    assert!(usage["usedTokens"].is_null());

    let empty = read("opencode", "quota_empty", 0);
    assert_eq!(empty["available"], false);
    assert_eq!(empty["items"], json!([]));
    let output = f
        .command()
        .args(["q", "s", "-p", "opencode"])
        .env("AGKIT_FIXTURE_MODE", "quota_empty")
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.lines().nth(1).unwrap().starts_with("ID  NAME"));
    assert!(text.contains("No quota or usage data available."));

    let reached = read("codex", "quota_reached", 0);
    assert_eq!(reached["items"][0]["id"], "account");
    assert_eq!(reached["items"][0]["status"], "exhausted");
    assert!(reached["items"][0]["remainingPercent"].is_null());
    let error = read("codex", "quota_error", 1);
    assert_eq!(error["status"], "failed");
    assert_eq!(error["code"], "authentication");
}

fn mcp_input(f: &Fixture, args: &[&str], input: &str) -> Output {
    let mut child = f
        .json_command()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn client_registration_and_deletion_scope_chat_sessions() {
    let f = Fixture::new();
    let run = |id: &str, args: &[&str], code| {
        read_json(f.json_command().args(["--client", id]).args(args).output().unwrap(), code)
    };
    assert_eq!(run("Editor", &["cl", "reg"], 1)["code"], "invalid_request");
    assert_eq!(run("editor", &["p", "l"], 1)["code"], "client_not_registered");
    assert_eq!(run("editor", &["cl", "reg"], 0), json!({"clientId":"editor","created":true}));
    assert_eq!(run("editor", &["clients", "register"], 0)["created"], false);
    assert_eq!(run("viewer", &["cl", "reg"], 0)["created"], true);
    assert_eq!(run("agkit", &["cl", "d", "-y"], 1)["code"], "client_reserved");

    let done = terminal(
        f.json_command()
            .args(["--client", "editor", "chat", "-p", "codex", "-m", "model-a", "private chat"])
            .output()
            .unwrap(),
        true,
    );
    let session = done["sessionId"].as_str().unwrap();
    assert_eq!(run("editor", &["s", "l"], 0)["sessions"][0]["sessionId"], session);
    assert_eq!(run("viewer", &["s", "l"], 0)["sessions"], json!([]));
    assert_eq!(run("agkit", &["s", "l"], 0)["sessions"], json!([]));
    assert_eq!(run("viewer", &["s", "hist", "--session-id", session], 1)["code"], "unknown_session");
    assert_eq!(run("viewer", &["s", "d", "--session-id", session, "-y"], 1)["code"], "unknown_session");
    assert_eq!(
        run("viewer", &["chat", "steer", "--session-id", session, "do not deliver"], 1)["code"],
        "unknown_session"
    );
    assert_eq!(run("editor", &["cl", "d", "-y"], 1)["code"], "client_in_use");
    assert_eq!(run("viewer", &["cl", "d"], 1)["code"], "confirmation_required");
    assert_eq!(run("viewer", &["cl", "d", "-y"], 0), json!({"clientId":"viewer","deleted":true}));
    assert_eq!(run("viewer", &["s", "l"], 1)["code"], "client_not_registered");
    assert_eq!(run("editor", &["s", "hist", "--session-id", session], 0)["turns"][0]["prompt"], "private chat");
}

#[test]
fn mcp_tracks_each_client_and_preserves_shared_or_externally_changed_entries() {
    let f = Fixture::new();
    let run = |id: &str, args: &[&str], code| {
        read_json(f.json_command().args(["--client", id]).args(args).output().unwrap(), code)
    };
    for id in ["editor", "viewer"] {
        run(id, &["cl", "reg"], 0);
    }
    let input = |id: &str, url: &str, replace: bool, code| {
        let mut args = vec!["--client", id, "mc", "i", "-t", "opencode", "--json-input"];
        if replace {
            args.push("--replace");
        }
        read_json(mcp_input(&f, &args, &json!({"mcpServers":{"docs":{
            "url":url,"headers":{"Authorization":"fixture-private-token"}
        }}}).to_string()), code)
    };
    let url = "https://docs.example.test/mcp";
    assert_eq!(input("editor", url, false, 0)["installed"], json!(["docs"]));
    let list = |id| run(id, &["mc", "ls", "-t", "opencode"], 0);
    assert_eq!(list("viewer")["servers"], json!([]));
    let registered = list("editor");
    assert_eq!(registered["servers"][0]["endpointHost"], "docs.example.test");
    assert_eq!(registered["servers"][0]["state"], "configured");
    assert!(!registered.to_string().contains("fixture-private-token"));
    assert_eq!(run("viewer", &["mc", "r", "-t", "opencode", "-n", "docs"], 1)["code"], "mcp_not_managed");
    assert_eq!(input("viewer", url, false, 0)["unchanged"], json!(["docs"]));
    assert_eq!(input("editor", "https://new.example.test/mcp", true, 1)["code"], "mcp_server_conflict");
    assert_eq!(run("editor", &["cl", "d", "-y"], 1)["code"], "client_in_use");

    let args = ["mc", "r", "-t", "opencode", "-n", "docs"];
    let released = run("editor", &args, 0);
    assert_eq!(released["released"], true);
    assert_eq!(released["removed"], false);
    assert_eq!(list("editor")["servers"], json!([]));
    assert_eq!(run("editor", &["cl", "d", "-y"], 0)["deleted"], true);
    let path = f.root.join(".config/opencode/opencode.json");
    let original = fs::read_to_string(&path).unwrap();
    let changed = original.replace("docs.example.test", "changed.example.test");
    fs::write(&path, &changed).unwrap();
    assert_eq!(list("viewer")["servers"][0]["state"], "changed");
    assert_eq!(run("viewer", &args, 1)["code"], "mcp_server_conflict");
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
    fs::write(&path, original).unwrap();
    assert_eq!(run("viewer", &args, 0)["removed"], true);
    assert_eq!(run("viewer", &["cl", "d", "-y"], 0)["deleted"], true);
}

#[test]
fn mcp_installs_from_file_and_stdin_and_preserves_config_until_replace() {
    let f = Fixture::new();
    let config = f.root.join(".config/opencode/opencode.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        &config,
        r#"{"theme":"system","mcp":{"other":{"url":"https://other.example/mcp"}}}"#,
    )
    .unwrap();
    let file = f.root.join(".mcp.json");
    let first = json!({"mcpServers": {"my-app": {
        "url":"https://server.example/mcp", "headers":{"Authorization":"fixture-secret"}
    }}})
    .to_string();
    fs::write(&file, &first).unwrap();

    let targets = read_json(f.json_command().args(["mcp", "list"]).output().unwrap(), 0);
    assert_eq!(targets["targets"].as_array().unwrap().len(), 16);
    assert!(targets["targets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|target| target
            == &json!({
                "id":"opencode", "name":"OpenCode", "category":"cli", "detected":true
            })));

    let output = f
        .json_command()
        .args(["mcp", "install", "--target", "opencode", "--file"])
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(
        read_json(output, 0),
        json!({
            "targetId":"opencode", "installed":["my-app"], "overwritten":[], "unchanged":[]
        })
    );
    let status = f
        .json_command()
        .args(["mc", "s", "-t", "opencode", "-n", "my-app"])
        .output()
        .unwrap();
    assert_eq!(
        read_json(status, 0),
        json!({"targetId":"opencode","name":"my-app","configured":true})
    );

    let saved = fs::read_to_string(&config).unwrap();
    let reread = mcp_input(&f, &["mc", "i", "-t", "opencode", "--json-input"], &first);
    assert!(reread.stderr.is_empty());
    assert_eq!(read_json(reread, 0)["unchanged"], json!(["my-app"]));
    assert_eq!(fs::read_to_string(&config).unwrap(), saved);

    let replacement = json!({"mcpServers": {
        "my-app":{"command":"node", "args":["server path.js"], "env":{"KEY":"fixture-secret"}},
        "new":{"url":"http://127.0.0.1:4100/mcp"}
    }})
    .to_string();
    let output = mcp_input(&f, &["mc", "i", "-t", "opencode", "-f", "-"], &replacement);
    assert_eq!(read_json(output, 1)["code"], "mcp_server_conflict");
    assert_eq!(fs::read_to_string(&config).unwrap(), saved);

    let output = mcp_input(
        &f,
        &["mc", "i", "-t", "opencode", "-f", "-", "--replace"],
        &replacement,
    );
    assert_eq!(
        read_json(output, 0),
        json!({
            "targetId":"opencode", "installed":["new"], "overwritten":["my-app"], "unchanged":[]
        })
    );
    let native: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    assert_eq!(native["theme"], "system");
    assert_eq!(native["mcp"]["other"]["url"], "https://other.example/mcp");
    assert_eq!(
        native["mcp"]["my-app"]["command"],
        json!(["node", "server path.js"])
    );
    assert_eq!(
        native["mcp"]["my-app"]["environment"]["KEY"],
        "fixture-secret"
    );

    for removed in [true, false] {
        let output = f
            .json_command()
            .args(["mc", "r", "-t", "opencode", "-n", "my-app"])
            .output()
            .unwrap();
        assert_eq!(
            read_json(output, 0),
            json!({"targetId":"opencode","name":"my-app","removed":removed})
        );
    }
}

#[test]
fn mcp_setup_rejects_invalid_input_and_refuses_to_overwrite_unreadable_config() {
    let f = Fixture::new();
    let args = ["mc", "i", "-t", "opencode", "--json-input"];
    for input in [
        "{",
        r#"{"mcpServers":{"x":{"url":"wrong"}}}"#,
        r#"{"mcpServers":{"x":{"url":"https://example.test/mcp"}," x ":{"command":"node"}}}"#,
    ] {
        assert_eq!(
            read_json(mcp_input(&f, &args, input), 1)["code"],
            "invalid_request"
        );
    }
    let output = f
        .json_command()
        .args(["mc", "i", "-t", "opencode"])
        .output()
        .unwrap();
    assert_eq!(read_json(output, 1)["code"], "invalid_request");
    let output = f
        .json_command()
        .args(["mc", "i", "-t", "unknown-target"])
        .output()
        .unwrap();
    assert_eq!(
        read_json(output, 1)["message"],
        "Unknown MCP target: unknown-target"
    );
    let output = f
        .json_command()
        .args(args)
        .args(["-f", "-"])
        .output()
        .unwrap();
    assert_eq!(read_json(output, 2)["code"], "invalid_request");
    assert!(!f.root.join(".config").exists());

    let config = f.root.join(".config/opencode/opencode.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let input = r#"{"mcpServers":{"x":{"url":"https://example.test/mcp"}}}"#;
    for malformed in [
        r#"{"mcp": {"x":"unfinished}"#,
        r#"{"mcp": ["not a registry"]}"#,
        r#"{"mcp": {}, "mcp": {}}"#,
    ] {
        fs::write(&config, malformed).unwrap();
        let output = mcp_input(&f, &args, input);
        assert_eq!(read_json(output, 1)["code"], "mcp_config_invalid");
        let output = f
            .json_command()
            .args(["mc", "r", "-t", "opencode", "-n", "x"])
            .output()
            .unwrap();
        assert_eq!(read_json(output, 1)["code"], "mcp_config_invalid");
        assert_eq!(fs::read_to_string(&config).unwrap(), malformed);
    }
}

#[test]
fn mcp_uses_separate_configs_for_agy_and_antigravity_editor() {
    let f = Fixture::new();
    let editor = f.root.join(".gemini/antigravity/mcp_config.json");
    let existing = r#"{"mcpServers":{"fixture":{"serverUrl":"https://editor.test/mcp"}}}"#;
    fs::create_dir_all(editor.parent().unwrap()).unwrap();
    fs::write(&editor, existing).unwrap();

    let run = |args: &[&str]| read_json(f.json_command().args(args).output().unwrap(), 0);
    assert_eq!(
        run(&["mc", "s", "-t", "antigravity", "-n", "fixture"])["configured"],
        true
    );
    assert_eq!(
        run(&["mc", "s", "-t", "agy", "-n", "fixture"])["configured"],
        false
    );
    let input = r#"{"mcpServers":{"fixture":{"url":"https://cli.test/mcp"}}}"#;
    let output = mcp_input(&f, &["mc", "i", "-t", "agy", "--json-input"], input);
    assert_eq!(read_json(output, 0)["targetId"], "agy");
    let path = f.root.join(".gemini/config/mcp_config.json");
    let native: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        native["mcpServers"]["fixture"]["serverUrl"],
        "https://cli.test/mcp"
    );
    assert_eq!(
        run(&["mc", "s", "-t", "agy", "-n", "fixture"])["configured"],
        true
    );
    assert_eq!(
        run(&["mc", "r", "-t", "agy", "-n", "fixture"])["removed"],
        true
    );
    assert_eq!(fs::read_to_string(editor).unwrap(), existing);
}

#[test]
fn mcp_keeps_existing_jsonc_comments_and_unrelated_properties() {
    let f = Fixture::new();
    let config = f.root.join(".config/opencode/opencode.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "{\n  // keep this comment\n  \"theme\": \"system\",\n  \"mcp\": {\n    \"other\": {\"url\": \"https://other.example/mcp\"},\n  },\n}\n").unwrap();
    let output = mcp_input(
        &f,
        &["mc", "i", "-t", "opencode", "--json-input"],
        r#"{"mcpServers":{"my-app":{"url":"https://server.example/mcp"}}}"#,
    );
    assert_eq!(read_json(output, 0)["installed"], json!(["my-app"]));
    let output = f
        .json_command()
        .args(["mc", "r", "-t", "opencode", "-n", "my-app"])
        .output()
        .unwrap();
    assert_eq!(read_json(output, 0)["removed"], true);
    let saved = fs::read_to_string(&config).unwrap();
    assert!(saved.contains("// keep this comment\n  \"theme\": \"system\","));
    assert!(saved.contains("\"other\": {\"url\": \"https://other.example/mcp\"}"));
}

#[test]
fn mcp_edits_toml_and_yaml_and_serializes_concurrent_installs() {
    let f = Fixture::new();
    let codex_path = f.root.join(".codex/config.toml");
    fs::create_dir_all(codex_path.parent().unwrap()).unwrap();
    fs::write(&codex_path, "# keep this\nmodel = 'some-model'\n").unwrap();
    let install = |name: &str| {
        let path = f.root.join(format!("{name}.json"));
        fs::write(
            &path,
            json!({"mcpServers": {(name): {
                "url":"https://example.test/mcp", "headers":{"X.Test":"keep-in-config"}
            }}})
            .to_string(),
        )
        .unwrap();
        f.json_command()
            .args(["mc", "i", "-t", "codex", "-f"])
            .arg(path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = install("my.app");
    let second = install("another");
    assert_eq!(
        read_json(first.wait_with_output().unwrap(), 0)["installed"],
        json!(["my.app"])
    );
    assert_eq!(
        read_json(second.wait_with_output().unwrap(), 0)["installed"],
        json!(["another"])
    );
    let native = fs::read_to_string(&codex_path).unwrap();
    assert!(native.contains("# keep this\nmodel = 'some-model'"));
    for name in ["my.app", "another"] {
        let output = f
            .json_command()
            .args(["mcp", "status", "-t", "codex", "-n", name])
            .output()
            .unwrap();
        assert_eq!(read_json(output, 0)["configured"], true);
    }
    assert!(native.contains("\"X.Test\""));

    let xdg = f.root.join("xdg");
    let yaml = xdg.join("goose/config.yaml");
    fs::create_dir_all(yaml.parent().unwrap()).unwrap();
    fs::write(&yaml, "# existing settings\nmodel: fixture\nextensions:\n  local:\n    name: local\n    type: stdio\n    cmd: node\n").unwrap();
    let file = f.root.join("goose.json");
    fs::write(
        &file,
        r#"{"mcpServers":{"my-app":{"command":"node","args":["server path.js"]}}}"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        f.json_command()
            .env("XDG_CONFIG_HOME", &xdg)
            .args(args)
            .output()
            .unwrap()
    };
    let args = ["mc", "i", "-t", "goose", "-f", file.to_str().unwrap()];
    assert_eq!(read_json(run(&args), 0)["installed"], json!(["my-app"]));
    assert_eq!(read_json(run(&args), 0)["unchanged"], json!(["my-app"]));
    let contents = fs::read_to_string(&yaml).unwrap();
    assert!(contents.contains("# existing settings\nmodel: fixture"));
    assert!(contents.contains("  local:"));
    assert_eq!(
        read_json(run(&["mc", "s", "-t", "goose", "-n", "my-app"]), 0)["configured"],
        true
    );
    assert_eq!(
        read_json(run(&["mc", "r", "-t", "goose", "-n", "my-app"]), 0)["removed"],
        true
    );
    assert_eq!(
        read_json(run(&["mc", "s", "-t", "goose", "-n", "local"]), 0)["configured"],
        true
    );
}

#[test]
fn advertises_short_commands_at_each_level() {
    let f = Fixture::new();
    for args in [["--help"], ["help"]] {
        let output = f.command().args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let help = String::from_utf8(output.stdout).unwrap();
        let shortcuts = help.split_once("Command shortcuts:\n").unwrap().1;
        for (full, short) in [
            ("agkit clients register", "agkit cl reg"),
            ("agkit clients delete", "agkit cl d"),
            ("agkit chat", "agkit c"),
            ("agkit providers list", "agkit p l"),
            ("agkit providers status", "agkit p s"),
            ("agkit providers login", "agkit p log"),
            ("agkit models list", "agkit m l"),
            ("agkit quota show", "agkit q s"),
            ("agkit mcp list", "agkit mc l"),
            ("agkit mcp installed", "agkit mc ls"),
            ("agkit mcp status", "agkit mc s"),
            ("agkit mcp install", "agkit mc i"),
            ("agkit mcp remove", "agkit mc r"),
            ("agkit sessions list", "agkit s l"),
            ("agkit sessions history", "agkit s hist"),
            ("agkit sessions delete", "agkit s d"),
        ] {
            assert!(
                shortcuts.lines().any(|line| {
                    line.trim_start()
                        .strip_prefix(full)
                        .is_some_and(|tail| tail.trim() == short)
                }),
                "{help}"
            );
        }
    }
    for (args, expected) in [
        (
            &["--help"][..],
            &[
                "chat",
                "--client <ID>",
                "[alias: c]",
                "[alias: p]",
                "[alias: m]",
                "[alias: s]",
            ][..],
        ),
        (
            &["p", "--help"][..],
            &[
                "list",
                "[alias: l]",
                "status",
                "[alias: s]",
                "login",
                "[alias: log]",
            ][..],
        ),
        (&["m", "--help"][..], &["list", "[alias: l]"][..]),
        (&["q", "--help"][..], &["show", "[alias: s]"][..]),
        (
            &["s", "--help"][..],
            &["list", "history", "[alias: l]", "[alias: hist]"][..],
        ),
        (
            &["s", "hist", "-h"][..],
            &["--session-id", "--before-sequence"][..],
        ),
    ] {
        let output = f.command().args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let help = String::from_utf8(output.stdout).unwrap();
        for fragment in expected {
            assert!(help.contains(fragment), "{help}");
        }
    }
}

#[test]
fn deletes_linked_provider_sessions_and_retries_only_unfinished_work() {
    let f = Fixture::new();
    let init = terminal(
        f.chat(request(None, "agy", "m", "one"), "delete_fixture"),
        true,
    );
    let id = init["sessionId"].as_str().unwrap();
    for provider in ["codex", "opencode"] {
        terminal(f.chat(request(Some(id), provider, "m", "two"), ""), true);
    }
    let calls = f.root.join("deletions.log");
    let workspace = f.root.join("data/workspaces").join(id);
    fs::write(workspace.join("keep-until-deleted"), "fixture").unwrap();
    let delete = |options: &[&str], mode: &str| {
        f.json_command()
            .args(["s", "d", "--session-id", id])
            .args(options)
            .env("AGKIT_DELETE_CALLS", &calls)
            .env("AGKIT_FIXTURE_MODE", mode)
            .output()
            .unwrap()
    };
    assert_eq!(
        read_json(delete(&[], ""), 1)["code"],
        "confirmation_required"
    );
    assert!(!calls.exists());
    let changed_profile = f
        .json_command()
        .args(["sessions", "delete", "--session-id", id, "--yes"])
        .env("CODEX_HOME", f.root.join("different-profile"))
        .env("AGKIT_DELETE_CALLS", &calls)
        .output()
        .unwrap();
    assert_eq!(read_json(changed_profile, 1)["code"], "profile_mismatch");
    assert!(!calls.exists());

    let lock_path = f.root.join("data/locks").join(id);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path)
        .unwrap();
    lock.try_lock().unwrap();
    assert_eq!(read_json(delete(&["-y"], ""), 1)["code"], "session_busy");
    assert!(!calls.exists());
    drop(lock);

    let active = read_json(delete(&["-y"], "agy_active"), 1);
    assert!(active["message"].as_str().unwrap().contains("agy"));
    let failure = read_json(delete(&["-y"], "delete_error"), 1);
    assert_eq!(failure["status"], "failed");
    assert_eq!(failure["code"], "permission_denied");
    assert!(failure["message"].as_str().unwrap().contains("codex"));
    assert!(workspace.join("keep-until-deleted").exists());
    let db = f.database();
    let mappings = || {
        let mut statement = db.prepare("SELECT provider_id FROM provider_sessions WHERE session_id = ?1 ORDER BY provider_id").unwrap();
        statement
            .query_map([id], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    assert_eq!(mappings(), ["codex", "opencode"]);
    assert_eq!(
        terminal(
            f.chat(request(Some(id), "opencode", "m", "stay deleted"), ""),
            false
        )["code"],
        "session_deleting"
    );

    assert_eq!(
        read_json(delete(&["--yes"], "missing_session"), 0),
        json!({"sessionId":id,"deleted":true})
    );
    assert!(!workspace.exists());
    assert!(mappings().is_empty());
    for table in ["sessions", "turns", "session_deletions"] {
        let count: i64 = db
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE session_id = ?1"),
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
    assert_eq!(read_json(delete(&["-y"], ""), 1)["code"], "unknown_session");
    assert_eq!(
        fs::read_to_string(calls)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "agy conversations clean --yes 6a26ed54-1498-407b-b006-a818b32f7e31",
            "agy conversations clean --dry-run 6a26ed54-1498-407b-b006-a818b32f7e31",
            "agy conversations clean --yes 6a26ed54-1498-407b-b006-a818b32f7e31",
            "agy conversations clean --dry-run 6a26ed54-1498-407b-b006-a818b32f7e31",
            "codex thread/delete thread-fixture",
            "codex thread/delete thread-fixture",
            "opencode session delete ses_fixture",
        ]
    );
}

#[test]
fn lists_sessions_with_stable_cursor_and_isolated_data_dirs() {
    let f = Fixture::new();
    let list = |args: &[&str]| read_json(f.json_command().args(args).output().unwrap(), 0);
    assert_eq!(list(&["s", "l"]), json!({"sessions":[],"nextCursor":null}));
    assert!(!f.root.join("data").exists());
    let new_chat = || terminal(f.chat(request(None, "codex", "model-a", "hello"), ""), true);
    let first = new_chat();
    let second = new_chat();
    let first_id = first["sessionId"].as_str().unwrap();
    let second_id = second["sessionId"].as_str().unwrap();
    f.database()
        .execute("UPDATE sessions SET created_at_ms = 42", [])
        .unwrap();

    let page = list(&["sessions", "list", "--limit", "1"]);
    assert_eq!(page, list(&["s", "list", "--limit", "1"]));
    assert_eq!(page, list(&["sessions", "l", "--limit", "1"]));
    let rows = page["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sessionId"], first_id.max(second_id));
    assert_eq!(rows[0]["createdAtMs"], 42);
    assert!(rows[0]["updatedAtMs"].is_i64());
    assert_eq!(rows[0].as_object().unwrap().len(), 3);
    let cursor = page["nextCursor"].as_str().unwrap();

    new_chat();
    terminal(
        f.chat(
            request(Some(first_id.min(second_id)), "codex", "model-a", "again"),
            "",
        ),
        true,
    );
    let next = list(&["s", "l", "--cursor", cursor, "--limit", "1"]);
    assert_eq!(next["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(next["sessions"][0]["sessionId"], first_id.min(second_id));
    assert!(next["nextCursor"].is_null());

    let error = f
        .json_command()
        .args(["s", "l", "--cursor", "invalid"])
        .output()
        .unwrap();
    assert_eq!(read_json(error, 1)["code"], "invalid_request");
    for limit in ["0", "101"] {
        let invalid = f
            .json_command()
            .args(["s", "l", "--limit", limit])
            .output()
            .unwrap();
        assert_eq!(read_json(invalid, 2)["code"], "invalid_request");
    }
    let other = Fixture::new();
    let output = other.json_command().args(["s", "l"]).output().unwrap();
    assert_eq!(
        read_json(output, 0),
        json!({"sessions":[],"nextCursor":null})
    );
    let output = other
        .json_command()
        .args(["s", "hist", "--session-id", first_id])
        .output()
        .unwrap();
    assert_eq!(read_json(output, 1)["code"], "unknown_session");
    assert!(!other.root.join("data").exists());

    fs::create_dir(other.root.join("data")).unwrap();
    let db = other.database();
    let output = other.json_command().args(["s", "l"]).output().unwrap();
    assert_eq!(
        read_json(output, 0),
        json!({"sessions":[],"nextCursor":null})
    );
    db.execute("CREATE TABLE unrelated (id INTEGER)", [])
        .unwrap();
    let output = other.json_command().args(["s", "l"]).output().unwrap();
    assert_eq!(read_json(output, 1)["code"], "unsupported_schema");
    db.pragma_update(None, "user_version", 999).unwrap();
    let output = other
        .json_command()
        .args(["s", "hist", "--session-id", first_id])
        .output()
        .unwrap();
    assert_eq!(read_json(output, 1)["code"], "unsupported_schema");
}

#[test]
fn reads_paginated_finished_turns_while_chat_is_running() {
    let f = Fixture::new();
    let first = terminal(
        f.chat(json!({"providerId":"codex","prompt":"first"}), ""),
        true,
    );
    let id = first["sessionId"].as_str().unwrap();
    let failure = terminal(
        f.chat(request(Some(id), "codex", "model-a", "second"), "failed"),
        false,
    );
    let mut running = f.start(request(Some(id), "codex", "model-a", "third"), "cancel");
    wait_for_count(&f, 3);
    let page = |group, action, before: &[&str]| {
        let output = f
            .json_command()
            .args([group, action, "--session-id", id, "--limit", "1"])
            .args(before)
            .output()
            .unwrap();
        read_json(output, 0)
    };
    let recent = page("sessions", "history", &[]);
    assert!(running.try_wait().unwrap().is_none());
    assert_eq!(recent["sessionId"], id);
    assert_eq!(recent["nextBeforeSequence"], 2);
    let failed = &recent["turns"][0];
    assert_eq!(failed["sequence"], 2);
    assert_eq!(failed["providerId"], "codex");
    assert_eq!(failed["model"], "model-a");
    assert_eq!(failed["status"], "failed");
    assert!(failed["answer"].is_null());
    assert_eq!(failed["error"]["code"], failure["code"]);
    assert_eq!(failed["error"]["message"], failure["message"]);
    assert!(failed["startedAtMs"].as_i64().unwrap() <= failed["finishedAtMs"].as_i64().unwrap());

    let old = page("s", "hist", &["--before-sequence", "2"]);
    assert_eq!(old, page("sessions", "hist", &["--before-sequence", "2"]));
    assert_eq!(old, page("s", "history", &["--before-sequence", "2"]));
    assert_eq!(old["turns"][0]["sequence"], 1);
    assert_eq!(old["turns"][0]["prompt"], "first");
    assert_eq!(old["turns"][0]["status"], "completed");
    assert_eq!(old["turns"][0]["answer"], "Codex answer");
    assert!(old["turns"][0]["model"].is_null());
    assert!(old["turns"][0]["effort"].is_null());
    assert!(old["turns"][0]["error"].is_null());
    assert!(old["nextBeforeSequence"].is_null());
    assert!(Command::new("/bin/kill")
        .args(["-TERM", &running.id().to_string()])
        .status()
        .unwrap()
        .success());
    assert_eq!(
        terminal(running.wait_with_output().unwrap(), false)["code"],
        "cancelled"
    );
    assert_eq!(page("s", "hist", &[])["turns"][0]["status"], "cancelled");
    assert_eq!(f.audit().len(), 3);
    let invalid = f
        .json_command()
        .args(["s", "hist", "--session-id", "thread-fixture"])
        .output()
        .unwrap();
    assert_eq!(read_json(invalid, 1)["code"], "unknown_session");
}

#[test]
fn documents_cli_and_validates_requests_before_running_providers() {
    let f = Fixture::new();
    for flag in ["-h", "--help"] {
        let output = f.command().arg(flag).output().unwrap();
        assert!(output.status.success(), "{flag}");
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains("-v, --version"), "{help}");
        assert!(help.contains("--json"), "{help}");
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
            f.chat(request(None, "antigravity", "m", "hello"), ""),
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
    for (command, provider_flag, model_flag, model) in [
        ("chat", "--provider", "--model", "model-a"),
        ("c", "-p", "-m", "model-b"),
    ] {
        let output = f
            .json_command()
            .args([command, provider_flag, "codex", model_flag, model, "hello"])
            .output()
            .unwrap();
        assert_eq!(terminal(output, true)["answer"], "Codex answer");
    }
    let request = json!({"providerId": "codex", "prompt": "hello"});
    assert_eq!(
        terminal(
            f.start_chat("c", request, "", true)
                .wait_with_output()
                .unwrap(),
            true
        )["answer"],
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
        ("agy", "model-a", "third"),
        ("codex", "model-b", "fourth"),
        ("codex", "model-b", "fifth"),
        ("opencode", "opencode/model-y", "sixth"),
        ("agy", "model-b", "seventh"),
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
    for (provider, path) in [
        ("codex", ".codex"),
        ("opencode", ".local/share/opencode"),
        ("antigravity", ".gemini/antigravity-cli"),
    ] {
        let profile: String = db.query_row(
            "SELECT profile_key FROM provider_sessions WHERE session_id = ?1 AND provider_id = ?2",
            [id, provider],
            |row| row.get(0),
        ).unwrap();
        assert_eq!(Path::new(&profile), f.root.join(path));
    }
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
fn agy_resumes_sessions_stored_under_the_antigravity_adapter_id() {
    let f = Fixture::new();
    let id = Uuid::new_v4().to_string();
    let profile = f.root.join(".gemini/antigravity-cli");
    fs::create_dir(f.root.join("data")).unwrap();
    let db = f.database();
    db.execute_batch(include_str!("../migrations/001_create_session_tables.sql"))
        .unwrap();
    db.pragma_update(None, "user_version", 1).unwrap();
    db.execute(
        "INSERT INTO sessions (session_id, next_sequence, created_at_ms, updated_at_ms)
         VALUES (?1, 2, 1, 2)",
        [&id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO provider_sessions (session_id, provider_id, provider_session_id, profile_key,
              last_completed_sequence, updated_at_ms)
         VALUES (?1, 'antigravity', 'conversation-fixture', ?2, 1, 2)",
        rusqlite::params![id, profile.to_str().unwrap()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO turns (session_id, sequence, turn_id, provider_id, model_id, prompt,
              answer, status, started_at_ms, finished_at_ms)
         VALUES (?1, 1, 'turn-old', 'antigravity', 'model-a', 'Old prompt',
              'Old answer', 'completed', 1, 2)",
        [&id],
    )
    .unwrap();
    drop(db);

    let history = f
        .json_command()
        .args(["s", "hist", "--session-id", &id])
        .output()
        .unwrap();
    let history = read_json(history, 0);
    assert_eq!(history["turns"][0]["providerId"], "agy");
    assert_eq!(history["turns"][0]["answer"], "Old answer");
    let output = f
        .json_command()
        .args([
            "chat",
            "-p",
            "agy",
            "-m",
            "model-b",
            "--session-id",
            &id,
            "resume",
        ])
        .output()
        .unwrap();
    assert_eq!(terminal(output, true)["sessionId"], id);
    let audit = f.audit();
    assert_eq!(audit.len(), 1);
    assert_eq!(
        (&*audit[0].0, &*audit[0].1),
        ("agy", "conversation-fixture")
    );
}

#[test]
fn opencode_resume_rejects_a_different_adapter_profile() {
    let f = Fixture::new();
    let profile_root = f.root.join("custom-data");
    let first = terminal(
        f.json_command()
            .env("XDG_DATA_HOME", &profile_root)
            .args(["chat", "-p", "opencode", "-m", "model-x", "first"])
            .output()
            .unwrap(),
        true,
    );
    let id = first["sessionId"].as_str().unwrap();
    let profile: String = f.database().query_row(
        "SELECT profile_key FROM provider_sessions WHERE session_id = ?1 AND provider_id = 'opencode'",
        [id],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(Path::new(&profile), profile_root.join("opencode"));

    let error = terminal(
        f.chat(
            request(Some(id), "opencode", "model-x", "wrong profile"),
            "",
        ),
        false,
    );
    assert_eq!(error["code"], "profile_mismatch");
    assert_eq!(f.audit().len(), 1);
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
            f.chat(request(Some(id), "agy", "model-a", &second_prompt), ""),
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
    let other = f.start(request(Some(id), "agy", "model-a", "third"), "");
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
            request(Some(id), "agy", "model-a", "after cancellation"),
            "",
        ),
        true,
    );
    assert_eq!(
        f.audit()[2].3["reference_history"],
        json!([{"sequence":1,"prompt":"first","answer":"Codex answer"}])
    );
}
