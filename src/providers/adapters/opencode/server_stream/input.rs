use std::path::Path;

use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{upstream, validate_session_id, AgentError, AgentTurnRequest, Server};
use crate::providers::input::{self, InputOption, InputQuestion, InputRequest};

pub(super) async fn start(server: &Server, req: &AgentTurnRequest) -> Result<String, AgentError> {
    let session = match &req.session_id {
        Some(session) => session.clone(),
        None => {
            let result = server
                .request(
                    Method::POST,
                    "/api/session",
                    "application/json",
                    Some(json!({"directory": req.working_dir})),
                )
                .await?;
            let session: Value = result
                .json()
                .await
                .map_err(|error| upstream(error.to_string()))?;
            if session
                .pointer("/data/location/directory")
                .and_then(Value::as_str)
                .map(Path::new)
                != Some(req.working_dir.as_path())
            {
                return Err(upstream(
                    "OpenCode did not confirm the requested working directory",
                ));
            }
            session
                .pointer("/data/id")
                .and_then(Value::as_str)
                .ok_or_else(|| upstream("OpenCode did not return a session ID"))?
                .to_owned()
        }
    };
    validate_session_id(&session)?;
    if let Some(model) =
        super::super::format_opencode_model_arg(req.model.as_deref(), req.effort.as_deref())
    {
        let (model, variant) = model
            .split_once('#')
            .map_or((model.as_str(), None), |(model, variant)| {
                (model, Some(variant))
            });
        let (provider, id) = model
            .split_once('/')
            .filter(|(provider, id)| !provider.is_empty() && !id.is_empty())
            .ok_or_else(|| AgentError::invalid_request("Expected an OpenCode model ID"))?;
        let mut model = json!({"providerID": provider, "id": id});
        if let Some(variant) = variant {
            model["variant"] = json!(variant);
        }
        server
            .request(
                Method::POST,
                &format!("/api/session/{session}/model"),
                "application/json",
                Some(json!({"model": model})),
            )
            .await?;
    }
    let prompt = if req.system_context.trim().is_empty() {
        req.prompt.clone()
    } else {
        format!("{}\n\nUser request:\n{}", req.system_context, req.prompt)
    };
    let message = format!("msg_{}", Uuid::new_v4().simple());
    let response = server
        .request(
            Method::POST,
            &format!("/api/session/{session}/prompt"),
            "application/json",
            Some(json!({"id": message, "text": prompt})),
        )
        .await?;
    let result: Value = response
        .json()
        .await
        .map_err(|error| upstream(error.to_string()))?;
    if result.pointer("/data/id").and_then(Value::as_str) != Some(message.as_str())
        || result.pointer("/data/sessionID").and_then(Value::as_str) != Some(session.as_str())
    {
        return Err(upstream("OpenCode did not confirm the requested prompt"));
    }
    Ok(session)
}

#[derive(Deserialize)]
pub(super) struct Form {
    pub id: String,
    fields: Vec<Field>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Field {
    key: String,
    title: String,
    description: String,
    #[serde(rename = "type")]
    kind: FieldKind,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    options: Vec<InputOption>,
    #[serde(default)]
    custom: bool,
    max_items: Option<usize>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum FieldKind {
    String,
    Multiselect,
}

impl Form {
    pub fn parse(form: &Value) -> Result<Self, AgentError> {
        if form.pointer("/metadata/kind").and_then(Value::as_str) != Some("question") {
            return Err(AgentError::invalid_request(
                "agkit supports native OpenCode questions",
            ));
        }
        let form: Self = serde_json::from_value(form.clone())
            .map_err(|_| upstream("OpenCode returned an unsupported question form"))?;
        validate_session_id(&form.id)?;
        if form.fields.iter().any(|field| field.hidden) {
            return Err(AgentError::invalid_request(
                "Secret input is unavailable in agkit chat",
            ));
        }
        Ok(form)
    }

    pub async fn reply(
        self,
        input: &mpsc::Sender<InputRequest>,
        server: &Server,
        session: &str,
    ) -> Result<(), AgentError> {
        let questions = self
            .fields
            .iter()
            .map(|field| InputQuestion {
                id: field.key.clone(),
                header: field.title.clone(),
                question: field.description.clone(),
                allow_other: field.custom || field.options.is_empty(),
                options: field.options.clone(),
                multiple: matches!(field.kind, FieldKind::Multiselect),
                max_selections: field.max_items,
            })
            .collect();
        let mut answers = input::request(input, questions).await?;
        let answer = self
            .fields
            .into_iter()
            .map(|field| {
                let values = answers
                    .remove(&field.key)
                    .filter(|values| !values.is_empty())
                    .ok_or_else(|| {
                        AgentError::invalid_request("Missing OpenCode question answer")
                    })?;
                let value = match field.kind {
                    FieldKind::String => json!(values[0]),
                    FieldKind::Multiselect => json!(values),
                };
                Ok((field.key, value))
            })
            .collect::<Result<serde_json::Map<_, _>, AgentError>>()?;
        server
            .request(
                Method::POST,
                &format!("/api/session/{session}/form/{}/reply", self.id),
                "application/json",
                Some(json!({"answer": answer})),
            )
            .await?;
        Ok(())
    }
}
