use std::{collections::VecDeque, io, path::Path, process::Stdio, time::Duration};

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{mpsc, watch},
};

use super::{augmented_path_env, AgentError, AgentStreamEvent, AgentTurnRequest};
use crate::providers::{
    cli_common::{finish_cli_cancel, separate_cli_process_group},
    input::{
        self, InputAnswers, InputOption, InputQuestion, InputRequest, ALLOW_MCP_SESSION,
        MCP_APPROVAL_PREFIX,
    },
    provider::{SteerRequest, TurnSteering},
};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(25);
const REQUEST_USER_INPUT: &str = "item/tool/requestUserInput";
const MCP_ELICITATION: &str = "mcpServer/elicitation/request";
enum InputReply {
    UserInput,
    McpApproval(String),
}

impl InputReply {
    fn result(self, answers: InputAnswers) -> Value {
        match self {
            Self::UserInput => {
                let answers = answers
                    .into_iter()
                    .map(|(id, answers)| (id, json!({"answers": answers})))
                    .collect::<serde_json::Map<_, _>>();
                json!({"answers": answers})
            }
            Self::McpApproval(question_id) => match answers.get(&question_id).map(Vec::as_slice) {
                Some([action]) if action == "accept" || action == ALLOW_MCP_SESSION => {
                    json!({"action":"accept","content":{}})
                }
                _ => json!({"action":"decline"}),
            },
        }
    }
}

struct InteractiveRequest {
    id: Value,
    reply: InputReply,
    questions: Vec<InputQuestion>,
}

pub(super) fn command(binary: &Path) -> Command {
    let mut cmd = Command::new(binary);
    cmd.args(["app-server", "--listen", "stdio://"])
        .env("PATH", augmented_path_env())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd
}

struct AppServer {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    queued: VecDeque<Value>,
    interactive: bool,
}

impl AppServer {
    fn start(binary: &Path, cwd: &Path, interactive: bool) -> Result<Self, AgentError> {
        let mut cmd = command(binary);
        if interactive {
            cmd.args(["--enable", "default_mode_request_user_input"]);
        }
        let mut child = separate_cli_process_group(&mut cmd)
            .current_dir(cwd)
            .spawn()
            .map_err(io_error)?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| upstream("App Server stdin is unavailable"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| upstream("App Server stdout is unavailable"))?;
        Ok(Self {
            child,
            input,
            output: BufReader::new(output).lines(),
            queued: VecDeque::new(),
            interactive,
        })
    }

    async fn send(&mut self, frame: Value) -> Result<(), AgentError> {
        let line = format!("{frame}\n");
        self.input
            .write_all(line.as_bytes())
            .await
            .map_err(io_error)
    }

    async fn initialize(&mut self) -> Result<(), AgentError> {
        let mut params = json!({"clientInfo": {
            "name": env!("CARGO_PKG_NAME"), "title":"Agent Kit", "version": env!("CARGO_PKG_VERSION")
        }});
        if self.interactive {
            params["capabilities"] = json!({"experimentalApi": true});
        }
        self.call(1, "initialize", params).await?;
        self.send(json!({"method":"initialized"})).await
    }

    async fn read_frame(&mut self) -> Result<Value, AgentError> {
        while let Some(line) = self.output.next_line().await.map_err(io_error)? {
            if let Ok(frame) = serde_json::from_str::<Value>(&line) {
                return Ok(frame);
            }
        }
        Err(upstream("App Server closed before the operation finished"))
    }

    async fn handle_server_request(&mut self, frame: &Value) -> Result<bool, AgentError> {
        let Some((id, method)) = frame
            .get("id")
            .zip(frame.get("method").and_then(Value::as_str))
        else {
            return Ok(false);
        };
        let reply = if method == MCP_ELICITATION {
            json!({"id": id, "result": {"action":"decline"}})
        } else if method == "item/permissions/requestApproval" {
            json!({"id": id, "result": {"permissions":{}, "scope":"turn"}})
        } else if method.ends_with("/requestApproval") {
            json!({"id": id, "result": {"decision": "decline"}})
        } else {
            json!({"id": id, "error": {"code": -32601, "message": "Interactive requests are unavailable in agkit chat"}})
        };
        self.send(reply).await?;
        Ok(true)
    }

