use std::collections::HashMap;

use agent_kit::console::AgentConsoleService;
use agent_kit::human_input::{plan_human_hold, plan_human_typing, TypingAction};
use agent_kit::mcp_agents::McpAgentInfo;
use agent_kit::providers::types::{
    detect_quota_exhaustion_snapshot, quota_status_for_percent, AgentProviderConfig,
    AgentStreamEvent, AgentTurnRequest,
};
use agent_kit::{
    AgentClient, AgentHostLoopConfig, AgentToolHost, HostLoopEvent, HostLoopOutcome,
    HostObservation, HostStepOutcome,
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

struct DummyHost;

impl AgentToolHost for DummyHost {
    fn observe<'a>(&'a self, _step_idx: usize) -> BoxFuture<'a, Result<HostObservation, String>> {
        Box::pin(async move {
            Ok(HostObservation {
                url: Some("https://example.com".to_string()),
                prompt_context: "page loaded".to_string(),
                immediate_pause: Some(("captcha".to_string(), "Please solve captcha".to_string())),
            })
        })
    }

    fn build_prompts(
        &self,
        goal: &str,
        _history: &[String],
        obs: &HostObservation,
    ) -> (String, String) {
        ("system".to_string(), format!("{goal}: {}", obs.prompt_context))
    }

    fn execute_plan<'a>(
        &'a self,
        _step_idx: usize,
        _observation: &'a HostObservation,
        _plan: Value,
    ) -> BoxFuture<'a, Result<HostStepOutcome, String>> {
        Box::pin(async move {
            Ok(HostStepOutcome::Finished {
                action: "finish".to_string(),
                text: "done".to_string(),
                url: None,
                answer: "completed".to_string(),
                structured_output: HashMap::new(),
                memory_updates: Vec::new(),
            })
        })
    }
}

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
    assert!(client.detach_mcp("custom").is_err());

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

    let snap = detect_quota_exhaustion_snapshot("grok", Some("grok-3"), "provider_api", "429 limit");
    assert_eq!(snap.expect("exhausted").status, "exhausted");

    let typing = plan_human_typing("hello", Some(80.0));
    let rendered: String = typing
        .into_iter()
        .filter_map(|step| match step.action {
            TypingAction::Char(ch) => Some(ch),
            TypingAction::Backspace => None,
        })
        .collect();
    assert_eq!(rendered, "hello");

    let hold = plan_human_hold(200);
    assert!(hold.hold_ms >= 200);

    AgentConsoleService::set_paused(false);
    let snap = AgentConsoleService::snapshot();
    assert!(!snap.paused);
}

#[tokio::test]
async fn host_loop_stops_on_immediate_pause() {
    let client = AgentClient::new("test-suite");
    let cfg = AgentProviderConfig {
        provider: "openai".to_string(),
        max_steps: 2,
        ..Default::default()
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);

    let custom_cfg = AgentProviderConfig {
        provider: "custom".to_string(),
        ..Default::default()
    };
    let desc = client.inspect_provider("custom", &custom_cfg).await.expect("inspect_provider");
    assert_eq!(desc.id, "custom");
    assert!(client.inspect_provider("nonexistent", &cfg).await.is_err());

    let outcome = client
        .run_host_loop(
            &cfg,
            &DummyHost,
            AgentHostLoopConfig {
                goal: "Check".to_string(),
                max_steps: 2,
                initial_history: Vec::new(),
            },
            tx,
            cancel_rx,
        )
        .await
        .unwrap();

    assert!(matches!(
        outcome,
        HostLoopOutcome::PausedForHuman { reason, .. } if reason == "captcha"
    ));
    assert!(matches!(
        rx.recv().await,
        Some(HostLoopEvent::Step { action, .. }) if action == "ask_human"
    ));
}

struct CompletionHost;

impl AgentToolHost for CompletionHost {
    fn observe<'a>(&'a self, _step_idx: usize) -> BoxFuture<'a, Result<HostObservation, String>> {
        Box::pin(async move {
            Ok(HostObservation {
                url: None,
                prompt_context: "ready".to_string(),
                immediate_pause: None,
            })
        })
    }

    fn build_prompts(
        &self,
        goal: &str,
        _history: &[String],
        obs: &HostObservation,
    ) -> (String, String) {
        ("system".to_string(), format!("{goal}: {}", obs.prompt_context))
    }

    fn execute_plan<'a>(
        &'a self,
        _step_idx: usize,
        _observation: &'a HostObservation,
        _plan: Value,
    ) -> BoxFuture<'a, Result<HostStepOutcome, String>> {
        Box::pin(async move { unreachable!("should fail fast before execute_plan") })
    }
}

#[tokio::test]
async fn http_host_loop_fails_fast_without_api_key_and_events_serialize() {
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

    let client = AgentClient::new("test-suite");
    let cfg = AgentProviderConfig {
        provider: "openai".to_string(),
        api_key: "   ".to_string(),
        ..Default::default()
    };
    let (tx, _rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);

    let err = client
        .run_host_loop(
            &cfg,
            &CompletionHost,
            AgentHostLoopConfig {
                goal: "Check".to_string(),
                max_steps: 2,
                initial_history: Vec::new(),
            },
            tx,
            cancel_rx,
        )
        .await
        .expect_err("unsupported HTTP provider must fail fast");
    assert!(err.contains("Unsupported HTTP LLM provider"));
}
