"""The brain of mlx-console: the state of each slot and the actions on them."""

from __future__ import annotations

import sys
import threading
import time
from collections import deque
from collections.abc import Callable, MutableSequence
from dataclasses import dataclass, field
from datetime import datetime
from enum import StrEnum
from pathlib import Path
from typing import Protocol

from . import paths, pidfile, procinfo, variant
from .commands import build_command
from .health import HEALTH_DEADLINE, check_health, health_url
from .memory import group_footprint_bytes
from .pidfile import PidRecord
from .ports import PortOwner, port_owner
from .procinfo import read_all
from .process import MAX_LINES, ModelProcess, append_to_log, stop_pid_group
from .registry import Registry
from .snapshots import SnapshotMissing, resolve_snapshot


class SlotProcess(Protocol):
    """What the controller needs of a model process. `ModelProcess` is the one
    in the app; the tests pass a stand-in that starts nothing."""

    @property
    def pid(self) -> int | None: ...

    @property
    def pgid(self) -> int | None: ...

    def start(self) -> None: ...

    def poll(self) -> int | None: ...

    def stop(self) -> None: ...


class SlotState(StrEnum):
    STOPPED = "stopped"
    LOADING = "loading"
    UP = "up"
    CRASHED = "crashed"


@dataclass
class SlotView:
    """What the screen needs to draw one panel."""

    slot: str
    model_id: str
    state: SlotState
    message: str
    tailnet_port: int
    footprint_bytes: int
    lines: list[str]


@dataclass
class _SlotRuntime:
    slot_id: str
    model_id: str
    state: SlotState = SlotState.STOPPED
    message: str = ""
    process: SlotProcess | None = None
    started_at: float = 0.0
    stopping: bool = False
    lines: MutableSequence[str] = field(default_factory=lambda: deque(maxlen=MAX_LINES))
    footprint_bytes: int = 0  # the last vmmap read; views() reuses it when with_footprint=False [inferred]


def separator_line(when: datetime | None = None) -> str:
    """The line that the panel shows when a slot starts again."""
    when = when or datetime.now()
    return f"── start {when:%H:%M:%S} ──"


def default_process_factory(model_id: str, command: list[str], lines: MutableSequence[str]) -> ModelProcess:
    return ModelProcess(
        model_id=model_id,
        command=command,
        log_path=paths.log_file(model_id),
        lines=lines,
    )


