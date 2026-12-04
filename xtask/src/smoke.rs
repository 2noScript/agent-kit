use std::{env, fs, path::Path, process::Command};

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
    let mut python_command = Command::new(&python);
    test_environment(&mut python_command, &root.join("python-data"));
    command(
        python_command
            .current_dir(root)
            .env("PATH", &path)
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
    let mut node_command = Command::new("node");
    test_environment(&mut node_command, &root.join("node-data"));
    command(node_command.current_dir(node_dir).env("PATH", &path).args([
        "--input-type=module",
        "-e",
        NODE_SMOKE,
    ]))?;
    Ok(())
}

fn test_environment(command: &mut Command, data: &Path) {
    command
        .env("HOME", data)
        .env("LOCALAPPDATA", data)
        .env("XDG_DATA_HOME", data)
        .env_remove("CODEX_HOME")
        .env("AGKIT_SDK_SMOKE_DATA", data.join("explicit"));
}

const PYTHON_SMOKE: &str = r#"
import asyncio
import os
import agent_kit as kit

async def main():
    client = kit.AgkitClient(os.environ["AGKIT_SDK_SMOKE_DATA"])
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

    default_client = kit.AgkitClient()

    async def run(command, **fields):
        response = await default_client.run({"command": command, **fields})
        assert response["status"] == "success" and response["code"] == "ok", response
        assert response["message"] is None
        return response["data"]

    failure = await default_client.run({"command": "sessions list", "limit": 0})
    assert failure["status"] == "failed" and failure["code"] == "invalid_request"
    assert failure["data"] is None and isinstance(failure["message"], str)

    assert (await run("sessions list"))["sessions"] == []

    assert "codex" in [entry["providerId"] for entry in (await run("providers list"))["providers"]]
    streamed = default_client.chat({
        "providerId": "codex", "model": "fixture", "effort": "default",
        "prompt": "Ask a question", "interactive": True,
    })
    response = await streamed.read_event()
    assert response["status"] == "running" and response["code"] == "in_progress"
    question = response["data"]
    assert question["type"] == "input_required"
    assert (await run("chat answer", requestId=question["requestId"], answers={"tree": ["Oak"]}))["submitted"]
    while True:
        response = await streamed.read_event()
        event = response["data"]
        if event["type"] == "completed":
            assert response["status"] == "success" and response["code"] == "ok"
            assert event["sessionId"] == question["sessionId"] and event["answer"] == "Oak"
            break
        assert response["status"] == "running" and response["code"] == "in_progress"
        assert event["type"] == "answer_delta", event
    assert await streamed.read_event() is None
    history = await run("sessions history", sessionId=question["sessionId"])
    assert history["turns"][0]["answer"] == "Oak"

asyncio.run(asyncio.wait_for(main(), timeout=20))
print("Python wheel: typed chat and JSON API verified")
"#;

const NODE_SMOKE: &str = r#"
import assert from "node:assert/strict";
import { ChatProvider, AgkitClient } from "@2noscript/agent-kit";

const deadline = setTimeout(() => {
  console.error("Node SDK smoke test timed out");
  process.exit(1);
}, 20_000);
try {
  const client = new AgkitClient(process.env.AGKIT_SDK_SMOKE_DATA);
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
  const defaultClient = new AgkitClient();
  const run = async (command, fields = {}) => {
    const response = await defaultClient.run({ command, ...fields });
    assert.equal(response.status, "success");
    assert.equal(response.code, "ok");
    assert.equal(response.message, null);
    return response.data;
  };
  const failure = await defaultClient.run({ command: "sessions list", limit: 0 });
  assert.equal(failure.status, "failed");
  assert.equal(failure.code, "invalid_request");
  assert.equal(failure.data, null);
  assert.equal(typeof failure.message, "string");
  assert.deepEqual((await run("sessions list")).sessions, []);
  assert.ok((await run("providers list")).providers.some(p => p.providerId === "codex"));
  const streamed = defaultClient.chat({
    providerId: "codex", model: "fixture", effort: "default",
    prompt: "Ask a question", interactive: true,
  });
  const response = await streamed.readEvent();
  assert.equal(response.status, "running");
  assert.equal(response.code, "in_progress");
  const input = response.data;
  assert.equal(input.type, "input_required");
  assert.equal((await run("chat answer", {
    requestId: input.requestId, answers: { tree: ["Oak"] },
  })).submitted, true);
  for (;;) {
    const response = await streamed.readEvent();
    const event = response.data;
    if (event.type === "completed") {
      assert.equal(response.status, "success");
      assert.equal(response.code, "ok");
      assert.equal(event.sessionId, input.sessionId);
      assert.equal(event.answer, "Oak");
      break;
    }
    assert.equal(response.status, "running");
    assert.equal(response.code, "in_progress");
    assert.equal(event.type, "answer_delta");
  }
  assert.equal(await streamed.readEvent(), undefined);
  const history = await run("sessions history", { sessionId: input.sessionId });
  assert.equal(history.turns[0].answer, "Oak");
  console.log("Node package: typed chat and JSON API verified");
} finally {
  clearTimeout(deadline);
}
"#;

const TYPESCRIPT_SMOKE: &str = r#"
import { AgkitClient, ChatProvider, type ChatRequest } from "@2noscript/agent-kit";
const client = new AgkitClient();
const response: Record<string, unknown> = await client.run({ command: "providers list" });
const jsonEvent: Record<string, unknown> | undefined = await client.chat({}).readEvent();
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