    async fn call(&mut self, id: u64, method: &str, params: Value) -> Result<Value, AgentError> {
        self.send(json!({"id": id, "method": method, "params": params}))
            .await?;
        loop {
            let mut frame = self.read_frame().await?;
            if self.interactive
                && method == "turn/start"
                && matches!(
                    frame.get("method").and_then(Value::as_str),
                    Some(REQUEST_USER_INPUT | MCP_ELICITATION)
                )
            {
                self.queued.push_back(frame);
                continue;
            }
            if self.handle_server_request(&frame).await? {
                continue;
            }
            if frame.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(error) = frame.pointer("/error/message").and_then(Value::as_str) {
                    return Err(AgentError::from_cli_message("codex", error));
                }
                return frame
                    .as_object_mut()
                    .and_then(|obj| obj.remove("result"))
                    .ok_or_else(|| upstream("App Server response is missing a result"));
            }
            if frame.get("method").is_some() && method == "turn/start" {
                self.queued.push_back(frame);
            }
        }
    }

    async fn next_event(&mut self) -> Result<Value, AgentError> {
        match self.queued.pop_front() {
            Some(event) => Ok(event),
            None => self.read_frame().await,
        }
    }

    async fn interrupt(
        &mut self,
        id: u64,
        thread_id: &str,
        turn_id: &str,
    ) -> Result<(), AgentError> {
        self.send(json!({
            "id": id, "method": "turn/interrupt",
            "params": {"threadId": thread_id, "turnId": turn_id},
        }))
        .await?;
        loop {
            let event = self.next_event().await?;
            if event.get("id").and_then(Value::as_u64) == Some(id) && event.get("error").is_some() {
                return Err(upstream("Codex rejected the interrupt request"));
            }
            if event.get("method").and_then(Value::as_str) == Some("turn/completed")
                && event.pointer("/params/threadId").and_then(Value::as_str) == Some(thread_id)
                && event.pointer("/params/turn/id").and_then(Value::as_str) == Some(turn_id)
            {
                return if event.pointer("/params/turn/status").and_then(Value::as_str)
                    == Some("interrupted")
                {
                    Ok(())
                } else {
                    Err(upstream("Codex ended the turn without confirming interruption"))
                };
            }
            self.handle_server_request(&event).await?;
        }
    }
}

pub(super) async fn delete_thread(binary: &Path, cwd: &Path, id: &str) -> Result<(), AgentError> {
    let mut server = AppServer::start(binary, cwd, false)?;
    tokio::time::timeout(STARTUP_TIMEOUT, async {
        server.initialize().await?;
        server
            .call(2, "thread/delete", json!({"threadId": id}))
            .await?;
        Ok(())
    })
    .await
    .map_err(|_| AgentError::timeout("codex", "Codex session deletion timed out"))?
}

