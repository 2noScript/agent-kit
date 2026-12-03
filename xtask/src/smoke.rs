use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use crate::{npm, python, run as command, Result};

pub fn run(wheel: &Path, archive: &Path) -> Result {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    let executable = env::current_exe()?;
    fs::copy(
        executable,
        bin.join(if cfg!(windows) { "codex.exe" } else { "codex" }),
    )?;
    let path = env::join_paths(
        std::iter::once(bin).chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )?;

    let venv = root.join("venv");
    command(python().arg("-m").arg("venv").arg(&venv))?;
    let python = venv.join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    });
    command(
        Command::new(&python)
            .args(["-m", "pip", "install", "--no-index", "--no-deps"])
            .arg(wheel),
    )?;
    command(
        Command::new(&python)
            .current_dir(root)
            .env("PATH", &path)
            .env("AGKIT_SDK_SMOKE_DATA", root.join("python-data"))
            .args(["-c", PYTHON_SMOKE]),
    )?;

    let node_dir = root.join("node");
    fs::create_dir(&node_dir)?;
    fs::write(
        node_dir.join("package.json"),
        b"{\"name\":\"agkit-smoke\",\"private\":true}\n",
    )?;
    command(
        npm()
            .current_dir(&node_dir)
            .args([
                "install",
                "--no-fund",
                "--no-audit",
                "--include=optional",
                "--cache",
            ])
            .arg(root.join("npm-cache"))
            .arg(archive),
    )?;
    let compiler = archive
        .parent()
        .and_then(Path::parent)
        .ok_or("Expected an SDK npm artifact path")?
        .join("npm/node_modules/typescript/bin/tsc");
    fs::write(node_dir.join("types.mts"), TYPESCRIPT_SMOKE)?;
    command(
        Command::new("node")
            .current_dir(&node_dir)
            .arg(compiler)
            .args([
                "--strict",
                "--noEmit",
                "--skipLibCheck",
                "--target",
                "ES2022",
                "--module",
                "NodeNext",
                "types.mts",
            ]),
    )?;
    command(
        Command::new("node")
            .current_dir(node_dir)
            .env("PATH", &path)
            .env(
                "AGKIT_SDK_SMOKE_DATA",
                PathBuf::from(root).join("node-data"),
            )
            .args(["--input-type=module", "-e", NODE_SMOKE]),
    )?;
    Ok(())
}

const PYTHON_SMOKE: &str = r#"
import asyncio
import os
import agent_kit as kit

async def main():
    client = kit.ManagedClient(os.environ["AGKIT_SDK_SMOKE_DATA"])
    turn = client.start_chat(kit.ChatRequest(
        session_id=None, provider_id=kit.ChatProvider.CODEX, model="fixture",
        effort="default", prompt="Ask a question", stream=True,
        steerable=False, interactive=True,
    ))
    question = await turn.next_event()
    assert question.is_input_required(), question
    option = question.questions[0].options[0]
    assert option.label == "Oak"
    reply = await client.answer(question.request_id, {"tree": [option.value]})
    assert reply.submitted
    try:
        await client.answer(question.request_id, {"tree": ["Oak"]})
    except kit.ManagedError.Failed as error:
        assert error.code == "input_not_pending"
    else:
        raise AssertionError("An answer was accepted twice")
    while True:
        event = await turn.next_event()
        if event.is_completed():
            assert event.session_id == question.session_id
            assert event.answer == "Oak"
            break
        assert event.is_answer_delta(), event
    assert await turn.next_event() is None

asyncio.run(asyncio.wait_for(main(), timeout=20))
print("Python wheel: native question, answer and completion verified")
"#;

const NODE_SMOKE: &str = r#"
import assert from "node:assert/strict";
import { ChatProvider, ManagedClient } from "@2noscript/agent-kit";

const deadline = setTimeout(() => {
  console.error("Node SDK smoke test timed out");
  process.exit(1);
}, 20_000);
try {
  const client = new ManagedClient(process.env.AGKIT_SDK_SMOKE_DATA);
  const turn = client.startChat({
    sessionId: undefined, providerId: ChatProvider.Codex, model: "fixture",
    effort: "default", prompt: "Ask a question", stream: true,
    steerable: false, interactive: true,
  });
  const question = await turn.nextEvent();
  assert.equal(question.tag, "InputRequired");
  const { requestId, sessionId, questions } = question.inner;
  assert.equal(questions[0].options[0].label, "Oak");
  const submitted = await client.answer(requestId, new Map([["tree", ["Oak"]]]));
  assert.equal(submitted.submitted, true);
  await assert.rejects(client.answer(requestId, new Map([["tree", ["Oak"]]])));
  for (;;) {
    const event = await turn.nextEvent();
    if (event?.tag === "Completed") {
      assert.equal(event.inner.sessionId, sessionId);
      assert.equal(event.inner.answer, "Oak");
      break;
    }
    assert.equal(event?.tag, "AnswerDelta");
  }
  assert.equal(await turn.nextEvent(), undefined);
  console.log("Node package: native question, answer and completion verified");
} finally {
  clearTimeout(deadline);
}
"#;

const TYPESCRIPT_SMOKE: &str = r#"
import { ManagedClient, ChatProvider, type ChatRequest } from "@2noscript/agent-kit";
const client = new ManagedClient("data");
const request: ChatRequest = {
  sessionId: undefined, providerId: ChatProvider.Codex, model: undefined,
  effort: undefined, prompt: "Ask a question", stream: true,
  steerable: false, interactive: true,
};
const event = await client.startChat(request).nextEvent();
if (event?.tag === "InputRequired") {
  const question = event.inner.questions[0];
  await client.answer(event.inner.requestId, new Map([[question.id, ["Oak"]]]));
}
"#;
