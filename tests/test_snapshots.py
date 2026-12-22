"""Snapshot lookup never downloads a model."""

import pytest

from mlx_console import snapshots
from mlx_console.snapshots import (
    SnapshotMissing,
    has_incomplete_blobs,
    repo_folder_name,
    resolve_snapshot,
)


def test_the_cache_folder_name_follows_the_hub_layout():
    assert repo_folder_name("mlx-community/clef-8bit") == "models--mlx-community--clef-8bit"


def test_a_snapshot_in_the_cache_gives_its_path(monkeypatch, tmp_path):
    seen = {}

    def fake_download(**kwargs):
        seen.update(kwargs)
        return str(tmp_path / "snap")

    monkeypatch.setattr(snapshots, "snapshot_download", fake_download)
    path = resolve_snapshot("mlx-community/clef-8bit", "abc123")
    assert path == tmp_path / "snap"
    assert seen["local_files_only"] is True
    assert seen["repo_id"] == "mlx-community/clef-8bit"
    assert seen["revision"] == "abc123"


def test_a_missing_snapshot_raises_snapshot_missing(monkeypatch):
    def fake_download(**kwargs):
        raise OSError("not in the local cache")

    monkeypatch.setattr(snapshots, "snapshot_download", fake_download)
    with pytest.raises(SnapshotMissing, match="clef-8bit"):
        resolve_snapshot("mlx-community/clef-8bit", "abc123")


def test_an_incomplete_blob_is_found(tmp_path):
    blobs = tmp_path / "models--mlx-community--clef-8bit/blobs"
    blobs.mkdir(parents=True)
    (blobs / "aaaa").write_text("done")
    assert has_incomplete_blobs(tmp_path, "mlx-community/clef-8bit") is False
    (blobs / "bbbb.incomplete").write_text("half")
    assert has_incomplete_blobs(tmp_path, "mlx-community/clef-8bit") is True


def test_a_repo_that_is_not_in_the_cache_has_no_incomplete_blobs(tmp_path):
    assert has_incomplete_blobs(tmp_path, "mlx-community/ghost") is False
