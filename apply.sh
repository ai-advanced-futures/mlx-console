#!/usr/bin/env bash
# Make this Mac match the wanted state in models.toml and pyproject.toml.
# Every step compares first and changes only what is different.
#   apply.sh            apply the changes
#   apply.sh --check    print the differences and change nothing (exit 1 if any)
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

STATE_DIR="${MLX_CONSOLE_STATE_DIR:-$HOME/.local/state/mlx-console}"
BIN_DIR="${MLX_CONSOLE_BIN_DIR:-$HOME/.local/bin}"
VENV_DIR="${MLX_CONSOLE_VENV:-$REPO_DIR/.venv}"
BREW_BIN="${BREW_BIN:-brew}"
UV_BIN="${UV_BIN:-uv}"
CHECK=0
CHANGES=0
CONFLICTS=0
SKIPS=0

say_change() { CHANGES=$((CHANGES + 1)); printf 'change: %s\n' "$1"; }
say_conflict() { CONFLICTS=$((CONFLICTS + 1)); printf 'conflict: %s\n' "$1"; }
say_skip() { SKIPS=$((SKIPS + 1)); printf 'skip: %s\n' "$1"; }
say_ok() { printf 'ok: %s\n' "$1"; }

# Say the change, then act only when this is an apply run. Every step writes state
# through this helper, so --check is stopped in one place, not in each step.
do_change() {
  local message="$1"
  shift
  say_change "$message"
  if [ "$CHECK" -eq 0 ]; then
    "$@"
  fi
}

# One wrapper for each outside command, so a test can replace it in library mode.
brew_check() { "$BREW_BIN" bundle check --file "$REPO_DIR/Brewfile" >/dev/null 2>&1; }
brew_install() { "$BREW_BIN" bundle install --file "$REPO_DIR/Brewfile"; }
uv_sync_check() { "$UV_BIN" sync --frozen --check --project "$REPO_DIR" >/dev/null 2>&1; }
uv_sync() { "$UV_BIN" sync --frozen --project "$REPO_DIR" >/dev/null; }
# --no-sync: this helper only reads state (registry rows, snapshot paths), so --check must
# never install or update the venv through it. [inferred]
uv_python() { "$UV_BIN" run --frozen --no-sync --project "$REPO_DIR" python "$@"; }
link_command() { mkdir -p "$BIN_DIR"; ln -sfn "$1" "$2"; }
copy_registry() { mkdir -p "$STATE_DIR"; cp "$1" "$2"; }

step_packages() {
  if brew_check; then
    say_ok "the packages in Brewfile are installed"
    return 0
  fi
  do_change "install the packages in Brewfile" brew_install
}

step_python() {
  if uv_sync_check; then
    say_ok "the Python environment matches uv.lock"
    return 0
  fi
  do_change "sync the Python environment to uv.lock" uv_sync
}

step_command_link() {
  local want="$VENV_DIR/bin/mlx-console"
  local link="$BIN_DIR/mlx-console"
  local have=""
  if [ -L "$link" ]; then
    have="$(readlink "$link")"
  fi
  if [ "$have" = "$want" ]; then
    say_ok "$link points to $want"
    return 0
  fi
  do_change "point $link to $want" link_command "$want" "$link"
}

step_registry_copy() {
  local source_file="$REPO_DIR/models.toml"
  local copy="$STATE_DIR/models.toml"
  if [ -f "$copy" ] && cmp -s "$source_file" "$copy"; then
    say_ok "$copy is the same as models.toml in the repo"
    return 0
  fi
  do_change "copy models.toml to $copy" copy_registry "$source_file" "$copy"
}

MODELS_ROWS=""
MODELS_STATE="unread"

# `<model-id> <hf-repo> <revision> <local-port> <tailnet-port>` for each registry model.
registry_rows() {
  uv_python -c '
import sys
from mlx_console.registry import load_registry
registry = load_registry(sys.argv[1])
for model in registry.models.values():
    print(model.model_id, model.hf_repo, model.revision, model.local_port, model.tailnet_port)
' "$REPO_DIR/models.toml"
}

# Read the registry into MODELS_ROWS, once per run, for every step that needs it.
# registry_rows runs uv_python --no-sync, so a missing venv is a named skip, not a
# silent empty loop; step_python is what fixes this. [inferred]
read_models() {
  if [ "$MODELS_STATE" = "unread" ]; then
    if MODELS_ROWS="$(registry_rows)"; then
      MODELS_STATE="ok"
    else
      MODELS_ROWS=""
      MODELS_STATE="failed"
    fi
  fi
  if [ "$MODELS_STATE" != "ok" ]; then
    say_skip "$1: the Python environment is not ready yet (run the Python step first)"
    return 1
  fi
}

hf_download() {
  "$UV_BIN" run --frozen --project "$REPO_DIR" hf download "$1" --revision "$2" >/dev/null
}

# `ok`, `missing`, or `incomplete` for one pinned revision. It never downloads.
snapshot_state() {
  uv_python -c '
import sys
from pathlib import Path
from huggingface_hub.constants import HF_HUB_CACHE
from mlx_console.snapshots import SnapshotMissing, has_incomplete_blobs, resolve_snapshot
repo, revision = sys.argv[1], sys.argv[2]
try:
    resolve_snapshot(repo, revision)
except SnapshotMissing:
    print("missing")
    raise SystemExit(0)
print("incomplete" if has_incomplete_blobs(Path(HF_HUB_CACHE), repo) else "ok")
' "$1" "$2"
}

step_models() {
  local id repo revision local_port tailnet_port state
  read_models "models" || return 0
  while read -r id repo revision local_port tailnet_port; do
    [ -n "$id" ] || continue
    if ! state="$(snapshot_state "$repo" "$revision")"; then
      say_skip "models: cannot read the cache state for $id (run the Python step first)"
      continue
    fi
    if [ "$state" = "ok" ]; then
      say_ok "$id is in the cache at $revision"
      continue
    fi
    do_change "download $repo at $revision ($state)" hf_download "$repo" "$revision"
  done <<< "$MODELS_ROWS"
}

usage() {
  printf 'usage: apply.sh [--check]\n'
  printf '  --check  print the differences and change nothing\n'
}

main() {
  local argument
  for argument in "$@"; do
    case "$argument" in
      --check) CHECK=1 ;;
      -h | --help)
        usage
        return 0
        ;;
      *)
        printf 'unknown option: %s\n' "$argument" >&2
        usage >&2
        return 2
        ;;
    esac
  done

  step_packages
  step_python
  step_command_link
  step_registry_copy
  step_models

  printf 'changes: %d  conflicts: %d  skips: %d\n' "$CHANGES" "$CONFLICTS" "$SKIPS"
  # --check fails on anything that differs; an apply run fails only on a conflict.
  if [ "$CHECK" -eq 1 ]; then
    [ $((CHANGES + CONFLICTS)) -eq 0 ]
  else
    [ "$CONFLICTS" -eq 0 ]
  fi
}

if [ "${APPLY_SH_LIB:-0}" != "1" ]; then
  main "$@"
fi