pub(super) async fn stream_turn(
    binary: &Path,
    req: AgentTurnRequest,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
    mut cancel: watch::Receiver<bool>,
    steering: Option<TurnSteering>,
    input: Option<mpsc::Sender<InputRequest>>,
) -> Result<(), AgentError> {
    let mut server = AppServer::start(binary, &req.working_dir, input.is_some())?;
    let (thread_id, turn_id) = tokio::select! {
        biased;
        _ = cancel.wait_for(|value| *value) => return Err(AgentError::cancelled("Codex turn was cancelled")),
        result = tokio::time::timeout(STARTUP_TIMEOUT, start_turn(&mut server, &req, events)) =>
            result.map_err(|_| AgentError::timeout("codex", "App Server did not start the turn in time"))??,
    };
    let mut answer = String::new();
    let mut item_id = None;
    let mut requests = steering.map(|steering| {
        let _ = steering.ready.send(());
        steering.requests
    });
    let mut pending = None;
    let mut input_queue: VecDeque<InteractiveRequest> = VecDeque::new();
    let mut pending_input: Option<(
        Value,
        InputReply,
        BoxFuture<'_, Result<InputAnswers, AgentError>>,
    )> = None;
    let mut request_id = 3;
    loop {
        if let Some(input) = input.as_ref().filter(|_| pending_input.is_none()) {
            if let Some(request) = input_queue.pop_front() {
                pending_input = Some((
                    request.id,
                    request.reply,
                    Box::pin(input::request(input, request.questions)),
                ));
            }
        }
        let event = tokio::select! {
            biased;
            _ = async { let _ = cancel.wait_for(|value| *value).await; } => {
                return Err(finish_cli_cancel("codex", server.interrupt(request_id + 1, &thread_id, &turn_id)).await);
            }
            event = server.next_event() => event?,
            answers = async { pending_input.as_mut().unwrap().2.as_mut().await }, if pending_input.is_some() => {
                let (id, reply, _) = pending_input.take().unwrap();
                server.send(json!({"id": id, "result": reply.result(answers?)})).await?;
                continue;
            }
            request = receive(&mut requests), if pending.is_none() => {
                if let Some(request) = request {
                    request_id += 1;
                    server.send(json!({
                        "id": request_id,
                        "method": "turn/steer",
                        "params": {
                            "threadId": thread_id,
                            "expectedTurnId": turn_id,
                            "input": [{"type": "text", "text": request.prompt}]
                        }
                    })).await?;
                    pending = Some(request.reply);
                } else {
                    requests = None;
                }
                continue;
            }
        };
        if input.is_some() {
            if let Some(request) = interactive_request(&event, &thread_id, &turn_id)? {
                input_queue.push_back(request);
                continue;
            }
        }
        if event.get("method").and_then(Value::as_str) == Some("serverRequest/resolved")
            && event.pointer("/params/threadId").and_then(Value::as_str) == Some(thread_id.as_str())
        {
            input_queue.retain(|request| event.pointer("/params/requestId") != Some(&request.id));
        }
        if server.handle_server_request(&event).await? {
            continue;
        }
        if event.get("id").and_then(Value::as_u64) == Some(request_id) {
            if let Some(reply) = pending.take() {
                let result = match event.pointer("/error/message").and_then(Value::as_str) {
                    Some(message) => Err(AgentError::from_cli_message("codex", message)),
                    None if event.pointer("/result/turnId").and_then(Value::as_str)
                        == Some(&turn_id) =>
                    {
                        Ok(())
                    }
                    None => Err(upstream("Codex did not confirm the expected steered turn")),
                };
                let _ = reply.send(result);
            }
            continue;
        }
        let Some(params) = event.get("params") else {
            continue;
        };
        if params.get("threadId").and_then(Value::as_str) != Some(thread_id.as_str()) {
            continue;
        }
        let id = params
            .get("turnId")
            .or_else(|| params.pointer("/turn/id"))
            .and_then(Value::as_str);
        if id != Some(turn_id.as_str()) {
            continue;
        }

        match event.get("method").and_then(Value::as_str) {
            Some("item/agentMessage/delta") => {
                let Some(delta) = params.get("delta").and_then(Value::as_str) else {
                    continue;
                };
                let incoming = params.get("itemId").and_then(Value::as_str);
                if incoming != item_id.as_deref() {
                    item_id = incoming.map(str::to_owned);
                    answer.clear();
                }
                answer.push_str(delta);
                let _ = events.send(AgentStreamEvent::AnswerDelta {
                    text: answer.clone(),
                });
            }
            Some("item/completed")
                if params.pointer("/item/type").and_then(Value::as_str) == Some("agentMessage") =>
            {
                if let Some(text) = params.pointer("/item/text").and_then(Value::as_str) {
                    if answer != text {
                        answer = text.to_owned();
                        let _ = events.send(AgentStreamEvent::AnswerDelta {
                            text: answer.clone(),
                        });
                    }
                }
            }
            Some("turn/completed") => {
                match params.pointer("/turn/status").and_then(Value::as_str) {
                    Some("completed") => {
                        let _ = events.send(AgentStreamEvent::Completed {
                            answer,
                            session_id: Some(thread_id),
                        });
                        let _ = server.child.kill().await;
                        return Ok(());
                    }
                    Some("interrupted") => {
                        return Err(AgentError::cancelled("Codex turn was interrupted"))
                    }
                    _ => {
                        let message = params
                            .pointer("/turn/error/message")
                            .and_then(Value::as_str)
                            .unwrap_or("Codex turn did not complete successfully");
                        return Err(AgentError::from_cli_message("codex", message));
                    }
                }
            }
            _ => {}
        }
    }
}

