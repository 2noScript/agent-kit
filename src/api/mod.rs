//! Shared command operations and JSON protocol for the CLI and embedded SDKs.

pub mod discovery;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod mcp;
mod response;
pub mod types;

use std::path::Path;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    managed::{self, ChatEvent, Failure, InputReply},
    providers::input::InputAnswers,
};
use types::{Provider, SessionDeletion};

pub use response::Response;

pub const MAX_REQUEST_BYTES: u64 = 1024 * 1024;

pub type JsonValue = Value;

#[cfg(feature = "uniffi-bindings")]
uniffi::custom_type!(JsonValue, String, {
    remote,
    lower: |value| value.to_string(),
    try_lift: |json| Ok(serde_json::from_str(&json)?),
});

#[derive(Deserialize)]
#[serde(tag = "command", rename_all_fields = "camelCase", deny_unknown_fields)]
pub(crate) enum Request {
    #[serde(rename = "chat")]
    Chat(types::ChatInput),
    #[serde(rename = "providers list")]
    ProvidersList {},
    #[serde(rename = "providers status")]
    ProvidersStatus { provider_id: Option<Provider> },
    #[serde(rename = "providers login")]
    ProvidersLogin {
        provider_id: Provider,
        #[serde(default)]
        yes: bool,
    },
    #[serde(rename = "models list")]
    ModelsList { provider_id: Provider },
    #[serde(rename = "quota show")]
    QuotaShow { provider_id: Provider },
    #[serde(rename = "sessions list")]
    SessionsList {
        #[serde(default = "default_limit")]
        limit: u16,
        cursor: Option<String>,
    },
    #[serde(rename = "sessions history")]
    SessionsHistory {
        session_id: String,
        #[serde(default = "default_limit")]
        limit: u16,
        before_sequence: Option<i64>,
    },
    #[serde(rename = "sessions delete")]
    SessionsDelete {
        session_id: String,
        #[serde(default)]
        yes: bool,
    },
    #[serde(rename = "chat steer")]
    ChatSteer {
        session_id: String,
        turn_id: Option<String>,
        prompt: String,
    },
    #[serde(rename = "chat answer")]
    ChatAnswer {
        request_id: String,
        answers: InputAnswers,
    },
    #[serde(rename = "mcp list")]
    McpList {},
    #[serde(rename = "mcp status")]
    McpStatus { target_id: String, name: String },
    #[serde(rename = "mcp install")]
    McpInstall {
        target_id: String,
        config: Value,
        #[serde(default)]
        replace: bool,
    },
    #[serde(rename = "mcp remove")]
    McpRemove { target_id: String, name: String },
    #[serde(rename = "version")]
    Version {},
    #[serde(rename = "help")]
    Help {},
}

pub const fn default_limit() -> u16 {
    20
}

pub(crate) fn decode<T: DeserializeOwned>(request: Value) -> Result<T, Failure> {
    if !request.is_object() {
        return Err(Failure::new("invalid_request", "Expected a JSON object"));
    }
    if request.to_string().len() as u64 > MAX_REQUEST_BYTES {
        return Err(Failure::new(
            "invalid_request",
            "JSON request exceeds 1 MiB",
        ));
    }
    serde_json::from_value(request)
        .map_err(|error| Failure::new("invalid_request", format!("Invalid JSON request: {error}")))
}

pub(crate) fn response_json(result: Result<Value, Failure>) -> Value {
    match result {
        Ok(data) => response_value(Response::success(data)),
        Err(error) => response_value(Response::<()>::failure(&error.code, &error.message)),
    }
}

pub(crate) fn event_json(event: ChatEvent) -> Value {
    response_value(Response::event(&event))
}

fn response_value(response: Response<'_, impl Serialize>) -> Value {
    value(response).unwrap_or_else(|error| {
        serde_json::to_value(Response::<()>::failure(&error.code, &error.message))
            .expect("response with strings and null data is serializable")
    })
}

fn value(result: impl Serialize) -> Result<Value, Failure> {
    serde_json::to_value(result)
        .map_err(|_| Failure::new("output_unavailable", "Could not encode the JSON result"))
}

async fn blocking(
    operation: impl FnOnce() -> Result<Value, Failure> + Send + 'static,
) -> Result<Value, Failure> {
    tokio::task::spawn_blocking(operation).await.map_err(|_| {
        Failure::new(
            "runtime_unavailable",
            "The Agent Kit operation did not finish",
        )
    })?
}

