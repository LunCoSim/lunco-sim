#!/usr/bin/env bash
# Regenerate crates/workspace-hack, which gives every member the same features
# of the outside crates, so that `cargo test -p <crate>` reuses what the
# application build compiled. Run it after a dependency change; `--check` only
# says whether it is up to date. Needs `cargo install cargo-hakari --locked`.
set -euo pipefail
cd "$(dirname "$0")/.."
manifest=crates/workspace-hack/Cargo.toml
before=$(mktemp); trap 'rm -f "$before"' EXIT
cp "$manifest" "$before"
cargo hakari generate --quiet
# Hakari has no way to say "only on Linux", where the developers' builds run.
# Without it the list would also change the Windows, macOS and browser builds.
sed -i '/^### BEGIN HAKARI SECTION/,$ {
    s/^\[dependencies\]$/[target."cfg(target_os = \\"linux\\")".dependencies]/
    s/^\[build-dependencies\]$/[target."cfg(target_os = \\"linux\\")".build-dependencies]/
}' "$manifest"
if [[ "${1:-}" == --check ]]; then
    if ! cmp -s "$before" "$manifest"; then
        cp "$before" "$manifest"
        echo "crates/workspace-hack is out of date: run scripts/unify_features.sh" >&2
        exit 1
    fi
    cargo hakari manage-deps --dry-run --quiet
else
    cargo hakari manage-deps --yes --quiet
fi
