"""State and log paths, with environment overrides for tests."""

from pathlib import Path

from mlx_console import paths


def test_the_default_paths_are_under_the_home_folder(monkeypatch):
    monkeypatch.delenv("MLX_CONSOLE_STATE_DIR", raising=False)
    monkeypatch.delenv("MLX_CONSOLE_LOG_DIR", raising=False)
    assert paths.state_dir() == Path.home() / ".local/state/mlx-console"
    assert paths.log_dir() == Path.home() / "Library/Logs/mlx-console"


def test_the_environment_overrides_the_paths(monkeypatch, tmp_path):
    monkeypatch.setenv("MLX_CONSOLE_STATE_DIR", str(tmp_path / "state"))
    monkeypatch.setenv("MLX_CONSOLE_LOG_DIR", str(tmp_path / "logs"))
    assert paths.registry_path() == tmp_path / "state/models.toml"
    assert paths.pid_file() == tmp_path / "state/pids.json"
    assert paths.variant_file() == tmp_path / "state/state.json"
    assert paths.lock_file() == tmp_path / "state/mlx-console.lock"
    assert paths.log_file("qwen-chat") == tmp_path / "logs/qwen-chat.log"


def test_ensure_dirs_makes_both_folders(monkeypatch, tmp_path):
    monkeypatch.setenv("MLX_CONSOLE_STATE_DIR", str(tmp_path / "state"))
    monkeypatch.setenv("MLX_CONSOLE_LOG_DIR", str(tmp_path / "logs"))
    paths.ensure_dirs()
    assert (tmp_path / "state").is_dir()
    assert (tmp_path / "logs").is_dir()