fn interactive_request(
    event: &Value,
    thread_id: &str,
    turn_id: &str,
) -> Result<Option<InteractiveRequest>, AgentError> {
    let method = event.get("method").and_then(Value::as_str);
    if !matches!(method, Some(REQUEST_USER_INPUT | MCP_ELICITATION)) {
        return Ok(None);
    }
    let id = event
        .get("id")
        .filter(|id| id.is_string() || id.is_i64() || id.is_u64())
        .ok_or_else(|| upstream("Codex did not send an input request ID"))?;
    let native_turn = event.pointer("/params/turnId");
    let in_thread = event.pointer("/params/threadId").and_then(Value::as_str) == Some(thread_id);
    let in_turn = native_turn.and_then(Value::as_str) == Some(turn_id);
    let (reply, questions) = match method {
        Some(REQUEST_USER_INPUT) if in_thread && in_turn => {
            (InputReply::UserInput, input_questions(event)?)
        }
        Some(REQUEST_USER_INPUT) => {
            return Err(upstream(
                "Codex sent an input request outside the active turn",
            ));
        }
        Some(MCP_ELICITATION)
            if in_thread && (in_turn || native_turn.is_none_or(Value::is_null)) =>
        {
            let Some(question) = event.get("params").and_then(mcp_approval_question) else {
                return Ok(None);
            };
            (InputReply::McpApproval(question.id.clone()), vec![question])
        }
        _ => return Ok(None),
    };
    Ok(Some(InteractiveRequest {
        id: id.clone(),
        reply,
        questions,
    }))
}

fn mcp_approval_question(params: &Value) -> Option<InputQuestion> {
    if params.get("mode")?.as_str()? != "form"
        || params.pointer("/_meta/codex_approval_kind")?.as_str()? != "mcp_tool_call"
        || params.pointer("/requestedSchema/type")?.as_str()? != "object"
        || !params
            .pointer("/requestedSchema/properties")?
            .as_object()?
            .is_empty()
    {
        return None;
    }
    let server = params.get("serverName")?.as_str()?;
    let tool = params.pointer("/_meta/tool_name")?.as_str()?;
    if server.trim().is_empty() || tool.trim().is_empty() {
        return None;
    }
    let message = params.get("message")?.as_str()?;
    let can_remember = params.get("environmentId").is_none_or(Value::is_null)
        && server
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    Some(InputQuestion {
        id: format!("{MCP_APPROVAL_PREFIX}{server}"),
        header: "MCP tool approval".into(),
        question: format!("{message}\nMCP tool: {server}/{tool}"),
        options: std::iter::once(("accept", "Allow once", "Run this MCP tool call."))
            .chain(can_remember.then_some((
                ALLOW_MCP_SESSION,
                "Allow all tools for this chat",
                "Allow tools from this MCP server in this chat session.",
            )))
            .chain(std::iter::once((
                "decline",
                "Decline",
                "Reject this MCP tool call.",
            )))
            .map(|(value, label, description)| InputOption {
                value: value.into(),
                label: label.into(),
                description: description.into(),
            })
            .collect(),
        allow_other: false,
        multiple: false,
        max_selections: None,
    })
}

