#!/bin/bash
# ============================================================================
# LunCoSim — UI boundary check
# ============================================================================
# Asserts the contract in docs/architecture/11-workbench.md, section 11:
#
#   1. `lunco-ui` reaches no domain crate, directly or through another crate.
#   2. A domain crate names neither `lunco-ui` nor a UI toolkit. It publishes
#      typed data and accepts typed commands. Optional dependencies count: a
#      domain crate must not grow a `ui` feature.
#   3. A UI crate does not change a document in place. A window holds copies of
#      the simulation's documents, so a change made there is lost: send a command.
#
# UI crates are `lunco-ui`, `lunco-theme`, `lunco-canvas`, `lunco-viz`,
# `lunco-workbench*` and every `lunco-*-ui`.
#
# Only manifests and UI sources are read, so nothing is built or downloaded. Optional and
# platform-specific dependencies are followed; dev- and build-dependencies do
# not ship and are skipped.
#
# Usage:
#   scripts/check_ui_boundary.sh
#
# Exit codes:
#   0  — the rules hold
#   1  — a rule is broken, or an exception below is no longer needed
# ============================================================================

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "${LUNCO_CHECK_ROOT:-$SCRIPT_DIR/..}"

UI_PKG="lunco-ui"

# Crates `lunco-ui` must never reach. Contract crates that a domain shares with
# everyone (`lunco-cosim-core`, `lunco-telemetry-core`) are not domain crates.
DOMAIN_RE='^lunco-(modelica|usd|sysml|networking|avatar|celestial|environment|physics|mobility|terrain|hardware|obstacle|geotiff|materials|fmi|cosim$|scene|luncosim|camera|scripting|experiments|behavior|updater)'

# Crates that may name a UI toolkit or `lunco-ui`.
UI_RE='^lunco-(ui|theme|canvas|viz|workbench.*|.*-ui)$'

# Dependencies that make a crate a UI crate.
TOOLKIT_RE='^(lunco-ui|lunco-theme|lunco-workbench|lunco-workbench-widgets|egui|egui_[a-z0-9_]+|bevy_egui|bevy_hui|bevy_flair)$'

# Domain crates that still draw with egui, each with the work that removes it.
# This list only shrinks: an entry whose crate no longer needs it fails here.
declare -A EXCEPTIONS=(
    [lunco-networking]="connection dialog and presence overlays; moves with the menus and dialogs"
    [lunco-updater]="update dialog; moves with the menus and dialogs"
    [lunco-usd-viewport-runtime]="registers preview images with egui; moves with the USD viewport panel"
)

fail=0

# One "crate dependency" pair per normal dependency in the workspace.
edges="$(awk '
    { sub(/\r$/, "") }
    FNR == 1 { inside = 0; crate = FILENAME; sub(/\/Cargo.toml$/, "", crate); sub(/.*\//, "", crate) }
    /^\[/ {
        inside = ($0 ~ /(^\[|\.)dependencies\]$/)
        if ($0 ~ /(^\[|\.)dependencies\.[A-Za-z0-9_-]+\]$/) {
            name = $0; sub(/.*dependencies\./, "", name); sub(/\]$/, "", name); print crate, name
        }
        next
    }
    inside && match($0, /^[A-Za-z0-9_-]+/) { print crate, substr($0, RSTART, RLENGTH) }
' crates/*/Cargo.toml)"

# Without its manifest the reachability rule would pass on an empty graph.
if ! grep -q "^$UI_PKG " <<<"$edges"; then
    echo "  ERROR no dependencies found for '$UI_PKG'; the check cannot run."
    exit 1
fi

echo "── $UI_PKG must reach no domain crate ──"
reached="$(awk -v root="$UI_PKG" -v domain="$DOMAIN_RE" '
    { targets[$1] = targets[$1] " " $2 }
    END {
        queue[1] = root; path[root] = root; last = 1
        for (at = 1; at <= last; at++) {
            count = split(targets[queue[at]], next_crates, " ")
            for (n = 1; n <= count; n++) {
                crate = next_crates[n]
                if (crate in path) continue
                path[crate] = path[queue[at]] " -> " crate
                if (crate ~ domain) print path[crate]
                queue[++last] = crate
            }
        }
    }' <<<"$edges")"
if [ -n "$reached" ]; then
    echo "  FAIL  reaches:"
    sed 's/^/        /' <<<"$reached"
    fail=1
else
    echo "  ok"
fi

echo "── domain crates must not name $UI_PKG or a UI toolkit ──"
offenders="$(awk -v ui="$UI_RE" -v toolkit="$TOOLKIT_RE" '
    $1 !~ ui && $2 ~ toolkit { used[$1] = used[$1] " " $2 }
    END { for (crate in used) print crate used[crate] }' <<<"$edges" | sort)"
needed=" "
while read -r crate used; do
    [ -z "$crate" ] && continue
    if [ -n "${EXCEPTIONS[$crate]:-}" ]; then
        needed="$needed$crate "
        printf '  known %-28s %s\n' "$crate" "${EXCEPTIONS[$crate]}"
    else
        printf '  FAIL  %-28s %s\n' "$crate" "$used"
        fail=1
    fi
done <<<"$offenders"
for crate in "${!EXCEPTIONS[@]}"; do
    if [[ "$needed" != *" $crate "* ]]; then
        printf '  FAIL  %-28s no longer needs its exception; remove it from this script\n' "$crate"
        fail=1
    fi
done

echo "── UI crates must not change documents in place ──"
# Session restore opens a stand-in and sends the same buffer to the simulation;
# the browser download runs where the window owns the documents.
changes="$(awk '
    FNR == 1 { tests = 0 }
    /^mod tests/ { tests = 1 }
    !tests && /\.host_mut\(/ { print FILENAME ":" FNR }
' $(find crates/lunco-*-ui/src crates/lunco-workbench*/src -name '*.rs') | sort -u \
    | grep -vE '^crates/lunco-usd-ui/src/ui/(session_codec|mod)\.rs:' || true)"
if [ -n "$changes" ]; then
    sed 's/^/  FAIL  /' <<<"$changes"
    fail=1
else
    echo "  ok"
fi

if [ "$fail" -ne 0 ]; then
    echo "── UI boundary check FAILED ──"
    exit 1
fi
echo "── UI boundary check passed ──"
