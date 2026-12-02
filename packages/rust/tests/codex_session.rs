#![cfg(unix)]

use std::{env, path::Path};

use agent_kit::providers::types::{AgentProviderConfig, AgentTurnRequest};
use agent_kit::AgentClient;

#[tokio::test]
async fn codex_lists_supported_models_and_keeps_the_session_across_models() {
    // This integration test runs in its own process.
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/test-fixtures");
    env::set_var("PATH", fixtures);
    let client = AgentClient::new("test");
    let models = client
        .list_models("codex", &AgentProviderConfig::default())
        .await
        .unwrap();
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gpt-6.2-sol", "gpt-6-luna"]);
    assert_eq!(models[0].effort_levels, ["low"]);

    let first = client
        .run_turn(
            "codex",
            AgentTurnRequest {
                chat_id: "app-chat".into(),
                model: Some("gpt-6.2-sol".into()),
                ..AgentTurnRequest::new("start")
            },
        )
        .await
        .unwrap();
    assert_eq!(first.session_id, "codex-fixture");
    assert_eq!(first.answer, "ok");

    let resume = |prompt| AgentTurnRequest {
        chat_id: "app-chat".into(),
        model: Some("gpt-6-luna".into()),
        session_id: Some(first.session_id.clone()),
        ..AgentTurnRequest::new(prompt)
    };
    for prompt in ["resume", "no-id"] {
        let result = client.run_turn("codex", resume(prompt)).await.unwrap();
        assert_eq!(result.session_id, first.session_id);
        assert_eq!(result.answer, "remembered");
    }
    let mismatch = client
        .run_turn("codex", resume("mismatch"))
        .await
        .unwrap_err();
    assert!(mismatch.message.contains("different thread ID"));
    let missing = client
        .run_turn(
            "codex",
            AgentTurnRequest {
                chat_id: "app-chat".into(),
                model: Some("gpt-6.2-sol".into()),
                ..AgentTurnRequest::new("missing")
            },
        )
        .await
        .unwrap_err();
    assert!(missing.message.contains("without returning a thread ID"));
}
