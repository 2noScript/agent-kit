import sys
import threading
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))

import agent_kit
from agent_kit import (
    AgentClient,
    AgentConsoleService,
    AgentHostLoopConfig,
    AgentProviderConfig,
    HostLoopEvent,
    HostObservation,
    detect_quota_exhaustion_snapshot,
    get_provider,
    install_mcp_server,
    list_mcp_agents,
    list_providers,
    plan_human_hold,
    plan_human_typing,
    uninstall_mcp_server,
)
from agent_kit.mcp_agents import MCP_AGENT_SPECS, config_path_for, upsert_toml_mcp_section
from agent_kit.providers.adapters.claude import ClaudeParseState, handle_claude_event
from agent_kit.providers.adapters.grok_cli import (
    GrokParseState,
    handle_grok_event,
    parse_grok_default_model_from_toml,
    parse_grok_models_output,
)
from agent_kit.providers.adapters.http.protocols import resolve_protocol


class _PauseHost:
    def observe(self, step_idx: int) -> HostObservation:
        return HostObservation(
            url="https://example.com",
            prompt_context="ready",
            immediate_pause=("approval", "Confirm?"),
        )

    def build_prompts(self, goal: str, history: list[str], observation: HostObservation) -> tuple[str, str]:
        return ("sys", "usr")

    def execute_plan(self, step_idx: int, observation: HostObservation, plan: dict[str, object]):
        raise AssertionError("Should not execute when paused")


class AgentKitPythonTests(unittest.TestCase):
    def test_resolves_canonical_providers_and_rejects_unknown(self) -> None:
        for pid in (
            "claude-code",
            "codex",
            "antigravity",
            "opencode",
            "gemini-cli",
            "grok-cli",
            "openai",
            "anthropic",
            "gemini",
            "grok",
            "custom",
        ):
            self.assertEqual(get_provider(pid).id(), pid)
        self.assertEqual(get_provider("grok-cli").display_name(), "Grok CLI")
        with self.assertRaises(KeyError):
            get_provider("unknown-agent")

    def test_builds_http_protocol_requests_and_fails_fast_without_api_key(self) -> None:
        cfg = AgentProviderConfig(provider="grok", model="grok-3", api_key="xai-key")
        req = resolve_protocol("grok").completion_request(cfg, "sys", "usr")
        self.assertEqual(req.url, "https://api.x.ai/v1/chat/completions")
        with self.assertRaises(ValueError):
            resolve_protocol("unknown-http")
        client = AgentClient("test-app")
        with self.assertRaisesRegex(RuntimeError, "API key is required"):
            client.complete_json(AgentProviderConfig(provider="grok", model="grok-3", api_key="  "), "sys", "usr")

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
        grok_toml = upsert_toml_mcp_section("grok-cli", "", "my-app", "http://127.0.0.1:4100/mcp/t")
        self.assertIn("[mcp_servers.my-app]", grok_toml)
        self.assertIn("enabled = true", grok_toml)
        self.assertNotIn('type = "http"', grok_toml)
        self.assertTrue(any(spec.id == "grok-cli" for spec in MCP_AGENT_SPECS))
        path = config_path_for("grok-cli")
        self.assertIsNotNone(path)
        assert path is not None
        self.assertEqual(path.name, "config.toml")
        self.assertTrue(callable(list_providers))
        self.assertTrue(callable(list_mcp_agents))
        self.assertTrue(callable(install_mcp_server))
        self.assertTrue(callable(uninstall_mcp_server))
        self.assertFalse(hasattr(agent_kit, "upsert_toml_mcp_section"))
        self.assertFalse(hasattr(agent_kit, "config_path_for"))

    def test_console_human_input_host_loop_and_quota(self) -> None:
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
        desc = client.inspect_provider("openai", AgentProviderConfig(provider="openai"))
        self.assertEqual(desc.id, "openai")
        with self.assertRaises(KeyError):
            client.inspect_provider("unknown-agent", AgentProviderConfig(provider="openai"))
        with self.assertRaisesRegex(RuntimeError, "direct HTTP completions"):
            client.detach_mcp("grok")

        loop_events: list[HostLoopEvent] = []
        outcome = client.run_host_loop(
            AgentProviderConfig(provider="openai", model="gpt-4o-mini", max_steps=2),
            _PauseHost(),
            AgentHostLoopConfig(goal="test", max_steps=2),
            loop_events.append,
        )
        self.assertEqual(outcome.kind, "paused_for_human")
        self.assertEqual(loop_events[0].type, "step")

        snap = detect_quota_exhaustion_snapshot("grok", "grok-3", "provider_api", "HTTP 429 rate limit")
        self.assertIsNotNone(snap)
        assert snap is not None
        self.assertEqual(snap.status, "exhausted")


if __name__ == "__main__":
    unittest.main()
