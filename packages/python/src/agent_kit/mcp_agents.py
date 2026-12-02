from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal, Union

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
class McpInstallResult:
    installed: list[str]
    overwritten: list[str]
    warning: str | None = None


def _build_install_result(
    agent_id: str, installed: list[str], overwritten: list[str]
) -> McpInstallResult:
    warning = (
        f"MCP server(s) already existed and were overwritten for '{agent_id}': {', '.join(overwritten)}"
        if overwritten
        else None
    )
    return McpInstallResult(installed=installed, overwritten=overwritten, warning=warning)


@dataclass(frozen=True, slots=True)
class AgentSpec:
    id: str
    display_name: str
    category: str
    config_key: str
    format: str


@dataclass(frozen=True, slots=True)
class HttpMcpTransport:
    url: str
    server_type: str | None
    headers: dict[str, str]
    kind: Literal["http"] = "http"


@dataclass(frozen=True, slots=True)
class StdioMcpTransport:
    command: str
    args: list[str]
    env: dict[str, str]
    kind: Literal["stdio"] = "stdio"


McpTransport = Union[HttpMcpTransport, StdioMcpTransport]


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


def _parse_string_map(obj: dict[str, Any], field: str, server: str) -> dict[str, str]:
    if field not in obj or obj[field] is None:
        return {}
    raw = obj[field]
    if not isinstance(raw, dict):
        raise ValueError(f"MCP server '{server}' field '{field}' must be an object")
    out: dict[str, str] = {}
    for k, v in raw.items():
        if not isinstance(v, str):
            raise ValueError(f"MCP server '{server}' field '{field}.{k}' must be a string")
        out[str(k)] = v
    return out


def _parse_string_array(obj: dict[str, Any], field: str, server: str) -> list[str]:
    if field not in obj or obj[field] is None:
        return []
    raw = obj[field]
    if not isinstance(raw, list):
        raise ValueError(f"MCP server '{server}' field '{field}' must be an array")
    out: list[str] = []
    for idx, v in enumerate(raw):
        if not isinstance(v, str):
            raise ValueError(f"MCP server '{server}' field '{field}[{idx}]' must be a string")
        out.append(v)
    return out


def parse_mcp_servers_config(config: dict[str, Any]) -> list[tuple[str, McpTransport]]:
    if not isinstance(config, dict):
        raise ValueError("MCP config must be a JSON object with 'mcpServers'")
    raw_servers = config.get("mcpServers")
    if not isinstance(raw_servers, dict) or not raw_servers:
        raise ValueError("MCP config must contain a non-empty 'mcpServers' object")

    out: list[tuple[str, McpTransport]] = []
    for raw_name, raw_entry in raw_servers.items():
        name = str(raw_name).strip()
        if not name:
            raise ValueError("MCP server name in 'mcpServers' cannot be empty")
        if not isinstance(raw_entry, dict):
            raise ValueError(f"MCP server '{name}' entry must be a JSON object")

        raw_url = raw_entry.get("url")
        raw_cmd = raw_entry.get("command")
        url = raw_url.strip() if isinstance(raw_url, str) and raw_url.strip() else None
        cmd = raw_cmd.strip() if isinstance(raw_cmd, str) and raw_cmd.strip() else None

        if url and cmd:
            raise ValueError(f"MCP server '{name}' cannot set both 'url' and 'command'")
        if url:
            raw_type = raw_entry.get("type")
            server_type = raw_type.strip() if isinstance(raw_type, str) and raw_type.strip() else None
            out.append(
                (
                    name,
                    HttpMcpTransport(
                        url=url,
                        server_type=server_type,
                        headers=_parse_string_map(raw_entry, "headers", name),
                    ),
                )
            )
        elif cmd:
            out.append(
                (
                    name,
                    StdioMcpTransport(
                        command=cmd,
                        args=_parse_string_array(raw_entry, "args", name),
                        env=_parse_string_map(raw_entry, "env", name),
                    ),
                )
            )
        else:
            raise ValueError(
                f"MCP server '{name}' must define a non-empty 'url' (HTTP) or 'command' (Stdio)"
            )
    return out


def _is_json_server_configured(entry: Any) -> bool:
    if not isinstance(entry, dict):
        return False
    for key in ("url", "uri", "serverUrl", "command", "cmd"):
        v = entry.get(key)
        if isinstance(v, str) and v.strip():
            return True
    cmd = entry.get("command")
    return isinstance(cmd, list) and any(isinstance(item, str) and bool(item.strip()) for item in cmd)


