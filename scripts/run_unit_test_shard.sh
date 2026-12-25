#!/usr/bin/env bash
#
# Run the unit and integration tests of one part of the workspace.
#
#   ./scripts/run_unit_test_shard.sh 2/8         # every eighth package, from the second
#   ./scripts/run_unit_test_shard.sh 2/8 --list  # only print the package names
#
# The parts together hold every workspace package exactly once, so a runner per
# part tests everything without one machine building all test programs.
# JOBS sets Cargo's parallelism (default 4).

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

if ! [[ "${1:-}" =~ ^([1-9][0-9]*)/([1-9][0-9]*)$ ]] || ((BASH_REMATCH[1] > BASH_REMATCH[2])); then
    sed -n '3,11p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2
    exit 2
fi
index="${BASH_REMATCH[1]}"
count="${BASH_REMATCH[2]}"

names="$(cargo metadata --locked --no-deps --format-version 1 | jq -r '.packages[].name' | sort)"
mapfile -t packages < <(awk -v i="$index" -v n="$count" 'NR % n == i % n' <<<"$names")
if ((${#packages[@]} == 0)); then
    echo "part $index/$count holds no package" >&2
    exit 2
fi

if [[ "${2:-}" == "--list" ]]; then
    printf '%s\n' "${packages[@]}"
    exit 0
fi

arguments=()
for package in "${packages[@]}"; do
    arguments+=(-p "$package")
done
# --no-fail-fast: one night reports every failure, not only the first.
cargo test --locked --no-fail-fast -j "${JOBS:-4}" "${arguments[@]}"
