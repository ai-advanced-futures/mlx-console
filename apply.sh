#!/usr/bin/env bash
# Builds mlx-console and links the command "mlx-console" to it.
#   ./apply.sh            Make the changes.
#   ./apply.sh --check    Show the changes and make none. The exit code is 1 if there are changes.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

check=no
case "${1:-}" in
  "") ;;
  --check) check=yes ;;
  *)
    echo "usage: ./apply.sh [--check]" >&2
    exit 2
    ;;
esac

changes=0
# Shows a change, and makes it if this is not a check.
change() {
  echo "change: $1"
  changes=$((changes + 1))
  [ "$check" = yes ] || "${@:2}"
}

need() {
  if command -v "$1" > /dev/null; then
    echo "ok: $1 is installed"
  else
    change "install $2 with Homebrew" brew install "$2"
  fi
}

build() {
  # Your settings for Cargo can name another folder, but the link needs this one.
  cargo build --release --locked --bin mlx-console --target-dir "$PWD/target"
  if [ ! -x "$program" ]; then
    echo "error: Cargo did not make $program" >&2
    exit 1
  fi
  # Not each change makes a new program. The new time tells the next check that all is up to date.
  touch "$program"
}

make_link() {
  mkdir -p "$(dirname "$link")"
  ln -sfn "$program" "$link"
}

need cargo rust
# The app uses uv to install the Python packages that run the models.
need uv uv

program="$PWD/target/release/mlx-console"
if [ -x "$program" ] && [ -z "$(find Cargo.toml Cargo.lock src assets runtime/*.* -newer "$program" -print -quit)" ]; then
  echo "ok: the program is up to date"
else
  change "build the program" build
  if [ "$check" = no ] && [ "$("$program" status)" != "mlx-console does not run" ]; then
    echo "note: the models still run with the old program. To stop them: mlx-console stop"
  fi
fi

link="${MLX_CONSOLE_BIN_DIR:-$HOME/.local/bin}/mlx-console"
if [ "$(readlink "$link" || true)" = "$program" ]; then
  echo "ok: $link points to the program"
elif [ -e "$link" ] && [ ! -L "$link" ]; then
  echo "conflict: $link is not a link. Move it to another folder, and run this again." >&2
  exit 1
else
  change "link $link to the program" make_link
fi

case ":$PATH:" in
  *":$(dirname "$link"):"*) ;;
  *) echo "note: add $(dirname "$link") to your PATH" ;;
esac
[ "$check" = no ] || [ "$changes" -eq 0 ]