def _is_toml_server_configured(content: str, server_name: str) -> bool:
    target = f"[mcp_servers.{server_name}]"
    in_target = False
    for line in content.splitlines():
        trimmed = line.strip()
        if trimmed.startswith("["):
            in_target = trimmed == target
            continue
        if (
            in_target
            and (trimmed.startswith("url") or trimmed.startswith("command") or trimmed.startswith("uri"))
            and "=" in trimmed
        ):
            return True
    return False


def _is_yaml_server_configured(content: str, server_name: str) -> bool:
    in_item_indent: int | None = None
    for line in content.splitlines():
        trimmed = line.strip()
        indent = len(line) - len(line.lstrip())
        if in_item_indent is not None:
            if not trimmed:
                continue
            if indent <= in_item_indent or trimmed.startswith("-"):
                in_item_indent = None
            elif trimmed.startswith("uri:") or trimmed.startswith("cmd:"):
                return True
        if trimmed in (f"- name: {server_name}", f'- name: "{server_name}"', f"- name: '{server_name}'"):
            in_item_indent = indent
    return False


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


def upsert_toml_mcp_section(
    agent_id: str,
    content: str,
    server_name: str,
    transport: McpTransport,
) -> str:
    base = remove_toml_mcp_section(content, server_name)
    lines = [f"[mcp_servers.{server_name}]"]
    spec = get_mcp_agent_spec(agent_id)
    if spec:
        for key, value in (spec.get("tomlFields") or {}).items():
            if isinstance(transport, StdioMcpTransport) and key == "type":
                continue
            if isinstance(value, bool):
                lines.append(f"{key} = {'true' if value else 'false'}")
            elif isinstance(value, str):
                lines.append(f"{key} = {json.dumps(value)}")

    if isinstance(transport, HttpMcpTransport):
        lines.append(f"url = {json.dumps(transport.url)}")
        if transport.headers:
            lines.extend(["", f"[mcp_servers.{server_name}.http_headers]"])
            for k in sorted(transport.headers):
                lines.append(f"{k} = {json.dumps(transport.headers[k])}")
    else:
        lines.append(f"command = {json.dumps(transport.command)}")
        if transport.args:
            args_str = ", ".join(json.dumps(a) for a in transport.args)
            lines.append(f"args = [{args_str}]")
        if transport.env:
            lines.extend(["", f"[mcp_servers.{server_name}.env]"])
            for k in sorted(transport.env):
                lines.append(f"{k} = {json.dumps(transport.env[k])}")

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


def upsert_yaml_extension(content: str, server_name: str, transport: McpTransport) -> str:
    base = remove_yaml_extension(content, server_name)
    item_lines = [f"  - name: {server_name}"]
    if isinstance(transport, HttpMcpTransport):
        item_lines.extend(["    type: streamable_http", f"    uri: {json.dumps(transport.url)}"])
        if transport.headers:
            item_lines.append("    headers:")
            for k in sorted(transport.headers):
                item_lines.append(f"      {k}: {json.dumps(transport.headers[k])}")
        item_lines.append("    enabled: true")
    else:
        item_lines.extend(["    type: stdio", f"    cmd: {json.dumps(transport.command)}"])
        if transport.args:
            item_lines.append("    args:")
            for arg in transport.args:
                item_lines.append(f"      - {json.dumps(arg)}")
        else:
            item_lines.append("    args: []")
        if transport.env:
            item_lines.append("    envs:")
            for k in sorted(transport.env):
                item_lines.append(f"      {k}: {json.dumps(transport.env[k])}")
        item_lines.append("    enabled: true")
    item = "\n".join(item_lines)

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


def build_json_mcp_entry(spec: dict[str, Any], transport: McpTransport) -> dict[str, Any]:
    if spec["id"] == "opencode":
        if isinstance(transport, HttpMcpTransport):
            out: dict[str, Any] = {"type": "remote", "url": transport.url, "enabled": True}
            if transport.headers:
                out["headers"] = dict(transport.headers)
            return out
        out = {"type": "local", "command": [transport.command, *transport.args], "enabled": True}
        if transport.env:
            out["environment"] = dict(transport.env)
        return out

    if isinstance(transport, HttpMcpTransport):
        out = dict(spec.get("remoteFields") or {})
        if transport.server_type:
            out["type"] = transport.server_type
        out[spec["remoteUrlKey"]] = transport.url
        if transport.headers:
            out["headers"] = dict(transport.headers)
        return out

    out = {}
    if spec["id"] == "vscode":
        out["type"] = "stdio"
    remote_fields = spec.get("remoteFields") or {}
    if "tools" in remote_fields:
        out["tools"] = remote_fields["tools"]
    out["command"] = transport.command
    if transport.args:
        out["args"] = list(transport.args)
    if transport.env:
        out["env"] = dict(transport.env)
    return out


