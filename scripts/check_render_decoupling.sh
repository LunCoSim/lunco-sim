#!/bin/bash
# ============================================================================
# LunCoSim — render-decoupling gate
# ============================================================================
# Asserts the contract in docs/architecture/render-decoupling.md: the
# `--no-ui` server links no GPU stack or window-backed input focus, and the
# high-fanout `lunco-core` remains free of host-only state/window features. A
# domain crate may name `Mesh3d`; it
# may not name `MeshMaterial3d`, because the material is what drags
# bevy_pbr → bevy_render → wgpu/naga into the whole graph.
#
# Why this needs a machine, not vigilance (the doc's own section title):
# cargo unifies features across the entire graph, so ONE missing
# `default-features = false` anywhere silently re-links wgpu into every
# binary. It has already happened twice in this repo, and the last edge
# before that was a single billboard `Text2d` label on a spacecraft —
# `bevy_sprite_render` pulls `bevy_render`. Nobody would guess the server
# links a GPU driver because of a text label. Only `cargo tree` sees it.
#
# The docs have referenced this gate since 2026-07-13 ("The render-decoupling
# CI job enforces all of the above. Do not delete it") while no such job
# existed. This is that gate.
#
# NOTE: `cargo tree -i <crate>` reports absence as "warning: nothing to
# print." on stdout with exit code 0 — NOT a non-zero exit and not the
# "package ID not found" string the docs quote. Grepping for the wrong
# sentinel silently inverts every assertion here, which is exactly the
# failure this script exists to prevent, so the check keys on that string.
#
# `-e normal` is REQUIRED. Without it `cargo tree -i` also walks dev- and
# build-dependencies, where wgpu legitimately appears in visual examples,
# reporting a regression that is not one.
#
# It reads the graph of a SHIPPED binary, through
# crates/workspace-hack/shipping_cargo.sh. A developer's build on Linux also gets
# the shared feature list of crates/workspace-hack, which links the graphics
# stack into every program; `--developer` reads that graph, and must fail there.
#
# Usage:
#   scripts/check_render_decoupling.sh               # the shipped binary
#   scripts/check_render_decoupling.sh --developer   # shows that the gate can fail
#
# Exit codes:
#   0  — all headless and core feature-boundary checks pass
#   1  — a forbidden dependency is linked; the offending chain is printed
#   2  — unknown argument
# ============================================================================

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_DIR"

case "${1:-}" in
    "")          CARGO=("$PROJECT_DIR/crates/workspace-hack/shipping_cargo.sh"); GRAPH="shipped binary" ;;
    --developer) CARGO=(cargo); GRAPH="developer's build" ;;
    *)           echo "usage: $0 [--developer]" >&2; exit 2 ;;
esac

# The headless server. Anything reachable from here on normal edges ships in
# the `--no-ui` binary and in the wasm worker.
PKG="lunco-luncosim-server"
CORE_PKG="lunco-core"

# `naga` remains through the render-free `bevy_shader` package. Native WESL
# loading, dependency preparation and shader-cache compilation do not need wgpu.
BANNED=(wgpu bevy_render bevy_pbr bevy_core_pipeline egui winit bevy_input_focus)
CORE_BANNED=(bevy_state bevy_input_focus bevy_window)

fail=0

# PRECONDITION: the package must exist.
#
# `cargo tree -p <unknown>` exits 0 and silently IGNORES the filter, walking
# the whole workspace graph instead — which of course contains wgpu, via the
# GUI binary. So a renamed or typo'd package leaves every assertion below
# measuring the wrong graph. Today that direction happens to be loud (the
# workspace links wgpu, so it reports FAIL), but the failure is cosmetic
# luck: the same silent-filter behaviour reads as a clean PASS for any
# banned crate the workspace does not happen to contain. `cargo pkgid` is
# the invocation that actually reports an unknown package as an error.
if ! cargo pkgid -p "$PKG" >/dev/null 2>&1; then
    echo "  ERROR package '$PKG' not found in this workspace."
    echo "        The gate cannot run. If the headless server was renamed,"
    echo "        update PKG here — do not delete the check."
    exit 1
fi
if ! cargo pkgid -p "$CORE_PKG" >/dev/null 2>&1; then
    echo "  ERROR package '$CORE_PKG' not found in this workspace."
    echo "        The core feature-boundary check cannot run."
    exit 1
