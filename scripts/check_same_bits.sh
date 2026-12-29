#!/usr/bin/env bash
# The simulation has the same bits on every computer, so it must not notice
# another C mathematics library. This runs the exact rover comparison with a
# library whose every sin, exp, pow... is one unit off in the last place
# (scripts/tests/fixtures/shifted_c_math.c). Linux only; needs a C compiler and
# a built program (LUNCOSIM_BIN).
#
# Usage: scripts/check_same_bits.sh [rover count: 4, 8 or 20]

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
binary="${LUNCOSIM_BIN:-target/debug/luncosim}"
rovers="${1:-8}"
shifted="target/shifted_c_math.so"
mkdir -p target
cc -O1 -fno-builtin -shared -fPIC -o "$shifted" scripts/tests/fixtures/shifted_c_math.c -ldl -lm

export LUNCO_ASSET_ROOT="${LUNCO_ASSET_ROOT:-$PWD/assets}"
env LD_PRELOAD="$PWD/$shifted" "$binary" test \
    --scene "scenes/tests/multi_rover_stress_$rovers.usda" \
    --threads 0 --jitter 0.0 --seed 6840157149251759617 \
    --determinism-reference scripts/tests/fixtures/deterministic-physics-reference.json
