#![cfg(unix)]

use std::{
    collections::HashMap, env, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration,
};

use agent_kit::managed::{
    ChatEvent, ChatProvider, ChatRequest, ChatTurn, ManagedClient, ManagedError,
};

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

    let client = ManagedClient::from_path(directory.path().join("data")).unwrap();
    let request = ChatRequest {
        session_id: None,
        provider_id: ChatProvider::Codex,
        model: Some("fixture".into()),
        effort: Some("default".into()),
        prompt: "Ask a question".into(),
        stream: true,
        steerable: false,
        interactive: true,
    };
    let turn = client.start_chat(request.clone()).unwrap();
    let ChatEvent::InputRequired {
        request_id,
        session_id,
        ..
    } = event(&turn).await
    else {
        panic!("Expected a native question");
    };
    let answers = HashMap::from([("tree".into(), vec!["Cedar".into()])]);
    assert!(
        client
            .answer(request_id.clone(), answers.clone())
            .await
            .unwrap()
            .submitted
    );
    assert!(matches!(
        client.answer(request_id, answers.clone()).await,
        Err(ManagedError::Failed { code, .. }) if code == "input_not_pending"
    ));
    assert!(matches!(event(&turn).await, ChatEvent::AnswerDelta { .. }));
    assert!(matches!(
        event(&turn).await, ChatEvent::Completed { session_id: id, answer }
        if id == session_id && answer == "received"
    ));
    assert!(turn.next_event().await.is_none());

    let turn = client.start_chat(request).unwrap();
    let ChatEvent::InputRequired { request_id, .. } = event(&turn).await else {
        panic!("Expected a native question");
    };
    turn.cancel();
    assert!(matches!(event(&turn).await, ChatEvent::Failed { code, .. } if code == "cancelled"));
    assert!(matches!(
        client.answer(request_id, answers).await,
        Err(ManagedError::Failed { code, .. }) if code == "input_not_pending"
    ));
}

async fn event(turn: &ChatTurn) -> ChatEvent {
    tokio::time::timeout(Duration::from_secs(8), turn.next_event())
        .await
        .unwrap()
        .unwrap()
}