fi

# check_absent <package> <banned crate>
#
# The output is passed on as a here-string, not through `echo |`: `head` and
# `grep -q` stop reading early, and under `pipefail` the broken pipe of `echo`
# would end the script at the first linked crate.
check_absent() {
    local package="$1" crate="$2" out
    out="$("${CARGO[@]}" tree -p "$package" -i "$crate" -e normal 2>&1 || true)"
    # TWO distinct shapes of absence, both genuine:
    #
    #   "nothing to print"          — the crate is in the lockfile (some other
    #                                 workspace member pulls it) but nothing
    #                                 reaches it from the package. e.g. wgpu,
    #                                 which the GUI binary legitimately links.
    #   "did not match any packages" — the crate is not in the dependency
    #                                 graph at all. The strongest result.
    #
    # Treating the second as an error would fail the gate at its cleanest
    # possible state. It is safe to accept here ONLY because the `cargo
    # pkgid` precondition above already proved the package resolves — so this
    # string can no longer be the symptom of a typo'd package under test.
    if grep -qi "nothing to print\|did not match any packages" <<<"$out"; then
        printf '  ok    %-20s absent from %s\n' "$crate" "$package"
    elif grep -qi "^error" <<<"$out"; then
        # cargo itself failed — a bad manifest, an unresolvable lockfile, a
        # typo'd package name. Distinguished from "LINKED" deliberately: both
        # abort, but reporting a broken toolchain as an architecture
        # regression sends the reader to the wrong document entirely.
        printf '  ERROR %-20s cargo tree failed (not an architecture verdict)\n' "$crate"
        head -5 <<<"$out" | sed 's/^/        /'
        fail=1
    else
        printf '  FAIL  %-20s LINKED into %s\n' "$crate" "$package"
        head -20 <<<"$out" | sed 's/^/        /'
        fail=1
    fi
}

echo "── render-decoupling ($GRAPH): $PKG must link no GPU stack or UI focus ─"
for crate in "${BANNED[@]}"; do
    check_absent "$PKG" "$crate"
done

echo
echo "── workspace core must remain free of host-only Bevy features ──"
for crate in "${CORE_BANNED[@]}"; do
    check_absent "$CORE_PKG" "$crate"
done

# The rule that keeps it that way: bevy_pbr is confined to explicit render
# boundaries. The workbench is a GUI render host too; it is not reachable from
# the headless server, so it is a sanctioned enabler alongside the material
# binder and the GUI application's dev/example targets.
#
# Three sanctioned render hosts besides the material binder, all documented:
#   * `luncosim`  — always a windowed GUI app, so the full render + windowing
#                   stack is unconditional there by design.
#   * `lunco-workbench` — the rendered GUI shell; it validates Bevy's PBR shadow
#                        limits while it owns the workbench presentation.
#   * USD command and document packages — remain render-free; visual examples
#     belong to an explicit render host rather than the headless command path.
# `workspace-hack` is generated from the features of all members, the render hosts
# included, and has no part in a shipped binary; the checks above prove that.
#
# Detection is textual on purpose: it fires the moment a NEW crate adds the
# feature, which is a reviewable event, rather than waiting for the graph to
# already be poisoned.
echo
echo "── bevy_pbr feature is confined to render boundaries ───────"
ALLOWED_RE='lunco-render-bevy|lunco-render-recovery|luncosim|lunco-workbench|workspace-hack'
offenders="$(grep -l '^bevy = .*"bevy_pbr"' crates/*/Cargo.toml 2>/dev/null \
    | grep -Ev "crates/($ALLOWED_RE)/Cargo.toml" || true)"
if [ -n "$offenders" ]; then
    echo "  FAIL  a crate outside a render boundary enables bevy_pbr:"
    echo "$offenders" | sed 's/^/        /'
    echo "        Domain crates state appearance INTENT (lunco-render);"
    echo "        Keep the headless server's normal dependency graph render-free."
    fail=1
else
    echo "  ok    no unsanctioned bevy_pbr enabler"
fi

echo
if [ "$fail" -ne 0 ]; then
    echo "── render-decoupling gate FAILED ──"
    echo "See docs/architecture/render-decoupling.md."
    exit 1
fi
echo "── render-decoupling gate passed ──"
