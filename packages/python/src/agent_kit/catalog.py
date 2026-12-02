from __future__ import annotations

import json
import os
import sys
from functools import lru_cache
from importlib.resources import files
from pathlib import Path
from typing import Any


@lru_cache(maxsize=1)
def load_catalog() -> dict[str, Any]:
    raw = files("agent_kit").joinpath("catalog.json").read_text(encoding="utf-8")
    data = json.loads(raw)
    if not isinstance(data, dict):
        raise RuntimeError("Invalid catalog.json payload")
    return data


def mcp_agents_specs() -> list[dict[str, Any]]:
    return list(load_catalog()["mcpAgents"])


def get_mcp_agent_spec(agent_id: str) -> dict[str, Any] | None:
    return next((s for s in load_catalog()["mcpAgents"] if s["id"] == agent_id), None)


def http_providers_specs() -> list[dict[str, Any]]:
    return list(load_catalog()["httpProviders"])


def get_http_provider_spec(provider_id: str) -> dict[str, Any]:
    spec = next((s for s in load_catalog()["httpProviders"] if s["id"] == provider_id), None)
    if spec is None:
        raise KeyError(f"Unknown HTTP provider in catalog: {provider_id}")
    return spec


def get_cli_provider_spec(provider_id: str) -> dict[str, Any]:
    spec = next((s for s in load_catalog()["cliProviders"] if s["id"] == provider_id), None)
    if spec is None:
        raise KeyError(f"Unknown CLI provider in catalog: {provider_id}")
    return spec


def _xdg_config_home(home: Path) -> Path:
    custom = os.environ.get("XDG_CONFIG_HOME", "").strip()
    return Path(custom) if custom else home / ".config"


def resolve_path_template(tpl: dict[str, Any], home: Path | None = None) -> Path | None:
    h = home or Path.home()
    env_var = tpl.get("envVar")
    root: Path | None = None
    if isinstance(env_var, str) and env_var:
        val = os.environ.get(env_var, "").strip()
        if val:
            root = Path(val)
        elif isinstance(tpl.get("defaultRel"), str) and tpl["defaultRel"]:
            root = h / tpl["defaultRel"]
        else:
            return None
    else:
        base = tpl.get("base")
        if base == "home":
            root = h
        elif base == "appdata":
            appdata = os.environ.get("APPDATA", "").strip()
            if not appdata:
                return None
            root = Path(appdata)
        else:
            root = _xdg_config_home(h)
    rel = tpl.get("path")
    return root / rel if isinstance(rel, str) and rel else root


def resolve_os_config_path(paths: dict[str, Any], home: Path | None = None) -> Path | None:
    if sys.platform == "darwin":
        tpl = paths["macos"]
    elif sys.platform == "win32":
        tpl = paths["windows"]
    else:
        tpl = paths["linux"]
    return resolve_path_template(tpl, home)
