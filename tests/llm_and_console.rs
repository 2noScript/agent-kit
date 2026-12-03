use std::sync::{Arc, Mutex};

use agent_kit::console::AgentConsoleService;
use agent_kit::providers::types::{
    AgentLlmMessage, AgentLlmRequest, AgentLlmRole, AgentProviderConfig, AgentStreamEvent,
    AgentToolCall, AgentToolDefinition, AgentTurnResult,
};
use agent_kit::{AgentClient, AgentErrorCode, AgentToolExecutor};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

struct RecordingExecutor {
    calls: Mutex<Vec<AgentToolCall>>,
}

impl AgentToolExecutor for RecordingExecutor {
    fn execute_tool<'a>(&'a self, call: &'a AgentToolCall) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(call.clone());
            Ok(format!("31C sunny in {}", call.arguments["city"].as_str().unwrap_or("unknown")))
        })
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, String) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;

    loop {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0, "unexpected EOF reading HTTP request");
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let end = pos + 4;
                header_end = Some(end);
                let headers = String::from_utf8_lossy(&buf[..end]);
                for line in headers.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
        }
        if let Some(end) = header_end {
            if buf.len() >= end + content_len {
                let headers = String::from_utf8_lossy(&buf[..end]).to_string();
                let body = String::from_utf8_lossy(&buf[end..end + content_len]).to_string();
                return (headers, body);
            }
        }
    }
}

fn header_value(headers: &str, name: &str) -> Option<String> {
    headers.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case(name)
            .then(|| v.trim().to_string())
    })
}

#[test]
fn client_isolates_console_instances_by_default() {
    let client_a = AgentClient::new("test-app");
    let client_b = AgentClient::new("test-app");

    client_a.console().record_activity("nav", Some("p1"), true, 12, None);
    client_b.console().set_paused(true);

    assert_eq!(client_a.console().snapshot().activity.len(), 1);
    assert!(!client_a.console().snapshot().paused);
    assert!(client_b.console().snapshot().activity.is_empty());
    assert!(client_b.console().snapshot().paused);
    assert!(AgentConsoleService::snapshot().activity.is_empty());

    let shared = AgentClient::with_console("test-app", AgentConsoleService::global().clone());
    shared.console().record_activity("shared_op", None, true, 5, None);
    assert_eq!(AgentConsoleService::snapshot().activity.len(), 1);
    assert_eq!(client_a.console().snapshot().activity.len(), 1);
}

