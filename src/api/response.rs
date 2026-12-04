use serde::Serialize;

use crate::managed::ChatEvent;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Success,
    Running,
    Failed,
}

/// The JSON response shared by the CLI and embedded bindings.
#[derive(Serialize)]
pub struct Response<'a, T> {
    status: Status,
    code: &'a str,
    message: Option<&'a str>,
    data: Option<T>,
}

impl<'a, T> Response<'a, T> {
    pub fn success(data: T) -> Self {
        Self {
            status: Status::Success,
            code: "ok",
            message: None,
            data: Some(data),
        }
    }

    pub fn failure(code: &'a str, message: &'a str) -> Self {
        Self {
            status: Status::Failed,
            code,
            message: Some(message),
            data: None,
        }
    }
}

impl<'a> Response<'a, &'a ChatEvent> {
    pub fn event(event: &'a ChatEvent) -> Self {
        match event {
            ChatEvent::Completed { .. } => Self::success(event),
            ChatEvent::Failed { code, message } => Self::failure(code, message),
            ChatEvent::Started { .. }
            | ChatEvent::AnswerDelta { .. }
            | ChatEvent::InputRequired { .. } => Self {
                status: Status::Running,
                code: "in_progress",
                message: None,
                data: Some(event),
            },
        }
    }
}
