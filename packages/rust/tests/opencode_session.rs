#![cfg(unix)]

use std::{env, path::Path};

use agent_kit::providers::types::AgentTurnRequest;
use agent_kit::AgentClient;

#[tokio::test]
async fn opencode_keeps_the_same_session_when_switching_models() {
    // This integration test runs in its own process.
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/test-fixtures");
    env::set_var("PATH", fixtures);

    let client = AgentClient::new("test");
    let initial = |prompt| AgentTurnRequest {
        chat_id: "app-chat".into(),
        model: Some("opencode/deepseek-v4.1-flash-free".into()),
        ..AgentTurnRequest::new(prompt)
    };
    let first = client.run_turn("opencode", initial("start")).await.unwrap();
    assert_eq!(first.session_id, "ses_fixture");

    let continued = |prompt| AgentTurnRequest {
        chat_id: "app-chat".into(),
        model: Some("opencode/mimo-v2.6-flash-free".into()),
        session_id: Some(first.session_id.clone()),
        ..AgentTurnRequest::new(prompt)
    };
    for prompt in ["resume", "confirm"] {
        let result = client
            .run_turn("opencode", continued(prompt))
            .await
            .unwrap();
        assert_eq!(result.session_id, first.session_id);
        assert_eq!(result.answer, "remembered");
    }

    let mismatch = client
        .run_turn("opencode", continued("mismatch"))
        .await
        .unwrap_err();
    assert!(mismatch.message.contains("different session"));
    let missing = client
        .run_turn("opencode", initial("missing"))
        .await
        .unwrap_err();
    assert!(missing.message.contains("without returning a session ID"));
}
