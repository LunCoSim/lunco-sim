#!/usr/bin/env bash
# Every control that can be disabled must say why it is disabled.
#
# egui shows `on_hover_text` only while a widget is enabled, so a disabled
# control needs its own `on_disabled_hover_text` reason. This check finds each
# `ui.add_enabled(` call and fails unless `on_disabled_hover_text` follows it
# before the next `add_enabled(` call and within WINDOW lines. Workbench menu
# rows use `menu_item`, which takes the disabled reason as a required argument.
#
# This is a structural reminder, not a full static analysis. A control whose
# reason is attached elsewhere belongs on the allowlist with a justification.
#
# Usage: scripts/check_disabled_reasons.sh [path...]   (default: crates)

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

WINDOW=16

# One `path:line` per entry, '#' comments allowed.
ALLOWLIST=$(cat <<'EOF'
# Radio, checkbox and button arms of one `match`; the shared response gets
# its authored disabled reason once, after the match (line 659 is checked).
crates/lunco-luncosim-ui/src/ui/scripted_menus.rs:653
crates/lunco-luncosim-ui/src/ui/scripted_menus.rs:657
EOF
)
allowed=$(echo "$ALLOWLIST" | grep -vE '^\s*(#|$)' || true)

violations=0
while IFS= read -r site; do
    [[ -z "$site" ]] && continue
    if [[ -n "$allowed" ]] && grep -qxF "$site" <<<"$allowed"; then
        continue
    fi
    if [[ $violations -eq 0 ]]; then
        echo "error: disabled control without a disabled reason."
        echo "       Chain .on_disabled_hover_text(\"why it is disabled\") after ui.add_enabled(...)."
        echo
    fi
    violations=$((violations + 1))
    echo "  $site"
done < <(
    find "${@:-crates}" -path '*/target' -prune -o -name '*.rs' -print | sort | while IFS= read -r file; do
        awk -v file="$file" -v window="$WINDOW" '
            function report() { if (open && !explained) print file ":" start }
            {
                code = $0
                sub(/^[ \t]*\/\/.*/, "", code)
                if (open && NR - start > window) { report(); open = 0 }
                if (code ~ /add_enabled\(/) {
                    report()
                    open = 1; start = NR; explained = 0
                }
                if (open && code ~ /on_disabled_hover_text/) { explained = 1; open = 0 }
            }
            END { report() }
        ' "$file"
    done
)

if [[ $violations -gt 0 ]]; then
    echo
    echo "$violations violation(s)."
    exit 1
fi

echo "ok - every disabled control explains why it is disabled."
