use std::fmt::Display;
use std::io::{self, Write};
use std::process::Stdio;

use agent_kit::providers::types::{AgentQuotaKind, ProviderAuthState};
use chrono::{DateTime, Local, Utc};
use serde::Serialize;

use crate::protocol::{
    write_json_line, Event, Failure, HistoryPage, InputResult, LoginResult, ModelList, ProviderList,
    ProviderStatuses, QuotaReport, SessionDeletion, SessionPage, SteerResult,
};

pub struct Output<W> {
    writer: W,
    json: bool,
    streamed_text: Option<String>,
}

impl<W: Write> Output<W> {
    pub fn new(writer: W, json: bool) -> Self {
        Self {
            writer,
            json,
            streamed_text: None,
        }
    }

    pub fn enable_text_stream(&mut self) {
        if !self.json {
            self.streamed_text = Some(String::new());
        }
    }

    pub fn is_json(&self) -> bool {
        self.json
    }

    pub fn login_stdout(&self) -> Result<Stdio, Failure> {
        if self.json {
            stderr_as_stdio().map_err(|_| {
                Failure::new(
                    "output_unavailable",
                    "Could not attach provider login output",
                )
            })
        } else {
            Ok(Stdio::inherit())
        }
    }

    pub fn query(&mut self, value: &(impl Serialize + WriteText)) -> Result<(), Failure> {
        if self.json {
            write_json_line(&mut self.writer, value)
        } else {
            value
                .write_text(&mut self.writer)
                .and_then(|()| self.writer.flush())
        }
        .map_err(Failure::output)
    }

    pub fn event(&mut self, event: &Event) -> Result<(), Failure> {
        if self.json {
            return write_json_line(&mut self.writer, event).map_err(Failure::output);
        }

        if let Some(shown) = &mut self.streamed_text {
            match event {
                Event::AnswerDelta { text } => {
                    return write_stream_text(&mut self.writer, shown, text)
                        .and_then(|()| self.writer.flush())
                        .map_err(Failure::output);
                }
                Event::Completed { session_id, answer } => {
                    return finish_text_stream(&mut self.writer, shown, answer, session_id)
                        .map_err(Failure::output);
                }
                Event::Failed { .. } if !shown.is_empty() && !shown.ends_with('\n') => {
                    writeln!(self.writer)
                        .and_then(|()| self.writer.flush())
                        .map_err(Failure::output)?;
                }
                Event::Failed { .. } | Event::Started { .. } | Event::InputRequired { .. } => {}
            }
        }

        match event {
            Event::Started {
                session_id,
                turn_id,
            } => {
                writeln!(
                    io::stderr().lock(),
                    "Session ID: {session_id}\nTurn ID: {turn_id}"
                )
            }
            Event::AnswerDelta { .. } => Ok(()),
            Event::InputRequired { request_id, .. } => {
                writeln!(io::stderr().lock(), "\nInput request {request_id}")
            }
            Event::Completed { session_id, answer } => writeln!(
                self.writer,
                "{}\n\nSession ID: {session_id}",
                answer.trim_end_matches('\n')
            )
            .and_then(|()| self.writer.flush()),
            Event::Failed { code, message } => {
                writeln!(io::stderr().lock(), "Error [{code}]: {message}")
            }
        }
        .map_err(Failure::output)
    }
}

pub trait WriteText {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()>;
}

impl WriteText for InputResult {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        writeln!(output, "Answer submitted for request {}", self.request_id)
    }
}

impl WriteText for SteerResult {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        writeln!(output, "Steering accepted for turn {}", self.turn_id)
    }
}

fn write_stream_text(writer: &mut impl Write, shown: &mut String, text: &str) -> io::Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    match text.strip_prefix(shown.as_str()) {
        Some(suffix) => writer.write_all(suffix.as_bytes())?,
        None => write!(writer, "{}{text}", blank_line_after(shown))?,
    }
    shown.clear();
    shown.push_str(text);
    Ok(())
}

