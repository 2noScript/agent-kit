use std::{collections::VecDeque, env, path::Path, process::Stdio, time::Duration};

use futures_util::future::BoxFuture;
use reqwest::{Client, Method, Response, Url};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot, watch},
};
use uuid::Uuid;

use super::{
    augmented_path_env, confirms_session, validate_session_id, AgentError, AgentStreamEvent,
    AgentTurnRequest, OpenCodeProvider,
};
use crate::providers::adapters::http::sse::SseDecoder;
use crate::providers::input::InputRequest;
use crate::providers::provider::TurnSteering;

mod input;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const USERNAME: &str = "opencode";

pub(super) struct Server {
    _child: Child,
    base: Url,
    password: String,
    client: Client,
}

impl Server {
    async fn start(binary: &Path, cwd: &Path) -> Result<Self, AgentError> {
        let password = Uuid::new_v4().to_string();
        let mut child = Command::new(binary)
            .args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
            .current_dir(cwd)
            .env("PATH", augmented_path_env())
            .env("OPENCODE_SERVER_USERNAME", USERNAME)
            .env("OPENCODE_SERVER_PASSWORD", &password)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| upstream(error.to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| upstream("OpenCode Server stdout is unavailable"))?;
        let mut lines = BufReader::new(stdout).lines();
        let base = loop {
            let line = lines
                .next_line()
                .await
                .map_err(|error| upstream(error.to_string()))?
                .ok_or_else(|| upstream("OpenCode Server exited before listening"))?;
            if let Some(address) = line.trim().strip_prefix("server listening on ") {
                let url = Url::parse(address)
                    .map_err(|_| upstream("OpenCode Server returned an invalid address"))?;
                if url.scheme() != "http"
                    || url.host_str() != Some("127.0.0.1")
                    || url.port().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.path() != "/"
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(upstream(
                        "OpenCode Server did not bind to the expected loopback address",
                    ));
                }
                break url;
            }
        };
        // Drain the startup pipe until the short-lived server is stopped.
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|error| upstream(error.to_string()))?;
        Ok(Self {
            _child: child,
            base,
            password,
            client,
        })
    }

    pub(super) fn attach(&self, command: &mut Command) {
        let bypass_proxy = env::var("NO_PROXY")
            .or_else(|_| env::var("no_proxy"))
            .map_or_else(
                |_| "127.0.0.1".to_owned(),
                |existing| format!("{existing},127.0.0.1"),
            );
        command
            .arg("--server")
            .arg(self.base.as_str())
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
    let (server, mut stream, mut session) = tokio::time::timeout(STARTUP_TIMEOUT, async {
        let server = Server::start(binary, &req.working_dir).await?;
        if let Some(session) = &req.session_id {
            server.verify_session(session).await?;
        }
        let stream = EventStream::connect(&server).await?;
        let session = if input.is_some() {
            let session = input::start(&server, &req).await?;
            let _ = events.send(AgentStreamEvent::SessionStarted { session_id: session.clone() });
            Some(session)
        } else {
            req.session_id.clone()
        };
        Ok::<_, AgentError>((server, stream, session))
    })
    .await
    .map_err(|_| AgentError::timeout("opencode", "OpenCode Server stream startup timed out"))??;

    let cwd = req.working_dir.clone();
    let mut stop = cancel.clone();
    let run = OpenCodeProvider::run_turn(binary, req, events, cancel, Some(&server));
    tokio::pin!(run);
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
            _ = async { let _ = stop.wait_for(|value| *value).await; }, if requests.is_some() => {
                break Err(AgentError::cancelled("OpenCode turn was cancelled"));
            }
            event = stream.next() => {
                let event = match event {
                    Ok(event) => event,
                    Err(error) => break Err(error),
                };
                let kind = event.get("type").and_then(Value::as_str);
                let Some(data) = event.get("data") else { continue };
                if let Some(input) = input.as_ref().filter(|_| active) {
                    let session = session.as_deref().unwrap_or_default();
                    if kind == Some("form.created") {
                        let Some(form) = data.get("form").filter(|form| {
                            form.get("sessionID").and_then(Value::as_str) == Some(session)
                        }) else { continue };
                        if form_reply.is_some() && !form_acknowledged {
                            break Err(upstream("OpenCode sent overlapping input requests"));
                        }
                        let form = match input::Form::parse(form) {
                            Ok(form) => form,
                            Err(error) => break Err(error),
                        };
                        let id = form.id.clone();
                        let session = session.to_owned();
                        let server = &server;
                        form_acknowledged = false;
                        form_reply = Some((id, Box::pin(async move { form.reply(input, server, &session).await })));
                        continue;
                    }
                    if kind == Some("permission.asked") {
                        if data.get("sessionID").and_then(Value::as_str) != Some(session) {
                            continue;
                        }
                        if let Err(error) = server.reject_permission(session, data).await {
                            break Err(error);
                        }
                        continue;
                    }
                }
                let Some(id) = data.get("sessionID").and_then(Value::as_str) else { continue };
                if session.is_none() && kind == Some("session.created")
                    && data.pointer("/location/directory").or_else(|| event.pointer("/location/directory"))
                        .and_then(Value::as_str).is_some_and(|directory| Path::new(directory) == cwd)
                    && data.get("parentID").is_none_or(Value::is_null)
                {
                    validate_session_id(id)?;
                    session = Some(id.to_owned());
                    let _ = events.send(AgentStreamEvent::SessionStarted { session_id: id.to_owned() });
                }
                if session.as_deref() != Some(id) {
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
                                        session_id: Some(id.to_owned()),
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
            result = &mut run, if input.is_none() => break result,
            request = async { requests.as_mut().unwrap().recv().await }, if requests.is_some() && ready.is_none() && pending.is_none() => {
                let Some(request) = request else { requests = None; continue };
                let Some(session) = session.as_deref().filter(|_| active) else {
                    let _ = request.reply.send(Err(AgentError::invalid_request("There is no active OpenCode turn")));
                    continue;
                };
                let message = format!("msg_{}", Uuid::new_v4().simple());
                match server.steer(session, &message, request.prompt).await {
                    Ok(()) => pending = Some((message, request.reply)),
                    Err(error) => {
                        let _ = server.remove_pending_steer(session, &message).await;
                        let _ = request.reply.send(Err(error));
                    }
                }
            }
        }
    };
    if let (Some((message, reply)), Some(session)) = (pending, session.as_deref()) {
        if let Err(error) = server.remove_pending_steer(session, &message).await {
            let _ = reply.send(Err(error));
        }
    }
    result
}

fn upstream(message: impl Into<String>) -> AgentError {
    AgentError::upstream("opencode", message)
}
