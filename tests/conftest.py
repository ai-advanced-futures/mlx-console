"""Shared test helpers. No test starts a real model server."""

import os
import subprocess
import time
from pathlib import Path

import pytest
from helpers import APPLY, FAKE_SERVER, MAC

LIB_TIMEOUT = 180.0


@pytest.fixture(scope="session")
def fake_server() -> Path:
    """The path of the fake model server script."""
    return FAKE_SERVER


@pytest.fixture
def wait_for():
    """Wait until a check is true. Returns True when it became true in time."""

    def _wait_for(check, timeout: float = 10.0, interval: float = 0.1) -> bool:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if check():
                return True
            time.sleep(interval)
        return False

    return _wait_for


@pytest.fixture
def spawn():
    """Start a child process, and end it when the test is over, whatever it did."""
    started: list[subprocess.Popen] = []

    def _spawn(command, **kwargs) -> subprocess.Popen:
        process = subprocess.Popen(command, start_new_session=True, **kwargs)
        started.append(process)
        return process

    yield _spawn
    for process in started:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=10)


@pytest.fixture
def child_pid(wait_for):
    """Wait for the PID that the fake model server writes, and read it."""

    def _child_pid(pid_file: Path) -> int:
        assert wait_for(lambda: pid_file.exists() and pid_file.read_text().strip())
        return int(pid_file.read_text().strip())

    return _child_pid


@pytest.fixture
def base_env():
    """The environment of an apply.sh run, with every state folder in tmp_path."""

    def _base_env(tmp_path: Path, **extra) -> dict[str, str]:
        return {
            **os.environ,
            "MLX_CONSOLE_STATE_DIR": str(tmp_path / "state"),
            "MLX_CONSOLE_BIN_DIR": str(tmp_path / "bin"),
            "MLX_CONSOLE_VENV": str(tmp_path / "venv"),
            **{name: str(value) for name, value in extra.items()},
        }

    return _base_env


def _lib_runner(script: Path, lib_var: str):
    """Run one snippet against a script sourced in library mode.

    The script guards its `main` call with this flag.
    """

    def _run(snippet: str, env: dict[str, str]) -> subprocess.CompletedProcess:
        text = f'{lib_var}=1 source "{script}"\n{snippet}\n'
        return subprocess.run(
            ["bash", "-c", text],
            capture_output=True,
            text=True,
            env=env,
            cwd=str(MAC),
            timeout=LIB_TIMEOUT,
        )

    return _run


@pytest.fixture
def run_lib():
    """Source apply.sh in library mode and run one snippet. It never applies."""
    return _lib_runner(APPLY, "APPLY_SH_LIB")


@pytest.fixture
def run_apply():
    """Run the real apply.sh. The tests only ever pass --check."""

    def _run_apply(*arguments: str, env: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        return subprocess.run(
            [str(APPLY), *arguments],
            capture_output=True,
            text=True,
            env=env,
            cwd=str(MAC),
            timeout=300,
        )

    return _run_apply


@pytest.fixture
def make_stub():
    """Write an executable bash stand-in for an outside command."""

    def _make_stub(bin_dir: Path, name: str, body: str) -> Path:
        bin_dir.mkdir(parents=True, exist_ok=True)
        path = bin_dir / name
        path.write_text("#!/usr/bin/env bash\n" + body)
        path.chmod(0o755)
        return path

    return _make_stub
