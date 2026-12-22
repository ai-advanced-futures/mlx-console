"""Run a model command and end its process group when mlx-console is gone.

The app starts this module with `start_new_session=True`, so the watcher is the
leader of a new process group and the model command joins that group. One
`killpg` on the group stops both. When the app dies without cleanup, for example
after `kill -9`, the watcher sees that the parent PID is gone and ends the group
itself. This is the guard for anti-goal 1 of the spec.
"""

from __future__ import annotations

import argparse
import os
import signal
import subprocess
import sys
import time

from .procinfo import is_alive
from .process import STOP_TIMEOUT, popen_waiter, terminate_group

POLL_SECONDS = 1.0
KILL_AFTER = STOP_TIMEOUT  # the same grace time the app gives a model


def parent_is_gone(pid: int) -> bool:
    """True when no process with this PID exists."""
    return not is_alive(pid)


def stop_group(pgid: int, child: subprocess.Popen, kill_after: float = KILL_AFTER) -> None:
    """SIGTERM the group, then SIGKILL it after `kill_after` seconds."""
    signal.signal(signal.SIGTERM, signal.SIG_IGN)  # stay alive to send the SIGKILL
    # kill_wait=0.0: the watcher returns right after the SIGKILL and exits, so
    # there is no reason to wait for the reap.
    terminate_group(pgid, popen_waiter(child), timeout=kill_after, kill_wait=0.0)


def _parse(argv: list[str] | None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="mlx_console.watcher")
    parser.add_argument("--parent-pid", type=int, required=True)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    if args.command and args.command[0] == "--":
        args.command = args.command[1:]
    if not args.command:
        parser.error("no command after --")
    return args


def main(argv: list[str] | None = None) -> int:
    args = _parse(argv)
    child = subprocess.Popen(args.command)
    term_at: float | None = None

    def on_term(*_) -> None:
        nonlocal term_at
        if term_at is None:
            term_at = time.monotonic()  # the child got the same group signal

    # Set the handler after the child starts, so the child keeps the default
    # disposition and still stops on a SIGTERM to the group.
    signal.signal(signal.SIGTERM, on_term)

    pgid = os.getpgid(0)
    while True:
        code = child.poll()
        if code is not None:
            return code if code >= 0 else 128 - code
        if term_at is not None and time.monotonic() - term_at > KILL_AFTER:
            child.kill()
            child.wait(timeout=KILL_AFTER)
            return 0
        if parent_is_gone(args.parent_pid):
            stop_group(pgid, child)
            return 0
        time.sleep(POLL_SECONDS)


if __name__ == "__main__":
    sys.exit(main())
