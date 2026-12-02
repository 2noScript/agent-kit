import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from agent_kit import (
    AgentClient,
    AgentConsole,
    AgentConsoleService,
    AgentLlmMessage,
    AgentLlmRequest,
    AgentProviderConfig,
    AgentToolCall,
    AgentToolDefinition,
    AgentTurnResult,
    AnswerDeltaEvent,
    CompletedEvent,
    SessionStartedEvent,
    StepEvent,
)
from agent_kit.providers.adapters.http.protocols import (
    OpenAiCompatProtocol,
    SseLlmState,
    finalize_sse_llm_turn,
)
from agent_kit.providers.adapters.http.sse import SseDecoder


class _FakeHeaders:
    def __init__(self, data: dict[str, str]) -> None:
        self._data = data

    def items(self):
        return self._data.items()


class _FakeSseResponse:
    def __init__(self, payload: bytes) -> None:
        self._lines = payload.splitlines(keepends=True)
        self._idx = 0
        self.headers = _FakeHeaders(
            {
                "x-ratelimit-remaining-requests": "99",
                "x-ratelimit-limit-requests": "100",
            }
        )

    def __enter__(self) -> "_FakeSseResponse":
        return self

    def __exit__(self, *_args: object) -> None:
        return None

    def readline(self) -> bytes:
        if self._idx >= len(self._lines):
            return b""
        line = self._lines[self._idx]
        self._idx += 1
        return line


class _RecordingExecutor:
    def __init__(self) -> None:
        self.calls: list[AgentToolCall] = []

    def execute_tool(self, call: AgentToolCall) -> str:
        self.calls.append(call)
        return str(int(call.arguments["a"]) * int(call.arguments["b"]))


