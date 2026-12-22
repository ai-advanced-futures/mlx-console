"""Read and write the small JSON state files. A broken file reads as missing."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any


def read_json(path: Path | str, default: Any) -> Any:
    """The parsed file, or `default` when it is missing or unreadable."""
    try:
        return json.loads(Path(path).read_text())
    except (OSError, json.JSONDecodeError):
        return default


def write_json(path: Path | str, data: Any) -> None:
    """Replace the file with this data, and make its folder first."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2) + "\n")
