use std::{
    collections::HashSet,
    future::Future,
    io::{self, BufRead, IsTerminal, Write},
    path::Path,
    time::Duration,
};

use agent_kit::providers::input::{InputAnswers, InputQuestion, InputRequest};
use chrono::Utc;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::{
    output::Output,
    protocol::{Event, Failure, InputReply, InputResult},
    storage::{input_closed, PendingInput, Store, Turn},
};

const INPUT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ANSWER_BYTES: usize = 16 * 1024;

pub fn begin<'a>(
    store: &'a Store,
    turn: &Turn,
    output: &mut Output<impl Write>,
    request: InputRequest,
) -> Result<impl Future<Output = Result<(), Failure>> + 'a, Failure> {
    let InputRequest { questions, reply } = request;
    validate_questions(&questions)?;
    let id = Uuid::new_v4().to_string();
    let direct = !output.is_json() && io::stdin().is_terminal();
    let expires_at_ms = Utc::now().timestamp_millis() + INPUT_TIMEOUT.as_millis() as i64;
    let pending = if direct {
        None
    } else {
        Some(store.register_input(&id, turn, &questions, expires_at_ms)?)
    };
    output.event(Event::InputRequired {
        session_id: &turn.session_id,
        turn_id: &turn.id,
        request_id: &id,
        questions: &questions,
        expires_at_ms,
    })?;
    if !direct && !output.is_json() {
        let mut stderr = io::stderr().lock();
        for question in &questions {
            show_question(&mut stderr, question).map_err(Failure::output)?;
        }
        writeln!(
            stderr,
            "Reply with agkit chat answer --request-id {id} using the same data directory."
        )
        .map_err(Failure::output)?;
    }
    let deadline = tokio::time::Instant::now() + INPUT_TIMEOUT;
    Ok(async move {
        let wait = async {
            match pending {
                Some(pending) => wait_for_submission(pending).await,
                None => read_terminal(questions).await,
            }
        };
        let answers = tokio::time::timeout_at(deadline, wait)
            .await
            .map_err(|_| {
                Failure::new("input_timeout", "The provider's input request timed out")
            })??;
        reply
            .send(answers)
            .map_err(|_| Failure::new("input_not_pending", "The provider closed the input request"))
    })
}

pub fn submit(data_dir: &Path, id: Uuid, reply: InputReply) -> Result<InputResult, Failure> {
    let id = id.to_string();
    let store = Store::open(data_dir)?;
    let (session, questions) = store.input_questions(&id)?;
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

fn valid_answer(question: &InputQuestion, answer: &[String]) -> bool {
    !answer.is_empty()
        && (question.multiple || answer.len() == 1)
        && question
            .max_selections
            .is_none_or(|max| answer.len() <= max)
        && answer.iter().all(|value| {
            !value.trim().is_empty()
                && value.len() <= MAX_ANSWER_BYTES
                && !value.contains('\0')
                && (question.allow_other
                    || question.options.iter().any(|option| option.value == *value))
        })
        && answer.iter().collect::<HashSet<_>>().len() == answer.len()
}

async fn read_terminal(questions: Vec<InputQuestion>) -> Result<InputAnswers, Failure> {
    let (result, receive) = oneshot::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let _ = result.send(prompt_terminal(&questions, &mut io::stdin().lock()));
        })
        .map_err(|_| terminal_error())?;
    receive.await.map_err(|_| terminal_error())?
}

fn terminal_error() -> Failure {
    Failure::new(
        "input_unavailable",
        "Could not read the answer from the terminal",
    )
}

fn prompt_terminal(
    questions: &[InputQuestion],
    stdin: &mut impl BufRead,
) -> Result<InputAnswers, Failure> {
    let mut answers = InputAnswers::new();
    for question in questions {
        show_question(&mut io::stderr().lock(), question).map_err(Failure::output)?;
        loop {
            {
                let mut stderr = io::stderr().lock();
                let prompt = if question.multiple {
                    "Enter option numbers separated by commas"
                } else if question.options.is_empty() {
                    "Enter your answer"
                } else if question.allow_other {
                    "Enter an option number or your own answer"
                } else {
                    "Enter an option number"
                };
                write!(stderr, "{prompt}: ")
                    .and_then(|()| stderr.flush())
                    .map_err(Failure::output)?;
            }
            let mut line = String::new();
            if stdin.read_line(&mut line).map_err(|_| terminal_error())? == 0 {
                return Err(terminal_error());
            }
            let mut answer = Vec::new();
            let values = if question.multiple {
                line.trim().split(',').collect()
            } else {
                vec![line.trim()]
            };
            for value in values {
                let selected = value
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .and_then(|number| number.checked_sub(1))
                    .and_then(|index| question.options.get(index));
                answer.push(
                    selected.map_or_else(|| value.trim().to_owned(), |option| option.value.clone()),
                );
            }
            if valid_answer(question, &answer) {
                answers.insert(question.id.clone(), answer);
                break;
            }
            eprintln!("Invalid answer. Try again.");
        }
    }
    Ok(answers)
}

fn show_question(stderr: &mut impl Write, question: &InputQuestion) -> io::Result<()> {
    let clean = |text: &str| {
        text.chars()
            .filter(|ch| !ch.is_control())
            .collect::<String>()
    };
    if !question.header.is_empty() {
        writeln!(stderr, "{}", clean(&question.header))?;
    }
    writeln!(stderr, "{}", clean(&question.question))?;
    for (index, option) in question.options.iter().enumerate() {
        writeln!(
            stderr,
            "  {}. {}  {}",
            index + 1,
            clean(&option.label),
            clean(&option.description)
        )?;
    }
    Ok(())
}
