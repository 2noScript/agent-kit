#![cfg(unix)]

use std::{env, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

use agent_kit::managed::{AgkitClient, CommandRun};
use serde_json::{json, Value};

#[tokio::test]
async fn embedded_client_answers_and_cancels_native_input_requests() {
    let directory = tempfile::tempdir().unwrap();
    let bin = directory.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let codex = bin.join("codex");
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chat-input/provider-cli");
    fs::copy(fixture, &codex).unwrap();
    fs::set_permissions(codex, fs::Permissions::from_mode(0o700)).unwrap();
    let path = env::join_paths(
        std::iter::once(bin).chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    // A separate integration-test process owns this environment.
    env::set_var("PATH", path);
    env::set_var("AGKIT_TEST_QUESTIONS", "one");

    let client = AgkitClient::from_path(directory.path().join("data")).unwrap();
    let request = json!({
        "command":"chat", "providerId":"codex", "model":"fixture", "effort":"default",
        "prompt":"Ask a question", "stream":true, "interactive":true,
    });
    let turn = client.run(request.clone());
    let question = event(&turn).await;
    assert_eq!(question["data"]["type"], "input_required");
    let answers = |question: &Value| {
        json!({
            "command":"chat answer", "requestId":question["data"]["requestId"],
            "answers":{"tree":["Cedar"]},
        })
    };
    assert_eq!(
        event(&client.run(answers(&question))).await["data"]["submitted"],
        true
    );
    assert_eq!(
        event(&client.run(answers(&question))).await["code"],
        "input_not_pending"
    );
    assert_eq!(event(&turn).await["data"]["type"], "answer_delta");
    let done = event(&turn).await;
    assert_eq!(done["data"]["type"], "completed");
    assert_eq!(done["data"]["sessionId"], question["data"]["sessionId"]);
    assert_eq!(done["data"]["answer"], "received");
    assert!(turn.read_event().await.is_none());
    let history = client.run(json!({
        "command":"sessions history", "sessionId":done["data"]["sessionId"],
    }));
    assert_eq!(
        event(&history).await["data"]["turns"][0]["prompt"],
        "Ask a question"
    );

    let turn = client.run(request);
    let question = event(&turn).await;
    assert_eq!(question["data"]["type"], "input_required");
    turn.cancel();
    assert_eq!(event(&turn).await["code"], "cancelled");
    assert!(turn.read_event().await.is_none());
    assert_eq!(
        event(&client.run(answers(&question))).await["code"],
        "input_not_pending"
    );
}

async fn event(command: &CommandRun) -> Value {
    tokio::time::timeout(Duration::from_secs(8), command.read_event())
        .await
        .unwrap()
        .unwrap()
}
