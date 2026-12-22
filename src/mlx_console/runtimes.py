"""The model runtimes, in one table.

A new runtime needs one entry here and one branch in `commands.build_command`.
The registry validates model entries against these names, so a runtime that is
only half added fails when the registry loads, not later at the health check.
"""

from __future__ import annotations

HOST = "127.0.0.1"  # every runtime binds this address, and the health check reads it
HEALTH_PATHS = {"clef": "/health", "mlx-lm": "/v1/models"}
RUNTIMES = tuple(HEALTH_PATHS)
