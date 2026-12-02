from __future__ import annotations

import os
import subprocess
import sys
from collections.abc import Callable, Iterable
from pathlib import Path

from ..catalog import get_cli_provider_spec
from ..errors import AgentError
from ..mcp_agents import is_agent_id_connected


def resolve_cli_binary(provider_id: str) -> str | None:
    spec = get_cli_provider_spec(provider_id)
    return resolve_binary(spec["binary"], spec.get("extraDirs") or ())


from .types import (
    AgentProviderCapabilities,
    AgentProviderDescriptor,
    AgentStreamEvent,
    ProviderAuthState,
    ProviderKind,
    QuotaUpdatedEvent,
    detect_quota_exhaustion_snapshot,
    failed_stream_event,
)

CLI_CAPABILITIES = AgentProviderCapabilities(
    supports_resume=True,
    supports_mcp=True,
    supports_model_override=True,
    supports_streaming=True,
    requires_api_key=False,
)


def _expand_tilde(raw: str, home: Path) -> Path:
    return home / raw[2:] if raw.startswith("~/") else Path(raw)


def _is_executable_file(path: Path) -> bool:
    if not path.is_file():
        return False
    if sys.platform == "win32":
        return True
    return os.access(path, os.X_OK)


def resolve_binary(binary_name: str, extra_dirs: Iterable[str] = ()) -> str | None:
    trimmed = binary_name.strip()
    if not trimmed:
        return None
    names = (
        [f"{trimmed}.exe", f"{trimmed}.cmd", trimmed]
        if sys.platform == "win32" and not trimmed.endswith(".exe")
        else [trimmed]
    )
    path_dirs = [Path(p) for p in os.environ.get("PATH", "").split(os.pathsep) if p]
    home = Path.home()
    fallback_dirs = [_expand_tilde(d, home) for d in extra_dirs] + [
        home / ".local/bin",
        home / ".npm-global/bin",
        home / ".cargo/bin",
        home / ".bun/bin",
    ]
    if sys.platform != "win32":
        fallback_dirs.extend([Path("/opt/homebrew/bin"), Path("/usr/local/bin"), Path("/usr/bin")])

    for directory in [*path_dirs, *fallback_dirs]:
        for name in names:
            candidate = directory / name
            if _is_executable_file(candidate):
                return str(candidate)
    return None


def augmented_path_env(binary_path: str | None = None) -> str:
    parts = [p for p in os.environ.get("PATH", "").split(os.pathsep) if p]
    if binary_path:
        parent = str(Path(binary_path).parent)
        if parent and parent not in parts:
            parts.insert(0, parent)
    home = Path.home()
    for rel in (".local/bin", ".npm-global/bin", ".cargo/bin", ".bun/bin"):
        candidate = str(home / rel)
        if candidate not in parts:
            parts.append(candidate)
    if sys.platform != "win32":
        for sys_dir in ("/opt/homebrew/bin", "/usr/local/bin"):
            if sys_dir not in parts:
                parts.append(sys_dir)
    return os.pathsep.join(parts)


def run_probe_command(binary: str, args: list[str], timeout_secs: float = 5.0) -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "PATH": augmented_path_env(binary)}
    return subprocess.run(
        [binary, *args],
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout_secs,
        check=False,
    )


def run_streaming_cli(
    binary: str,
    args: list[str],
    working_dir: str,
    on_line: Callable[[str], None],
    cancelled: Callable[[], bool] | None = None,
) -> None:
    if cancelled is not None and cancelled():
        raise RuntimeError("Turn cancelled before launch")
    Path(working_dir).mkdir(parents=True, exist_ok=True)
    env = {**os.environ, "PATH": augmented_path_env(binary)}
    proc = subprocess.Popen(
        [binary, *args],
        cwd=working_dir,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    assert proc.stdout is not None
    assert proc.stderr is not None
    try:
        for line in proc.stdout:
            if cancelled is not None and cancelled():
                proc.kill()
                proc.wait()
                raise RuntimeError("Stopped by user")
            trimmed = line.strip()
            if trimmed:
                on_line(trimmed)
        code = proc.wait()
        stderr = proc.stderr.read().strip()
        if code != 0:
            raise RuntimeError(stderr or f"Exited with code {code}")
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        proc.stdout.close()
        proc.stderr.close()


def make_cli_descriptor(
    *,
    id: str,
    display_name: str,
    mcp_server_name: str,
    auth_state: ProviderAuthState,
    binary_path: str | None,
    status_detail: str,
    default_model: str,
    install_command: str,
    login_command: str,
) -> AgentProviderDescriptor:
    return AgentProviderDescriptor(
        id=id,
        display_name=display_name,
        kind=ProviderKind.EXTERNAL_CLI,
        auth_state=auth_state,
        binary_path=binary_path,
        mcp_attached=is_agent_id_connected(id, mcp_server_name),
        status_detail=status_detail,
        default_model=default_model,
        install_command=install_command,
        login_command=login_command,
        capabilities=CLI_CAPABILITIES,
    )


def compose_turn_prompt(system_context: str, prompt: str) -> str:
    return f"{system_context}\n\nUser request:\n{prompt}" if system_context.strip() else prompt


def require_cli_binary_for_turn(
    provider_id: str,
    label: str,
    on_event: Callable[[AgentStreamEvent], None],
) -> str:
    binary = resolve_cli_binary(provider_id)
    if binary:
        return binary
    spec = get_cli_provider_spec(provider_id)
    err = AgentError.not_installed(
        provider_id,
        f"{label} is not installed. Run `{spec['installCommand']}` first.",
    )
    on_event(failed_stream_event(err))
    raise err


def fail_cli_turn(
    provider_id: str,
    model_id: str | None,
    error: str,
    on_event: Callable[[AgentStreamEvent], None],
) -> None:
    err = AgentError.from_cli_message(provider_id, error)
    snap = detect_quota_exhaustion_snapshot(provider_id, model_id, "cli_stream", err.message)
    if snap is not None:
        on_event(QuotaUpdatedEvent(quota=snap))
    on_event(failed_stream_event(err))
    raise err


def compact_summary(raw: str, max_len: int = 140) -> str:
    single = " ".join(raw.split())
    return single if len(single) <= max_len else f"{single[: max_len - 3]}..."
