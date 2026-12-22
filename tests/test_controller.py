"""The controller owns the state of each slot."""

from datetime import datetime
from pathlib import Path

from helpers import REPO_REGISTRY
from mlx_console.controller import Controller, SlotState, separator_line
from mlx_console.pidfile import read_records
from mlx_console.ports import PortOwner
from mlx_console.registry import load_registry
from mlx_console.snapshots import SnapshotMissing


class FakeProcess:
    """A stand-in for ModelProcess. It starts nothing."""

    def __init__(self, model_id, command, lines):
        self.model_id = model_id
        self.command = command
        self.lines = lines
        self.starts = 0
        self.stops = 0
        self.exit_code = None
        self.pid = 4242
        self.pgid = 4242

    def start(self):
        self.starts += 1
        self.lines.append(f"ready on 127.0.0.1 for {self.model_id}")

    def poll(self):
        return self.exit_code

    def stop(self, timeout=3.0):
        self.stops += 1
        self.exit_code = 0


def log_file(tmp_path, model_id):
    """Where `make_controller` writes its notes. A test controller must never write
    into the real log folder of the owner. [inferred]"""
    return tmp_path / "logs" / f"{model_id}.log"


def make_controller(tmp_path, **overrides):
    """A controller with fake processes and no real snapshot, port, or health call."""
    made: list[FakeProcess] = []

    def factory(model_id, command, lines):
        process = FakeProcess(model_id, command, lines)
        made.append(process)
        return process

    clock = {"t": 100.0}
    options = dict(
        process_factory=factory,
        resolve=lambda repo, revision: Path("/cache") / repo.replace("/", "--") / revision,
        port_check=lambda port: None,
        health=lambda url: True,
        footprint=lambda pgid: 30 * 1024**3,
        pid_path=tmp_path / "pids.json",
        variant_path=tmp_path / "state.json",
        log_path=lambda model_id: log_file(tmp_path, model_id),
        now=lambda: clock["t"],
    )
    options.update(overrides)
    controller = Controller(load_registry(REPO_REGISTRY), **options)
    return controller, made, clock


def test_the_separator_has_the_time_of_the_restart():
    assert separator_line(datetime(2026, 10, 24, 10, 42, 19)) == "── start 10:42:19 ──"