fn finish_text_stream(
    writer: &mut impl Write,
    shown: &mut String,
    answer: &str,
    session_id: &str,
) -> io::Result<()> {
    let answer = answer.trim_end_matches('\n');
    if answer != shown.trim_end_matches('\n') {
        write_stream_text(writer, shown, answer)?;
    }
    writeln!(
        writer,
        "{}Session ID: {session_id}",
        blank_line_after(shown)
    )?;
    writer.flush()
}

fn blank_line_after(text: &str) -> &'static str {
    if text.ends_with("\n\n") {
        ""
    } else if text.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    }
}

fn stderr_as_stdio() -> io::Result<Stdio> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        io::stderr().as_fd().try_clone_to_owned().map(Stdio::from)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        io::stderr()
            .as_handle()
            .try_clone_to_owned()
            .map(Stdio::from)
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Cannot inherit stderr for login",
        ))
    }
}

impl WriteText for LoginResult {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        if self.completed {
            writeln!(output, "Login flow completed for {}.", self.name)
        } else {
            writeln!(output, "Login skipped for {}.", self.name)
        }
    }
}

impl WriteText for ProviderList {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        let rows: Vec<_> = self
            .providers
            .iter()
            .map(|provider| [provider.provider_id.id(), provider.name])
            .collect();
        write_table(output, ["PROVIDER ID", "NAME"], &rows)
    }
}

impl WriteText for ProviderStatuses {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        let rows: Vec<_> = self
            .providers
            .iter()
            .map(|provider| {
                let auth = match provider.auth_state {
                    Some(ProviderAuthState::Ready) => "ready",
                    Some(ProviderAuthState::NotInstalled) => "not installed",
                    Some(ProviderAuthState::NotAuthenticated) => "sign-in required",
                    Some(ProviderAuthState::NeedsApiKey) => "API key required",
                    Some(ProviderAuthState::Unavailable) => "unavailable",
                    None => "unverified",
                };
                [
                    provider.provider_id.id(),
                    provider.name,
                    if provider.installed { "yes" } else { "no" },
                    auth,
                    provider.binary_path.as_deref().unwrap_or("-"),
                ]
            })
            .collect();
        write_table(
            output,
            ["PROVIDER ID", "NAME", "INSTALLED", "AUTH", "BINARY"],
            &rows,
        )
    }
}

impl WriteText for QuotaReport {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        writeln!(output, "Quota and usage for {}", self.provider_id.id())?;
        let rows: Vec<_> = self
            .items
            .iter()
            .map(|item| {
                let kind = match item.kind {
                    AgentQuotaKind::Quota => "quota",
                    AgentQuotaKind::Usage => "usage",
                };
                let reset_at = item
                    .reset_at
                    .map(|time| time.with_timezone(&Local).format("%Y-%m-%d %H:%M %:z"));
                [
                    item.id.clone(),
                    item.name.clone(),
                    kind.to_owned(),
                    quota_cell(item.remaining_percent.map(|value| {
                        if value > 0.0 && value < 0.01 {
                            return "<0.01%".to_owned();
                        }
                        let rounded = format!("{value:.2}");
                        format!("{}%", rounded.trim_end_matches('0').trim_end_matches('.'))
                    })),
                    quota_cell(reset_at),
                    quota_cell(item.status.as_deref()),
                    quota_cell(item.input_tokens),
                    quota_cell(item.output_tokens),
                    quota_cell(item.used_tokens),
                    quota_cell(item.total_cost_usd),
                ]
            })
            .collect();
        write_table(
            output,
            [
                "ID",
                "NAME",
                "KIND",
                "REMAINING",
                "RESET AT",
                "STATUS",
                "INPUT",
                "OUTPUT",
                "TOKENS",
                "COST USD",
            ],
            &rows,
        )?;
        if rows.is_empty() {
            writeln!(output, "No quota or usage data available.")?;
        }
        Ok(())
    }
}

