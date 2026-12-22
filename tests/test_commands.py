"""The command builder follows the runtime of each model."""

from pathlib import Path

import pytest

from mlx_console.commands import build_command
from mlx_console.registry import Model

CLEF = Model(
    model_id="clef",
    hf_repo="mlx-community/clef-8bit",
    revision="1c8887c20827d91cb1b0c6f186e24f5bc5b0e0ce",
    runtime="clef",
    local_port=8001,
    tailnet_port=8443,
)
CHAT = Model(
    model_id="qwen-chat",
    hf_repo="mlx-community/Qwen3.6-35B-A3B-8bit",
    revision="e06a74e6236a60c8367e1a3214e83d8b61b637b0",
    runtime="mlx-lm",
    local_port=8003,
    tailnet_port=9443,
)
SNAPSHOT = Path("/cache/models--mlx-community--clef-8bit/snapshots/1c88")
VENV_BIN = Path("/repo/.venv/bin")


def test_the_clef_command_runs_the_queued_clef_server_on_the_snapshot():
    assert build_command(CLEF, SNAPSHOT, VENV_BIN) == [
        "/repo/.venv/bin/python",
        "-m",
        "mlx_console.clef_server",
        "serve",
        "--model",
        str(SNAPSHOT),
        "--host",
        "127.0.0.1",
        "--port",
        "8001",
    ]


def test_the_chat_command_runs_mlx_lm_server_with_thinking_on():
    assert build_command(CHAT, SNAPSHOT, VENV_BIN) == [
        "/repo/.venv/bin/mlx_lm.server",
        "--model",
        str(SNAPSHOT),
        "--host",
        "127.0.0.1",
        "--port",
        "8003",
        "--allowed-origins",
        "http://localhost,http://127.0.0.1",
        "--max-tokens",
        "16384",
        "--chat-template-args",
        '{"enable_thinking":true}',
    ]


def test_every_command_binds_only_the_loopback_address():
    for model in (CLEF, CHAT):
        command = build_command(model, SNAPSHOT, VENV_BIN)
        assert command[command.index("--host") + 1] == "127.0.0.1"
        assert "0.0.0.0" not in command


def test_an_unknown_runtime_is_an_error():
    other = Model(
        model_id="x",
        hf_repo="x/y",
        revision="1",
        runtime="vllm",
        local_port=9001,
        tailnet_port=9002,
    )
    with pytest.raises(ValueError, match="vllm"):
        build_command(other, SNAPSHOT, VENV_BIN)
