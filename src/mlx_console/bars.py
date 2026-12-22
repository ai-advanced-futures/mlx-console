"""Draw the system bars as text. Few colors, no effects."""

from __future__ import annotations

from collections.abc import Sequence

GIB = 1024**3
FILL = "█"
EMPTY = "░"
MODEL_STYLES = ("blue", "dim blue")  # one style per model part, in registry order


def bar_cells(fraction: float, width: int) -> int:
    """How many full cells this fraction needs."""
    return max(0, min(width, round(fraction * width)))


def render_bar(fraction: float, width: int) -> str:
    """One bar with one color, for gpu and cpu."""
    filled = bar_cells(fraction, width)
    return FILL * filled + EMPTY * (width - filled)


def render_mem_bar(
    model_bytes: Sequence[int],
    used_bytes: int,
    total_bytes: int,
    width: int,
) -> str:
    """The memory bar: one part for each model, then the rest of the Mac.

    `model_bytes` holds one value per slot, in the order the panels are drawn,
    so a registry with more slots needs no change here.
    """
    total_bytes = max(total_bytes, 1)
    left = width
    parts = []
    for index, value in enumerate(model_bytes):
        style = MODEL_STYLES[index % len(MODEL_STYLES)]
        cells = min(bar_cells(value / total_bytes, width), left)
        left -= cells
        parts.append(f"[{style}]{FILL * cells}[/{style}]")
    rest_bytes = max(used_bytes - sum(model_bytes), 0)
    rest = min(bar_cells(rest_bytes / total_bytes, width), left)
    return "".join(parts) + FILL * rest + EMPTY * (left - rest)


def format_gb(used_bytes: int, total_bytes: int) -> str:
    """The memory value next to the bar, for example `87 / 128 GB`."""
    return f"{round(used_bytes / GIB)} / {round(total_bytes / GIB)} GB"


def format_pct(value: float) -> str:
    """A percent value next to a bar, for example `62 %`."""
    return f"{round(value)} %"


def format_model_memory(footprint_bytes: int) -> str:
    """The memory of one model in a panel title, for example `30.1 GB`."""
    return f"{footprint_bytes / GIB:.1f} GB"
