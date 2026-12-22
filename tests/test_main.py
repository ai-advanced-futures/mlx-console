"""The entry point guards the registry and the lock, and frees the memory at the end.

A registry that is there but wrong says why, and does not blame apply.sh.
"""

import shutil
import sys

from helpers import REPO_REGISTRY
from mlx_console import __main__ as entry


class FakeApp:
    """A stand-in for the screen. It draws nothing."""

    made: list["FakeApp"] = []

    def __init__(self, controller, **kwargs):
        self.controller = controller
        self.kwargs = kwargs
        self.ran = False
        FakeApp.made.append(self)

    def run(self):
        self.ran = True

    def exit(self):
        pass


def _state(monkeypatch, tmp_path, registry: str | None = None):
    """The state folder of one run, with the registry text the app must read."""
    state = tmp_path / "state"
    state.mkdir(parents=True, exist_ok=True)
    if registry is not None:
        (state / "models.toml").write_text(registry)
    monkeypatch.setenv("MLX_CONSOLE_STATE_DIR", str(state))
    monkeypatch.setenv("MLX_CONSOLE_LOG_DIR", str(tmp_path / "logs"))
    return state


def test_a_missing_registry_copy_stops_the_app(monkeypatch, tmp_path, capsys):
    _state(monkeypatch, tmp_path)
    assert entry.main() == 1
    assert "no registry: run apply.sh" in capsys.readouterr().err


def test_a_second_app_says_already_running(monkeypatch, tmp_path, capsys, spawn):
    state = _state(monkeypatch, tmp_path, REPO_REGISTRY.read_text())

    holder = spawn([sys.executable, "-c", "import time; time.sleep(30)"])
    (state / "mlx-console.lock").write_text(f"{holder.pid}\n")
    (state / "pids.json").write_text("[]")
    assert entry.main() == 1
    assert "already running" in capsys.readouterr().err
    assert (state / "mlx-console.lock").read_text().strip() == str(holder.pid)
    assert (state / "pids.json").read_text() == "[]"  # the PID file is untouched


def test_the_happy_path_runs_the_screen_and_frees_the_lock(monkeypatch, tmp_path):
    state = _state(monkeypatch, tmp_path)
    shutil.copy(REPO_REGISTRY, state / "models.toml")
    FakeApp.made.clear()
    monkeypatch.setattr(entry, "MlxConsoleApp", FakeApp)

    assert entry.main() == 0
    assert len(FakeApp.made) == 1
    assert FakeApp.made[0].ran is True
    assert not (state / "mlx-console.lock").exists()  # released on the way out
    assert (tmp_path / "logs").is_dir()


def test_the_entry_point_stops_every_model_on_the_way_out(monkeypatch, tmp_path):
    """`q` only leaves the screen, so the entry point owns the stop ladder: the
    models are freed once, after run() returns, and never on the event loop."""
    _state(monkeypatch, tmp_path, REPO_REGISTRY.read_text())
    order: list[str] = []

    class RecordingController:
        def __init__(self, registry, **kwargs):
            pass

        def reclaim_orphans(self):
            order.append("reclaim_orphans")

        def stop_all(self):
            order.append("stop_all")

    class RecordingApp(FakeApp):
        def run(self):
            order.append("run")

    monkeypatch.setattr(entry, "Controller", RecordingController)
    monkeypatch.setattr(entry, "MlxConsoleApp", RecordingApp)

    assert entry.main() == 0
    assert order == ["reclaim_orphans", "run", "stop_all"]


def test_a_repeated_port_names_the_two_models(monkeypatch, tmp_path, capsys):
    """The registry composes this reason; the entry point must pass it on."""
    text = REPO_REGISTRY.read_text().replace("local_port = 8003", "local_port = 8001")
    _state(monkeypatch, tmp_path, text)

    assert entry.main() == 1
    error = capsys.readouterr().err
    assert "local_port 8001 is used by clef and qwen-chat" in error
    assert "no registry" not in error  # the file is there, so this would mislead


def test_a_broken_toml_file_says_what_is_broken(monkeypatch, tmp_path, capsys):
    _state(monkeypatch, tmp_path, "[models.a\nbroken\n")

    assert entry.main() == 1
    error = capsys.readouterr().err
    assert "bad registry" in error
    assert "models.toml" in error
    assert "no registry" not in error


def test_an_unknown_runtime_says_which_model(monkeypatch, tmp_path, capsys):
    text = REPO_REGISTRY.read_text().replace('runtime = "mlx-lm"', 'runtime = "nope"')
    _state(monkeypatch, tmp_path, text)

    assert entry.main() == 1
    assert "runtime nope" in capsys.readouterr().err


def test_a_registry_that_reads_cleanly_is_not_called_bad(monkeypatch, tmp_path, capsys):
    """The repo registry must pass, or the tests above prove nothing."""
    _state(monkeypatch, tmp_path, REPO_REGISTRY.read_text())
    monkeypatch.setattr(entry, "MlxConsoleApp", FakeApp)

    assert entry.main() == 0
    assert "bad registry" not in capsys.readouterr().err