#[tokio::test]
async fn stream_llm_executes_tools_and_guarantees_session_id_in_turn_result() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_headers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let bodies_srv = Arc::clone(&captured_bodies);
    let headers_srv = Arc::clone(&captured_headers);

    let server = tokio::spawn(async move {
        let turn1_sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_w1\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Hanoi\\\"}\"}}]}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let turn2_sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hanoi is \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"31C sunny.\"}}]}\n\n",
            "data: [DONE]\n\n"
        );

        for body_sse in [turn1_sse, turn2_sse] {
            let (mut sock, _) = listener.accept().await.unwrap();
            let (raw_headers, raw_body) = read_http_request(&mut sock).await;
            headers_srv.lock().unwrap().push(raw_headers);
            bodies_srv
                .lock()
                .unwrap()
                .push(serde_json::from_str(&raw_body).unwrap());
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nx-ratelimit-remaining-requests: 42\r\nx-ratelimit-limit-requests: 100\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body_sse.len(),
                body_sse
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.shutdown().await.unwrap();
        }
    });

    let client = AgentClient::new("test-app");
    let cfg = AgentProviderConfig {
        provider: "custom".to_string(),
        base_url: format!("http://{addr}/v1"),
        model: "gpt-4o-mini".to_string(),
        api_key: "test-key".to_string(),
        ..Default::default()
    };

    let desc = client.inspect_provider("custom", &cfg).await.unwrap();
    assert!(desc.capabilities.supports_streaming);

    let req = AgentLlmRequest {
        session_id: Some("chat-thread-99".to_string()),
        messages: vec![AgentLlmMessage::user("Weather in Hanoi?")],
        tools: vec![AgentToolDefinition {
            name: "get_weather".to_string(),
            description: "Get city weather".to_string(),
            parameters: json!({
                "type": "object",
                "properties": { "city": { "type": "string" } },
                "required": ["city"]
            }),
        }],
        system_context: "Be concise".to_string(),
        max_tool_rounds: Some(4),
    };

    let executor = RecordingExecutor {
        calls: Mutex::new(Vec::new()),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);

    let result = client
        .stream_llm(&cfg, req, Some(&executor), tx, cancel_rx)
        .await;
    if result.is_err() {
        server.abort();
    } else {
        server.await.unwrap();
    }
    let result: AgentTurnResult = result.unwrap();

    assert_eq!(result.session_id, "chat-thread-99");
    assert_eq!(result.answer, "Hanoi is 31C sunny.");
    assert_eq!(result.messages.len(), 5);
    assert_eq!(result.messages[0].role, AgentLlmRole::System);
    assert_eq!(result.messages[2].role, AgentLlmRole::Assistant);
    assert_eq!(result.messages[2].tool_calls.len(), 1);
    assert_eq!(result.messages[3].role, AgentLlmRole::Tool);
    assert!(result.messages[3].content.contains("31C sunny in Hanoi"));
    assert_eq!(executor.calls.lock().unwrap().len(), 1);

    let mut deltas = String::new();
    let mut started_sid = None;
    let mut completed_sid = None;
    let mut saw_step = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentStreamEvent::SessionStarted { session_id } => started_sid = Some(session_id),
            AgentStreamEvent::AnswerDelta { text } => deltas.push_str(&text),
            AgentStreamEvent::Step { action, .. } if action == "tool_call" => saw_step = true,
            AgentStreamEvent::Completed { answer, session_id } => {
                completed_sid = session_id;
                assert_eq!(answer, "Hanoi is 31C sunny.");
            }
            _ => {}
        }
    }
    assert_eq!(deltas, "Hanoi is 31C sunny.");
    assert_eq!(started_sid.as_deref(), Some("chat-thread-99"));
    assert_eq!(completed_sid.as_deref(), Some("chat-thread-99"));
    assert!(saw_step);

    let sent = captured_bodies.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["messages"][3]["role"], "tool");
    assert!(sent[0].get("session_id").is_none());

    let sent_headers = captured_headers.lock().unwrap();
    assert_eq!(sent_headers.len(), 2);
    for hdrs in sent_headers.iter() {
        assert_eq!(
            header_value(hdrs, "x-session-id").as_deref(),
            Some("chat-thread-99")
        );
    }
}

#[tokio::test]
async fn run_llm_generates_non_empty_session_id_and_fails_fast_without_executor() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let text_sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\ndata: [DONE]\n\n";
        let tool_sse = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"ping\",\"arguments\":\"{}\"}}]}}]}\n\ndata: [DONE]\n\n";

        for body in [text_sse, tool_sse] {
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut sock).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.shutdown().await.unwrap();
        }
    });

    let client = AgentClient::new("test-app");
    let cfg = AgentProviderConfig {
        provider: "custom".to_string(),
        base_url: format!("http://{addr}/v1"),
        model: "gpt-4o-mini".to_string(),
        ..Default::default()
    };

    let auto_res = client
        .run_llm(&cfg, AgentLlmRequest::new("Say hello"), None)
        .await;
    if auto_res.is_err() {
        server.abort();
    }
    let auto_res = auto_res.unwrap();
    assert!(!auto_res.session_id.trim().is_empty());
    assert_eq!(auto_res.answer, "Hello");

    let err = client
        .run_llm(&cfg, AgentLlmRequest::new("Ping"), None)
        .await
        .unwrap_err();
    assert_eq!(err.code, AgentErrorCode::ToolExecution);
    if err.message.contains("AgentToolExecutor") {
        server.await.unwrap();
    } else {
        server.abort();
    }
    assert!(err.message.contains("AgentToolExecutor"), "unexpected error: {err}");
}

struct SteerTriggerExecutor {
    steer_tx: Mutex<Option<mpsc::UnboundedSender<String>>>,
    calls: Mutex<Vec<String>>,
}

