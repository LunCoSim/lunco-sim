#!/usr/bin/env bash
# Every background task of the UI layer must show that it is running.
#
# A panel that starts work with `AsyncComputeTaskPool::get()` and says nothing
# looks empty or finished while the work is still in flight. Start such work
# with `lunco_status_core::tracked_task::spawn_tracked[_cancellable]`, which
# keeps a `StatusBus` entry for the lifetime of the task.
#
# Checked crates are the UI crates and every crate that names
# `lunco-status-core`. Other crates cannot reach the status bus: they publish
# their own typed state (readiness holds, `pending` query fields, command
# results), and the UI crate that shows it is checked here.
#
# This is a structural reminder, not a full static analysis. Tests and comments
# are skipped. A task that needs no status entry is listed below with the number
# of pool uses accepted in its file and the reason, so a new one in the same
# file still fails, and so does an entry that is no longer needed.
#
# Usage: scripts/check_no_bare_spawn.sh

set -euo pipefail

cd "$(dirname "$0")/.."

# `path count`, with the reason above it.
ACCEPTED=$(cat <<'EOF'
# The tracked primitives themselves.
crates/lunco-status-core/src/tracked_task.rs 3
# The panel lists each submitted script as "Running…" until it answers.
crates/lunco-luncosim-ui/src/ui/rhai_repl_panel.rs 1
# Background refinement of terrain shading; no panel waits for it.
crates/lunco-luncosim-presentation/src/terrain_horizon.rs 1
# The diagram query publishes `layout_pending`; the cards stay drawn meanwhile.
crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/layout.rs 1
# The tree keeps its last rows while the next ones are derived.
crates/lunco-luncosim-edit-ui/src/ui/entity_list.rs 1
# Curve views publish their own status per request.
crates/lunco-luncosim-edit-ui/src/script_tools.rs 1
# Plots keep drawing the last points while new ones are built.
crates/lunco-viz/src/multi_series_plot.rs 1
crates/lunco-viz/src/kinds/line_plot.rs 2
# The browser says "Preparing telemetry channels…" until its first rows.
crates/lunco-viz/src/telemetry_browser.rs 1
# The task is the operating system's own file dialog.
crates/lunco-workbench-file-dialog/src/lib.rs 1
# The tab shows a spinner while its file is read or written.
crates/lunco-workbench-text-editor/src/lib.rs 2
# Workspace state is restored and saved without a panel; exit waits for it.
crates/lunco-workbench-state/src/lib.rs 3
# The perspective query publishes `preparing`; the current layout stays.
crates/lunco-workbench/src/authored_perspectives.rs 1
# The binding that owns the result holds the status entry through the parse.
crates/lunco-modelica-ui/src/ui/commands/lifecycle.rs 2
# The library tree marks the folder it is loading.
crates/lunco-modelica-ui/src/ui/panels/package_browser/mod.rs 1
EOF
)

UI_CRATE_RE='^lunco-(ui|theme|canvas|viz|workbench.*|.*-ui)$'

found="$(for manifest in crates/*/Cargo.toml; do
    crate_dir="${manifest%/Cargo.toml}"
    if [[ "${crate_dir#crates/}" =~ $UI_CRATE_RE ]] || grep -q '^lunco-status-core' "$manifest" \
        || [[ "$crate_dir" == crates/lunco-status-core ]]; then
        find "$crate_dir/src" -name '*.rs' -print
    fi
done | sort | while IFS= read -r file; do
    awk -v file="$file" '
        /^#\[cfg\(test\)\]/ { test_next = 1; next }
        test_next && /^(pub )?mod [a-z_]+ \{/ { exit }
        { test_next = 0; code = $0; sub(/\/\/.*/, "", code) }
        code ~ /AsyncComputeTaskPool::get\(\)/ { print file, NR }
    ' "$file"
done)"

awk '
    NR == FNR {
        if ($0 !~ /^#/ && NF) accepted[$1] = $2
        next
    }
    NF { count[$1]++; lines[$1] = lines[$1] " " $2 }
    END {
        for (file in count) if (count[file] > accepted[file] + 0) {
            printf "  FAIL  %s: %d untracked task(s), %d accepted; lines%s\n", file, count[file], accepted[file], lines[file]
            failed = 1
        }
        for (file in accepted) if (count[file] + 0 < accepted[file]) {
            printf "  FAIL  %s: accepts %d but has %d; lower or remove its entry\n", file, accepted[file], count[file]
            failed = 1
        }
        if (failed) {
            print "Start the task with lunco_status_core::tracked_task::spawn_tracked, or"
            print "accept it in scripts/check_no_bare_spawn.sh with the reason."
            exit 1
        }
        print "ok - every background task of the UI layer shows that it is running."
    }
' <(echo "$ACCEPTED") <(echo "$found")
