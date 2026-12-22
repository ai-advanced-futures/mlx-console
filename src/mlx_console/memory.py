"""Read the physical footprint of a process group, without sudo.

MLX keeps the model weights in GPU memory, so the resident set size is too low.
`vmmap --summary` reports the same "Physical footprint" that Activity Monitor
shows in its Memory column, and it needs no sudo for the owner's own processes.
"""

from __future__ import annotations

from .procinfo import PS, read_all, run_text

VMMAP = "/usr/bin/vmmap"
SUFFIX_BYTES = {"K": 1024, "M": 1024**2, "G": 1024**3, "T": 1024**4}
MARKER = "Physical footprint:"


def parse_footprint(output: str) -> int:
    """Read the `Physical footprint:` line of `vmmap --summary` and return bytes."""
    for line in output.splitlines():
        line = line.strip()
        if not line.startswith(MARKER):
            continue
        value = line[len(MARKER) :].strip()
        if value and value[-1] in SUFFIX_BYTES:
            return int(float(value[:-1]) * SUFFIX_BYTES[value[-1]])
        return int(float(value))
    raise ValueError("no physical footprint line in the vmmap output")


def footprint_bytes(pid: int) -> int:
    """Physical footprint of one process in bytes. Returns 0 when it cannot be read."""
    output = run_text([VMMAP, "--summary", str(pid)])
    if output is None:
        return 0
    try:
        return parse_footprint(output)
    except ValueError:
        return 0


def group_pids(pgid: int) -> list[int]:
    """Every PID in the process group."""
    output = run_text([PS, "-o", "pid=", "-g", str(pgid)])
    if output is None:
        return []
    return [int(word) for word in output.split() if word.isdigit()]


def group_footprint_bytes(pgid: int) -> int:
    """Physical footprint of the whole process group in bytes.

    One vmmap for each process of the group, all read at the same time: a model
    needs about a second, and the group holds the watcher as well.
    """
    return sum(read_all(footprint_bytes, group_pids(pgid)))