fn quota_cell(value: Option<impl Display>) -> String {
    value.map_or_else(|| "none".to_string(), |value| value.to_string())
}

impl WriteText for ModelList {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        writeln!(output, "Models for {}", self.provider_id.id())?;
        if self.models.is_empty() {
            return writeln!(output, "No models found.");
        }
        let efforts: Vec<_> = self
            .models
            .iter()
            .map(|model| model.effort_levels.join(", "))
            .collect();
        let rows: Vec<_> = self
            .models
            .iter()
            .zip(&efforts)
            .map(|(model, effort)| {
                [
                    model.display_id.as_str(),
                    model.name.as_str(),
                    if effort.is_empty() {
                        "-"
                    } else {
                        effort.as_str()
                    },
                ]
            })
            .collect();
        write_table(output, ["MODEL ID", "NAME", "EFFORT"], &rows)
    }
}

impl WriteText for SessionPage {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        if self.sessions.is_empty() {
            return writeln!(output, "No sessions found.");
        }
        let rows: Vec<_> = self
            .sessions
            .iter()
            .map(|session| {
                [
                    session.session_id.clone(),
                    local_time(session.created_at_ms),
                    local_time(session.updated_at_ms),
                ]
            })
            .collect();
        write_table(output, ["SESSION ID", "CREATED", "UPDATED"], &rows)?;
        if let Some(cursor) = &self.next_cursor {
            writeln!(output, "Next page: --cursor {cursor}")?;
        }
        Ok(())
    }
}

impl WriteText for SessionDeletion {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        if self.deleted {
            writeln!(
                output,
                "Deleted session {} and its linked provider sessions.",
                self.session_id
            )
        } else {
            writeln!(output, "Kept session {}.", self.session_id)
        }
    }
}

impl WriteText for HistoryPage {
    fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        writeln!(output, "Session ID: {}", self.session_id)?;
        if self.turns.is_empty() {
            return writeln!(output, "No finished turns.");
        }
        for turn in &self.turns {
            write!(
                output,
                "\nTurn {}  {}",
                turn.sequence,
                turn.provider_id.cli_id()
            )?;
            if let Some(model) = &turn.model {
                write!(output, "  Model: {model}")?;
            }
            if let Some(effort) = &turn.effort {
                write!(output, "  Effort: {effort}")?;
            }
            writeln!(output, "  [{}]", turn.status)?;
            writeln!(output, "Prompt:\n{}", turn.prompt)?;
            if let Some(answer) = &turn.answer {
                writeln!(output, "Answer:\n{answer}")?;
            }
            if let Some(error) = &turn.error {
                writeln!(output, "Error [{}]: {}", error.code, error.message)?;
            }
        }
        if let Some(sequence) = self.next_before_sequence {
            writeln!(output, "\nNext page: --before-sequence {sequence}")?;
        }
        Ok(())
    }
}

pub(crate) fn write_table<const N: usize>(
    output: &mut impl Write,
    headers: [&str; N],
    rows: &[[impl AsRef<str>; N]],
) -> io::Result<()> {
    let mut widths = headers.map(|header| header.chars().count());
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.as_ref().chars().count());
        }
    }

    let divider = widths.map(|width| "-".repeat(width));
    for row in std::iter::once(headers)
        .chain(std::iter::once(divider.each_ref().map(String::as_str)))
        .chain(rows.iter().map(|row| row.each_ref().map(AsRef::as_ref)))
    {
        for (column, (cell, width)) in row.into_iter().zip(widths).enumerate() {
            if column + 1 == N {
                writeln!(output, "{cell}")?;
            } else {
                write!(output, "{cell:<width$}  ")?;
            }
        }
    }
    Ok(())
}

fn local_time(millis: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(millis)
        .map(|time| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S %:z")
                .to_string()
        })
        .unwrap_or_else(|| millis.to_string())
}
