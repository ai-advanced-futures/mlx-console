"""Build the start command of each model runtime."""

from __future__ import annotations

from pathlib import Path

from .registry import Model
from .runtimes import HOST

ALLOWED_ORIGINS = "http://localhost,http://127.0.0.1"
CHAT_MAX_TOKENS = "16384"
CHAT_TEMPLATE_ARGS = '{"enable_thinking":true}'


def build_command(model: Model, snapshot: Path, venv_bin: Path) -> list[str]:
    """The command that serves this model on its local port."""
    serve_args = ["--model", str(snapshot), "--host", HOST, "--port", str(model.local_port)]
    if model.runtime == "clef":
        # The model code comes from the snapshot; the HTTP part with the call queue is ours.
        return [str(venv_bin / "python"), "-m", "mlx_console.clef_server", "serve", *serve_args]
    if model.runtime == "mlx-lm":
        return [
            str(venv_bin / "mlx_lm.server"),
            *serve_args,
            "--allowed-origins",
            ALLOWED_ORIGINS,
            "--max-tokens",
            CHAT_MAX_TOKENS,
            "--chat-template-args",
            CHAT_TEMPLATE_ARGS,
        ]
    raise ValueError(f"model {model.model_id} has an unknown runtime: {model.runtime}")
