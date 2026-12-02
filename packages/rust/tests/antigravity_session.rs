#![cfg(unix)]

use std::{env, path::Path};

use agent_kit::providers::types::{AgentProviderConfig, AgentTurnRequest};
use agent_kit::AgentClient;

#[tokio::test]
async fn antigravity_lists_supported_models_and_keeps_the_session_across_models() {
    // This integration test runs in its own process.
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/test-fixtures");
    env::set_var("PATH", fixtures);
    let client = AgentClient::new("test");
    let models = client
        .list_models("antigravity", &AgentProviderConfig::default())
        .await
        .unwrap();
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gemini-4-hydrogen", "gemini-4-neon"]);
    assert_eq!(models[0].effort_levels, ["low", "high"]);
    assert_eq!(models[1].effort_levels, ["medium"]);

    let first = client
        .run_turn(
            "antigravity",
            AgentTurnRequest {
                chat_id: "app-chat".into(),
                model: Some("gemini-4-hydrogen-low".into()),
                ..AgentTurnRequest::new("start")
            },
        )
        .await
        .unwrap();
    assert_eq!(first.session_id, "agy-fixture");
    assert_eq!(first.answer, "ok");

    let resume = |prompt| AgentTurnRequest {
        chat_id: "app-chat".into(),
        model: Some("gemini-4-neon-medium".into()),
        session_id: Some(first.session_id.clone()),
        ..AgentTurnRequest::new(prompt)
    };
    for prompt in ["resume", "no-id"] {
        let result = client
            .run_turn("antigravity", resume(prompt))
            .await
            .unwrap();
        assert_eq!(result.session_id, first.session_id);
        assert_eq!(result.answer, "remembered");
    }
    for (prompt, error) in [
        ("mismatch", "different conversation ID"),
        ("error", "Antigravity fixture failed"),
    ] {
        let result = client
            .run_turn("antigravity", resume(prompt))
            .await
            .unwrap_err();
        assert!(result.message.contains(error));
    }
}
