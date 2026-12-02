from __future__ import annotations

import json
import os
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal

ConfigFormat = Literal["json", "toml", "yaml"]


@dataclass(slots=True)
class McpAgentInfo:
    id: str
    display_name: str
    category: str
    connected: bool
    detected: bool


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


def detect_agent_directory(agent_id: str) -> bool:
    home = Path.home()
    match agent_id:
        case "antigravity" | "gemini-cli":
            return (home / ".gemini").exists()
        case "claude-code":
            return (home / ".claude").exists() or (home / ".claude.json").exists()
        case "codex":
            return (home / ".codex").exists()
        case "grok-cli":
            return Path(os.environ.get("GROK_HOME") or (home / ".grok")).exists()
        case "cursor":
            return (home / ".cursor").exists()
        case "mcporter":
            return (home / ".mcporter").exists()
        case "opencode":
            return (home / ".config/opencode").exists()
        case _:
            p = config_path_for(agent_id)
            return bool(p and (p.exists() or p.parent.exists()))


def remove_toml_mcp_section(content: str, server_name: str) -> str:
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
    return "\n".join(kept).rstrip()


def upsert_toml_mcp_section(agent_id: str, content: str, server_name: str, url: str) -> str:
    base = remove_toml_mcp_section(content, server_name)
    if agent_id == "grok-cli":
        block = f'[mcp_servers.{server_name}]\nurl = "{url}"\nenabled = true\n'
    else:
        block = f'[mcp_servers.{server_name}]\ntype = "http"\nurl = "{url}"\n'
    return f"{base}\n\n{block}" if base else block


def remove_yaml_extension(content: str, server_name: str) -> str:
    kept: list[str] = []
    skipping_indent: int | None = None
    for line in content.splitlines():
        trimmed = line.strip()
        indent = len(line) - len(line.lstrip())
        if skipping_indent is not None:
            if not trimmed:
                continue
            if indent > skipping_indent and not trimmed.startswith("-"):
                continue
            skipping_indent = None
        if trimmed in (f"- name: {server_name}", f'- name: "{server_name}"', f"- name: '{server_name}'"):
            skipping_indent = indent
            continue
        kept.append(line)
    return "\n".join(kept).rstrip()


def upsert_yaml_extension(content: str, server_name: str, url: str) -> str:
    base = remove_yaml_extension(content, server_name)
    item = f'  - name: {server_name}\n    type: streamable_http\n    uri: "{url}"\n    enabled: true'
    lines = base.splitlines()
    if any(l.strip() == "extensions:" for l in lines):
        out: list[str] = []
        inserted = False
        for line in lines:
            out.append(line)
            if not inserted and line.strip() == "extensions:":
                out.append(item)
                inserted = True
        return "\n".join(out).rstrip() + "\n"
    return f"{base}\n\nextensions:\n{item}\n" if base else f"extensions:\n{item}\n"


def _read_json_root(path: Path) -> dict[str, Any]:
    if not path.exists():
        return {}
    try:
        parsed = json.loads(path.read_text("utf-8"))
        return parsed if isinstance(parsed, dict) else {}
    except Exception:
        return {}


def _transform_remote_config(agent_id: str, url: str) -> dict[str, Any]:
    match agent_id:
        case "zed":
            return {"source": "custom", "type": "http", "url": url}
        case "opencode":
            return {"type": "remote", "url": url, "enabled": True}
        case "antigravity":
            return {"serverUrl": url}
        case "cursor":
            return {"url": url}
        case "cline" | "cline-cli":
            return {"url": url, "type": "streamableHttp", "disabled": False}
        case "github-copilot-cli":
            return {"type": "http", "url": url, "tools": ["*"]}
        case _:
            return {"type": "http", "url": url}


def is_agent_id_connected(agent_id: str, server_name: str) -> bool:
    spec = next((s for s in MCP_AGENT_SPECS if s.id == agent_id), None)
    if spec is None:
        return False
    path = config_path_for(spec.id)
    if path is None or not path.exists():
        return False
    if spec.format == "json":
        root = _read_json_root(path)
        servers = root.get(spec.config_key)
        if not isinstance(servers, dict):
            return False
        entry = servers.get(server_name)
        if not isinstance(entry, dict):
            return False
        return any(
            isinstance(entry.get(k), str)
            and "/mcp" in entry[k]
            and (entry[k].startswith("http://127.0.0.1") or entry[k].startswith("http://localhost"))
            for k in ("url", "uri", "serverUrl")
        )
    raw = path.read_text("utf-8")
    return server_name in raw and "/mcp" in raw


def list_mcp_agents(server_name: str) -> list[McpAgentInfo]:
    return [
        McpAgentInfo(
            id=spec.id,
            display_name=spec.display_name,
            category=spec.category,
            connected=is_agent_id_connected(spec.id, server_name),
            detected=detect_agent_directory(spec.id),
        )
        for spec in MCP_AGENT_SPECS
    ]


def install_server_to_agent(agent_id: str, server_name: str, url: str) -> None:
    spec = next((s for s in MCP_AGENT_SPECS if s.id == agent_id), None)
    if spec is None:
        raise ValueError(f"Unknown agent: {agent_id}")
    path = config_path_for(agent_id)
    if path is None:
        raise ValueError(f"Unable to resolve config path for {agent_id}")
    path.parent.mkdir(parents=True, exist_ok=True)
    if spec.format == "toml":
        existing = path.read_text("utf-8") if path.exists() else ""
        path.write_text(upsert_toml_mcp_section(agent_id, existing, server_name, url), "utf-8")
        return
    if spec.format == "yaml":
        existing = path.read_text("utf-8") if path.exists() else ""
        path.write_text(upsert_yaml_extension(existing, server_name, url), "utf-8")
        return
    root = _read_json_root(path)
    servers = root.get(spec.config_key)
    if not isinstance(servers, dict):
        servers = {}
    servers[server_name] = _transform_remote_config(agent_id, url)
    root[spec.config_key] = servers
    path.write_text(f"{json.dumps(root, indent=2)}\n", "utf-8")


def uninstall_server_from_agent(agent_id: str, server_name: str) -> None:
    spec = next((s for s in MCP_AGENT_SPECS if s.id == agent_id), None)
    if spec is None:
        raise ValueError(f"Unknown agent: {agent_id}")
    path = config_path_for(agent_id)
    if path is None or not path.exists():
        return
    if spec.format == "toml":
        raw = path.read_text("utf-8")
        if server_name not in raw:
            return
        updated = remove_toml_mcp_section(raw, server_name)
        path.write_text(f"{updated}\n" if updated else "", "utf-8")
        return
    if spec.format == "yaml":
        raw = path.read_text("utf-8")
        if server_name not in raw:
            return
        updated = remove_yaml_extension(raw, server_name)
        path.write_text(f"{updated}\n" if updated else "", "utf-8")
        return
    root = _read_json_root(path)
    servers = root.get(spec.config_key)
    if isinstance(servers, dict) and server_name in servers:
        del servers[server_name]
        path.write_text(f"{json.dumps(root, indent=2)}\n", "utf-8")
