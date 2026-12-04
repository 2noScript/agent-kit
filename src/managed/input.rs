use std::{collections::HashSet, path::Path, time::Duration};

use crate::providers::input::{
    InputAnswers, InputQuestion, InputRequest, ALLOW_MCP_SESSION, MCP_APPROVAL_PREFIX,
};
use chrono::Utc;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{
    chat::emit,
    storage::{input_closed, PendingInput, Store, Turn},
    types::{ChatEvent, Failure, InputReply, InputResult},
};

const INPUT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ANSWER_BYTES: usize = 16 * 1024;

pub fn parse_request_id(id: &str) -> Result<Uuid, Failure> {
    Uuid::parse_str(id).map_err(|_| {
        Failure::new(
            "invalid_request",
            "Expected a request ID from input_required",
        )
    })
}

pub async fn begin(
    store: &Store,
    turn: &Turn,
    events: &mpsc::UnboundedSender<serde_json::Value>,
    approval_profile: Option<&str>,
    request: InputRequest,
) -> Result<(), Failure> {
    let InputRequest { questions, reply } = request;
    validate_questions(&questions)?;
    let approval = match (approval_profile, questions.as_slice()) {
        (Some(profile), [question])
            if question
                .options
                .iter()
                .any(|option| option.value == ALLOW_MCP_SESSION) =>
        {
            question
                .id
                .strip_prefix(MCP_APPROVAL_PREFIX)
                .map(|server| (profile, server.to_owned(), question.id.clone()))
        }
        _ => None,
    };
    if let Some((profile, server, question_id)) = &approval {
        if store.mcp_session_approved(turn, profile, server)? {
            return reply
                .send([(question_id.clone(), vec!["accept".into()])].into())
                .map_err(|_| input_closed());
        }
    }
    let id = Uuid::new_v4().to_string();
    let expires_at_ms = Utc::now().timestamp_millis() + INPUT_TIMEOUT.as_millis() as i64;
    let pending = store.register_input(&id, turn, &questions, expires_at_ms)?;
    emit(
        events,
        ChatEvent::InputRequired {
            session_id: turn.session_id.clone(),
            turn_id: turn.id.clone(),
            request_id: id,
            questions,
            expires_at_ms,
        },
    )?;
    let answers = tokio::time::timeout(INPUT_TIMEOUT, wait_for_submission(pending))
        .await
        .map_err(|_| Failure::new("input_timeout", "The provider's input request timed out"))??;
    if let Some((profile, server, question_id)) = &approval {
        if !reply.is_closed()
            && matches!(answers.get(question_id).map(Vec::as_slice), Some([choice]) if choice == ALLOW_MCP_SESSION)
        {
            store.approve_mcp_session(turn, profile, server)?;
        }
    }
    reply
        .send(answers)
        .map_err(|_| Failure::new("input_not_pending", "The provider closed the input request"))
}

pub fn submit(
    data_dir: &Path,
    client_id: &str,
    id: Uuid,
    reply: InputReply,
) -> Result<InputResult, Failure> {
    let id = id.to_string();
    let store = Store::open(data_dir)?;
    let (session, questions) = store.input_questions(client_id, &id)?;
    let session = Uuid::parse_str(&session).map_err(Failure::storage)?;
    let answers = match reply {
        InputReply::Text(answer) if questions.len() == 1 && !questions[0].multiple => {
            [(questions[0].id.clone(), vec![answer])].into()
        }
        InputReply::Text(_) => {
            return Err(Failure::new(
                "invalid_request",
                "Use --stdin for multiple answers",
            ))
        }
        InputReply::Answers(answers) => answers,
    };
    validate_answers(&questions, &answers)?;
    if !store.session_is_locked(session)? {
        return Err(input_closed());
    }
    store.submit_input(&id, &answers)?;
    Ok(InputResult {
        request_id: id,
        submitted: true,
    })
}

async fn wait_for_submission(pending: PendingInput<'_>) -> Result<InputAnswers, Failure> {
    loop {
        if let Some(answer) = pending.take_answer()? {
            return Ok(answer);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn validate_questions(questions: &[InputQuestion]) -> Result<(), Failure> {
    let mut ids = HashSet::new();
    let valid = !questions.is_empty()
        && questions.iter().all(|question| {
            let mut labels = HashSet::new();
            !question.id.trim().is_empty()
                && ids.insert(&question.id)
                && !question.question.trim().is_empty()
                && (question.allow_other || !question.options.is_empty())
                && question.options.iter().all(|option| {
                    !option.label.trim().is_empty()
                        && !option.value.trim().is_empty()
                        && labels.insert(&option.value)
                })
        });
    if valid {
        Ok(())
    } else {
        Err(Failure::new(
            "upstream",
            "The provider sent invalid input questions",
        ))
    }
}

fn validate_answers(questions: &[InputQuestion], answers: &InputAnswers) -> Result<(), Failure> {
    if answers.len() != questions.len() {
        return Err(Failure::new(
            "invalid_request",
            "Provide an answer for every question ID",
        ));
    }
    for question in questions {
        if !answers
            .get(&question.id)
            .is_some_and(|answer| valid_answer(question, answer))
        {
            return Err(Failure::new(
                "invalid_request",
                "An answer is missing or invalid for its question",
            ));
        }
    }
    Ok(())
}

pub fn valid_answer(question: &InputQuestion, answer: &[String]) -> bool {
    !answer.is_empty()
        && (question.multiple || answer.len() == 1)
        && question
            .max_selections
            .is_none_or(|max| answer.len() <= max as usize)
        && answer.iter().all(|value| {
            !value.trim().is_empty()
                && value.len() <= MAX_ANSWER_BYTES
                && !value.contains('\0')
                && (question.allow_other
                    || question.options.iter().any(|option| option.value == *value))
        })
        && answer.iter().collect::<HashSet<_>>().len() == answer.len()
}
