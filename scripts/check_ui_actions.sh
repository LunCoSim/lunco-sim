#!/bin/bash
# ============================================================================
# LunCoSim — UI action check
# ============================================================================
# Every action a shipped HTML file names must be known to the code that carries
# actions out: Rhai under `assets/scripting`, a shipped scenario, or the
# application's Rust or UI manifest. An action such as `connections.fit` may also be split there into
# `"connections."` and `"fit"`. Actions built from {properties} are not checked.
#
# Every command a shipped HTML file names with `tag:command` or `tag:ui_command`
# must be a command type of a crate.
#
# The app reports an unknown action when its button is pressed and an unknown
# command when its control is drawn; this check finds both without running the
# app. Only text is read, so nothing is built.
#
# Usage:
#   scripts/check_ui_actions.sh
#
# Exit codes:
#   0  — every action is known
#   1  — an action or a command is unknown, or no actions were found
# ============================================================================

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "${LUNCO_CHECK_ROOT:-$SCRIPT_DIR/..}"

actions="$(grep -rhoE 'tag:[a-z_]*action="[^"{}]+"' assets/ui --include='*.html' | sed 's/^[^"]*"//; s/"$//' | sort -u)"
if [ -z "$actions" ]; then
    echo "  ERROR no actions found under assets/ui; the check cannot run."
    exit 1
fi

# The quoted words of every handler, one per line.
known="$({
    grep -rhoE '"[A-Za-z0-9_.-]+"' assets/scripting assets/scenarios --include='*.rhai' --exclude-dir=tests
    grep -rhoE '"[A-Za-z0-9_.-]+"' crates/*/src --include='*.rs'
    grep -hoE '"[A-Za-z0-9_.-]+"' assets/ui/runtime_surfaces.json assets/ui/surfaces/*.json
} | tr -d '"' | sort -u)"

unknown="$(awk '
    NR == FNR { known[$0]; next }
    !($0 in known) {
        dot = index($0, ".")
        if (!dot || !(substr($0, 1, dot) in known) || !(substr($0, dot + 1) in known)) print
    }' <(echo "$known") <(echo "$actions"))"

if [ -n "$unknown" ]; then
    while read -r action; do
        printf '  FAIL  %-32s %s\n' "$action" "$(grep -rlF "action=\"$action\"" assets/ui --include='*.html' | tr '\n' ' ')"
    done <<<"$unknown"
    echo "── UI action check FAILED ──"
    exit 1
fi
commands="$(grep -rhoE 'tag:(ui_)?command="[^"{}]+"' assets/ui --include='*.html' | sed 's/^[^"]*"//; s/"$//' | sort -u)"
missing=0
for command in $commands; do
    if ! grep -rqE "^pub struct $command( |;|\\{|\$)" crates/*/src --include='*.rs'; then
        printf '  FAIL  %-32s %s\n' "$command" "$(grep -rlE "command=\"$command\"" assets/ui --include='*.html' | tr '\n' ' ')"
        missing=1
    fi
done
if [ "$missing" = 1 ]; then
    echo "── UI action check FAILED: no such command ──"
    exit 1
fi
echo "── UI action check passed ($(wc -l <<<"$actions") actions, $(wc -w <<<"$commands") commands) ──"
