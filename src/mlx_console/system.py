"""Read CPU, GPU, memory, and temperature from `macmon pipe`."""

from __future__ import annotations

import json
import subprocess
from collections.abc import Iterator, Sequence
from dataclasses import dataclass

MACMON_COMMAND = ("macmon", "pipe", "-s", "0", "-i", "1000")


@dataclass(frozen=True)
class SystemStats:
    mem_used_bytes: int
    mem_total_bytes: int
    gpu_pct: float
    cpu_pct: float
    temp_c: int


def parse_macmon_line(line: str) -> SystemStats:
    """Turn one `macmon pipe` JSON line into SystemStats. Raises ValueError on bad input.

    The builder decided that `cpu_pct` means the whole-machine CPU use: `cpu_usage_pct`
    when macmon reports it, otherwise the higher of `ecpu_usage` and `pcpu_usage` as the
    closest estimate when that field is absent. [inferred]
    """
    try:
        data = json.loads(line)
        memory = data["memory"]
        temp = data["temp"]
        cpu = data.get("cpu_usage_pct")
        if cpu is None:
            cpu = max(data["ecpu_usage"][1], data["pcpu_usage"][1])
        return SystemStats(
            mem_used_bytes=int(memory["ram_usage"]),
            mem_total_bytes=int(memory["ram_total"]),
            gpu_pct=float(data["gpu_usage"][1]) * 100.0,
            cpu_pct=float(cpu) * 100.0,
            temp_c=round(max(float(temp["cpu_temp_avg"]), float(temp["gpu_temp_avg"]))),
        )
    except (json.JSONDecodeError, KeyError, IndexError, TypeError) as exc:
        raise ValueError(f"not a macmon line: {exc}") from exc


def stream_stats(command: Sequence[str] = MACMON_COMMAND) -> Iterator[SystemStats]:
    """Run `macmon pipe` and yield one SystemStats for each line. Bad lines are dropped."""
    process = subprocess.Popen(
        list(command),
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        bufsize=1,
    )
    try:
        assert process.stdout is not None
        for line in process.stdout:
            line = line.strip()
            if not line:
                continue
            try:
                yield parse_macmon_line(line)
            except ValueError:
                continue
    finally:
        process.terminate()
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            process.kill()
