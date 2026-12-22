"""apply.sh: the models step. No test downloads a model.

`hf_download` is replaced in library mode, and the real `snapshot_state` runs
only against an empty temporary cache, where it reports `missing` without any
network call.
"""


# A stand-in for the cache check: clef is there, clef-flash is a part download,
# and qwen-chat is missing.
STUB_STATE = """
snapshot_state() {
  case "$1" in
    *clef-8bit) echo ok ;;
    *clef-flash-8bit) echo incomplete ;;
    *) echo missing ;;
  esac
}
"""
RECORD_DOWNLOAD = 'hf_download() { echo "hf_download $1 $2" >> "$HF_LOG"; }'


def test_only_the_missing_and_incomplete_models_are_reported(tmp_path, base_env, run_lib):
    env = base_env(tmp_path, HF_LOG=tmp_path / "hf.log")
    result = run_lib(f"{STUB_STATE}\n{RECORD_DOWNLOAD}\nCHECK=1; step_models", env)
    assert result.returncode == 0, result.stderr
    assert result.stdout.count("ok: ") == 1
    assert result.stdout.count("change: ") == 2
    assert "clef-flash-8bit" in result.stdout
    assert "Qwen3.6-35B-A3B-8bit" in result.stdout
    assert not (tmp_path / "hf.log").exists()  # check mode downloads nothing


def test_an_apply_run_downloads_the_pinned_revision(tmp_path, base_env, run_lib):
    env = base_env(tmp_path, HF_LOG=tmp_path / "hf.log")
    result = run_lib(f"{STUB_STATE}\n{RECORD_DOWNLOAD}\nCHECK=0; step_models", env)
    assert result.returncode == 0, result.stderr
    lines = (tmp_path / "hf.log").read_text().strip().splitlines()
    assert lines == [
        "hf_download mlx-community/clef-flash-8bit 5a195dc147926b63b1d139691ed4480ca9f92c0e",
        "hf_download mlx-community/Qwen3.6-35B-A3B-8bit e06a74e6236a60c8367e1a3214e83d8b61b637b0",
    ]


def test_a_model_that_is_already_there_is_not_downloaded_again(tmp_path, base_env, run_lib):
    env = base_env(tmp_path, HF_LOG=tmp_path / "hf.log")
    result = run_lib(
        'snapshot_state() { echo ok; }\n'
        f"{RECORD_DOWNLOAD}\nCHECK=0; step_models",
        env,
    )
    assert result.stdout.count("ok: ") == 3
    assert "change: " not in result.stdout
    assert not (tmp_path / "hf.log").exists()


def test_the_real_cache_check_reports_missing_for_an_empty_cache(tmp_path, base_env, run_lib):
    env = base_env(tmp_path, HF_HOME=str(tmp_path / "hf-home"))
    result = run_lib('snapshot_state mlx-community/clef-8bit abc123', env)
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == "missing"
