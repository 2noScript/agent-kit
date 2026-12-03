use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;

use super::{upstream, AgentError};
use crate::providers::input::{self, InputOption, InputQuestion, InputRequest};

pub(super) struct Form {
    questions: Vec<InputQuestion>,
    other_fields: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    session_id: String,
    mode: String,
    message: String,
    requested_schema: Schema,
}

#[derive(Deserialize)]
struct Schema {
    #[serde(rename = "type")]
    kind: String,
    properties: BTreeMap<String, Field>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Field {
    #[serde(rename = "type")]
    kind: String,
    title: Option<String>,
    description: Option<String>,
    #[serde(default)]
    one_of: Vec<Choice>,
    #[serde(rename = "enum", default)]
    values: Vec<String>,
    format: Option<String>,
    pattern: Option<String>,
    min_length: Option<usize>,
    max_length: Option<usize>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(rename = "const")]
    value: String,
    title: String,
    #[serde(default)]
    description: String,
}

impl Form {
    pub(super) fn parse(frame: &Value, session: &str) -> Result<Self, AgentError> {
        let params = frame
            .get("params")
            .ok_or_else(|| upstream("Antigravity did not provide form parameters"))?;
        let request: Request = serde_json::from_value(params.clone())
            .map_err(|_| upstream("Antigravity returned an unsupported elicitation request"))?;
        if request.session_id != session
            || request.mode != "form"
            || request.requested_schema.kind != "object"
        {
            return Err(upstream(
                "Antigravity did not send a form for the active session",
            ));
        }
        let mut fields = request.requested_schema.properties;
        let mut questions = Vec::with_capacity(fields.len());
        let mut other_fields = BTreeMap::new();
        while let Some((id, field)) = fields.pop_first() {
            let mut question = field.into_question(id.clone(), &request.message)?;
            let other_id = format!("{id}_other");
            // Native ask_question sends a separate string property for a custom answer.
            if !question.options.is_empty() {
                if let Some(other) = fields.remove(&other_id) {
                    let other = other.into_question(other_id.clone(), &request.message)?;
                    if !other.options.is_empty() {
                        return Err(upstream(
                            "Antigravity returned a choice for its custom answer field",
                        ));
                    }
                    question.allow_other = true;
                    other_fields.insert(id, other_id);
                }
            }
            questions.push(question);
        }
        Ok(Self {
            questions,
            other_fields,
        })
    }

    pub(super) async fn reply(
        self,
        input: &mpsc::Sender<InputRequest>,
    ) -> Result<Value, AgentError> {
        let answers = input::request(input, self.questions.clone()).await?;
        let mut content = Map::new();
        for question in self.questions {
            let value = answers
                .get(&question.id)
                .and_then(|values| values.first())
                .ok_or_else(|| {
                    AgentError::invalid_request("Missing Antigravity question answer")
                })?;
            let selected = question.options.iter().any(|option| option.value == *value);
            let field = self
                .other_fields
                .get(&question.id)
                .filter(|_| !selected)
                .unwrap_or(&question.id);
            content.insert(field.clone(), json!(value));
        }
        Ok(json!({"action": "accept", "content": content}))
    }
}

impl Field {
    fn into_question(self, id: String, message: &str) -> Result<InputQuestion, AgentError> {
        if self.kind != "string"
            || self.format.is_some()
            || self.pattern.is_some()
            || self.min_length.is_some()
            || self.max_length.is_some()
        {
            return Err(upstream("Antigravity returned an unsupported input field"));
        }
        let options: Vec<_> = if self.one_of.is_empty() {
            self.values
                .into_iter()
                .map(|value| InputOption {
                    label: value.clone(),
                    value,
                    description: String::new(),
                })
                .collect()
        } else {
            self.one_of
                .into_iter()
                .map(|choice| InputOption {
                    value: choice.value,
                    label: choice.title,
                    description: choice.description,
                })
                .collect()
        };
        let (header, question) = match self.description {
            Some(description) => (self.title.unwrap_or_default(), description),
            None => (
                String::new(),
                self.title.unwrap_or_else(|| message.to_owned()),
            ),
        };
        Ok(InputQuestion {
            id,
            header,
            question,
            allow_other: options.is_empty(),
            options,
            multiple: false,
            max_selections: None,
        })
    }
}
