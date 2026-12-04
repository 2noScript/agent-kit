use std::{collections::VecDeque, env, path::Path, process::Stdio, time::Duration};

use futures_util::future::BoxFuture;
use reqwest::{Client, Method, Response, Url};
use serde_json::{json, Value};
use tokio::{
    process::Command,
    sync::{mpsc, oneshot, watch},
};
use uuid::Uuid;

use super::{
    augmented_path_env, confirms_session, validate_session_id, AgentError, AgentStreamEvent,
    AgentTurnRequest, OpenCodeProvider,
};
use crate::providers::adapters::http::sse::SseDecoder;
use crate::providers::cli_common::{finish_cli_cancel, separate_cli_process_group};
use crate::providers::input::InputRequest;
use crate::providers::provider::TurnSteering;

mod input;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const USERNAME: &str = "opencode";

pub(super) struct Server {
    base: Url,
    password: String,
    client: Client,
}

impl Server {
    async fn connect(binary: &Path, cwd: &Path) -> Result<Self, AgentError> {
        let disabled = service_command(binary, cwd, &["service", "get", "disabled"]).await?;
        if disabled.trim() != "false" {
            return Err(upstream(
                "OpenCode background service is disabled or unavailable",
            ));
        }
        // With default discovery, the CLI starts the shared service on demand.
        let info = service_command(binary, cwd, &["api", "GET", "/api/info"]).await?;
        let info: Value =
            serde_json::from_str(&info).map_err(|_| upstream("Invalid OpenCode service info"))?;
        let base = info
            .get("urls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|address| Url::parse(address).ok())
            .find(is_local_service)
            .ok_or_else(|| upstream("OpenCode did not report a loopback service address"))?;
        let password = service_command(binary, cwd, &["service", "get", "password"]).await?;
        let password = password.trim_end_matches(['\r', '\n']).to_owned();
        if password.is_empty() {
            return Err(upstream(
                "OpenCode background service password is unavailable",
            ));
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|error| upstream(error.to_string()))?;
        Ok(Self {
            base,
            password,
            client,
        })
    }

    pub(super) fn attach(&self, command: &mut Command) {
        let bypass_proxy = env::var("NO_PROXY")
            .or_else(|_| env::var("no_proxy"))
            .map_or_else(
                |_| "127.0.0.1,::1".to_owned(),
                |existing| format!("{existing},127.0.0.1,::1"),
            );
        separate_cli_process_group(command)
            .arg("--server")
            .arg(self.base.as_str())
            .env("OPENCODE_PASSWORD", &self.password)
            .env("OPENCODE_SERVER_USERNAME", USERNAME)
            .env("OPENCODE_SERVER_PASSWORD", &self.password)
            .env("NO_PROXY", &bypass_proxy)
            .env("no_proxy", &bypass_proxy);
    }

    async fn get(&self, path: &str, accepts: &str) -> Result<Response, AgentError> {
        self.request(Method::GET, path, accepts, None).await
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        accepts: &str,
        body: Option<Value>,
    ) -> Result<Response, AgentError> {
        let url = self
            .base
            .join(path)
            .map_err(|_| upstream("Invalid OpenCode Server API path"))?;
        let request = self
            .client
            .request(method.clone(), url)
            .basic_auth(USERNAME, Some(&self.password))
            .header(reqwest::header::ACCEPT, accepts);
        let request = if method == Method::GET {
            request
        } else {
            request.timeout(Duration::from_secs(5))
        };
        let response = match body {
            Some(body) => request.json(&body),
            None => request,
        }
        .send()
        .await
        .map_err(|error| AgentError::from_reqwest("opencode", "OpenCode Server request", &error))?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = response.text().await.map_err(|error| {
                AgentError::from_reqwest("opencode", "OpenCode Server error response", &error)
            })?;
            return Err(AgentError::from_http_response(
                "opencode",
                "OpenCode Server",
                status,
                &body,
            ));
        }
        Ok(response)
    }

    async fn steer(&self, session: &str, message: &str, prompt: String) -> Result<(), AgentError> {
        let result = self
            .request(
                Method::POST,
                &format!("/api/session/{session}/prompt"),
                "application/json",
                Some(json!({"id": message, "text": prompt, "delivery": "steer", "resume": false})),
            )
            .await?
            .json::<Value>()
            .await
            .map_err(|err| {
                AgentError::from_reqwest("opencode", "OpenCode steering response", &err)
            })?;
        if result.pointer("/data/id").and_then(Value::as_str) != Some(message)
            || result.pointer("/data/sessionID").and_then(Value::as_str) != Some(session)
        {
            return Err(upstream(
                "OpenCode did not confirm the requested steering message ID",
            ));
        }
        Ok(())
    }

