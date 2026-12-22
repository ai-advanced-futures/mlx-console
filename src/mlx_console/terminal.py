"""Keep the drawn size true to the terminal size."""

from __future__ import annotations

import os
import sys

SIZE_ENV = ("COLUMNS", "LINES")


def drop_stale_size_env() -> list[str]:
    """Remove COLUMNS and LINES, and return the names removed.

    A shell writes these two once, when it starts the command, and never again.
    `shutil.get_terminal_size()` reads them before it asks the terminal, and the
    Textual resize handler calls it, so while they are set every resize reports
    the start size: make the window wider and the panels keep the old width,
    make it narrower and the second panel falls off the screen. Without them the
    same call asks the terminal, which always knows its true size.

    A run whose output is not a terminal cannot ask, so there these two names
    are the only size there is and this leaves them alone.
    """
    if sys.__stdout__ is None or not sys.__stdout__.isatty():
        return []
    removed = [name for name in SIZE_ENV if name in os.environ]
    for name in removed:
        del os.environ[name]
    return removed
