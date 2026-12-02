use agent_kit::console::AgentConsoleService;
use agent_kit::human_input::{plan_human_hold, plan_human_typing, TypingAction};
use agent_kit::mcp_agents::McpAgentInfo;
use agent_kit::providers::types::{
    detect_quota_exhaustion_snapshot, quota_status_for_percent, AgentProviderConfig,
    AgentStreamEvent, AgentTurnRequest,
};
use agent_kit::{AgentClient, AgentError, AgentErrorCode};

#[test]
fn canonical_providers_and_strict_rejection_work_from_public_api() {
    let client = AgentClient::new("test-suite");
    for id in [
        "claude-code",
        "codex",
        "antigravity",
        "opencode",
        "gemini-cli",
        "grok-cli",
        "custom",
    ] {
        assert_eq!(client.provider(id).unwrap().id(), id);
    }
    for removed in ["openai", "anthropic", "gemini", "grok", "invalid-alias"] {
        assert!(client.provider(removed).is_err());
    }
    assert!(client.has_mcp_server("unknown-agent", None).is_err());
    assert!(client
        .install_mcp_server("claude-code", &serde_json::json!({ "url": "http://localhost" }))
        .is_err());

    let minimal_req = AgentTurnRequest::new("Hello");
    assert_eq!(minimal_req.prompt, "Hello");

    let agents = client.list_mcp_agents();
    assert!(agents.iter().any(|a| a.id == "grok-cli"));
    assert!(agents.iter().any(|a| a.id == "codex"));
    let agent_json = serde_json::to_value(&agents[0]).expect("serialize McpAgentInfo");
    assert!(agent_json.get("displayName").is_some());
    let _typed: McpAgentInfo = serde_json::from_value(agent_json).expect("deserialize McpAgentInfo");
}

#[test]
fn console_human_input_and_quota_helpers_behave_deterministically() {
    assert_eq!(quota_status_for_percent(Some(0.0), None), "exhausted");
    assert_eq!(quota_status_for_percent(Some(15.0), None), "warning");
    assert_eq!(quota_status_for_percent(Some(80.0), None), "ok");
    assert_eq!(quota_status_for_percent(None, None), "unavailable");

    let snap = detect_quota_exhaustion_snapshot("grok", Some("grok-3"), "provider_api", "429 limit")
        .expect("exhausted");
    assert_eq!(snap.status, "exhausted");
    assert!(snap.available);
    assert_eq!(snap.remaining_percent, Some(0.0));

    let typing = plan_human_typing("hello", Some(80.0));
    let mut rendered = String::new();
    for step in typing {
        match step.action {
            TypingAction::Char(ch) => rendered.push(ch),
            TypingAction::Backspace => {
                rendered.pop();
            }
        }
    }
    assert_eq!(rendered, "hello");

    let hold = plan_human_hold(200);
    assert!(hold.hold_ms >= 200);

    AgentConsoleService::set_paused(false);
    let snap = AgentConsoleService::snapshot();
    assert!(!snap.paused);
}

#[tokio::test]
async fn inspect_provider_complete_json_fail_fast_and_events_serialize() {
    let client = AgentClient::new("test-suite");
    let custom_cfg = AgentProviderConfig {
        provider: "custom".to_string(),
        ..Default::default()
    };
    let desc = client
        .inspect_provider("custom", &custom_cfg)
        .await
        .expect("inspect_provider");
    assert_eq!(desc.id, "custom");
    assert!(client.inspect_provider("nonexistent", &custom_cfg).await.is_err());

    let claude_quota = client
        .inspect_quota("claude-code", &custom_cfg, None)
        .await
        .expect("inspect_quota claude-code");
    assert!(!claude_quota.available);
    assert_eq!(claude_quota.source, "unsupported");
    assert_eq!(claude_quota.status, "unavailable");
    assert!(claude_quota.windows.is_empty());
    assert_eq!(claude_quota.usage, None);

    let custom_quota = client
        .inspect_quota("custom", &custom_cfg, None)
        .await
        .expect("inspect_quota custom");
    assert!(!custom_quota.available);
    assert_eq!(custom_quota.status, "unavailable");

    let ev = AgentStreamEvent::SessionStarted {
        session_id: "s-1".to_string(),
    };
    let ev_json = serde_json::to_value(&ev).expect("serialize SessionStarted");
    assert_eq!(ev_json["type"], "session_started");
    assert_eq!(ev_json["sessionId"], "s-1");

    let ev_done = AgentStreamEvent::Completed {
        answer: "ok".to_string(),
        session_id: Some("s-1".to_string()),
    };
    let json = serde_json::to_value(&ev_done).expect("serialize event");
    assert_eq!(json["type"], "completed");
    assert_eq!(json["sessionId"], "s-1");
    let decoded: AgentStreamEvent = serde_json::from_value(json).expect("deserialize event");
    assert!(matches!(decoded, AgentStreamEvent::Completed { answer, .. } if answer == "ok"));

    let legacy_cfg = AgentProviderConfig {
        provider: "openai".to_string(),
        api_key: "   ".to_string(),
        ..Default::default()
    };
    let err = client
        .complete_json(&legacy_cfg, "system", "Check", None)
        .await
        .expect_err("unsupported HTTP provider must fail fast");
    assert_eq!(err.code, AgentErrorCode::InvalidRequest);
    assert!(err.message.contains("Unsupported HTTP LLM provider"));

    let sample_err = AgentError::from_http_response(
        "custom",
        "custom",
        429,
        r#"{"error":{"message":"Quota exceeded"}}"#,
    );
    let failed_ev = AgentStreamEvent::failed(&sample_err);
    let failed_json = serde_json::to_value(&failed_ev).expect("serialize Failed");
    assert_eq!(failed_json["type"], "failed");
    assert_eq!(failed_json["code"], "quota_exhausted");
    assert_eq!(failed_json["message"], "custom HTTP 429: Quota exceeded");
    assert_eq!(failed_json["error"], "custom HTTP 429: Quota exceeded");
    assert_eq!(failed_json["statusCode"], 429);
    assert_eq!(failed_json["retryable"], true);
    let restored = failed_ev.into_agent_error().expect("restore AgentError");
    assert_eq!(restored.code, AgentErrorCode::QuotaExhausted);
    assert_eq!(restored.message, "custom HTTP 429: Quota exceeded");

    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let turn_err = client
        .execute_turn(
            "nonexistent-provider",
            AgentTurnRequest::new("Hello"),
            ev_tx,
            cancel_rx,
        )
        .await
        .expect_err("unknown provider must return AgentError");
    assert_eq!(turn_err.code, AgentErrorCode::NotFound);
    let streamed_fail = ev_rx.recv().await.expect("must emit Failed stream event");
    assert!(matches!(
        streamed_fail,
        AgentStreamEvent::Failed {
            code: AgentErrorCode::NotFound,
            ..
        }
    ));
}