class LlmAndConsoleTest(unittest.TestCase):
    def test_console_isolation_between_clients(self) -> None:
        client_a = AgentClient("test-app")
        client_b = AgentClient("test-app")

        client_a.console.record_activity("nav", "p1", True, 10, None)
        client_b.console.set_paused(True)

        self.assertEqual(len(client_a.console.snapshot().activity), 1)
        self.assertFalse(client_a.console.snapshot().paused)
        self.assertEqual(len(client_b.console.snapshot().activity), 0)
        self.assertTrue(client_b.console.snapshot().paused)

        global_before = len(AgentConsoleService.snapshot().items)
        shared = AgentConsole()
        client_c = AgentClient("test-app", console=shared)
        client_c.console.report_progress("halfway", 1, 2, None)
        self.assertEqual(len(shared.snapshot().items), 1)
        self.assertEqual(len(AgentConsoleService.snapshot().items), global_before)

    def test_sse_decoder_and_custom_openai_protocol(self) -> None:
        decoder = SseDecoder()
        raw = (
            b'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"t1","function":{"name":"lookup","arguments":"{\\"q\\":"}}]}}]}\r\n\r\n'
            b'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\\"ok\\"}"}}]}}]}\n\n'
            b'data: {"choices":[{"delta":{"content":"Done"}}]}\n\n'
            b"data: [DONE]\n\n"
        )
        events = decoder.push(raw[:24]) + decoder.push(raw[24:]) + decoder.finish()
        proto = OpenAiCompatProtocol("https://api.openai.com/v1")
        state = SseLlmState()
        emitted = [proto.parse_llm_sse(ev, state) for ev in events]
        text, calls = finalize_sse_llm_turn(state)
        self.assertEqual([e for e in emitted if e], ["Done"])
        self.assertEqual(text, "Done")
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0].id, "t1")
        self.assertEqual(calls[0].arguments, {"q": "ok"})

        cfg = AgentProviderConfig(provider="custom", model="gpt-4o-mini", api_key="k")
        prep = proto.llm_request(
            cfg,
            AgentLlmRequest(
                messages=[AgentLlmMessage.user("hi")],
                tools=[AgentToolDefinition(name="ping", description="p", parameters={"type": "object"})],
            ),
        )
        self.assertEqual(prep.url, "https://api.openai.com/v1/chat/completions")
        body = json.loads((prep.body or b"{}").decode("utf-8"))
        self.assertTrue(body["stream"])
        self.assertEqual(body["tools"][0]["function"]["name"], "ping")

    def test_stream_llm_tool_loop_session_id_and_missing_executor(self) -> None:
        client = AgentClient("test-app")
        cfg = AgentProviderConfig(
            provider="custom",
            base_url="https://mock.local/v1",
            model="gpt-4o-mini",
            api_key="sk-test",
        )
        self.assertTrue(client.inspect_provider("custom", cfg).capabilities.supports_streaming)

        turn1 = (
            b'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"mul","arguments":"{\\"a\\":6,"}}]}}]}\n\n'
            b'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\\"b\\":7}"}}]}}]}\n\n'
            b"data: [DONE]\n\n"
        )
        turn2 = (
            b'data: {"choices":[{"delta":{"content":"Product is "}}]}\n\n'
            b'data: {"choices":[{"delta":{"content":"42"}}]}\n\n'
            b"data: [DONE]\n\n"
        )

        sent_bodies: list[dict] = []
        sent_session_headers: list[str | None] = []

        def fake_urlopen(req, timeout=120):
            sent_session_headers.append(req.get_header("X-session-id"))
            if req.data:
                sent_bodies.append(json.loads(req.data.decode("utf-8")))
            return _FakeSseResponse(turn1 if len(sent_bodies) == 1 else turn2)

        executor = _RecordingExecutor()
        events = []
        with patch("urllib.request.urlopen", side_effect=fake_urlopen):
            res: AgentTurnResult = client.stream_llm(
                cfg,
                AgentLlmRequest.from_prompt("Multiply 6 and 7", session_id="chat-py-1"),
                events.append,
                tool_executor=executor,
            )

        self.assertEqual(res.session_id, "chat-py-1")
        self.assertEqual(res.answer, "Product is 42")
        self.assertEqual(len(res.messages), 4)
        self.assertEqual(res.messages[2].role, "tool")
        self.assertEqual(res.messages[2].content, "42")
        self.assertEqual(len(executor.calls), 1)
        self.assertEqual(sent_session_headers, ["chat-py-1", "chat-py-1"])
        self.assertNotIn("session_id", sent_bodies[0])
        self.assertTrue(any(isinstance(ev, SessionStartedEvent) and ev.session_id == "chat-py-1" for ev in events))
        self.assertTrue(any(isinstance(ev, StepEvent) and ev.action == "tool_call" for ev in events))
        self.assertTrue(any(isinstance(ev, AnswerDeltaEvent) for ev in events))
        self.assertTrue(
            any(
                isinstance(ev, CompletedEvent) and ev.answer == "Product is 42" and ev.session_id == "chat-py-1"
                for ev in events
            )
        )

        with patch("urllib.request.urlopen", side_effect=lambda *_a, **_kw: _FakeSseResponse(turn2)):
            auto_res = client.run_llm(cfg, AgentLlmRequest.from_prompt("Say hi"), tool_executor=None)
        self.assertTrue(bool(auto_res.session_id.strip()))
        self.assertEqual(auto_res.answer, "Product is 42")

        fail_events: list[object] = []
        with patch("urllib.request.urlopen", side_effect=lambda *_a, **_kw: _FakeSseResponse(turn1)):
            with self.assertRaises(RuntimeError) as ctx:
                client.stream_llm(cfg, AgentLlmRequest.from_prompt("Multiply"), fail_events.append, tool_executor=None)
        self.assertIn("AgentToolExecutor", str(ctx.exception))
        self.assertEqual(getattr(ctx.exception, "code", None), "tool_execution")
        self.assertTrue(
            any(getattr(ev, "type", None) == "failed" and getattr(ev, "code", None) == "tool_execution" for ev in fail_events)
        )

        import io
        import urllib.error

        def _raise_401(*_a: object, **_kw: object) -> object:
            raise urllib.error.HTTPError(
                "http://127.0.0.1/v1/chat/completions",
                401,
                "Unauthorized",
                {},  # type: ignore[arg-type]
                io.BytesIO(b'{"error":{"message":"Invalid key provided"}}'),
            )

        with patch("urllib.request.urlopen", side_effect=_raise_401):
            with self.assertRaises(RuntimeError) as auth_ctx:
                client.complete_json(cfg, "sys", "usr")
        self.assertEqual(getattr(auth_ctx.exception, "code", None), "authentication")
        self.assertEqual(getattr(auth_ctx.exception, "status_code", None), 401)
        self.assertEqual(getattr(auth_ctx.exception, "message", None), "custom HTTP 401: Invalid key provided")

    def test_mcp_has_install_and_uninstall_multi_server_configs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_dir:
            with patch.dict(os.environ, {"HOME": tmp_dir}):
                client = AgentClient("my-app")
                self.assertFalse(client.has_mcp_server("claude-code"))
                self.assertFalse(client.has_mcp_server("claude-code", "playwright"))

                first_install = client.install_mcp_server(
                    "claude-code",
                    {
                        "mcpServers": {
                            "my-app": {
                                "url": "http://127.0.0.1:4100/mcp/t",
                                "headers": {"Authorization": "Bearer k"},
                            },
                            "playwright": {
                                "command": "npx",
                                "args": ["-y", "@playwright/mcp@latest"],
                                "env": {"HEADLESS": "1"},
                            },
                        }
                    },
                )
                self.assertEqual(first_install.installed, ["my-app", "playwright"])
                self.assertEqual(first_install.overwritten, [])
                self.assertIsNone(first_install.warning)

                self.assertTrue(client.has_mcp_server("claude-code"))
                self.assertTrue(client.has_mcp_server("claude-code", "playwright"))

                second_install = client.install_mcp_server(
                    "claude-code",
                    {
                        "mcpServers": {
                            "my-app": {"url": "http://127.0.0.1:4200/mcp/new-token"},
                        }
                    },
                )
                self.assertEqual(second_install.installed, ["my-app"])
                self.assertEqual(second_install.overwritten, ["my-app"])
                self.assertIsNotNone(second_install.warning)
                self.assertIn("my-app", second_install.warning or "")

                saved = json.loads((Path(tmp_dir) / ".claude.json").read_text("utf-8"))
                self.assertEqual(saved["mcpServers"]["my-app"]["url"], "http://127.0.0.1:4200/mcp/new-token")
                self.assertEqual(saved["mcpServers"]["playwright"]["command"], "npx")

                client.uninstall_mcp_server("claude-code", "playwright")
                self.assertFalse(client.has_mcp_server("claude-code", "playwright"))
                self.assertTrue(client.has_mcp_server("claude-code"))

                with self.assertRaises(ValueError):
                    client.install_mcp_server("claude-code", {"url": "bad-shape"})
                with self.assertRaises(ValueError):
                    client.has_mcp_server("unknown-agent")

    def test_stream_llm_steerable_skips_pending_tools_and_parses_json_fallback(self) -> None:
        for during_stream in (True, False):
            with self.subTest(during_stream=during_stream):
                self._check_stream_llm_steering(during_stream)

    def _check_stream_llm_steering(self, during_stream: bool) -> None:
        steer = "Stop using tools and summarize now."
        class _FakeJsonResponse:
            def __init__(self, payload: dict) -> None:
                self._raw = json.dumps(payload).encode("utf-8")
                self.headers = _FakeHeaders({"content-type": "application/json"})

            def __enter__(self) -> "_FakeJsonResponse":
                return self

            def __exit__(self, *_args: object) -> None:
                return None

            def read(self) -> bytes:
                return self._raw

        steer_queue: list[str] = []
        executed: list[str] = []

        class _SteerExecutor:
            def execute_tool(self, call: AgentToolCall) -> str:
                executed.append(call.name)
                if not during_stream:
                    steer_queue.append(steer)
                return "navigated"

        turn1 = (
            b'data: {"choices":[{"delta":{"tool_calls":['
            b'{"index":0,"id":"c_nav","function":{"name":"navigate","arguments":"{}"}},'
            b'{"index":1,"id":"c_shot","function":{"name":"screenshot","arguments":"{}"}}'
            b"]}}]}\n\n"
            b"data: [DONE]\n\n"
        )
        turn2_json = {
            "choices": [
                {"message": {"role": "assistant", "content": "Understood, skipped screenshot."}}
            ]
        }

        sent_bodies: list[dict] = []

        def fake_urlopen(req, timeout=120):
            if req.data:
                sent_bodies.append(json.loads(req.data.decode("utf-8")))
            if len(sent_bodies) == 1:
                if during_stream:
                    steer_queue.append(steer)
                return _FakeSseResponse(turn1)
            return _FakeJsonResponse(turn2_json)

        def drain() -> list[str]:
            out = list(steer_queue)
            steer_queue.clear()
            return out

        client = AgentClient("test-app")
        cfg = AgentProviderConfig(provider="custom", base_url="https://mock.local/v1", model="gpt-4o-mini")
        req = AgentLlmRequest(
            messages=[AgentLlmMessage.user("Open page and capture")],
            tools=[
                AgentToolDefinition(name="navigate", description="Navigate", parameters={"type": "object"}),
                AgentToolDefinition(name="screenshot", description="Capture", parameters={"type": "object"}),
            ],
        )
        with patch("urllib.request.urlopen", side_effect=fake_urlopen):
            res = client.stream_llm_steerable(
                cfg, req, lambda _ev: None, _SteerExecutor(), drain_steers=drain
            )

        self.assertEqual(res.answer, "Understood, skipped screenshot.")
        self.assertEqual(executed, [] if during_stream else ["navigate"])
        self.assertEqual(len(sent_bodies), 2)
        msgs = sent_bodies[1]["messages"]
        self.assertEqual(
            msgs[2],
            {
                "role": "tool",
                "tool_call_id": "c_nav",
                "content": "Skipped: interrupted by new user instruction." if during_stream else "navigated",
            },
        )
        self.assertEqual(
            msgs[3],
            {
                "role": "tool",
                "tool_call_id": "c_shot",
                "content": "Skipped: interrupted by new user instruction.",
            },
        )
        self.assertEqual(
            msgs[4], {"role": "user", "content": steer}
        )


if __name__ == "__main__":
    unittest.main()
