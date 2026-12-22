"""Remember the model that each slot used last."""

from __future__ import annotations

from pathlib import Path

from .jsonfile import read_json, write_json

KEY = "slots"


def read_variants(path: Path | str) -> dict[str, str]:
    """The saved model of each slot. A missing or broken file reads as none."""
    data = read_json(path, {})
    saved = data.get(KEY) if isinstance(data, dict) else None
    if not isinstance(saved, dict):
        return {}
    return {str(slot_id): str(model_id) for slot_id, model_id in saved.items() if model_id}


def write_variant(path: Path | str, slot_id: str, model_id: str) -> None:
    """Save the model of one slot for the next start."""
    saved = read_variants(path)
    saved[slot_id] = model_id
    write_json(path, {KEY: saved})
