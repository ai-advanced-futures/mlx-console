"""The lock allows one app, and the variant survives a restart."""

import os

import pytest

from mlx_console.lock import AlreadyRunning, acquire, release
from mlx_console.variant import read_variants, write_variant


def test_the_first_app_takes_the_lock_and_releases_it(tmp_path):
    path = tmp_path / "state/mlx-console.lock"
    acquire(path)
    assert path.read_text().strip() == str(os.getpid())
    release(path)
    assert not path.exists()


def test_a_second_app_cannot_take_a_held_lock(tmp_path):
    path = tmp_path / "mlx-console.lock"
    acquire(path, pid=4242, is_alive=lambda pid: True)
    with pytest.raises(AlreadyRunning):
        acquire(path, pid=os.getpid(), is_alive=lambda pid: True)


def test_a_lock_of_a_gone_pid_is_taken_over(tmp_path):
    path = tmp_path / "mlx-console.lock"
    path.write_text("4242\n")
    acquire(path, pid=os.getpid(), is_alive=lambda pid: pid == os.getpid())
    assert path.read_text().strip() == str(os.getpid())


def test_release_keeps_a_lock_that_another_pid_holds(tmp_path):
    path = tmp_path / "mlx-console.lock"
    path.write_text("4242\n")
    release(path, pid=os.getpid())
    assert path.read_text().strip() == "4242"


def test_the_variant_defaults_and_then_persists(tmp_path):
    path = tmp_path / "state/state.json"
    assert read_variants(path) == {}
    write_variant(path, "decision", "clef-flash")
    assert read_variants(path) == {"decision": "clef-flash"}


def test_each_slot_keeps_its_own_model(tmp_path):
    path = tmp_path / "state.json"
    write_variant(path, "decision", "clef-flash")
    write_variant(path, "chat", "qwen-chat")
    assert read_variants(path) == {"decision": "clef-flash", "chat": "qwen-chat"}


def test_a_broken_state_file_falls_back_to_the_default(tmp_path):
    path = tmp_path / "state.json"
    path.write_text("{ not json")
    assert read_variants(path) == {}
