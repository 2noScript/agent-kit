from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .catalog import (
    get_mcp_agent_spec,
    mcp_agents_specs,
    resolve_os_config_path,
    resolve_path_template,
)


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
    format: str


MCP_AGENT_SPECS: tuple[AgentSpec, ...] = tuple(
    AgentSpec(
        id=s["id"],
        display_name=s["displayName"],
        category=s["category"],
        config_key=s["configKey"],
        format=s["format"],
    )
    for s in mcp_agents_specs()
)


def config_path_for(agent_id: str) -> Path | None:
    spec = get_mcp_agent_spec(agent_id)
    return resolve_os_config_path(spec["configPaths"]) if spec else None


def detect_agent_directory(spec: dict[str, Any]) -> bool:
    detect_paths = spec.get("detectPaths") or []
    if detect_paths:
        return any(
            (p := resolve_path_template(tpl)) is not None and p.exists()
            for tpl in detect_paths
        )
    p = resolve_os_config_path(spec["configPaths"])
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
    lines = [f"[mcp_servers.{server_name}]", f'url = "{url}"']
    spec = get_mcp_agent_spec(agent_id)
    if spec:
        for key, value in (spec.get("tomlFields") or {}).items():
            if isinstance(value, bool):
                lines.append(f"{key} = {'true' if value else 'false'}")
            elif isinstance(value, str):
                lines.append(f'{key} = "{value}"')
    block = "\n".join(lines) + "\n"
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


def _build_remote_json_config(spec: dict[str, Any], url: str) -> dict[str, Any]:
    out = dict(spec.get("remoteFields") or {})
    out[spec["remoteUrlKey"]] = url
    return out


def _is_agent_connected(spec: dict[str, Any], server_name: str) -> bool:
    path = resolve_os_config_path(spec["configPaths"])
    if path is None or not path.exists():
        return False
    if spec["format"] == "json":
        root = _read_json_root(path)
        servers = root.get(spec["configKey"])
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


def is_agent_id_connected(agent_id: str, server_name: str) -> bool:
    spec = get_mcp_agent_spec(agent_id)
    return _is_agent_connected(spec, server_name) if spec else False


def list_mcp_agents(server_name: str) -> list[McpAgentInfo]:
    return [
        McpAgentInfo(
            id=spec["id"],
            display_name=spec["displayName"],
            category=spec["category"],
            connected=_is_agent_connected(spec, server_name),
            detected=detect_agent_directory(spec),
        )
        for spec in mcp_agents_specs()
    ]


def install_mcp_server(agent_id: str, server_name: str, url: str) -> None:
    spec = get_mcp_agent_spec(agent_id)
    if spec is None:
        raise ValueError(f"Unknown agent: {agent_id}")
    path = resolve_os_config_path(spec["configPaths"])
    if path is None:
        raise ValueError(f"Unable to resolve config path for {agent_id}")
    path.parent.mkdir(parents=True, exist_ok=True)
    fmt = spec["format"]
    if fmt == "toml":
        existing = path.read_text("utf-8") if path.exists() else ""
        path.write_text(upsert_toml_mcp_section(agent_id, existing, server_name, url), "utf-8")
        return
    if fmt == "yaml":
        existing = path.read_text("utf-8") if path.exists() else ""
        path.write_text(upsert_yaml_extension(existing, server_name, url), "utf-8")
        return
    root = _read_json_root(path)
    servers = root.get(spec["configKey"])
    if not isinstance(servers, dict):
        servers = {}
    servers[server_name] = _build_remote_json_config(spec, url)
    root[spec["configKey"]] = servers
    path.write_text(f"{json.dumps(root, indent=2)}\n", "utf-8")


def uninstall_mcp_server(agent_id: str, server_name: str) -> None:
    spec = get_mcp_agent_spec(agent_id)
    if spec is None:
        raise ValueError(f"Unknown agent: {agent_id}")
    path = resolve_os_config_path(spec["configPaths"])
    if path is None or not path.exists():
        return
    fmt = spec["format"]
    if fmt == "toml":
        raw = path.read_text("utf-8")
        if server_name not in raw:
            return
        updated = remove_toml_mcp_section(raw, server_name)
        path.write_text(f"{updated}\n" if updated else "", "utf-8")
        return
    if fmt == "yaml":
        raw = path.read_text("utf-8")
        if server_name not in raw:
            return
        updated = remove_yaml_extension(raw, server_name)
        path.write_text(f"{updated}\n" if updated else "", "utf-8")
        return
    root = _read_json_root(path)
    servers = root.get(spec["configKey"])
    if isinstance(servers, dict) and server_name in servers:
        del servers[server_name]
        path.write_text(f"{json.dumps(root, indent=2)}\n", "utf-8")
