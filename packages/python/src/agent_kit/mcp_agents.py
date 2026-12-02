from __future__ import annotations

import os
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Literal

ConfigFormat = Literal["json", "toml", "yaml"]


@dataclass(frozen=True, slots=True)
class AgentSpec:
    id: str
    display_name: str
    category: str
    config_key: str
    format: ConfigFormat


MCP_AGENT_SPECS: tuple[AgentSpec, ...] = (
    AgentSpec("claude-desktop", "Claude Desktop", "desktop-app", "mcpServers", "json"),
    AgentSpec("claude-code", "Claude Code", "cli", "mcpServers", "json"),
    AgentSpec("cursor", "Cursor", "editor", "mcpServers", "json"),
    AgentSpec("vscode", "VS Code", "editor", "servers", "json"),
    AgentSpec("zed", "Zed", "editor", "context_servers", "json"),
    AgentSpec("cline-cli", "Cline CLI", "cli", "mcpServers", "json"),
    AgentSpec("cline", "Cline VSCode", "editor-ext", "mcpServers", "json"),
    AgentSpec("codex", "Codex", "cli", "mcp_servers", "toml"),
    AgentSpec("gemini-cli", "Gemini CLI", "cli", "mcpServers", "json"),
    AgentSpec("github-copilot-cli", "GitHub Copilot CLI", "cli", "mcpServers", "json"),
    AgentSpec("goose", "Goose", "cli", "extensions", "yaml"),
    AgentSpec("antigravity", "Antigravity", "editor", "mcpServers", "json"),
    AgentSpec("opencode", "OpenCode", "cli", "mcp", "json"),
    AgentSpec("grok-cli", "Grok CLI", "cli", "mcp_servers", "toml"),
    AgentSpec("mcporter", "MCPorter", "cli", "mcpServers", "json"),
)


def _xdg_config_home(home: Path) -> Path:
    custom = os.environ.get("XDG_CONFIG_HOME", "").strip()
    return Path(custom) if custom else home / ".config"


def _platform_app_dir(home: Path, mac_sub: str, win_sub: str, linux_sub: str) -> Path | None:
    if sys.platform == "darwin":
        return home / "Library" / "Application Support" / mac_sub
    if sys.platform == "win32":
        appdata = os.environ.get("APPDATA", "").strip()
        return Path(appdata) / win_sub if appdata else None
    return _xdg_config_home(home) / linux_sub


def config_path_for(agent_id: str) -> Path | None:
    home = Path.home()
    match agent_id:
        case "antigravity":
            return home / ".gemini" / "antigravity" / "mcp_config.json"
        case "cline":
            base = _platform_app_dir(home, "Code/User", "Code/User", "Code/User")
            return base / "globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json" if base else None
        case "cline-cli":
            base = Path(os.environ.get("CLINE_DIR") or (home / ".cline"))
            return base / "data/settings/cline_mcp_settings.json"
        case "claude-code":
            return home / ".claude.json"
        case "claude-desktop":
            return _platform_app_dir(home, "Claude/claude_desktop_config.json", "Claude/claude_desktop_config.json", "Claude/claude_desktop_config.json")
        case "codex":
            base = Path(os.environ.get("CODEX_HOME") or (home / ".codex"))
            return base / "config.toml"
        case "cursor":
            return home / ".cursor/mcp.json"
        case "gemini-cli":
            return home / ".gemini/settings.json"
        case "goose":
            if sys.platform == "win32":
                appdata = os.environ.get("APPDATA", "").strip()
                return Path(appdata) / "Block/goose/config/config.yaml" if appdata else None
            return _xdg_config_home(home) / "goose/config.yaml"
        case "grok-cli":
            base = Path(os.environ.get("GROK_HOME") or (home / ".grok"))
            return base / "config.toml"
        case "github-copilot-cli":
            base = Path(os.environ.get("XDG_CONFIG_HOME") or (home / ".copilot"))
            return base / "mcp-config.json"
        case "mcporter":
            return home / ".mcporter/mcporter.json"
        case "opencode":
            return home / ".config/opencode/opencode.json"
        case "vscode":
            base = _platform_app_dir(home, "Code/User", "Code/User", "Code/User")
            return base / "mcp.json" if base else None
        case "zed":
            return _platform_app_dir(home, "Zed/settings.json", "Zed/settings.json", "zed/settings.json")
        case _:
            return None


def upsert_toml_mcp_section(agent_id: str, content: str, server_name: str, url: str) -> str:
    kept: list[str] = []
    skipping = False
    for line in content.splitlines():
        trimmed = line.strip()
        if trimmed.startswith("["):
            is_ours = trimmed == f"[mcp_servers.{server_name}]" or trimmed.startswith(
                f"[mcp_servers.{server_name}."
            )
            if is_ours:
                skipping = True
                continue
            skipping = False
        if not skipping:
            kept.append(line)
    base = "\n".join(kept).rstrip()
    if agent_id == "grok-cli":
        block = f'[mcp_servers.{server_name}]\nurl = "{url}"\nenabled = true\n'
    else:
        block = f'[mcp_servers.{server_name}]\ntype = "http"\nurl = "{url}"\n'
    return f"{base}\n\n{block}" if base else block
