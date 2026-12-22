"""Find a pinned model revision in the local Hugging Face cache.

The app never downloads a model. Every call uses `local_files_only=True`, so a
missing model raises SnapshotMissing and the panel says "not downloaded".
"""

from __future__ import annotations

from pathlib import Path

from huggingface_hub import snapshot_download


class SnapshotMissing(Exception):
    """The pinned revision is not in the local cache."""


def repo_folder_name(hf_repo: str) -> str:
    """The cache folder name of a repo, for example models--mlx-community--clef-8bit."""
    return "models--" + hf_repo.replace("/", "--")


def resolve_snapshot(hf_repo: str, revision: str) -> Path:
    """The local path of the pinned revision, or raise SnapshotMissing."""
    try:
        path = snapshot_download(
            repo_id=hf_repo,
            revision=revision,
            local_files_only=True,
        )
    except Exception as exc:  # the hub raises several error types for a cache miss
        raise SnapshotMissing(f"{hf_repo} at {revision[:12]} is not in the cache") from exc
    return Path(path)


def has_incomplete_blobs(cache_dir: Path | str, hf_repo: str) -> bool:
    """True when a blob of this repo is a part file from a stopped download."""
    blobs = Path(cache_dir) / repo_folder_name(hf_repo) / "blobs"
    if not blobs.is_dir():
        return False
    return any(item.name.endswith(".incomplete") for item in blobs.iterdir())
