#!/usr/bin/env bash
# Shared determinism-reference resolution for repository test scripts.
# Exact references are per platform: the contract promises bitwise-equal state
# on one OS and architecture with one C math library, not across them
# (docs/architecture/62-deterministic-runtime-and-async-boundaries.md).
# `LUNCOSIM_DETERMINISM_REFERENCE` names a file explicitly; otherwise the host's
# `deterministic-physics-reference-<os>-<arch>.json` fixture is used. The
# `<os>-<arch>` key matches Rust's `std::env::consts::{OS, ARCH}`.

determinism_platform() {
    local os arch
    case "$(uname -s)" in
        Linux) os="linux" ;;
        Darwin) os="macos" ;;
        MINGW*|MSYS*|CYGWIN*) os="windows" ;;
        *) echo "determinism reference: unknown OS '$(uname -s)'" >&2; return 2 ;;
    esac
    case "$(uname -m)" in
        x86_64|amd64) arch="x86_64" ;;
        arm64|aarch64) arch="aarch64" ;;
        *) echo "determinism reference: unknown architecture '$(uname -m)'" >&2; return 2 ;;
    esac
    printf '%s-%s\n' "$os" "$arch"
}

resolve_determinism_reference() {
    local root="$1" platform
    if [[ -n "${LUNCOSIM_DETERMINISM_REFERENCE:-}" ]]; then
        printf '%s\n' "$LUNCOSIM_DETERMINISM_REFERENCE"
        return
    fi
    platform="$(determinism_platform)" || return 2
    printf '%s\n' "$root/scripts/tests/fixtures/deterministic-physics-reference-$platform.json"
}
