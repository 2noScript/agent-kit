use std::io::{self, BufRead, Write};

use serde_json::{json, Value};

use crate::Result;

pub fn run() -> Result {
    if std::env::args().nth(1).as_deref() != Some("app-server") {
        return Err("Expected the Codex App Server fixture".into());
    }
    let mut stdout = io::stdout().lock();
    let mut asked = false;
    for line in io::stdin().lock().lines() {
        let frame: Value = serde_json::from_str(&line?)?;
        let id = &frame["id"];
        let result = match frame["method"].as_str() {
            Some("initialize") => json!({}),
            Some("initialized") => continue,
            Some("thread/start" | "thread/resume") => json!({"thread":{"id":"fixture-session"}}),
            Some("turn/start") => {
                send(
                    &mut stdout,
                    json!({"id":id,"result":{"turn":{"id":"fixture-turn"}}}),
                )?;
                send(
                    &mut stdout,
                    json!({
                        "id":"sdk-question",
                        "method":"item/tool/requestUserInput",
                        "params":{"threadId":"fixture-session","turnId":"fixture-turn","questions":[{
                            "id":"tree","header":"Tree","question":"Pick a tree",
                            "options":[{"label":"Oak","description":"Select Oak"},
                                       {"label":"Cedar","description":"Select Cedar"}]
                        }]}
                    }),
                )?;
                asked = true;
                continue;
            }
            None if asked && id == "sdk-question" => {
                if frame.pointer("/result/answers/tree/answers") != Some(&json!(["Oak"])) {
                    return Err("Expected the selected answer Oak".into());
                }
                send(
                    &mut stdout,
                    json!({"method":"item/agentMessage/delta","params":{
                        "threadId":"fixture-session","turnId":"fixture-turn","itemId":"message","delta":"Oak"
                    }}),
                )?;
                send(
                    &mut stdout,
                    json!({"method":"turn/completed","params":{
                        "threadId":"fixture-session","turn":{"id":"fixture-turn","status":"completed"}
                    }}),
                )?;
                return Ok(());
            }
            _ => return Err("Unexpected fixture request".into()),
        };
        send(&mut stdout, json!({"id":id,"result":result}))?;
    }
    Err("The SDK closed the fixture before answering".into())
}

fn send(stdout: &mut impl Write, frame: Value) -> Result {
    writeln!(stdout, "{frame}")?;
    stdout.flush()?;
    Ok(())
}
