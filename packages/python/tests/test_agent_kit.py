import json
import os
import sys
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))

import agent_kit
from agent_kit import (
    AgentClient,
    AgentConsoleService,
    AgentProviderConfig,
    AgentTurnRequest,
    detect_quota_exhaustion_snapshot,
    get_provider,
    has_mcp_server,
    install_mcp_server,
    list_mcp_agents,
    list_providers,
    plan_human_hold,
    plan_human_typing,
    uninstall_mcp_server,
)
from agent_kit.mcp_agents import (
    HttpMcpTransport,
    MCP_AGENT_SPECS,
    config_path_for,
    parse_mcp_servers_config,
    upsert_toml_mcp_section,
)
from agent_kit.providers.adapters.claude import ClaudeParseState, handle_claude_event
from agent_kit.providers.adapters.grok_cli import (
    GrokParseState,
    handle_grok_event,
    parse_grok_default_model_from_toml,
    parse_grok_models_output,
)
from agent_kit.providers.adapters.http.protocols import resolve_protocol
from agent_kit.providers.adapters.opencode import (
    format_opencode_model_arg,
    parse_opencode_api_models,
)


class AgentKitPythonTests(unittest.TestCase):
    @unittest.skipIf(sys.platform == "win32", "Requires a shell executable fixture")
    def test_opencode_keeps_session_when_switching_models(self) -> None:
        fixtures = Path(__file__).resolve().parents[3] / "scripts/test-fixtures"
        client = AgentClient("test")
        initial = {"chat_id": "app-chat", "model": "opencode/deepseek-v4.1-flash-free"}

        with patch.dict(os.environ, {"PATH": str(fixtures)}):
            first = client.run_turn("opencode", AgentTurnRequest(prompt="start", **initial))
            self.assertEqual(first.session_id, "ses_fixture")

            continued = {**initial, "model": "opencode/mimo-v2.6-flash-free", "session_id": first.session_id}
            for prompt in ("resume", "confirm"):
                with self.subTest(prompt=prompt):
                    result = client.run_turn("opencode", AgentTurnRequest(prompt=prompt, **continued))
                    self.assertEqual(result.session_id, first.session_id)
                    self.assertEqual(result.answer, "remembered")

            with self.assertRaisesRegex(RuntimeError, "different session"):
                client.run_turn("opencode", AgentTurnRequest(prompt="mismatch", **continued))
            with self.assertRaisesRegex(RuntimeError, "without returning a session ID"):
                client.run_turn("opencode", AgentTurnRequest(prompt="missing", **initial))

    @unittest.skipIf(sys.platform == "win32", "Requires a shell executable fixture")
    def test_antigravity_lists_supported_models_and_resumes_across_two_models(self) -> None:
        fixtures = Path(__file__).resolve().parents[3] / "scripts/test-fixtures"
        client = AgentClient("test")
        with patch.dict(os.environ, {"PATH": str(fixtures)}):
            models = client.list_models("antigravity", AgentProviderConfig(provider="antigravity"))
            self.assertEqual([m.id for m in models], ["gemini-4-hydrogen", "gemini-4-neon"])
            self.assertEqual([m.effort_levels for m in models], [["low", "high"], ["medium"]])

            first = client.run_turn("antigravity", AgentTurnRequest(
                chat_id="app-chat", model="gemini-4-hydrogen-low", prompt="start",
            ))
            self.assertEqual(first.session_id, "agy-fixture")
            self.assertEqual(first.answer, "ok")
            continued = {"chat_id": "app-chat", "model": "gemini-4-neon-medium", "session_id": first.session_id}
            for prompt in ("resume", "no-id"):
                result = client.run_turn("antigravity", AgentTurnRequest(prompt=prompt, **continued))
                self.assertEqual(result.session_id, first.session_id)
                self.assertEqual(result.answer, "remembered")
            for prompt, error in (
                ("mismatch", "different conversation ID"),
                ("error", "Antigravity fixture failed"),
            ):
                with self.assertRaisesRegex(RuntimeError, error):
                    client.run_turn("antigravity", AgentTurnRequest(prompt=prompt, **continued))

    @unittest.skipIf(sys.platform == "win32", "Requires a shell executable fixture")
    def test_codex_lists_visible_models_and_resumes_across_two_models(self) -> None:
        fixtures = Path(__file__).resolve().parents[3] / "scripts/test-fixtures"
        client = AgentClient("test")
        initial = {"chat_id": "app-chat", "model": "gpt-6.2-sol"}
        with patch.dict(os.environ, {"PATH": str(fixtures)}):
            models = client.list_models("codex", AgentProviderConfig(provider="codex"))
            self.assertEqual([m.id for m in models], ["gpt-6.2-sol", "gpt-6-luna"])
            self.assertEqual(models[0].effort_levels, ["low"])

            first = client.run_turn("codex", AgentTurnRequest(prompt="start", **initial))
            self.assertEqual(first.session_id, "codex-fixture")
            resumed = {**initial, "model": "gpt-6-luna", "session_id": first.session_id}
            for prompt in ("resume", "no-id"):
                result = client.run_turn("codex", AgentTurnRequest(prompt=prompt, **resumed))
                self.assertEqual(result.session_id, first.session_id)
                self.assertEqual(result.answer, "remembered")
            with self.assertRaisesRegex(RuntimeError, "different thread ID"):
                client.run_turn("codex", AgentTurnRequest(prompt="mismatch", **resumed))
            with self.assertRaisesRegex(RuntimeError, "without returning a thread ID"):
                client.run_turn("codex", AgentTurnRequest(prompt="missing", **initial))

    def test_resolves_canonical_providers_and_rejects_unknown(self) -> None:
        for pid in (
            "claude-code",
            "codex",
            "antigravity",
            "opencode",
            "gemini-cli",
            "grok-cli",
            "custom",
        ):
            self.assertEqual(get_provider(pid).id(), pid)
        self.assertEqual(get_provider("grok-cli").display_name(), "Grok CLI")
        for bad in ("openai", "anthropic", "gemini", "grok", "unknown-agent"):
            with self.assertRaises(KeyError):
                get_provider(bad)

    def test_builds_http_protocol_requests_and_rejects_unsupported_http(self) -> None:
        cfg = AgentProviderConfig(provider="custom", base_url="https://api.example.com/v1", model="gpt-4o-mini", api_key="test-key")
        req = resolve_protocol("custom").completion_request(cfg, "sys", "usr", session_id="sess-py-1")
        self.assertEqual(req.url, "https://api.example.com/v1/chat/completions")
        self.assertEqual(req.headers.get("X-Session-Id"), "sess-py-1")
        for legacy in ("openai", "anthropic", "gemini", "grok", "unknown-http"):
            with self.assertRaises(ValueError):
                resolve_protocol(legacy)
        client = AgentClient("test-app")
        with self.assertRaises(agent_kit.AgentError) as err_ctx:
            client.complete_json(AgentProviderConfig(provider="openai", model="gpt-4o-mini"), "sys", "usr")
        self.assertEqual(err_ctx.exception.code, "invalid_request")
        self.assertIn("Unsupported HTTP LLM provider", err_ctx.exception.message)

    def test_parses_claude_and_grok_streaming_events(self) -> None:
        events: list[str] = []
        grok_state = GrokParseState()
        handle_grok_event({"type": "thought", "data": "Thinking"}, grok_state, lambda ev: events.append(ev.type))
        handle_grok_event({"type": "text", "data": "Hello"}, grok_state, lambda ev: events.append(ev.type))
        handle_grok_event(
            {"type": "end", "stopReason": "EndTurn", "sessionId": "g-1"},
            grok_state,
            lambda ev: events.append(ev.type),
        )
        self.assertEqual(grok_state.session_id, "g-1")
        self.assertEqual("".join(grok_state.chunks), "Hello")
        self.assertEqual(events, ["step", "answer_delta", "session_started"])

        self.assertEqual(parse_grok_default_model_from_toml('[models]\ndefault = "grok-4.6-beta"\n'), "grok-4.6-beta")
        models = parse_grok_models_output("Default model: grok-4.6\nAvailable models:\n  * grok-4.6 (default)\n  - grok-4.5\n")
        self.assertEqual([(m.id, m.is_default) for m in models], [("grok-4.6", True), ("grok-4.5", False)])

        claude_state = ClaudeParseState(model_id="sonnet")
        handle_claude_event({"type": "system", "session_id": "c-1"}, claude_state, lambda _: None)
        self.assertEqual(claude_state.session_id, "c-1")

    def test_generates_grok_cli_and_codex_toml_mcp_sections(self) -> None:
        grok_toml = upsert_toml_mcp_section(
            "grok-cli",
            "",
            "my-app",
            HttpMcpTransport(url="http://127.0.0.1:4100/mcp/t", server_type=None, headers={}),
        )
        self.assertIn("[mcp_servers.my-app]", grok_toml)
        self.assertIn("enabled = true", grok_toml)
        self.assertNotIn('type = "http"', grok_toml)
        parsed = parse_mcp_servers_config(
            {
                "mcpServers": {
                    "my-app": {"url": "http://127.0.0.1:4100/mcp/t"},
                    "playwright": {"command": "npx", "args": ["-y", "@playwright/mcp"]},
                }
            }
        )
        self.assertEqual(len(parsed), 2)
        self.assertTrue(any(spec.id == "grok-cli" for spec in MCP_AGENT_SPECS))
        path = config_path_for("grok-cli")
        self.assertIsNotNone(path)
        assert path is not None
        self.assertEqual(path.name, "config.toml")
        self.assertTrue(callable(list_providers))
        self.assertTrue(callable(list_mcp_agents))
        self.assertTrue(callable(has_mcp_server))
        self.assertTrue(callable(install_mcp_server))
        self.assertTrue(callable(uninstall_mcp_server))
        self.assertFalse(hasattr(agent_kit, "upsert_toml_mcp_section"))
        self.assertFalse(hasattr(agent_kit, "config_path_for"))

    def test_console_human_input_provider_and_quota(self) -> None:
        AgentConsoleService.clear()
        result_box: list[object] = []

        def _waiter() -> None:
            result_box.append(AgentConsoleService.ask_and_wait("question", "Proceed?", ["yes", "no"], None, 2.0))

        t = threading.Thread(target=_waiter)
        t.start()
        item_id = None
        for _ in range(50):
            snap = AgentConsoleService.snapshot()
            found = next((i for i in snap.items if i.text == "Proceed?"), None)
            if found is not None:
                item_id = found.id
                break
        assert item_id is not None
        AgentConsoleService.answer_item(item_id, "yes")
        t.join(timeout=2.0)
        self.assertEqual(result_box[0].answer, "yes")  # type: ignore[attr-defined]

        steps = plan_human_typing("abc", 80.0)
        buf: list[str] = []
        for st in steps:
            if st.action == "char" and st.char is not None:
                buf.append(st.char)
            elif st.action == "backspace" and buf:
                buf.pop()
        self.assertEqual("".join(buf), "abc")
        self.assertGreaterEqual(plan_human_hold(500).hold_ms, 500)

        client = AgentClient("test-app")
        desc = client.inspect_provider("custom", AgentProviderConfig(provider="custom"))
        self.assertEqual(desc.id, "custom")
        with self.assertRaises(KeyError):
            client.inspect_provider("unknown-agent", AgentProviderConfig(provider="custom"))
        with self.assertRaisesRegex(ValueError, "Unknown MCP agent"):
            client.has_mcp_server("unknown-agent")

        claude_quota = client.inspect_quota("claude-code", AgentProviderConfig(provider="claude-code"))
        self.assertFalse(claude_quota.available)
        self.assertEqual(claude_quota.source, "unsupported")
        self.assertEqual(claude_quota.status, "unavailable")
        self.assertEqual(claude_quota.windows, [])
        self.assertIsNone(claude_quota.usage)

        custom_quota = client.inspect_quota("custom", AgentProviderConfig(provider="custom"))
        self.assertFalse(custom_quota.available)
        self.assertEqual(custom_quota.status, "unavailable")

        snap = detect_quota_exhaustion_snapshot("grok", "grok-3", "provider_api", "HTTP 429 rate limit")
        self.assertIsNotNone(snap)
        assert snap is not None
        self.assertTrue(snap.available)
        self.assertEqual(snap.status, "exhausted")

        oc_models = parse_opencode_api_models(json.dumps({"data": [
            {"id": "gpt-5", "providerID": "openai", "type": "chat"},
            {"id": "opencode/conflicting", "providerID": "anthropic", "type": "chat"},
            {"id": "openai/conflicting", "providerID": "opencode", "type": "chat"},
            {"id": "unqualified", "type": "chat"},
            {"id": "opencode/", "type": "chat"},
            {
                "id": "gemini-4-neon",
                "providerID": "opencode",
                "type": "chat",
                "name": "Gemini 4 Neon",
                "variants": [{"id": v} for v in ("low", "medium", "high", "xhigh")],
            },
            {"id": "bge-m3", "providerID": "opencode", "type": "embedding"},
            {"id": "opencode/disabled", "enabled": False},
            {"modelID": "opencode/mimo-v2.6-flash-free"},
        ]}))
        self.assertEqual([m.id for m in oc_models], ["opencode/gemini-4-neon", "opencode/mimo-v2.6-flash-free"])
        self.assertEqual([m.is_default for m in oc_models], [True, False])
        self.assertEqual(oc_models[0].label, "Gemini 4 Neon")
        self.assertEqual(oc_models[0].effort_levels, ["low", "medium", "high", "xhigh"])
        self.assertEqual(format_opencode_model_arg("opencode/gemini-4-neon", "xhigh"), "opencode/gemini-4-neon#xhigh")
        self.assertEqual(format_opencode_model_arg("opencode/gemini-4-neon#low", "high"), "opencode/gemini-4-neon#high")
        for effort in (None, " "):
            self.assertEqual(format_opencode_model_arg("opencode/gemini-4-neon#low", effort), "opencode/gemini-4-neon#low")
        self.assertEqual(format_opencode_model_arg("opencode/gemini-4-neon#low", "default"), "opencode/gemini-4-neon")
        self.assertIsNone(format_opencode_model_arg(None, "high"))


if __name__ == "__main__":
    unittest.main()
