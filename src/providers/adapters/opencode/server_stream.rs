use std::{collections::VecDeque, env, path::Path, process::Stdio, time::Duration};

use reqwest::{Client, Response, Url};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, watch},
};
use uuid::Uuid;

use super::{
    augmented_path_env, confirms_session, validate_session_id, AgentError, AgentStreamEvent,
    AgentTurnRequest, OpenCodeProvider,
};
use crate::providers::adapters::http::sse::SseDecoder;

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
        let url = self
            .base
            .join(path)
            .map_err(|_| upstream("Invalid OpenCode Server API path"))?;
        let response = self
            .client
            .get(url)
            .basic_auth(USERNAME, Some(&self.password))
            .header(reqwest::header::ACCEPT, accepts)
            .send()
            .await
            .map_err(|error| {
                AgentError::from_reqwest("opencode", "OpenCode Server request", &error)
            })?;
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
) -> Result<(), AgentError> {
    req.working_dir = req
        .working_dir
        .canonicalize()
        .map_err(|error| upstream(error.to_string()))?;
    let (server, mut stream) = tokio::time::timeout(STARTUP_TIMEOUT, async {
        let server = Server::start(binary, &req.working_dir).await?;
        if let Some(session) = &req.session_id {
            server.verify_session(session).await?;
        }
        let stream = EventStream::connect(&server).await?;
        Ok::<_, AgentError>((server, stream))
    })
    .await
    .map_err(|_| AgentError::timeout("opencode", "OpenCode Server stream startup timed out"))??;

    let cwd = req.working_dir.clone();
    let mut session = req.session_id.clone();
    let run = OpenCodeProvider::run_turn(binary, req, events, cancel, Some(&server));
    tokio::pin!(run);
    let mut text = String::new();
    loop {
        tokio::select! {
            result = &mut run => return result,
            event = stream.next() => {
                let event = event?;
                let kind = event.get("type").and_then(Value::as_str);
                let Some(data) = event.get("data") else { continue };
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
                if kind == Some("session.text.delta") && session.as_deref() == Some(id) {
                    if let Some(delta) = data.get("delta").and_then(Value::as_str) {
                        text.push_str(delta);
                        let _ = events.send(AgentStreamEvent::AnswerDelta { text: text.clone() });
                    }
                }
            }
        }
    }
}

fn upstream(message: impl Into<String>) -> AgentError {
    AgentError::upstream("opencode", message)
}
