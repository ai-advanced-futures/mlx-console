"""Find the process that listens on a local port."""

from __future__ import annotations

from dataclasses import dataclass

from .procinfo import command_line, run_text

LSOF = "/usr/sbin/lsof"


@dataclass(frozen=True)
class PortOwner:
    pid: int
    command: str


def parse_lsof_pid(output: str) -> int | None:
    """Read the PID from `lsof -F pc` output."""
    for line in output.splitlines():
        if line.startswith("p") and line[1:].isdigit():
            return int(line[1:])
    return None


def listening_pid(port: int) -> int | None:
    """The PID that listens on this port, on any address. The check is per port, not per address, because a wildcard bind on all interfaces also blocks a 127.0.0.1 bind. [inferred]"""
    # lsof exits non-zero when nothing matches, so run_text returning None and an
    # empty listing both mean "the port is free".
    return parse_lsof_pid(run_text([LSOF, "-nP", f"-iTCP:{port}", "-sTCP:LISTEN", "-F", "pc"]) or "")


def port_owner(port: int) -> PortOwner | None:
    """The process that listens on this port, with its command line, or None."""
    pid = listening_pid(port)
    if pid is None:
        return None
    return PortOwner(pid=pid, command=command_line(pid) or "")
