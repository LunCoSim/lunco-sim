#!/usr/bin/env bash
# Run cargo for a shipped binary: `shipping_cargo.sh build --release -p ...`.
#
# It sets `--cfg lunco_shipping`, which switches off every dependency table of
# this crate's Cargo.toml. The shared feature list exists to make developers'
# builds reuse each other; in a shipped binary it would link crates the program
# does not use, such as the graphics stack into the headless server.
#
# Cargo takes compiler flags from one source only: CARGO_ENCODED_RUSTFLAGS, else
# RUSTFLAGS, else the target tables of its configuration files. The flag is added
# to the source in use, so linker flags set there stay in force. One limit: on
# Linux, `build.rustflags` is not read once a target table has flags.
#
# On x86-64 Linux the linker also keeps one copy of functions whose code is the
# same (`--icf=all`), as the linker of Windows does in every release build. LLD,
# the linker Rust uses there, and mold know the option; GNU ld does not.
set -euo pipefail
if [[ -n "${CARGO_ENCODED_RUSTFLAGS+set}" ]]; then
    separator=$'\x1f'
    export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS:+$CARGO_ENCODED_RUSTFLAGS$separator}--cfg${separator}lunco_shipping"
elif [[ -n "${RUSTFLAGS+set}" ]]; then
    export RUSTFLAGS="$RUSTFLAGS --cfg lunco_shipping"
else
    set -- --config 'target."cfg(target_os = \"linux\")".rustflags = ["--cfg", "lunco_shipping"]' \
        --config 'target."cfg(all(target_os = \"linux\", target_arch = \"x86_64\"))".rustflags = ["-C", "link-arg=-Wl,--icf=all"]' "$@"
fi
exec cargo "$@"
