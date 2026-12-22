"""The paths every test anchors on. One name for each, in one place."""

from pathlib import Path

MAC = Path(__file__).resolve().parents[1]
APPLY = MAC / "apply.sh"
REPO_REGISTRY = MAC / "models.toml"
FAKE_SERVER = Path(__file__).parent / "fixtures/fake_server.py"
