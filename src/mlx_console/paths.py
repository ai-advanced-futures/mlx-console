"""Where mlx-console keeps its state and its logs."""

from __future__ import annotations

import os
from pathlib import Path

STATE_ENV = "MLX_CONSOLE_STATE_DIR"
LOG_ENV = "MLX_CONSOLE_LOG_DIR"


def state_dir() -> Path:
    return Path(os.environ.get(STATE_ENV) or Path.home() / ".local/state/mlx-console")


def log_dir() -> Path:
    return Path(os.environ.get(LOG_ENV) or Path.home() / "Library/Logs/mlx-console")


def registry_path() -> Path:
    return state_dir() / "models.toml"


def pid_file() -> Path:
    return state_dir() / "pids.json"


def variant_file() -> Path:
    return state_dir() / "state.json"


def lock_file() -> Path:
    return state_dir() / "mlx-console.lock"


def log_file(model_id: str) -> Path:
    return log_dir() / f"{model_id}.log"


def ensure_dirs() -> None:
    state_dir().mkdir(parents=True, exist_ok=True)
    log_dir().mkdir(parents=True, exist_ok=True)