impl AgentToolExecutor for SteerTriggerExecutor {
    fn execute_tool<'a>(&'a self, call: &'a AgentToolCall) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(call.name.clone());
            if let Some(tx) = self.steer_tx.lock().unwrap().take() {
                tx.send(STEER_MESSAGE.to_string()).unwrap();
            }
            Ok("navigated".to_string())
        })
    }
}

const STEER_MESSAGE: &str = "Stop using tools and summarize now.";

#[tokio::test]
async fn stream_llm_skips_all_tools_when_steered_during_model_stream() {
    check_stream_llm_steering(true).await;
}

#[tokio::test]
async fn stream_llm_skips_remaining_tools_when_steered_during_tool() {
    check_stream_llm_steering(false).await;
}

async fn check_stream_llm_steering(during_stream: bool) {
    let (steer_tx, steer_rx) = mpsc::unbounded_channel();
    let server_steer_tx = steer_tx.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let bodies_srv = Arc::clone(&captured_bodies);

    let server = tokio::spawn(async move {
        let turn1_sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[",
            "{\"index\":0,\"id\":\"call_nav\",\"function\":{\"name\":\"navigate\",\"arguments\":\"{}\"}},",
            "{\"index\":1,\"id\":\"call_shot\",\"function\":{\"name\":\"screenshot\",\"arguments\":\"{}\"}}",
            "]}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let turn2_json = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Understood, skipped screenshot and summarized."
                }
            }]
        })
        .to_string();

        for (idx, body) in [turn1_sse.to_string(), turn2_json].into_iter().enumerate() {
            let (mut sock, _) = listener.accept().await.unwrap();
            let (_, raw_body) = read_http_request(&mut sock).await;
            if during_stream && idx == 0 {
                server_steer_tx.send(STEER_MESSAGE.to_string()).unwrap();
            }
            bodies_srv
                .lock()
                .unwrap()
                .push(serde_json::from_str(&raw_body).unwrap());
            let ctype = if idx == 0 {
                "text/event-stream"
            } else {
                "application/json"
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.shutdown().await.unwrap();
        }
    });

    let client = AgentClient::new("test-app");
    let cfg = AgentProviderConfig {
        provider: "custom".to_string(),
        base_url: format!("http://{addr}/v1"),
        model: "gpt-4o-mini".to_string(),
        ..Default::default()
    };
    let req = AgentLlmRequest {
        messages: vec![AgentLlmMessage::user("Open page and show me")],
        tools: vec![
            AgentToolDefinition {
                name: "navigate".to_string(),
                description: "Navigate".to_string(),
                parameters: json!({"type":"object"}),
            },
            AgentToolDefinition {
                name: "screenshot".to_string(),
                description: "Capture".to_string(),
                parameters: json!({"type":"object"}),
            },
        ],
        max_tool_rounds: Some(4),
        ..Default::default()
    };

    let exec = SteerTriggerExecutor {
        steer_tx: Mutex::new(if during_stream { None } else { Some(steer_tx) }),
        calls: Mutex::new(Vec::new()),
    };
    let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
    let (_cancel_tx, cancel_rx) = watch::channel(false);

    let res = client
        .stream_llm_steerable(&cfg, req, Some(&exec), Some(steer_rx), ev_tx, cancel_rx)
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(res.answer, "Understood, skipped screenshot and summarized.");
    let expected_calls: &[&str] = if during_stream { &[] } else { &["navigate"] };
    assert_eq!(exec.calls.lock().unwrap().as_slice(), expected_calls);

    let bodies = captured_bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2);
    let msgs = bodies[1]["messages"].as_array().unwrap();
    assert_eq!(msgs[2]["role"], "tool");
    assert_eq!(msgs[2]["tool_call_id"], "call_nav");
    assert_eq!(
        msgs[2]["content"],
        if during_stream {
            "Skipped: interrupted by new user instruction."
        } else {
            "navigated"
        }
    );
    assert_eq!(msgs[3]["role"], "tool");
    assert_eq!(msgs[3]["tool_call_id"], "call_shot");
    assert!(msgs[3]["content"]
        .as_str()
        .unwrap()
        .contains("Skipped: interrupted by new user instruction."));
    assert_eq!(msgs[4]["role"], "user");
    assert_eq!(msgs[4]["content"], STEER_MESSAGE);
}
