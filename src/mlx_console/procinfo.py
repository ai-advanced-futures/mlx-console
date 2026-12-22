"""Facts about a process: is it alive, and what is its command line."""

from __future__ import annotations

import os
import subprocess
from collections.abc import Callable, Sequence
from concurrent.futures import ThreadPoolExecutor

PS = "/bin/ps"
RUN_TIMEOUT = 10.0


def read_all[T, R](read: Callable[[T], R], items: Sequence[T]) -> list[R]:
    """Run one read for each item at the same time, and keep the item order.

    Every read here waits for something outside: vmmap needs about a second for a
    model, and a health check waits up to its timeout. The reads do not touch each
    other, so one pass costs the slowest read instead of the sum of them.
    """
    if len(items) < 2:
        return [read(item) for item in items]
    with ThreadPoolExecutor(max_workers=len(items)) as pool:
        return list(pool.map(read, items))


def run_text(command: Sequence[str], timeout: float = RUN_TIMEOUT) -> str | None:
    """Run a read-only command and return its output, or None when it fails.

    Every reader in this package (ps, lsof, vmmap) shares this deadline and this
    rule: a missing tool, a timeout, or a non-zero exit all read as "no answer".
    """
    try:
        result = subprocess.run(list(command), capture_output=True, text=True, timeout=timeout)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return result.stdout if result.returncode == 0 else None


def is_alive(pid: int) -> bool:
    """True when a process with this PID exists."""
    if pid <= 0:
        return False
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def command_line(pid: int) -> str | None:
    """The full command line of the process, or None when it is gone."""
    output = run_text([PS, "-o", "command=", "-p", str(pid)])
    line = (output or "").strip()
    return line or None