fn input_questions(event: &Value) -> Result<Vec<InputQuestion>, AgentError> {
    #[derive(Deserialize)]
    struct OptionLabel {
        label: String,
        description: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Question {
        id: String,
        header: String,
        question: String,
        options: Option<Vec<OptionLabel>>,
        #[serde(default)]
        is_other: bool,
        #[serde(default)]
        is_secret: bool,
    }

    let questions = event
        .pointer("/params/questions")
        .ok_or_else(|| upstream("Codex did not send input questions"))?;
    let questions: Vec<Question> = serde_json::from_value(questions.clone())
        .map_err(|_| upstream("Codex returned invalid input questions"))?;
    questions
        .into_iter()
        .map(|question| {
            if question.id.starts_with(MCP_APPROVAL_PREFIX) {
                return Err(AgentError::invalid_request(
                    "Codex returned a reserved input question ID",
                ));
            }
            if question.is_secret {
                return Err(AgentError::invalid_request(
                    "Secret input is unavailable in agkit chat",
                ));
            }
            let options: Vec<_> = question
                .options
                .unwrap_or_default()
                .into_iter()
                .map(|option| InputOption {
                    value: option.label.clone(),
                    label: option.label,
                    description: option.description,
                })
                .collect();
            Ok(InputQuestion {
                id: question.id,
                header: question.header,
                question: question.question,
                allow_other: question.is_other || options.is_empty(),
                options,
                multiple: false,
                max_selections: None,
            })
        })
        .collect()
}

async fn receive(requests: &mut Option<mpsc::Receiver<SteerRequest>>) -> Option<SteerRequest> {
    match requests {
        Some(requests) => requests.recv().await,
        None => std::future::pending().await,
    }
}

async fn start_turn(
    server: &mut AppServer,
    req: &AgentTurnRequest,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
) -> Result<(String, String), AgentError> {
    server.initialize().await?;

    let mut params =
        json!({"cwd":req.working_dir, "approvalPolicy":"never", "sandbox":"workspace-write"});
    if server.interactive {
        params["approvalPolicy"] = json!({"granular":{
            "mcp_elicitations":true,
            "request_permissions":false,
            "rules":false,
            "sandbox_approval":false,
            "skill_approval":false,
        }});
        params["approvalsReviewer"] = json!("user");
    }
    if let Some(model) = &req.model {
        params["model"] = json!(model);
    }
    let method = if let Some(session) = &req.session_id {
        params["threadId"] = json!(session);
        "thread/resume"
    } else {
        "thread/start"
    };
    let thread = server.call(2, method, params).await?;
    let thread_id = thread
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| upstream("App Server returned no thread ID"))?;
    if req
        .session_id
        .as_deref()
        .is_some_and(|session| session != thread_id)
    {
        return Err(upstream(
            "Codex returned a different session than requested",
        ));
    }
    let _ = events.send(AgentStreamEvent::SessionStarted {
        session_id: thread_id.to_string(),
    });

    let prompt = if req.system_context.is_empty() {
        req.prompt.clone()
    } else {
        format!("{}\n\nUser request:\n{}", req.system_context, req.prompt)
    };
    let mut params = json!({"threadId": thread_id, "input":[{"type":"text","text":prompt}], "cwd":req.working_dir });
    if let Some(effort) = req.effort.as_deref().filter(|effort| *effort != "default") {
        params["effort"] = json!(effort);
    }
    let turn = server.call(3, "turn/start", params).await?;
    let turn_id = turn
        .pointer("/turn/id")
        .and_then(Value::as_str)
        .ok_or_else(|| upstream("App Server returned no turn ID"))?;
    Ok((thread_id.to_string(), turn_id.to_string()))
}

fn upstream(message: impl Into<String>) -> AgentError {
    AgentError::upstream("codex", message)
}

fn io_error(error: io::Error) -> AgentError {
    upstream(error.to_string())
}
