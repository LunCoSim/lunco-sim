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
# Hakari has no way to say "only in developers' builds on Linux". Without the
# condition the list would also change the Windows, macOS and browser builds and
# every shipped binary; crates/workspace-hack/shipping_cargo.sh sets the flag.
sed -i '/^### BEGIN HAKARI SECTION/,$ {
    s/^\[\(build-\)\{0,1\}dependencies\]$/[target."cfg(all(target_os = \\"linux\\", not(lunco_shipping)))".\1dependencies]/
    s/^\[target\.x86_64-unknown-linux-gnu\.\(build-\)\{0,1\}dependencies\]$/[target."cfg(all(target_arch = \\"x86_64\\", target_os = \\"linux\\", target_env = \\"gnu\\", not(lunco_shipping)))".\1dependencies]/
}' "$manifest"
if unconditional=$(grep -E '^\[.*dependencies' "$manifest" | grep -vF 'not(lunco_shipping)'); then
    cp "$before" "$manifest"
    echo "$manifest: these tables would reach shipped binaries:" >&2
    echo "$unconditional" >&2
    exit 1
fi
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
