import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))

from agent_kit import (
    MCP_AGENT_SPECS,
    config_path_for,
    detect_quota_exhaustion_snapshot,
    get_provider_metadata,
    upsert_toml_mcp_section,
)


class AgentKitPythonTests(unittest.TestCase):
    def test_resolves_canonical_providers_and_rejects_unknown(self) -> None:
        self.assertEqual(get_provider_metadata("grok-cli").default_model, "grok-4.6")
        self.assertEqual(get_provider_metadata("grok").default_base_url, "https://api.x.ai/v1")
        with self.assertRaises(KeyError):
            get_provider_metadata("unknown-agent")

    def test_generates_grok_cli_and_codex_toml_mcp_sections(self) -> None:
        grok_toml = upsert_toml_mcp_section("grok-cli", "", "my-app", "http://127.0.0.1:4100/mcp/t")
        self.assertIn("[mcp_servers.my-app]", grok_toml)
        self.assertIn("enabled = true", grok_toml)
        self.assertNotIn('type = "http"', grok_toml)

        codex_toml = upsert_toml_mcp_section("codex", "", "my-app", "http://127.0.0.1:4100/mcp/t")
        self.assertIn('type = "http"', codex_toml)

    def test_registers_grok_cli_mcp_spec(self) -> None:
        self.assertTrue(any(spec.id == "grok-cli" for spec in MCP_AGENT_SPECS))
        path = config_path_for("grok-cli")
        self.assertIsNotNone(path)
        assert path is not None
        self.assertEqual(path.name, "config.toml")

    def test_detects_quota_exhaustion(self) -> None:
        snap = detect_quota_exhaustion_snapshot("grok", "grok-3", "provider_api", "HTTP 429 rate limit")
        self.assertIsNotNone(snap)
        assert snap is not None
        self.assertEqual(snap.status, "exhausted")
        self.assertEqual(snap.remaining_percent, 0.0)


if __name__ == "__main__":
    unittest.main()