pub fn session_to_delete(data_dir: &Path, session_id: &str) -> Result<uuid::Uuid, Failure> {
    let session = managed::parse_session_id(session_id)?;
    if !managed::has_session(data_dir, session)? {
        return Err(Failure::unknown_session());
    }
    Ok(session)
}

pub(crate) async fn dispatch(data_dir: &Path, request: Request) -> Result<Value, Failure> {
    match request {
        Request::Chat(_) => Err(Failure::new(
            "invalid_request",
            "Chat requires a command stream",
        )),
        Request::ProvidersList {} => value(discovery::list_providers()?),
        Request::ProvidersStatus { provider_id } => {
            value(discovery::providers_status(provider_id).await?)
        }
        Request::ProvidersLogin { provider_id, yes } => {
            let adapter = discovery::adapter_for(provider_id)?;
            if !yes {
                let readiness = adapter.inspect_readiness().await;
                if let Some(prompt) =
                    discovery::login_confirmation(adapter.display_name(), readiness.auth_state)
                {
                    return Err(Failure::new(
                        "confirmation_required",
                        format!("{prompt} Send yes: true to confirm."),
                    ));
                }
            }
            let stdout = discovery::login_stdout(true)?;
            value(discovery::login(provider_id, adapter, Some(stdout)).await?)
        }
        Request::ModelsList { provider_id } => value(discovery::list_models(provider_id).await?),
        Request::QuotaShow { provider_id } => value(discovery::show_quota(provider_id).await?),
        Request::SessionsList { limit, cursor } => {
            let data_dir = data_dir.to_owned();
            blocking(move || value(managed::list_sessions(&data_dir, limit, cursor.as_deref())?))
                .await
        }
        Request::SessionsHistory {
            session_id,
            limit,
            before_sequence,
        } => {
            let data_dir = data_dir.to_owned();
            blocking(move || {
                value(managed::session_history(
                    &data_dir,
                    &session_id,
                    limit,
                    before_sequence,
                )?)
            })
            .await
        }
        Request::SessionsDelete { session_id, yes } => {
            let session = session_to_delete(data_dir, &session_id)?;
            if !yes {
                return Err(Failure::new(
                    "confirmation_required",
                    "Send yes: true to delete the session and its linked provider sessions",
                ));
            }
            managed::delete_session(data_dir, session).await?;
            value(SessionDeletion {
                session_id: session.to_string(),
                deleted: true,
            })
        }
        Request::ChatSteer {
            session_id,
            turn_id,
            prompt,
        } => value(managed::steer(data_dir, &session_id, turn_id.as_deref(), prompt).await?),
        Request::ChatAnswer {
            request_id,
            answers,
        } => {
            let id = managed::parse_request_id(&request_id)?;
            let data_dir = data_dir.to_owned();
            blocking(move || {
                value(managed::submit(
                    &data_dir,
                    id,
                    InputReply::Answers(answers),
                )?)
            })
            .await
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        Request::McpList {} => blocking(|| value(mcp::list())).await,
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        Request::McpStatus { target_id, name } => {
            blocking(move || value(mcp::status(&target_id, &name)?)).await
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        Request::McpInstall {
            target_id,
            config,
            replace,
        } => {
            blocking(move || value(mcp::install(&mcp::target(&target_id)?, &config, replace)?))
                .await
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        Request::McpRemove { target_id, name } => {
            blocking(move || value(mcp::remove(&target_id, &name)?)).await
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        Request::McpList {}
        | Request::McpStatus { .. }
        | Request::McpInstall { .. }
        | Request::McpRemove { .. } => Err(Failure::new(
            "unsupported_platform",
            "MCP configuration is unavailable on this platform",
        )),
        Request::Version {} => Ok(json!({"version": env!("CARGO_PKG_VERSION")})),
        Request::Help {} => Ok(json!({
            "commands": [
                "chat", "chat answer", "chat steer", "providers list", "providers status",
                "providers login", "models list", "quota show", "sessions list",
                "sessions history", "sessions delete", "mcp list", "mcp status",
                "mcp install", "mcp remove", "version", "help"
            ]
        })),
    }
}
