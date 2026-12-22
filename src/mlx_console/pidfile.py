"""The PID file: one record for each running slot.

The app stops a leftover process only when the PID file names it and its command
line matches a registry model. It never stops a process it does not own.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import asdict, dataclass
from pathlib import Path

from . import procinfo
from .jsonfile import read_json, write_json
from .registry import Model, Registry
from .snapshots import repo_folder_name


@dataclass(frozen=True)
class PidRecord:
    slot: str
    model_id: str
    pid: int
    started_at: str


def read_records(path: Path | str) -> list[PidRecord]:
    """Every record in the file. A missing or broken file reads as no records."""
    raw = read_json(path, [])
    records = []
    for item in raw if isinstance(raw, list) else []:
        try:
            records.append(
                PidRecord(
                    slot=str(item["slot"]),
                    model_id=str(item["model_id"]),
                    pid=int(item["pid"]),
                    started_at=str(item["started_at"]),
                )
            )
        except (KeyError, TypeError, ValueError):
            continue
    return records


def write_records(path: Path | str, records: list[PidRecord]) -> None:
    """Replace the file with these records."""
    write_json(path, [asdict(record) for record in records])


def upsert(path: Path | str, record: PidRecord) -> None:
    """Add the record, and replace an older record of the same slot."""
    others = [item for item in read_records(path) if item.slot != record.slot]
    write_records(path, [*others, record])


def remove_slot(path: Path | str, slot: str) -> None:
    """Drop the record of this slot."""
    write_records(path, [item for item in read_records(path) if item.slot != slot])


def matches_model(cmdline: str, model: Model) -> bool:
    """True when this command line serves this registry model."""
    return repo_folder_name(model.hf_repo) in cmdline


def reclaim(
    path: Path | str,
    registry: Registry,
    stop: Callable[[int], None],
    is_alive: Callable[[int], bool] = procinfo.is_alive,
    command_line: Callable[[int], str | None] = procinfo.command_line,
) -> list[PidRecord]:
    """Stop the leftovers that this file names, then clear the file.

    A PID that is gone, or whose command line does not match its registry model,
    is dropped without a signal.
    """
    stopped: list[PidRecord] = []
    for record in read_records(path):
        model = registry.models.get(record.model_id)
        if model is None or not is_alive(record.pid):
            continue
        if not matches_model(command_line(record.pid) or "", model):
            continue
        stop(record.pid)
        stopped.append(record)
    write_records(path, [])
    return stopped