    async fn remove_pending_steer(&self, session: &str, message: &str) -> Result<(), AgentError> {
        self.request(
            Method::DELETE,
            &format!("/api/session/{session}/inbox/{message}"),
            "application/json",
            None,
        )
        .await?;
        Ok(())
    }

    async fn reject_permission(&self, session: &str, request: &Value) -> Result<(), AgentError> {
        let id = request
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| upstream("OpenCode permission request is missing an ID"))?;
        validate_session_id(id)?;
        self.request(
            Method::POST,
            &format!("/api/session/{session}/permission/{id}/reply"),
            "application/json",
            Some(json!({"decision": "reject"})),
        )
        .await?;
        Ok(())
    }

    async fn verify_session(&self, id: &str) -> Result<(), AgentError> {
        validate_session_id(id)?;
        let response = self
            .get(&format!("/api/session/{id}"), "application/json")
            .await?;
        let session: Value = response.json().await.map_err(|error| {
            AgentError::from_reqwest("opencode", "OpenCode session lookup", &error)
        })?;
        if !confirms_session(&session, id) {
            return Err(upstream(
                "OpenCode session lookup did not confirm the requested ID",
            ));
        }
        Ok(())
    }

    async fn create_session(&self, cwd: &Path) -> Result<String, AgentError> {
        let result = self
            .request(
                Method::POST,
                "/api/session",
                "application/json",
                Some(json!({"location": {"directory": cwd}})),
            )
            .await?;
        let session: Value = result.json().await.map_err(|error| {
            AgentError::from_reqwest("opencode", "OpenCode session creation", &error)
        })?;
        if session
            .pointer("/data/location/directory")
            .and_then(Value::as_str)
            .map(Path::new)
            != Some(cwd)
        {
            return Err(upstream(
                "OpenCode did not confirm the requested working directory",
            ));
        }
        let id = session
            .pointer("/data/id")
            .and_then(Value::as_str)
            .ok_or_else(|| upstream("OpenCode did not return a session ID"))?;
        validate_session_id(id)?;
        Ok(id.to_owned())
    }

    async fn interrupt(&self, binary: &Path, cwd: &Path, session: &str) -> Result<(), AgentError> {
        validate_session_id(session)?;
        let mut command = Command::new(binary);
        command
            .current_dir(cwd)
            .env("PATH", augmented_path_env())
            .args([
                "api",
                "session.interrupt",
                "--param",
                &format!("sessionID={session}"),
                "--param",
                "resume=false",
            ])
            .stdin(Stdio::null())
            .kill_on_drop(true);
        self.attach(&mut command);
        let output = command
            .output()
            .await
            .map_err(|error| upstream(error.to_string()))?;
        if !output.status.success() {
            return Err(upstream("OpenCode CLI rejected the interrupt request"));
        }
        let response: Value = serde_json::from_slice(&output.stdout)
            .map_err(|_| upstream("OpenCode CLI returned an invalid interrupt response"))?;
        if response.get("interrupted").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(upstream("OpenCode did not confirm interruption"))
        }
    }
}

fn is_local_service(url: &Url) -> bool {
    url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
        && url.port().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
}

