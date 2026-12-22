"""The screen follows the terminal size, and a resize is not read from the shell."""

import os
import shutil
import sys

from mlx_console import terminal


class FakeTty:
    """A stand-in for stdout that says it is a terminal, or says it is not."""

    def __init__(self, tty: bool) -> None:
        self._tty = tty

    def isatty(self) -> bool:
        return self._tty

    def fileno(self) -> int:
        return 1


def test_a_terminal_run_drops_the_two_stale_names(monkeypatch):
    monkeypatch.setattr(sys, "__stdout__", FakeTty(True))
    monkeypatch.setenv("COLUMNS", "240")
    monkeypatch.setenv("LINES", "19")

    assert sorted(terminal.drop_stale_size_env()) == ["COLUMNS", "LINES"]
    assert "COLUMNS" not in os.environ
    assert "LINES" not in os.environ


def test_dropping_them_twice_is_safe(monkeypatch):
    """`main` runs once per process, but a name already gone must not raise."""
    monkeypatch.setattr(sys, "__stdout__", FakeTty(True))
    monkeypatch.delenv("COLUMNS", raising=False)
    monkeypatch.delenv("LINES", raising=False)
    assert terminal.drop_stale_size_env() == []


def test_a_run_without_a_terminal_keeps_them(monkeypatch):
    """With no terminal to ask, these two names are the only size there is."""
    monkeypatch.setattr(sys, "__stdout__", FakeTty(False))
    monkeypatch.setenv("COLUMNS", "240")
    monkeypatch.setenv("LINES", "19")

    assert terminal.drop_stale_size_env() == []
    assert os.environ["COLUMNS"] == "240"
    assert os.environ["LINES"] == "19"


def test_the_size_call_that_textual_uses_asks_the_terminal_after_the_drop(monkeypatch):
    """The reason the names must go.

    `shutil.get_terminal_size()` reads COLUMNS before it asks the terminal, and the
    Textual resize handler calls it. While COLUMNS is set, every resize reports the
    start size; this proves the same call asks the terminal once the name is gone.
    """
    monkeypatch.setattr(sys, "__stdout__", FakeTty(True))
    monkeypatch.setenv("COLUMNS", "240")
    monkeypatch.setenv("LINES", "19")
    monkeypatch.setattr(os, "get_terminal_size", lambda fileno=0: os.terminal_size((120, 40)))

    assert shutil.get_terminal_size().columns == 240  # the stale shell value wins
    terminal.drop_stale_size_env()
    assert shutil.get_terminal_size().columns == 120  # now the terminal answers