def test_both_slots_start_stopped_with_the_default_models(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    views = controller.views()
    assert [view.slot for view in views] == ["decision", "chat"]
    assert [view.model_id for view in views] == ["clef", "qwen-chat"]
    assert all(view.state is SlotState.STOPPED for view in views)
    assert made == []


def test_a_saved_variant_becomes_the_decision_model(tmp_path):
    (tmp_path / "state.json").write_text('{"slots": {"decision": "clef-flash"}}')
    controller, _, _ = make_controller(tmp_path)
    assert controller.views()[0].model_id == "clef-flash"


def test_start_slot_runs_the_model_and_writes_the_pid_record(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    controller.start_slot("decision")
    view = controller.views()[0]
    assert view.state is SlotState.LOADING
    assert view.tailnet_port == 8443
    assert view.footprint_bytes == 30 * 1024**3
    assert made[0].starts == 1
    assert made[0].command[0].endswith("/python")
    assert "--port" in made[0].command
    records = read_records(tmp_path / "pids.json")
    assert [(record.slot, record.model_id, record.pid) for record in records] == [("decision", "clef", 4242)]


def test_a_busy_port_keeps_the_slot_stopped_and_names_the_process(tmp_path):
    controller, made, _ = make_controller(
        tmp_path,
        port_check=lambda port: PortOwner(pid=777, command="/usr/bin/python3 other_server.py"),
    )
    controller.start_slot("chat")
    view = controller.views()[1]
    assert view.state is SlotState.STOPPED
    assert "777" in view.message
    assert "other_server.py" in view.message
    assert made == []
    assert read_records(tmp_path / "pids.json") == []


def test_a_missing_snapshot_keeps_the_slot_stopped(tmp_path):
    def missing(repo, revision):
        raise SnapshotMissing(f"{repo} is not in the cache")

    controller, made, _ = make_controller(tmp_path, resolve=missing)
    controller.start_slot("chat")
    view = controller.views()[1]
    assert view.state is SlotState.STOPPED
    assert view.message == "not downloaded: run apply.sh"
    assert made == []


def test_stop_slot_stops_the_process_and_drops_the_record(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    controller.start_slot("decision")
    controller.stop_slot("decision")
    assert made[0].stops == 1
    assert controller.views()[0].state is SlotState.STOPPED
    assert read_records(tmp_path / "pids.json") == []


def test_toggle_stops_a_running_slot_and_starts_a_stopped_one(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    controller.toggle_slot("decision")
    assert controller.views()[0].state is SlotState.LOADING
    controller.toggle_slot("decision")
    assert controller.views()[0].state is SlotState.STOPPED
    controller.toggle_slot("decision")
    assert controller.views()[0].state is SlotState.LOADING
    assert len(made) == 2  # one process for each start
    assert any(line.startswith("── start ") for line in made[1].lines)  # the separator, old lines kept


def test_start_all_starts_every_slot(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    controller.start_all()
    assert [view.state for view in controller.views()] == [SlotState.LOADING, SlotState.LOADING]
    assert len(made) == 2


def test_a_healthy_slot_becomes_up(tmp_path):
    controller, _, _ = make_controller(tmp_path)
    controller.start_slot("decision")
    controller.poll()
    assert controller.views()[0].state is SlotState.UP


def test_a_failing_health_check_after_up_keeps_the_slot_up(tmp_path):
    answers = iter([True, False, False])
    controller, _, _ = make_controller(tmp_path, health=lambda url: next(answers))
    controller.start_slot("decision")
    controller.poll()
    assert controller.views()[0].state is SlotState.UP
    controller.poll()
    assert controller.views()[0].state is SlotState.UP


def test_an_exit_that_we_did_not_ask_for_is_a_crash(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    controller.start_slot("decision")
    controller.poll()
    made[0].exit_code = 9
    controller.poll()
    view = controller.views()[0]
    assert view.state is SlotState.CRASHED
    assert view.message == "exit code 9"
    assert read_records(tmp_path / "pids.json") == []


def test_no_health_answer_before_the_deadline_is_a_crash(tmp_path):
    controller, made, clock = make_controller(tmp_path, health=lambda url: False)
    controller.start_slot("decision")
    controller.poll()
    assert controller.views()[0].state is SlotState.LOADING
    clock["t"] += 301.0
    controller.poll()
    view = controller.views()[0]
    assert view.state is SlotState.CRASHED
    assert view.message == "no health response"
    assert made[0].stops == 1


def test_a_crashed_slot_is_not_started_again_by_poll(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    controller.start_slot("decision")
    controller.poll()
    made[0].exit_code = 1
    controller.poll()
    controller.poll()
    assert len(made) == 1
    assert controller.views()[0].state is SlotState.CRASHED


def test_the_variant_key_swaps_clef_and_keeps_the_chat_model(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    controller.start_all()
    controller.poll()
    chat_process = made[1]

    controller.switch_variant()
    views = controller.views()
    assert views[0].model_id == "clef-flash"
    assert views[0].state is SlotState.LOADING
    assert views[0].tailnet_port == 8444
    assert made[0].stops == 1  # the old variant stopped
    assert chat_process.stops == 0  # the chat model kept running
    assert (tmp_path / "state.json").read_text().count("clef-flash") == 1

    controller.switch_variant()
    assert controller.views()[0].model_id == "clef"


def test_the_variant_key_works_on_a_stopped_slot(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    controller.switch_variant()
    views = controller.views()
    assert views[0].model_id == "clef-flash"
    assert views[0].state is SlotState.LOADING
    assert len(made) == 1


def test_stop_all_stops_every_slot_and_clears_the_pid_file(tmp_path):
    controller, made, _ = make_controller(tmp_path)
    controller.start_all()
    controller.stop_all()
    assert all(process.stops == 1 for process in made)
    assert [view.state for view in controller.views()] == [SlotState.STOPPED, SlotState.STOPPED]
    assert read_records(tmp_path / "pids.json") == []


def test_reclaim_orphans_stops_a_leftover_from_an_earlier_run(tmp_path):
    from mlx_console.pidfile import PidRecord, write_records

    controller, _, _ = make_controller(tmp_path)
    write_records(tmp_path / "pids.json", [PidRecord("decision", "clef", 555, "t")])
    stopped: list[int] = []
    reclaimed = controller.reclaim_orphans(
        stop=stopped.append,
        is_alive=lambda pid: pid == 555,
        command_line=lambda pid: "python /cache/models--mlx-community--clef-8bit/snapshots/x/clef_mlx.py serve",
    )
    assert stopped == [555]
    assert [record.pid for record in reclaimed] == [555]
    assert read_records(tmp_path / "pids.json") == []