def _is_agent_connected(spec: dict[str, Any], server_name: str) -> bool:
    path = resolve_os_config_path(spec["configPaths"])
    if path is None or not path.exists():
        return False
    fmt = spec["format"]
    if fmt == "json":
        root = _read_json_root(path)
        servers = root.get(spec["configKey"])
        if not isinstance(servers, dict):
            return False
        return _is_json_server_configured(servers.get(server_name))
    raw = path.read_text("utf-8")
    if fmt == "toml":
        return _is_toml_server_configured(raw, server_name)
    return _is_yaml_server_configured(raw, server_name)


def is_agent_id_connected(agent_id: str, server_name: str) -> bool:
    spec = get_mcp_agent_spec(agent_id)
    trimmed = server_name.strip()
    return _is_agent_connected(spec, trimmed) if (spec and trimmed) else False


def has_mcp_server(agent_id: str, server_name: str) -> bool:
    spec = get_mcp_agent_spec(agent_id)
    if spec is None:
        raise ValueError(f"Unknown MCP agent: {agent_id}")
    trimmed = server_name.strip()
    if not trimmed:
        raise ValueError("MCP server name cannot be empty")
    return _is_agent_connected(spec, trimmed)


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


def install_mcp_server(agent_id: str, mcp_config: dict[str, Any]) -> McpInstallResult:
    spec = get_mcp_agent_spec(agent_id)
    if spec is None:
        raise ValueError(f"Unknown MCP agent: {agent_id}")
    parsed_servers = parse_mcp_servers_config(mcp_config)
    path = resolve_os_config_path(spec["configPaths"])
    if path is None:
        raise ValueError(f"Unable to resolve config path for {agent_id}")
    path.parent.mkdir(parents=True, exist_ok=True)
    installed: list[str] = []
    overwritten: list[str] = []
    fmt = spec["format"]
    if fmt == "toml":
        existing = path.read_text("utf-8") if path.exists() else ""
        updated = existing
        for name, transport in parsed_servers:
            installed.append(name)
            if _is_toml_server_configured(existing, name):
                overwritten.append(name)
            updated = upsert_toml_mcp_section(agent_id, updated, name, transport)
        if not path.exists() or updated != existing:
            path.write_text(updated, "utf-8")
        return _build_install_result(agent_id, installed, overwritten)
    if fmt == "yaml":
        existing = path.read_text("utf-8") if path.exists() else ""
        updated = existing
        for name, transport in parsed_servers:
            installed.append(name)
            if _is_yaml_server_configured(existing, name):
                overwritten.append(name)
            updated = upsert_yaml_extension(updated, name, transport)
        if not path.exists() or updated != existing:
            path.write_text(updated, "utf-8")
        return _build_install_result(agent_id, installed, overwritten)

    root = _read_json_root(path)
    servers = root.get(spec["configKey"])
    if not isinstance(servers, dict):
        servers = {}
    changed = not path.exists()
    for name, transport in parsed_servers:
        installed.append(name)
        if name in servers:
            overwritten.append(name)
        target_entry = build_json_mcp_entry(spec, transport)
        if servers.get(name) != target_entry:
            servers[name] = target_entry
            changed = True
    if changed:
        root[spec["configKey"]] = servers
        path.write_text(f"{json.dumps(root, indent=2)}\n", "utf-8")
    return _build_install_result(agent_id, installed, overwritten)


def uninstall_mcp_server(agent_id: str, server_name: str) -> None:
    spec = get_mcp_agent_spec(agent_id)
    if spec is None:
        raise ValueError(f"Unknown MCP agent: {agent_id}")
    trimmed = server_name.strip()
    if not trimmed:
        raise ValueError("MCP server name cannot be empty")
    path = resolve_os_config_path(spec["configPaths"])
    if path is None or not path.exists():
        return
    fmt = spec["format"]
    if fmt == "toml":
        raw = path.read_text("utf-8")
        if trimmed not in raw:
            return
        updated = remove_toml_mcp_section(raw, trimmed)
        final_text = f"{updated}\n" if updated else ""
        if final_text != raw:
            path.write_text(final_text, "utf-8")
        return
    if fmt == "yaml":
        raw = path.read_text("utf-8")
        if trimmed not in raw:
            return
        updated = remove_yaml_extension(raw, trimmed)
        final_text = f"{updated}\n" if updated else ""
        if final_text != raw:
            path.write_text(final_text, "utf-8")
        return
    root = _read_json_root(path)
    servers = root.get(spec["configKey"])
    if isinstance(servers, dict) and trimmed in servers:
        del servers[trimmed]
        path.write_text(f"{json.dumps(root, indent=2)}\n", "utf-8")
