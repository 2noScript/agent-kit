use std::{
    io::{self, BufRead, IsTerminal, Write},
    path::Path,
};

use agent_kit::{
    managed::{self, valid_answer, CommandRun, InputReply},
    providers::input::{InputAnswers, InputQuestion},
};
use tokio::sync::oneshot;

use crate::{
    output::Output,
    protocol::{Event, Failure},
};

pub async fn consume(
    data_dir: &Path,
    client_id: &str,
    turn: &CommandRun,
    output: &mut Output<impl Write>,
) -> Result<(), Failure> {
    let direct = !output.is_json() && io::stdin().is_terminal();
    let mut terminal: Option<futures_util::future::LocalBoxFuture<'_, Result<(), Failure>>> = None;
    loop {
        let event = tokio::select! {
            event = turn.read_event() => event,
            result = async { terminal.as_mut().unwrap().as_mut().await }, if terminal.is_some() => {
                result?;
                terminal = None;
                continue;
            }
        };
        let Some(event) = event else {
            return Err(Failure::new(
                "upstream",
                "The chat stream closed before the turn finished",
            ));
        };
        #[derive(serde::Deserialize)]
        #[serde(tag = "status", rename_all = "snake_case")]
        enum ChatResponse {
            Running { data: Event },
            Success { data: Event },
            Failed { code: String, message: String },
        }
        let response = serde_json::from_value(event)
            .map_err(|error| Failure::new("upstream", format!("Invalid chat response: {error}")))?;
        let event = match response {
            ChatResponse::Running { data } | ChatResponse::Success { data } => data,
            ChatResponse::Failed { code, message } => return Err(Failure::new(code, message)),
        };
        output.event(&event)?;
        if matches!(event, Event::Completed { .. }) {
            return Ok(());
        }
        if let Event::InputRequired {
            request_id,
            questions,
            ..
        } = event
        {
            if direct {
                terminal = Some(Box::pin(async move {
                    let id = uuid::Uuid::parse_str(&request_id).map_err(Failure::storage)?;
                    let answers = read_terminal(questions).await?;
                    let reply = InputReply::Answers(answers);
                    managed::submit(data_dir, client_id, id, reply)?;
                    Ok(())
                }));
            } else if !output.is_json() {
                let mut stderr = io::stderr().lock();
                for question in &questions {
                    show_question(&mut stderr, question).map_err(Failure::output)?;
                }
                writeln!(
                    stderr,
                    "Reply with agkit --client {client_id} chat answer --request-id {request_id} using the same data directory."
                ).map_err(Failure::output)?;
            }
        }
    }
}

pub async fn read_terminal(questions: Vec<InputQuestion>) -> Result<InputAnswers, Failure> {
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

pub fn show_question(stderr: &mut impl Write, question: &InputQuestion) -> io::Result<()> {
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
