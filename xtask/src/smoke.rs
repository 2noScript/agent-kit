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
        .env_remove("CODEX_HOME");
}

const PYTHON_SMOKE: &str = r#"
import asyncio
import os
import agent_kit as kit

async def main():
    default_client = kit.AgkitClient("python-smoke")
    assert not hasattr(default_client, "chat") and not hasattr(default_client, "start_chat")

    async def run(command, **fields):
        operation = default_client.run({"command": command, **fields})
        response = await operation.read_event()
        assert await operation.read_event() is None
        assert response["status"] == "success" and response["code"] == "ok", response
        assert response["message"] is None
        return response["data"]

    unknown = await default_client.run({"command": "sessions list"}).read_event()
    assert unknown["code"] == "client_not_registered"
    assert (await run("clients register"))["created"]
    failure = await default_client.run({"command": "sessions list", "limit": 0}).read_event()
    assert failure["status"] == "failed" and failure["code"] == "invalid_request"
    assert failure["data"] is None and isinstance(failure["message"], str)

    assert (await run("sessions list"))["sessions"] == []

    assert "codex" in [entry["providerId"] for entry in (await run("providers list"))["providers"]]
    streamed = default_client.run({
        "command": "chat", "providerId": "codex", "model": "fixture", "effort": "default",
        "prompt": "Ask a question", "interactive": True,
    })
    response = await streamed.read_event()
    assert response["status"] == "running" and response["code"] == "in_progress"
    question = response["data"]
    assert question["type"] == "input_required"
    answers = {"tree": [question["questions"][0]["options"][0]["value"]]}
    assert (await run("chat answer", requestId=question["requestId"], answers=answers))["submitted"]
    duplicate = await default_client.run({
        "command": "chat answer", "requestId": question["requestId"], "answers": answers,
    }).read_event()
    assert duplicate["code"] == "input_not_pending"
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
print("Python wheel: command and chat streams verified")
"#;

const NODE_SMOKE: &str = r#"
import assert from "node:assert/strict";
import { AgkitClient } from "@2noscript/agent-kit";

const deadline = setTimeout(() => {
  console.error("Node SDK smoke test timed out");
  process.exit(1);
}, 20_000);
try {
  const defaultClient = new AgkitClient("node-smoke");
  assert.equal(typeof defaultClient.chat, "undefined");
  assert.equal(typeof defaultClient.startChat, "undefined");
  const run = async (command, fields = {}) => {
    const operation = defaultClient.run({ command, ...fields });
    const response = await operation.readEvent();
    assert.equal(await operation.readEvent(), undefined);
    assert.equal(response.status, "success");
    assert.equal(response.code, "ok");
    assert.equal(response.message, null);
    return response.data;
  };
  const unknown = await defaultClient.run({ command: "sessions list" }).readEvent();
  assert.equal(unknown.code, "client_not_registered");
  assert.equal((await run("clients register")).created, true);
  const failure = await defaultClient.run({ command: "sessions list", limit: 0 }).readEvent();
  assert.equal(failure.status, "failed");
  assert.equal(failure.code, "invalid_request");
  assert.equal(failure.data, null);
  assert.equal(typeof failure.message, "string");
  assert.deepEqual((await run("sessions list")).sessions, []);
  assert.ok((await run("providers list")).providers.some(p => p.providerId === "codex"));
  const streamed = defaultClient.run({
    command: "chat", providerId: "codex", model: "fixture", effort: "default",
    prompt: "Ask a question", interactive: true,
  });
  const response = await streamed.readEvent();
  assert.equal(response.status, "running");
  assert.equal(response.code, "in_progress");
  const input = response.data;
  assert.equal(input.type, "input_required");
  const answers = { tree: [input.questions[0].options[0].value] };
  assert.equal((await run("chat answer", { requestId: input.requestId, answers })).submitted, true);
  const duplicate = await defaultClient.run({
    command: "chat answer", requestId: input.requestId, answers,
  }).readEvent();
  assert.equal(duplicate.code, "input_not_pending");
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
  console.log("Node package: command and chat streams verified");
} finally {
  clearTimeout(deadline);
}
"#;

const TYPESCRIPT_SMOKE: &str = r#"
import { AgkitClient, type CommandRunLike } from "@2noscript/agent-kit";
const client = new AgkitClient("types-smoke");
const command: CommandRunLike = client.run({ command: "providers list" });
const response: Record<string, unknown> | undefined = await command.readEvent();
const turn: CommandRunLike = client.run({
  command: "chat", providerId: "codex", prompt: "Ask a question", interactive: true,
});
const event: Record<string, unknown> | undefined = await turn.readEvent();
turn.cancel();
"#;
