use std::{io, path::Path, process::Stdio, time::Duration};

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{mpsc, oneshot, watch},
};

use super::{
    load_agy_catalog, lowest_reasoning_effort, resolve_agy_model_and_effort, split_effort_suffix,
    AgentError, AgentStreamEvent, AgentTurnRequest, TurnSteering,
};
use crate::providers::cli_common::{
    augmented_path_env, finish_cli_cancel, separate_cli_process_group,
};
use crate::providers::input::InputRequest;
use crate::providers::provider::SteerRequest;

mod elicitation;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(25);
const PROVIDER: &str = "antigravity";

struct Acp {
    _child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    next_id: u64,
}

impl Acp {
    fn start(binary: &Path, cwd: &Path) -> Result<Self, AgentError> {
        let mut command = Command::new(binary);
        let mut child = separate_cli_process_group(&mut command)
            .arg("acp")
            .current_dir(cwd)
            .env("PATH", augmented_path_env())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(io_error)?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| upstream("ACP stdin missing"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| upstream("ACP stdout missing"))?;
        Ok(Self {
            _child: child,
            input,
            output: BufReader::new(output).lines(),
            next_id: 0,
        })
    }

    async fn write(&mut self, frame: Value) -> Result<(), AgentError> {
        self.input
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .map_err(io_error)
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64, AgentError> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        Ok(id)
    }

    async fn read(&mut self) -> Result<Value, AgentError> {
        let line = self
            .output
            .next_line()
            .await
            .map_err(io_error)?
            .ok_or_else(|| upstream("ACP closed before the turn completed"))?;
        serde_json::from_str(&line).map_err(|_| upstream("Antigravity returned invalid ACP JSON"))
    }

    async fn handle_server_request(&mut self, frame: &Value) -> Result<bool, AgentError> {
        let Some((id, method)) = frame
            .get("id")
            .zip(frame.get("method").and_then(Value::as_str))
        else {
            return Ok(false);
        };
        let response = if method == "session/request_permission" {
            json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}})
        } else {
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Client method unavailable"}})
        };
        self.write(response).await?;
        Ok(true)
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, AgentError> {
        let id = self.request(method, params).await?;
        loop {
            let frame = self.read().await?;
            if self.handle_server_request(&frame).await? {
                continue;
            }
            if frame.get("id").and_then(Value::as_u64) == Some(id) {
                return response(frame);
            }
        }
    }

    async fn set_option(
        &mut self,
        session: &str,
        key: &str,
        value: &str,
    ) -> Result<(), AgentError> {
        self.call(
            "session/set_config_option",
            json!({"sessionId":session,"configId":key,"value":value}),
        )
        .await?;
        Ok(())
    }

    async fn prompt(&mut self, session: &str, prompt: String) -> Result<u64, AgentError> {
        self.request(
            "session/prompt",
            json!({"sessionId":session,"prompt":[{"type":"text","text":prompt}]}),
        )
        .await
    }

    async fn cancel_prompt(
        &mut self,
        session: &str,
        active_id: u64,
        steering_id: Option<u64>,
        form_id: Option<&Value>,
    ) -> Result<(), AgentError> {
        self.write(json!({
            "jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}
        }))
        .await?;
        if let Some(id) = form_id {
            self.cancel_form(id).await?;
        }
        loop {
            let frame = self.read().await?;
            if frame.get("method").and_then(Value::as_str) == Some("elicitation/create") {
                if let Some(id) = frame.get("id") {
                    self.cancel_form(id).await?;
                    continue;
                }
            }
            if self.handle_server_request(&frame).await? {
                continue;
            }
            let id = frame.get("id").and_then(Value::as_u64);
            if (id == Some(active_id) || id.is_some_and(|id| steering_id == Some(id)))
                && frame.pointer("/result/stopReason").and_then(Value::as_str) == Some("cancelled")
            {
                return Ok(());
            }
        }
    }

    async fn cancel_form(&mut self, id: &Value) -> Result<(), AgentError> {
        self.write(json!({"jsonrpc": "2.0", "id": id, "result": {"action": "cancel"}}))
            .await
    }
}

