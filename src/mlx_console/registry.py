"""Read the model registry (models.toml)."""

from __future__ import annotations

import tomllib
from dataclasses import dataclass
from pathlib import Path

from .runtimes import RUNTIMES


class RegistryError(Exception):
    """The registry file is missing, unreadable, or wrong."""


@dataclass(frozen=True)
class Model:
    model_id: str
    hf_repo: str
    revision: str
    runtime: str
    local_port: int
    tailnet_port: int


@dataclass(frozen=True)
class Slot:
    slot_id: str
    models: tuple[str, ...]
    default: str


@dataclass(frozen=True)
class Registry:
    models: dict[str, Model]
    slots: dict[str, Slot]


def _tables(raw: dict, name: str) -> dict:
    """The `[name.*]` tables of the file. A value of another shape is an error.

    Every caller below indexes these tables, so a registry that writes `[[models]]`
    or `slots = []` must fail as a RegistryError here, not as a TypeError later.
    """
    section = raw.get(name) or {}
    if not isinstance(section, dict):
        raise RegistryError(f"[{name}] must hold one table for each entry")
    for entry_id, table in section.items():
        if not isinstance(table, dict):
            raise RegistryError(f"{name} entry {entry_id} must be a table")
    return section


def load_registry(path: Path | str) -> Registry:
    """Read `path` and return the models and the slots, or raise RegistryError."""
    path = Path(path)
    try:
        raw = tomllib.loads(path.read_text())
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise RegistryError(f"cannot read {path}: {exc}") from exc

    models: dict[str, Model] = {}
    for model_id, table in _tables(raw, "models").items():
        try:
            model = Model(
                model_id=model_id,
                hf_repo=table["hf_repo"],
                revision=table["revision"],
                runtime=table["runtime"],
                local_port=int(table["local_port"]),
                tailnet_port=int(table["tailnet_port"]),
            )
        except KeyError as exc:
            raise RegistryError(f"model {model_id} has no {exc.args[0]}") from exc
        except (TypeError, ValueError) as exc:
            raise RegistryError(f"model {model_id} has a bad value: {exc}") from exc
        if model.runtime not in RUNTIMES:
            raise RegistryError(f"model {model_id} has runtime {model.runtime}, not one of {RUNTIMES}")
        models[model_id] = model

    for field in ("local_port", "tailnet_port"):
        seen: dict[int, str] = {}
        for model in models.values():
            port = getattr(model, field)
            if port in seen:
                raise RegistryError(f"{field} {port} is used by {seen[port]} and {model.model_id}")
            seen[port] = model.model_id

    slots: dict[str, Slot] = {}
    for slot_id, table in _tables(raw, "slots").items():
        names = table.get("models") or ()
        if not isinstance(names, list):
            raise RegistryError(f"slot {slot_id} must list its models")
        slot = Slot(
            slot_id=slot_id,
            models=tuple(str(name) for name in names),
            default=str(table.get("default", "")),
        )
        for model_id in slot.models:
            if model_id not in models:
                raise RegistryError(f"slot {slot_id} names model {model_id}, which is not in the registry")
        if slot.default not in slot.models:
            raise RegistryError(f"slot {slot_id} has default {slot.default}, which is not in its models")
        slots[slot_id] = slot

    if not models or not slots:
        raise RegistryError(f"{path} has no models or no slots")
    return Registry(models=models, slots=slots)
