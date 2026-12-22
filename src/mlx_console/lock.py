"""One app at a time. A lock of a PID that is gone is taken over."""

from __future__ import annotations

import os
from collections.abc import Callable
from pathlib import Path

from .procinfo import is_alive as _is_alive


class AlreadyRunning(Exception):
    """Another mlx-console holds the lock."""


def _holder(path: Path) -> int:
    """The PID in the lock file, or 0 when it is missing or not a number."""
    try:
        return int(path.read_text().strip())
    except (OSError, ValueError):
        return 0


def acquire(
    path: Path | str,
    pid: int | None = None,
    is_alive: Callable[[int], bool] = _is_alive,
) -> None:
    """Write our PID into the lock file, or raise AlreadyRunning."""
    path = Path(path)
    pid = pid or os.getpid()
    path.parent.mkdir(parents=True, exist_ok=True)
    holder = _holder(path)
    if holder and holder != pid and is_alive(holder):
        raise AlreadyRunning(f"mlx-console runs already as pid {holder}")
    path.write_text(f"{pid}\n")


def release(path: Path | str, pid: int | None = None) -> None:
    """Remove the lock file when we hold it."""
    path = Path(path)
    if _holder(path) == (pid or os.getpid()):
        path.unlink(missing_ok=True)