pub(super) async fn run(
    binary: &Path,
    request: AgentTurnRequest,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
    mut cancel: watch::Receiver<bool>,
    steering: Option<TurnSteering>,
    input: Option<mpsc::Sender<InputRequest>>,
) -> Result<(), AgentError> {
    let cwd = request.working_dir.canonicalize().map_err(io_error)?;
    let mut acp = Acp::start(binary, &cwd)?;
    let startup = async {
        let capabilities = if input.is_some() {
            json!({"elicitation": {"form": {}}})
        } else {
            json!({})
        };
        let init = acp
            .call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": capabilities,
                }),
            )
            .await?;
        if init.get("protocolVersion").and_then(Value::as_u64) != Some(1) {
            return Err(upstream(
                "Antigravity ACP did not negotiate protocol version 1",
            ));
        }
        let mut params = json!({"cwd":cwd,"mcpServers":[]});
        let session = if let Some(session) = &request.session_id {
            params["sessionId"] = json!(session);
            let result = acp.call("session/resume", params).await?;
            if result
                .get("sessionId")
                .and_then(Value::as_str)
                .is_some_and(|id| id != session)
            {
                return Err(upstream("Antigravity ACP resumed a different session"));
            }
            session.to_owned()
        } else {
            let result = acp.call("session/new", params).await?;
            result
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| upstream("Antigravity ACP returned no session ID"))?
                .to_owned()
        };
        acp.set_option(&session, "mode", "accept-edits").await?;
        let catalog = load_agy_catalog(binary, false).await.ok();
        let effort = request.effort.as_deref().or_else(|| {
            let variants = catalog.as_ref()?.variants.get(request.model.as_deref()?)?;
            lowest_reasoning_effort(variants.iter().map(|(level, _)| level.as_str()))
        });
        let (model, effort) =
            resolve_agy_model_and_effort(catalog.as_ref(), request.model.as_deref(), effort);
        if let Some(model) = model.as_deref() {
            let (base, suffix) = split_effort_suffix(model);
            acp.set_option(&session, "model", base).await?;
            if let Some(effort) = effort.as_deref().or(suffix) {
                acp.set_option(&session, "thought_level", effort).await?;
            }
        } else if let Some(effort) = effort.as_deref() {
            acp.set_option(&session, "thought_level", effort).await?;
        }
        Ok::<_, AgentError>(session)
    };
    let session = tokio::select! {
        biased;
        _ = cancel.wait_for(|value| *value) => return Err(AgentError::cancelled("Antigravity turn was cancelled")),
        result = tokio::time::timeout(STARTUP_TIMEOUT, startup) =>
            result.map_err(|_| AgentError::timeout(PROVIDER, "Antigravity ACP startup timed out"))??,
    };

    let _ = events.send(AgentStreamEvent::SessionStarted {
        session_id: session.clone(),
    });
    let prompt = if request.system_context.is_empty() {
        request.prompt
    } else {
        format!(
            "{}\n\nUser request:\n{}",
            request.system_context, request.prompt
        )
    };
    let mut active_id = acp.prompt(&session, prompt).await?;
    let (mut ready, mut requests) = match steering {
        Some(steering) => (Some(steering.ready), Some(steering.requests)),
        None => (None, None),
    };
    let mut answer = String::new();
    let mut pending: Option<(u64, oneshot::Sender<Result<(), AgentError>>)> = None;
    let mut form_reply: Option<(Value, BoxFuture<'_, Result<Value, AgentError>>)> = None;
    loop {
        let frame = tokio::select! {
            biased;
            _ = async { let _ = cancel.wait_for(|value| *value).await; } => {
                let steering_id = pending.as_ref().map(|(id, _)| *id);
                let form_id = form_reply.as_ref().map(|(id, _)| id);
                return Err(finish_cli_cancel(PROVIDER, acp.cancel_prompt(&session, active_id, steering_id, form_id)).await);
            }
            frame = acp.read() => frame?,
            result = async { form_reply.as_mut().unwrap().1.as_mut().await }, if form_reply.is_some() => {
                let (id, _) = form_reply.take().unwrap();
                acp.write(json!({"jsonrpc": "2.0", "id": id, "result": result?})).await?;
                continue;
            }
            request = receive_steering(&mut requests), if ready.is_none() && pending.is_none() && requests.is_some() => {
                if let Some(request) = request {
                    let id = acp.prompt(&session, request.prompt).await?;
                    pending = Some((id, request.reply));
                } else {
                    requests = None;
                }
                continue;
            }
        };
        if let Some(input) = input
            .as_ref()
            .filter(|_| frame.get("method").and_then(Value::as_str) == Some("elicitation/create"))
        {
            let id = frame
                .get("id")
                .filter(|id| id.is_string() || id.is_i64() || id.is_u64())
                .ok_or_else(|| upstream("Antigravity did not provide an elicitation request ID"))?;
            if form_reply.is_some() {
                return Err(upstream("Antigravity sent overlapping input requests"));
            }
            let form = elicitation::Form::parse(&frame, &session)?;
            form_reply = Some((id.clone(), Box::pin(form.reply(input))));
            continue;
        }
        if acp.handle_server_request(&frame).await? {
            continue;
        }
        if frame.get("method").and_then(Value::as_str) == Some("session/update")
            && frame.pointer("/params/sessionId").and_then(Value::as_str) == Some(&session)
        {
            let update = frame
                .pointer("/params/update/sessionUpdate")
                .and_then(Value::as_str);
            if matches!(
                update,
                Some("agent_thought_chunk" | "agent_message_chunk" | "tool_call")
            ) {
                // ACP can accept prompt requests before the initial generation starts.
                // Advertise steering only after an update from that generation.
                if let Some(ready) = ready.take() {
                    let _ = ready.send(());
                }
                if update == Some("agent_message_chunk") {
                    if let Some(text) = frame
                        .pointer("/params/update/content/text")
                        .and_then(Value::as_str)
                    {
                        answer.push_str(text);
                        let _ = events.send(AgentStreamEvent::AnswerDelta {
                            text: answer.clone(),
                        });
                    }
                }
            }
        }
        let Some(id) = frame.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if id == active_id {
            let result = response(frame)?;
            let handed_off = result.get("stopReason").and_then(Value::as_str) == Some("end_turn")
                && result.get("usage").is_none();
            // During generation, agy can end the old prompt RPC without usage
            // and move the ongoing stream to the latest prompt RPC.
            if let Some((next_id, reply)) = pending.take().filter(|_| handed_off) {
                active_id = next_id;
                let _ = reply.send(Ok(()));
                continue;
            }
            check_stop(result)?;
            if form_reply.is_some() {
                return Err(upstream(
                    "Antigravity finished while an input request was pending",
                ));
            }
            let _ = events.send(AgentStreamEvent::Completed {
                answer,
                session_id: Some(session),
            });
            return Ok(());
        }
        if pending.as_ref().is_some_and(|(request, _)| *request == id) {
            let (_, reply) = pending.take().expect("response matches a pending request");
            let _ = reply.send(response(frame).and_then(check_stop));
        }
    }
}

async fn receive_steering(
    requests: &mut Option<mpsc::Receiver<SteerRequest>>,
) -> Option<SteerRequest> {
    requests.as_mut()?.recv().await
}

fn response(mut frame: Value) -> Result<Value, AgentError> {
    if let Some(message) = frame.pointer("/error/message").and_then(Value::as_str) {
        return Err(AgentError::from_cli_message(PROVIDER, message));
    }
    frame
        .as_object_mut()
        .and_then(|obj| obj.remove("result"))
        .ok_or_else(|| upstream("ACP response has no result"))
}

fn check_stop(result: Value) -> Result<(), AgentError> {
    match result.get("stopReason").and_then(Value::as_str) {
        Some("end_turn" | "max_tokens" | "max_turn_requests") => Ok(()),
        Some("cancelled") => Err(AgentError::cancelled("Antigravity cancelled the request")),
        Some(reason) => Err(upstream(format!("Antigravity stopped: {reason}"))),
        None => Err(upstream("Antigravity ACP did not report its stop reason")),
    }
}

fn io_error(error: io::Error) -> AgentError {
    upstream(error.to_string())
}

fn upstream(message: impl Into<String>) -> AgentError {
    AgentError::upstream(PROVIDER, message)
}
