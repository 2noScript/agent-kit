//! Shared command operations and JSON protocol for the CLI and embedded SDKs.

pub mod discovery;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod mcp;
mod response;
pub mod types;

use std::path::Path;

use serde::{Deserialize, Serialize};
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
    #[serde(rename = "clients register")]
    ClientsRegister {},
    #[serde(rename = "clients delete")]
    ClientsDelete {
        #[serde(default)]
        yes: bool,
    },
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
    #[serde(rename = "mcp installed")]
    McpInstalled { target_id: Option<String> },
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

pub(crate) fn decode_command(
    mut input: Value,
    bound_id: Option<&str>,
) -> Result<(String, Request), Failure> {
    if input.to_string().len() as u64 > MAX_REQUEST_BYTES {
        return Err(Failure::new(
            "invalid_request",
            "JSON request exceeds 1 MiB",
        ));
    }
    let object = input
        .as_object_mut()
        .ok_or_else(|| Failure::new("invalid_request", "Expected a JSON object"))?;
    let client_id = match (object.remove("clientId"), bound_id) {
        (Some(Value::String(id)), _) => id,
        (None, Some(id)) => id.to_owned(),
        _ => {
            return Err(Failure::new(
                "invalid_request",
                "Expected clientId as a string",
            ))
        }
    };
    managed::validate_client_id(&client_id)?;
    if bound_id.is_some_and(|bound| bound != client_id) {
        return Err(Failure::new(
            "invalid_request",
            "clientId does not match this AgkitClient",
        ));
    }
    let request = serde_json::from_value(input).map_err(|error| {
        Failure::new("invalid_request", format!("Invalid JSON request: {error}"))
    })?;
    Ok((client_id, request))
}

pub const fn default_limit() -> u16 {
    20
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

pub fn session_to_delete(
    data_dir: &Path,
    client_id: &str,
    session_id: &str,
) -> Result<uuid::Uuid, Failure> {
    let session = managed::parse_session_id(session_id)?;
    if !managed::has_session(data_dir, client_id, session)? {
        return Err(Failure::unknown_session());
    }
    Ok(session)
}

pub(crate) async fn dispatch(
    data_dir: &Path,
    client_id: &str,
    request: Request,
) -> Result<Value, Failure> {
    match request {
        Request::ClientsRegister {} => {
            let (data_dir, client_id) = (data_dir.to_owned(), client_id.to_owned());
            blocking(move || value(managed::register_client(&data_dir, &client_id)?)).await
        }
        Request::ClientsDelete { yes } => {
            let (data_dir, client_id) = (data_dir.to_owned(), client_id.to_owned());
            blocking(move || value(managed::delete_client(&data_dir, &client_id, yes)?)).await
        }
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
            let (data_dir, client_id) = (data_dir.to_owned(), client_id.to_owned());
            blocking(move || {
                value(managed::list_sessions(
                    &data_dir,
                    &client_id,
                    limit,
                    cursor.as_deref(),
                )?)
            })
            .await
        }
        Request::SessionsHistory {
            session_id,
            limit,
            before_sequence,
        } => {
            let (data_dir, client_id) = (data_dir.to_owned(), client_id.to_owned());
            blocking(move || {
                value(managed::session_history(
                    &data_dir,
                    &client_id,
                    &session_id,
                    limit,
                    before_sequence,
                )?)
            })
            .await
        }
        Request::SessionsDelete { session_id, yes } => {
            let session = session_to_delete(data_dir, client_id, &session_id)?;
            if !yes {
                return Err(Failure::new(
                    "confirmation_required",
                    "Send yes: true to delete the session and its linked provider sessions",
                ));
            }
            managed::delete_session(data_dir, client_id, session).await?;
            value(SessionDeletion {
                session_id: session.to_string(),
                deleted: true,
            })
        }
        Request::ChatSteer {
            session_id,
            turn_id,
            prompt,
        } => value(
            managed::steer(data_dir, client_id, &session_id, turn_id.as_deref(), prompt).await?,
        ),
        Request::ChatAnswer {
            request_id,
            answers,
        } => {
            let id = managed::parse_request_id(&request_id)?;
            let (data_dir, client_id) = (data_dir.to_owned(), client_id.to_owned());
            blocking(move || {
                value(managed::submit(
                    &data_dir,
                    &client_id,
                    id,
                    InputReply::Answers(answers),
                )?)
            })
            .await
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        Request::McpList {} => blocking(|| value(mcp::list())).await,
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        Request::McpInstalled { target_id } => {
            let (data_dir, client_id) = (data_dir.to_owned(), client_id.to_owned());
            blocking(move || value(mcp::installed(&data_dir, &client_id, target_id.as_deref())?))
                .await
        }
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
            let (data_dir, client_id) = (data_dir.to_owned(), client_id.to_owned());
            blocking(move || {
                value(mcp::install(
                    &data_dir,
                    &client_id,
                    &mcp::target(&target_id)?,
                    &config,
                    replace,
                )?)
            })
            .await
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        Request::McpRemove { target_id, name } => {
            let (data_dir, client_id) = (data_dir.to_owned(), client_id.to_owned());
            blocking(move || value(mcp::remove(&data_dir, &client_id, &target_id, &name)?)).await
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        Request::McpList {}
        | Request::McpInstalled { .. }
        | Request::McpStatus { .. }
        | Request::McpInstall { .. }
        | Request::McpRemove { .. } => Err(Failure::new(
            "unsupported_platform",
            "MCP configuration is unavailable on this platform",
        )),
        Request::Version {} => Ok(json!({"version": env!("CARGO_PKG_VERSION")})),
        Request::Help {} => Ok(json!({
            "commands": [
                "clients register", "clients delete", "chat", "chat answer", "chat steer", "providers list", "providers status",
                "providers login", "models list", "quota show", "sessions list",
                "sessions history", "sessions delete", "mcp list", "mcp installed", "mcp status",
                "mcp install", "mcp remove", "version", "help"
            ]
        })),
    }
}
