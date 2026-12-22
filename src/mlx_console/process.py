"""Start, log, and stop one model process group."""

from __future__ import annotations

import os
import signal
import subprocess
import sys
import threading
import time
from collections import deque
from collections.abc import Callable, MutableSequence, Sequence
from pathlib import Path
from typing import IO

MAX_LINES = 5000
STOP_TIMEOUT = 3.0
KILL_WAIT = 5.0


def watcher_command(python: str | Path, parent_pid: int, command: Sequence[str]) -> list[str]:
    """The model command, wrapped in the crash-safety watcher."""
    return [
        str(python),
        "-m",
        "mlx_console.watcher",
        "--parent-pid",
        str(parent_pid),
        "--",
        *command,
    ]


def append_to_log(log_path: Path | str, line: str) -> None:
    """Append one line to the log file of a model."""
    log_path = Path(log_path)
    log_path.parent.mkdir(parents=True, exist_ok=True)
    with log_path.open("a") as log:
        log.write(line + "\n")


def group_is_gone(pgid: int) -> bool:
    """True when no process of this group is left."""
    try:
        os.killpg(pgid, 0)
    except (ProcessLookupError, PermissionError):
        # macOS returns EPERM, not ESRCH, when the group is an unreaped zombie;
        # the caller already held permission to signal it, so this is "gone".
        return True
    return False


def popen_waiter(process: subprocess.Popen) -> Callable[[float], bool]:
    """A waiter that reaps one child. True when it ended inside the time."""

    def wait(seconds: float) -> bool:
        try:
            process.wait(timeout=seconds)
        except subprocess.TimeoutExpired:
            return False
        return True

    return wait


def group_waiter(
    pgid: int,
    sleep: Callable[[float], None] = time.sleep,
    interval: float = 0.1,
) -> Callable[[float], bool]:
    """A waiter for a group we cannot reap, for example one from an earlier run."""

    def wait(seconds: float) -> bool:
        waited = 0.0
        while waited < seconds:
            sleep(interval)
            waited += interval
            if group_is_gone(pgid):
                return True
        return False

    return wait


def terminate_group(
    pgid: int,
    wait: Callable[[float], bool],
    timeout: float = STOP_TIMEOUT,
    kill_wait: float = KILL_WAIT,
) -> None:
    """SIGTERM the group, then SIGKILL it when it still runs after `timeout`.

    This is the one stop ladder of the package: the app, the reclaim of an
    earlier run, and the watcher all use it, so the grace time is one number.
    """
    try:
        os.killpg(pgid, signal.SIGTERM)
    except ProcessLookupError:
        return
    if wait(timeout):
        return
    try:
        os.killpg(pgid, signal.SIGKILL)
    except ProcessLookupError:
        return
    wait(kill_wait)


def stop_pid_group(pid: int, timeout: float = STOP_TIMEOUT, sleep: Callable[[float], None] = time.sleep) -> None:
    """Stop the process group of a PID from an earlier run (from the PID file)."""
    try:
        pgid = os.getpgid(pid)
    except ProcessLookupError:
        return
    # kill_wait=0.0: this runs before the screen opens, and the group is not our
    # child, so there is nothing to reap and nothing to wait for.
    terminate_group(pgid, group_waiter(pgid, sleep), timeout=timeout, kill_wait=0.0)


class ModelProcess:
    """One model process group: its output, its PID, and its stop."""

    def __init__(
        self,
        model_id: str,
        command: Sequence[str],
        log_path: Path | str,
        lines: MutableSequence[str] | None = None,
        max_lines: int = MAX_LINES,
        python: str | Path = sys.executable,
        parent_pid: int | None = None,
    ) -> None:
        self.model_id = model_id
        self.command = list(command)
        self.log_path = Path(log_path)
        self.lines: MutableSequence[str] = lines if lines is not None else deque(maxlen=max_lines)
        self.python = str(python)
        self.parent_pid = parent_pid or os.getpid()
        self._process: subprocess.Popen[str] | None = None
        self._reader: threading.Thread | None = None

    def start(self) -> None:
        """Start the model under the watcher, in a new process group."""
        if self._process is not None and self._process.poll() is None:
            return
        self._process = subprocess.Popen(
            watcher_command(self.python, self.parent_pid, self.command),
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
            start_new_session=True,
        )
        self._reader = threading.Thread(target=self._read_output, daemon=True)
        self._reader.start()

    def _open_log(self) -> IO[str] | None:
        """The log file, held open for the life of the reader thread."""
        try:
            self.log_path.parent.mkdir(parents=True, exist_ok=True)
            return self.log_path.open("a", buffering=1)  # line buffered: each line reaches the disk
        except OSError:
            return None

    def _read_output(self) -> None:
        process = self._process
        if process is None or process.stdout is None:
            return
        log = self._open_log()
        try:
            for raw in process.stdout:
                line = raw.rstrip("\n")
                self.lines.append(line)
                if log is None:
                    continue
                try:
                    log.write(line + "\n")
                except OSError:  # the log went away; keep reading the pipe
                    log.close()
                    log = None
        finally:
            if log is not None:
                log.close()

    @property
    def pid(self) -> int | None:
        return self._process.pid if self._process is not None else None

    @property
    def pgid(self) -> int | None:
        if self._process is None:
            return None
        try:
            return os.getpgid(self._process.pid)
        except ProcessLookupError:
            return None

    def poll(self) -> int | None:
        """The exit code, or None while the process runs."""
        return self._process.poll() if self._process is not None else None

    def stop(self, timeout: float = STOP_TIMEOUT) -> None:
        """SIGTERM the group, then SIGKILL it after `timeout` seconds."""
        process = self._process
        if process is None or process.poll() is not None:
            return
        try:
            pgid = os.getpgid(process.pid)
        except ProcessLookupError:
            return
        terminate_group(pgid, popen_waiter(process), timeout=timeout)
