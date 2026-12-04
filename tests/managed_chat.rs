#![cfg(unix)]

use std::{env, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

use agent_kit::managed::{AgkitClient, CommandRun};
use serde_json::{json, Value};

#[tokio::test]
async fn embedded_client_answers_and_cancels_native_input_requests() {
    let directory = tempfile::tempdir().unwrap();
    let bin = directory.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chat-input/provider-cli");
    for provider in ["codex", "agy"] {
        let binary = bin.join(provider);
        fs::copy(&fixture, &binary).unwrap();
        fs::set_permissions(binary, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = env::join_paths(
        std::iter::once(bin).chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    // A separate integration-test process owns this environment.
    env::set_var("PATH", path);
    env::set_var("AGKIT_TEST_QUESTIONS", "one");

    let client =
        AgkitClient::from_client_path(directory.path().join("data"), "agkit".into()).unwrap();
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
    let other =
        AgkitClient::from_client_path(directory.path().join("data"), "viewer".into()).unwrap();
    assert_eq!(
        event(&other.run(json!({"command":"clients register"}))).await["data"]["created"],
        true
    );
    assert_eq!(
        event(&other.run(answers(&question))).await["code"],
        "input_not_pending"
    );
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

    for provider in ["codex", "agy"] {
        let received = directory.path().join(format!("cancel-{provider}"));
        env::set_var("AGKIT_TEST_CANCEL_ACK", &received);
        let mut request = request.clone();
        request["providerId"] = json!(provider);
        let turn = client.run(request);
        let question = event(&turn).await;
        assert_eq!(question["data"]["type"], "input_required");
        turn.cancel();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !received.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("The provider did not receive the native cancellation");
        assert_eq!(fs::read_to_string(&received).unwrap().trim(), provider);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), turn.read_event())
                .await
                .is_err(),
            "Turn ended before the provider confirmed cancellation"
        );
        fs::write(received.with_extension("release"), "continue").unwrap();
        assert_eq!(event(&turn).await["code"], "cancelled");
        assert!(turn.read_event().await.is_none());
        assert_eq!(
            event(&client.run(answers(&question))).await["code"],
            "input_not_pending"
        );
    }
}

async fn event(command: &CommandRun) -> Value {
    tokio::time::timeout(Duration::from_secs(8), command.read_event())
        .await
        .unwrap()
        .unwrap()
}
