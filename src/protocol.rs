use std::io::{self, Write};

use serde::Serialize;

pub use agent_kit::api::types::*;
pub use agent_kit::managed::{
    ChatEvent as Event, Failure, HistoryPage, InputReply, InputResult, SessionPage, SteerResult,
};

pub fn write_json_line(output: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *output, value)?;
    output.write_all(b"\n")?;
    output.flush()
}
