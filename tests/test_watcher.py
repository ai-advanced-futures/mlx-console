"""The watcher ends the model process group when the app is gone."""

import os
import subprocess
import sys

import pytest

from mlx_console.procinfo import is_alive
from mlx_console.process import watcher_command
from mlx_console.watcher import parent_is_gone


@pytest.fixture
def watched_child(fake_server, spawn):
    """Start a watcher with a fake model under it, and its own parent to kill.

    Returns `(parent, watcher)`. The `spawn` fixture ends both afterwards.
    """

    def _start(pid_file, *extra):
        parent = spawn([sys.executable, "-c", "import time; time.sleep(60)"])
        watcher = spawn(
            watcher_command(
                sys.executable,
                parent.pid,
                [sys.executable, str(fake_server), "--pid-file", str(pid_file), *extra],
            )
        )
        return parent, watcher

    return _start


def test_parent_is_gone_reads_a_live_and_a_dead_pid():
    assert parent_is_gone(os.getpid()) is False
    assert parent_is_gone(2**22) is True


def test_the_child_stops_when_the_parent_pid_is_gone(tmp_path, watched_child, wait_for, child_pid):
    parent, watcher = watched_child(tmp_path / "child.pid")
    pid = child_pid(tmp_path / "child.pid")
    assert is_alive(pid)

    parent.kill()
    parent.wait(timeout=10)

    assert wait_for(lambda: not is_alive(pid), timeout=15)
    assert watcher.wait(timeout=15) == 0


def test_a_child_that_ignores_sigterm_is_killed(tmp_path, watched_child, wait_for, child_pid):
    parent, _ = watched_child(tmp_path / "child.pid", "--ignore-term")
    pid = child_pid(tmp_path / "child.pid")
    parent.kill()
    parent.wait(timeout=10)
    assert wait_for(lambda: not is_alive(pid), timeout=20)


def test_the_watcher_returns_the_exit_code_of_the_child(fake_server):
    watcher = subprocess.run(
        watcher_command(
            sys.executable,
            os.getpid(),
            [sys.executable, str(fake_server), "--exit-code", "7"],
        ),
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert watcher.returncode == 7
    assert "ready on 127.0.0.1:0 line 0" in watcher.stdout
