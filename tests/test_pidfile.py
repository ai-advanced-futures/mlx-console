"""The PID file holds one record for each running slot."""

from helpers import REPO_REGISTRY
from mlx_console.pidfile import (
    PidRecord,
    matches_model,
    read_records,
    reclaim,
    remove_slot,
    upsert,
    write_records,
)
from mlx_console.registry import load_registry
CLEF_COMMAND = (
    "/repo/.venv/bin/python /cache/models--mlx-community--clef-8bit/snapshots/1c88/clef_mlx.py "
    "serve --model /cache/models--mlx-community--clef-8bit/snapshots/1c88 --host 127.0.0.1 --port 8001"
)


def test_a_missing_or_broken_file_reads_as_no_records(tmp_path):
    assert read_records(tmp_path / "gone.json") == []
    broken = tmp_path / "pids.json"
    broken.write_text("{ not json")
    assert read_records(broken) == []


def test_records_are_written_read_replaced_and_removed(tmp_path):
    path = tmp_path / "pids.json"
    write_records(path, [PidRecord("decision", "clef", 111, "2026-10-24T10:42:19")])
    assert read_records(path) == [PidRecord("decision", "clef", 111, "2026-10-24T10:42:19")]

    upsert(path, PidRecord("chat", "qwen-chat", 222, "2026-10-24T10:42:33"))
    assert sorted(record.slot for record in read_records(path)) == ["chat", "decision"]

    upsert(path, PidRecord("decision", "clef-flash", 333, "2026-10-24T11:00:00"))
    decision = [record for record in read_records(path) if record.slot == "decision"]
    assert decision == [PidRecord("decision", "clef-flash", 333, "2026-10-24T11:00:00")]

    remove_slot(path, "decision")
    assert [record.slot for record in read_records(path)] == ["chat"]


def test_a_command_line_matches_only_its_own_model():
    registry = load_registry(REPO_REGISTRY)
    assert matches_model(CLEF_COMMAND, registry.models["clef"]) is True
    assert matches_model(CLEF_COMMAND, registry.models["qwen-chat"]) is False
    assert matches_model("/usr/bin/vim notes.txt", registry.models["clef"]) is False


def test_reclaim_stops_only_a_live_process_that_matches_a_model(tmp_path):
    registry = load_registry(REPO_REGISTRY)
    path = tmp_path / "pids.json"
    write_records(
        path,
        [
            PidRecord("decision", "clef", 111, "t"),  # live and matching: stop it
            PidRecord("chat", "qwen-chat", 222, "t"),  # gone: drop it
            PidRecord("other", "clef", 333, "t"),  # live, but another program: leave it
        ],
    )
    stopped: list[int] = []
    command_lines = {111: CLEF_COMMAND, 333: "/usr/bin/vim notes.txt"}
    reclaimed = reclaim(
        path,
        registry,
        stop=stopped.append,
        is_alive=lambda pid: pid in command_lines,
        command_line=command_lines.get,
    )
    assert stopped == [111]
    assert [record.pid for record in reclaimed] == [111]
    assert read_records(path) == []
