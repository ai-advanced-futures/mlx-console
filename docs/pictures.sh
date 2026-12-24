#!/usr/bin/env bash
# Takes the pictures of README.md again. They show test data. Run this after a change of the screen.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

cargo build --quiet --bin mlx-console --example stage
for colors in dark light; do
  cargo run --quiet --example stage -- 120x30 busy "$colors" frame sleep:1500 \
    "shot:docs/screen-$colors.png@0,0,120,31*2"
  cargo run --quiet --example stage -- 120x32 ready "$colors" frame press:tab press:enter found:inference \
    sleep:200 press:down press:down press:down press:down press:down sleep:1200 \
    "shot:docs/models-$colors.png@60,6,60,20*2"
done
