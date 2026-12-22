"""Ask a model slot if it is ready."""

from __future__ import annotations

import urllib.error
import urllib.request

from .runtimes import HEALTH_PATHS, HOST

HEALTH_DEADLINE = 300.0
HEALTH_TIMEOUT = 2.0


def health_url(runtime: str, port: int) -> str:
    """The health endpoint of this runtime. The registry allows no other name."""
    return f"http://{HOST}:{port}{HEALTH_PATHS[runtime]}"


def check_health(url: str, timeout: float = HEALTH_TIMEOUT) -> bool:
    """True when the endpoint answers with a 2xx status."""
    try:
        with urllib.request.urlopen(url, timeout=timeout) as answer:
            return 200 <= answer.status < 300
    except (urllib.error.URLError, OSError, ValueError):
        return False