class Controller:
    """Start, watch, and stop the model of each slot."""

    def __init__(
        self,
        registry: Registry,
        *,
        process_factory: Callable[[str, list[str], MutableSequence[str]], SlotProcess] = default_process_factory,
        resolve: Callable[[str, str], Path] = resolve_snapshot,
        port_check: Callable[[int], PortOwner | None] = port_owner,
        health: Callable[[str], bool] = check_health,
        footprint: Callable[[int], int] = group_footprint_bytes,
        pid_path: Path | None = None,
        variant_path: Path | None = None,
        log_path: Callable[[str], Path] = paths.log_file,
        now: Callable[[], float] = time.monotonic,
    ) -> None:
        self._registry = registry
        self._venv_bin = Path(sys.executable).parent
        self._process_factory = process_factory
        self._resolve = resolve
        self._port_check = port_check
        self._health = health
        self._footprint = footprint
        self._pid_path = pid_path or paths.pid_file()
        self._variant_path = variant_path or paths.variant_file()
        self._log_path = log_path
        self._now = now
        self._lock = threading.RLock()  # any call that can take longer than one tick runs with the lock released [inferred]
        self._slots: dict[str, _SlotRuntime] = {}
        saved = variant.read_variants(self._variant_path)  # every slot keeps its own last model
        for slot_id, slot in registry.slots.items():
            model_id = saved.get(slot_id, "")
            self._slots[slot_id] = _SlotRuntime(
                slot_id=slot_id,
                model_id=model_id if model_id in slot.models else slot.default,
            )

    def views(self, *, with_footprint: bool = True, line_limit: int | None = None) -> list[SlotView]:
        """One view for each slot, in registry order (decision first).

        `line_limit` is how many of the newest log lines the caller draws; the
        cut happens here, so the whole buffer is never copied out.
        """
        pending: list[tuple[str, int]] = []
        with self._lock:
            for slot in self._slots.values():
                if slot.process is not None and slot.state in (SlotState.LOADING, SlotState.UP):
                    if with_footprint:
                        pgid = slot.process.pgid
                        if pgid:
                            pending.append((slot.slot_id, pgid))
                else:
                    slot.footprint_bytes = 0
        # One vmmap pass for each live slot, all at the same time: read one after the
        # other they would fill the whole footprint interval. [inferred]
        fresh = dict(zip(
            (slot_id for slot_id, _ in pending),
            read_all(self._footprint, [pgid for _, pgid in pending]),
        ))
        with self._lock:
            for slot_id, footprint_bytes in fresh.items():
                slot = self._slots[slot_id]
                if slot.state in (SlotState.LOADING, SlotState.UP):  # a stop during the read drops the value [inferred]
                    slot.footprint_bytes = footprint_bytes
            result = []
            for slot in self._slots.values():
                model = self._registry.models[slot.model_id]
                result.append(
                    SlotView(
                        slot=slot.slot_id,
                        model_id=slot.model_id,
                        state=slot.state,
                        message=slot.message,
                        tailnet_port=model.tailnet_port,
                        footprint_bytes=slot.footprint_bytes,
                        lines=list(deque(slot.lines, maxlen=line_limit)) if line_limit else list(slot.lines),
                    )
                )
            return result

    def _note(self, slot: _SlotRuntime, model_id: str, line: str) -> None:
        """Write one line of our own into the panel body and the model log.

        The panel body wraps and scrolls, so a line here is readable at any
        width, and the log keeps it after the app closes.
        """
        slot.lines.append(line)
        try:
            append_to_log(self._log_path(model_id), line)
        except OSError:  # the log folder went away; the panel still has the line
            pass

    def start_slot(self, slot_id: str) -> None:
        """Start the model of this slot, if the port is free and the snapshot is there."""
        with self._lock:
            slot = self._slots[slot_id]
            if slot.state in (SlotState.LOADING, SlotState.UP):
                return
            model = self._registry.models[slot.model_id]

            owner = self._port_check(model.local_port)
            if owner is not None:
                slot.state = SlotState.STOPPED
                # The title is one row that does not wrap, so the pid comes before the
                # command: a narrow screen then still shows which process to look at.
                # The panel body wraps and the log keeps the whole line, so the command
                # survives a cut title. [inferred]
                slot.message = f"port {model.local_port} busy: pid {owner.pid} {owner.command}".rstrip()
                self._note(slot, model.model_id, slot.message)
                return

            try:
                snapshot = self._resolve(model.hf_repo, model.revision)
            except SnapshotMissing:
                slot.state = SlotState.STOPPED
                slot.message = "not downloaded: run apply.sh"
                return

            if slot.lines:
                self._note(slot, model.model_id, separator_line())

            process = self._process_factory(
                model.model_id,
                build_command(model, snapshot, self._venv_bin),
                slot.lines,
            )
            process.start()
            slot.process = process
            slot.state = SlotState.LOADING
            slot.message = ""
            slot.started_at = self._now()
            pidfile.upsert(
                self._pid_path,
                PidRecord(
                    slot=slot_id,
                    model_id=model.model_id,
                    pid=process.pid or 0,
                    started_at=datetime.now().isoformat(timespec="seconds"),
                ),
            )

    def stop_slot(self, slot_id: str) -> None:
        """Stop the model of this slot and drop its PID record.

        A stopped slot holds no process: every caller can rely on that, so none
        of them has to clear the field itself.
        """
        with self._lock:
            slot = self._slots[slot_id]
            if slot.process is None and slot.state is SlotState.STOPPED:
                return
            if slot.process is not None:
                slot.stopping = True
                slot.process.stop()
                slot.stopping = False
            pidfile.remove_slot(self._pid_path, slot_id)
            slot.state = SlotState.STOPPED
            slot.message = ""
            slot.process = None
            slot.started_at = 0.0

    def toggle_slot(self, slot_id: str) -> None:
        """`s`: stop a loading or running slot, start a stopped or crashed one."""
        with self._lock:
            if self._slots[slot_id].state in (SlotState.LOADING, SlotState.UP):
                self.stop_slot(slot_id)
            else:
                self.start_slot(slot_id)

    def start_all(self) -> None:
        """Start every slot at once (the app does this at start)."""
        with self._lock:
            for slot_id in list(self._slots):
                self.start_slot(slot_id)

    def poll(self) -> None:
        """Called once each second: read exits and health answers.

        Runs the health check and the deadline `process.stop()` with the lock released,
        then writes back only to a slot still `LOADING` on the same process, since a
        stop or a variant switch can land while the slow call runs.
        """
        pending: list[tuple[str, SlotProcess, str]] = []
        with self._lock:
            for slot in self._slots.values():
                process = slot.process
                if process is None:
                    continue
                code = process.poll()
                if code is not None:
                    if slot.state in (SlotState.LOADING, SlotState.UP) and not slot.stopping:
                        slot.state = SlotState.CRASHED
                        slot.message = f"exit code {code}"
                        pidfile.remove_slot(self._pid_path, slot.slot_id)
                    continue
                if slot.state is not SlotState.LOADING:
                    continue
                model = self._registry.models[slot.model_id]
                pending.append((slot.slot_id, process, health_url(model.runtime, model.local_port)))

        answers = read_all(self._health, [url for _, _, url in pending])
        for (slot_id, process, _), healthy in zip(pending, answers):
            overdue = False
            with self._lock:
                slot = self._slots.get(slot_id)
                if slot is None or slot.state is not SlotState.LOADING or slot.process is not process:
                    continue
                if healthy:
                    slot.state = SlotState.UP
                    slot.message = ""
                    continue
                overdue = self._now() - slot.started_at > HEALTH_DEADLINE
                if overdue:
                    slot.stopping = True
            if not overdue:
                continue
            process.stop()
            with self._lock:
                slot = self._slots.get(slot_id)
                if slot is not None and slot.state is SlotState.LOADING and slot.process is process:
                    slot.stopping = False
                    pidfile.remove_slot(self._pid_path, slot_id)
                    slot.state = SlotState.CRASHED
                    slot.message = "no health response"

    def _variant_slot(self) -> str | None:
        """The one slot that has more than one model, which is what `v` switches."""
        return next((name for name, slot in self._registry.slots.items() if len(slot.models) > 1), None)

    def variant_choices(self) -> list[str]:
        """The models that `v` steps through, in switch order. The key bar reads this,
        so a rename in models.toml cannot leave the screen with the old name."""
        slot_id = self._variant_slot()
        return list(self._registry.slots[slot_id].models) if slot_id else []

    def switch_variant(self) -> None:
        """`v`: stop this variant, save the other one, and start it. The switch is
        global: it takes the one slot that has more than one model."""
        with self._lock:
            slot_id = self._variant_slot()
            if slot_id is None:
                return
            slot = self._slots[slot_id]
            choices = self._registry.slots[slot_id].models
            other = choices[(choices.index(slot.model_id) + 1) % len(choices)]
            self.stop_slot(slot_id)
            slot.model_id = other
            variant.write_variant(self._variant_path, slot_id, other)
            self.start_slot(slot_id)

    def stop_all(self) -> None:
        """`q`, ctrl+c, SIGTERM, SIGHUP: stop every slot and free the memory."""
        with self._lock:
            for slot_id in list(self._slots):
                self.stop_slot(slot_id)

    def reclaim_orphans(
        self,
        stop: Callable[[int], None] = stop_pid_group,
        is_alive: Callable[[int], bool] = procinfo.is_alive,
        command_line: Callable[[int], str | None] = procinfo.command_line,
    ) -> list[PidRecord]:
        """Stop the model processes that the PID file names from an earlier run."""
        return pidfile.reclaim(
            self._pid_path,
            self._registry,
            stop=stop,
            is_alive=is_alive,
            command_line=command_line,
        )
