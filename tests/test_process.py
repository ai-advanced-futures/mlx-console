"""ModelProcess owns one model process group."""

import os
import sys
import time

from mlx_console.procinfo import is_alive
from mlx_console.process import ModelProcess, append_to_log, stop_pid_group, watcher_command


def test_the_watcher_wraps_the_model_command():
    assert watcher_command("/venv/bin/python", 42, ["/venv/bin/mlx_lm.server", "--port", "8003"]) == [
        "/venv/bin/python",
        "-m",
        "mlx_console.watcher",
        "--parent-pid",
        "42",
        "--",
        "/venv/bin/mlx_lm.server",
        "--port",
        "8003",
    ]


def test_append_to_log_makes_the_folder_and_keeps_the_old_lines(tmp_path):
    log = tmp_path / "logs/qwen-chat.log"
    append_to_log(log, "first")
    append_to_log(log, "second")
    assert log.read_text() == "first\nsecond\n"


def test_start_collects_the_output_in_memory_and_in_the_log(tmp_path, fake_server, wait_for):
    log = tmp_path / "logs/fake.log"
    process = ModelProcess(
        model_id="fake",
        command=[sys.executable, str(fake_server), "--pid-file", str(tmp_path / "child.pid")],
        log_path=log,
    )
    process.start()
    try:
        assert wait_for(lambda: any("ready on" in line for line in process.lines))
        assert wait_for(lambda: log.exists() and "ready on" in log.read_text())
        assert process.pgid != os.getpgid(0)  # its own process group
        assert process.poll() is None
    finally:
        process.stop()


def test_the_line_buffer_keeps_only_the_newest_lines(tmp_path, fake_server, wait_for):
    process = ModelProcess(
        model_id="fake",
        command=[sys.executable, str(fake_server), "--lines", "20"],
        log_path=tmp_path / "fake.log",
        max_lines=5,
    )
    process.start()
    try:
        assert wait_for(lambda: any("line 19" in line for line in process.lines))
        assert len(process.lines) == 5
        assert "line 19" in list(process.lines)[-1]
    finally:
        process.stop()


def test_stop_ends_the_whole_group(tmp_path, fake_server, wait_for, child_pid):
    pid_file = tmp_path / "child.pid"
    process = ModelProcess(
        model_id="fake",
        command=[sys.executable, str(fake_server), "--pid-file", str(pid_file)],
        log_path=tmp_path / "fake.log",
    )
    process.start()
    pid = child_pid(pid_file)
    process.stop()
    assert wait_for(lambda: not is_alive(pid), timeout=10)
    assert process.poll() is not None


def test_a_child_that_ignores_sigterm_is_killed_after_the_timeout(tmp_path, fake_server, wait_for, child_pid):
    pid_file = tmp_path / "child.pid"
    process = ModelProcess(
        model_id="fake",
        command=[sys.executable, str(fake_server), "--pid-file", str(pid_file), "--ignore-term"],
        log_path=tmp_path / "fake.log",
    )
    process.start()
    pid = child_pid(pid_file)
    started = time.monotonic()
    process.stop()
    assert wait_for(lambda: not is_alive(pid), timeout=15)
    assert time.monotonic() - started >= 3.0  # SIGTERM first, then SIGKILL


def test_stop_pid_group_ends_a_group_from_an_earlier_run(tmp_path, fake_server, wait_for, spawn):
    child = spawn([sys.executable, str(fake_server), "--pid-file", str(tmp_path / "old.pid")])
    assert wait_for(lambda: (tmp_path / "old.pid").exists())
    stop_pid_group(child.pid)
    assert wait_for(lambda: child.poll() is not None, timeout=10)