async fn service_command(binary: &Path, cwd: &Path, args: &[&str]) -> Result<String, AgentError> {
    let mut command = Command::new(binary);
    let output = separate_cli_process_group(&mut command)
        .current_dir(cwd)
        .env("PATH", augmented_path_env())
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| upstream(error.to_string()))?;
    if !output.status.success() {
        return Err(upstream(
            "OpenCode CLI could not connect to its background service",
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| upstream("Invalid OpenCode CLI response"))
}

struct EventStream {
    response: Response,
    decoder: SseDecoder,
    buffered: VecDeque<Value>,
}

impl EventStream {
    async fn connect(server: &Server) -> Result<Self, AgentError> {
        let response = server.get("/api/event", "text/event-stream").await?;
        let mut stream = Self {
            response,
            decoder: SseDecoder::default(),
            buffered: VecDeque::new(),
        };
        let event = stream.next().await?;
        if event.get("type").and_then(Value::as_str) != Some("server.connected") {
            return Err(upstream(
                "OpenCode Server did not confirm the event subscription",
            ));
        }
        Ok(stream)
    }

    async fn next(&mut self) -> Result<Value, AgentError> {
        loop {
            if let Some(event) = self.buffered.pop_front() {
                return Ok(event);
            }
            let bytes = self
                .response
                .chunk()
                .await
                .map_err(|error| {
                    AgentError::from_reqwest("opencode", "OpenCode event stream", &error)
                })?
                .ok_or_else(|| upstream("OpenCode event stream closed before the turn finished"))?;
            for frame in self.decoder.push(&bytes) {
                let event = serde_json::from_str(&frame.data)
                    .map_err(|_| upstream("OpenCode event stream returned invalid JSON"))?;
                self.buffered.push_back(event);
            }
        }
    }
}

pub(super) async fn stream_turn(
    binary: &Path,
    mut req: AgentTurnRequest,
    events: &mpsc::UnboundedSender<AgentStreamEvent>,
    cancel: watch::Receiver<bool>,
    steering: Option<TurnSteering>,
    input: Option<mpsc::Sender<InputRequest>>,
) -> Result<(), AgentError> {
    req.working_dir = req
        .working_dir
        .canonicalize()
        .map_err(|error| upstream(error.to_string()))?;
    let mut stop = cancel.clone();
    let startup = async {
        let server = Server::connect(binary, &req.working_dir).await?;
        let stream = EventStream::connect(&server).await?;
        let session = if let Some(session) = &req.session_id {
            server.verify_session(session).await?;
            session.clone()
        } else {
            server.create_session(&req.working_dir).await?
        };
        Ok::<_, AgentError>((server, stream, session))
    };
    let (server, mut stream, session) = tokio::select! {
        biased;
        _ = stop.wait_for(|value| *value) => return Err(AgentError::cancelled("OpenCode turn was cancelled")),
        result = tokio::time::timeout(STARTUP_TIMEOUT, startup) =>
            result.map_err(|_| AgentError::timeout("opencode", "OpenCode Server stream startup timed out"))??,
    };

    let _ = events.send(AgentStreamEvent::SessionStarted {
        session_id: session.clone(),
    });
    req.session_id = Some(session.clone());
    let cwd = req.working_dir.clone();
    let run = async {
        if input.is_some() {
            input::start(&server, &req, &session).await
        } else {
            OpenCodeProvider::run_turn(binary, req, events, cancel, Some(&server)).await
        }
    };
    tokio::pin!(run);
    let mut run_pending = true;
    let mut text = String::new();
    let mut text_start = 0;
    let (mut ready, mut requests) = match steering {
        Some(steering) => (Some(steering.ready), Some(steering.requests)),
        None => (None, None),
    };
    let mut pending: Option<(String, oneshot::Sender<Result<(), AgentError>>)> = None;
    let mut form_reply: Option<(String, BoxFuture<'_, Result<(), AgentError>>)> = None;
    let mut form_acknowledged = false;
    let mut active = false;
    let result = loop {
        tokio::select! {
            biased;
            _ = async { let _ = stop.wait_for(|value| *value).await; } => {
                break Err(finish_cli_cancel("opencode", server.interrupt(binary, &cwd, &session)).await);
            }
            event = stream.next() => {
                let event = match event {
                    Ok(event) => event,
                    Err(error) => break Err(error),
                };
                let kind = event.get("type").and_then(Value::as_str);
                let Some(data) = event.get("data") else { continue };
                if let Some(input) = input.as_ref().filter(|_| active) {
                    if kind == Some("form.created") {
                        let Some(form) = data.get("form").filter(|form| {
                            form.get("sessionID").and_then(Value::as_str) == Some(session.as_str())
                        }) else { continue };
                        if form_reply.is_some() && !form_acknowledged {
                            break Err(upstream("OpenCode sent overlapping input requests"));
                        }
                        let form = match input::Form::parse(form) {
                            Ok(form) => form,
                            Err(error) => break Err(error),
                        };
                        let id = form.id.clone();
                        let server = &server;
                        let session = &session;
                        form_acknowledged = false;
                        form_reply = Some((id, Box::pin(async move { form.reply(input, server, session).await })));
                        continue;
                    }
                    if kind == Some("permission.asked") {
                        if data.get("sessionID").and_then(Value::as_str) != Some(session.as_str()) {
                            continue;
                        }
                        if let Err(error) = server.reject_permission(&session, data).await {
                            break Err(error);
                        }
                        continue;
                    }
                }
                if data.get("sessionID").and_then(Value::as_str) != Some(session.as_str()) {
                    continue;
                }
                match kind {
                    Some("session.execution.started") => {
                        active = true;
                        if let Some(ready) = ready.take() {
                            let _ = ready.send(());
                        }
                    }
                    Some("session.inbox.delivered") => {
                        if let Some((_, reply)) = pending.take_if(|(message, _)| {
                            data.get("inboxID").and_then(Value::as_str) == Some(message)
                        }) {
                            let _ = reply.send(Ok(()));
                        }
                    }
                    Some("session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted") => {
                        active = false;
                        if input.is_some() {
                            match kind {
                                Some("session.execution.succeeded") if form_reply.is_some() && !form_acknowledged =>
                                    break Err(upstream("OpenCode finished while an input request was pending")),
                                Some("session.execution.succeeded") => {
                                    let _ = events.send(AgentStreamEvent::Completed {
                                        answer: text,
                                        session_id: Some(session.clone()),
                                    });
                                    break Ok(());
                                }
                                Some("session.execution.interrupted") => break Err(AgentError::cancelled("OpenCode turn was interrupted")),
                                _ => break Err(AgentError::from_cli_message("opencode",
                                    data.pointer("/error/message").and_then(Value::as_str)
                                        .unwrap_or("OpenCode turn did not complete successfully"))),
                            }
                        }
                    }
                    Some("form.cancelled") if form_reply.as_ref().is_some_and(|(form_id, _)| {
                        data.get("id").and_then(Value::as_str) == Some(form_id)
                    }) => break Err(upstream("OpenCode cancelled its input request")),
                    Some("form.replied") if form_reply.as_ref().is_some_and(|(form_id, _)| {
                        data.get("id").and_then(Value::as_str) == Some(form_id)
                    }) => form_acknowledged = true,
                    Some("session.text.started") if input.is_some() => text_start = text.len(),
                    Some("session.text.ended") if input.is_some() => {
                        if let Some(final_text) = data.get("text").and_then(Value::as_str) {
                            if text[text_start..] != *final_text {
                                text.truncate(text_start);
                                text.push_str(final_text);
                                let _ = events.send(AgentStreamEvent::AnswerDelta { text: text.clone() });
                            }
                        }
                    }
                    _ => {}
                }
                if kind == Some("session.text.delta") {
                    if let Some(delta) = data.get("delta").and_then(Value::as_str) {
                        text.push_str(delta);
                        let _ = events.send(AgentStreamEvent::AnswerDelta { text: text.clone() });
                    }
                }
            }
            result = async { form_reply.as_mut().unwrap().1.as_mut().await }, if form_reply.is_some() => {
                form_reply = None;
                if let Err(error) = result {
                    break Err(error);
                }
            }
            result = &mut run, if run_pending => {
                run_pending = false;
                if input.is_none() || result.is_err() {
                    break result;
                }
            }
            request = async { requests.as_mut().unwrap().recv().await }, if requests.is_some() && ready.is_none() && pending.is_none() => {
                let Some(request) = request else { requests = None; continue };
                if !active {
                    let _ = request.reply.send(Err(AgentError::invalid_request("There is no active OpenCode turn")));
                    continue;
                }
                let message = format!("msg_{}", Uuid::new_v4().simple());
                match server.steer(&session, &message, request.prompt).await {
                    Ok(()) => pending = Some((message, request.reply)),
                    Err(error) => {
                        let _ = server.remove_pending_steer(&session, &message).await;
                        let _ = request.reply.send(Err(error));
                    }
                }
            }
        }
    };
    if let Some((message, reply)) = pending {
        if let Err(error) = server.remove_pending_steer(&session, &message).await {
            let _ = reply.send(Err(error));
        }
    }
    if active
        && result
            .as_ref()
            .is_err_and(|error| error.code != crate::AgentErrorCode::Cancelled)
    {
        let _ = finish_cli_cancel("opencode", server.interrupt(binary, &cwd, &session)).await;
    }
    result
}

fn upstream(message: impl Into<String>) -> AgentError {
    AgentError::upstream("opencode", message)
}
