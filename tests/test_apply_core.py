"""apply.sh: the frame and the packages, Python, command link, and registry steps.

The tests never run apply.sh without --check. The write paths are called in
library mode (APPLY_SH_LIB=1) with temporary folders and stub commands.
"""

import os

from helpers import MAC


def test_the_help_text_names_the_check_flag(run_apply):
    result = run_apply("--help")
    assert result.returncode == 0
    assert "--check" in result.stdout


def test_an_unknown_option_is_rejected(run_apply):
    result = run_apply("--force")
    assert result.returncode == 2
    assert "unknown option" in result.stderr


def test_the_command_link_is_written_once_and_then_matches(tmp_path, base_env, run_lib):
    env = base_env(tmp_path)
    result = run_lib("CHECK=0; step_command_link; step_command_link", env)
    assert result.returncode == 0, result.stderr
    assert result.stdout.count("change: ") == 1
    assert result.stdout.count("ok: ") == 1
    link = tmp_path / "bin/mlx-console"
    assert link.is_symlink()
    assert os.readlink(link) == str(tmp_path / "venv/bin/mlx-console")


def test_check_mode_reports_the_link_and_writes_nothing(tmp_path, base_env, run_lib):
    env = base_env(tmp_path)
    result = run_lib("CHECK=1; step_command_link", env)
    assert "change: " in result.stdout
    assert not (tmp_path / "bin/mlx-console").exists()


def test_the_registry_copy_follows_the_repo_file(tmp_path, base_env, run_lib):
    env = base_env(tmp_path)
    result = run_lib("CHECK=0; step_registry_copy; step_registry_copy", env)
    copy = tmp_path / "state/models.toml"
    assert copy.read_text() == (MAC / "models.toml").read_text()
    assert result.stdout.count("change: ") == 1
    assert result.stdout.count("ok: ") == 1

    copy.write_text("[models]\n")
    again = run_lib("CHECK=1; step_registry_copy", env)
    assert "change: " in again.stdout
    assert copy.read_text() == "[models]\n"  # check mode changed nothing


def test_the_packages_step_uses_brew_bundle_check(tmp_path, base_env, run_lib, make_stub):
    log = tmp_path / "brew.log"
    stub = make_stub(
        tmp_path / "stub",
        "brew",
        f'echo "$@" >> "{log}"\n[ "$1 $2" = "bundle check" ] && exit 1\nexit 0\n',
    )
    env = base_env(tmp_path, BREW_BIN=str(stub))
    result = run_lib("CHECK=1; step_packages", env)
    assert "change: " in result.stdout
    assert "bundle check" in log.read_text()
    assert "bundle install" not in log.read_text()  # check mode installs nothing


def test_the_packages_step_is_quiet_when_the_brewfile_matches(tmp_path, base_env, run_lib, make_stub):
    stub = make_stub(tmp_path / "stub", "brew", "exit 0\n")
    env = base_env(tmp_path, BREW_BIN=str(stub))
    result = run_lib("CHECK=1; step_packages", env)
    assert "change: " not in result.stdout
    assert "ok: " in result.stdout


def test_the_python_step_reads_uv_sync_check(tmp_path, base_env, run_lib, make_stub):
    log = tmp_path / "uv.log"
    stub = make_stub(
        tmp_path / "stub",
        "uv",
        f'echo "$@" >> "{log}"\n[ "$1" = "sync" ] && [[ "$*" == *--check* ]] && exit 1\nexit 0\n',
    )
    env = base_env(tmp_path, UV_BIN=str(stub))
    result = run_lib("CHECK=1; step_python", env)
    assert "change: " in result.stdout
    assert "--check" in log.read_text()

    result = run_lib("CHECK=0; step_python", env)
    assert result.returncode == 0, result.stderr
    assert "sync --frozen --project" in log.read_text()  # an apply run syncs


def test_check_mode_exits_one_when_something_differs(tmp_path, base_env, make_stub, run_apply):
    brew = make_stub(tmp_path / "stub", "brew", "exit 0\n")
    uv = make_stub(tmp_path / "stub", "uv", "exit 0\n")
    env = base_env(tmp_path, BREW_BIN=str(brew), UV_BIN=str(uv))
    result = run_apply("--check", env=env)
    assert result.returncode == 1
    assert "change: " in result.stdout
    assert "changes: " in result.stdout


def test_check_mode_reports_no_change_for_a_state_that_matches(tmp_path, base_env, make_stub, run_apply):
    brew = make_stub(tmp_path / "stub", "brew", "exit 0\n")
    uv = make_stub(tmp_path / "stub", "uv", "exit 0\n")
    env = base_env(tmp_path, BREW_BIN=str(brew), UV_BIN=str(uv))
    (tmp_path / "bin").mkdir(parents=True, exist_ok=True)
    (tmp_path / "state").mkdir(parents=True, exist_ok=True)
    (tmp_path / "bin/mlx-console").symlink_to(tmp_path / "venv/bin/mlx-console")
    (tmp_path / "state/models.toml").write_text((MAC / "models.toml").read_text())
    result = run_apply("--check", env=env)
    assert "change: point" not in result.stdout  # the link matches
    assert "change: copy" not in result.stdout  # the registry copy matches
