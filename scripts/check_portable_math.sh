#!/usr/bin/env bash
# The crates that compute simulation state must not call the elementary
# functions of the standard library: their last digit depends on the machine's
# C library (ci/determinism-lint/clippy.toml). Tests inside the crates are not
# checked. Add a crate here when it starts to compute simulation state.
#
# Usage: scripts/check_portable_math.sh [extra cargo clippy arguments]

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

crates=(
    lunco-celestial lunco-celestial-ephemeris lunco-celestial-spatial
    lunco-controller lunco-cosim lunco-engineering-values lunco-environment
    lunco-geometry-core lunco-geotiff lunco-hooks-rhai lunco-mobility
    lunco-networking-core lunco-obstacle-field lunco-physics
    lunco-scripting-rhai-core lunco-scripting-rhai-world lunco-spatial
    lunco-terrain-bake lunco-terrain-core lunco-terrain-globe
    lunco-terrain-surface lunco-usd-avian lunco-usd-bevy-lathe
    lunco-usd-geometry lunco-usd-sim lunco-usd-terrain
)

CLIPPY_CONF_DIR="$PWD/ci/determinism-lint" cargo clippy --no-deps --lib "${crates[@]/#/-p}" "$@" \
    -- -A warnings -D clippy::disallowed_methods
