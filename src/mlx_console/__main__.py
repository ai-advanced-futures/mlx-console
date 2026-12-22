"""The `mlx-console` command."""

from __future__ import annotations

import signal
import sys

from . import lock, paths, terminal
from .app import MlxConsoleApp
from .controller import Controller
from .registry import RegistryError, load_registry
from .system import stream_stats


def main() -> int:
    """Read the registry copy, take the lock, run the screen, free the memory."""
    registry_path = paths.registry_path()
    try:
        registry = load_registry(registry_path)
    except RegistryError as exc:
        # A file that is there but wrong gets its own reason: the README tells the
        # owner to edit models.toml by hand, and "no registry" would send them to
        # apply.sh to fix a typo that apply.sh does not touch.
        reason = "no registry: run apply.sh" if not registry_path.exists() else f"bad registry: {exc}"
        print(reason, file=sys.stderr)
        return 1

    paths.ensure_dirs()
    lock_path = paths.lock_file()
    try:
        lock.acquire(lock_path)
    except lock.AlreadyRunning:
        print("already running", file=sys.stderr)
        return 1

    controller = Controller(registry)
    controller.reclaim_orphans()
    app = MlxConsoleApp(controller, stats_source=stream_stats)

    def on_signal(signum, frame):  # the terminal closes, or systemd-style SIGTERM
        app.exit()

    for name in ("SIGTERM", "SIGHUP"):
        signal.signal(getattr(signal, name), on_signal)

    terminal.drop_stale_size_env()  # or every resize redraws at the start size
    try:
        app.run()
    finally:
        controller.stop_all()
        lock.release(lock_path)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
