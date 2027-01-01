#!/usr/bin/env bash
#
# run_scene_tests.sh — build the production luncosim runner ONCE, then run every
# authored scene test: manually stepped headless Rhai tests, pixel graphics tests,
# GPU render-contract tests, and editor tests, selected by the Rhai observer's
# `TEST_KIND` declaration.
#
# Each headless scene is an authored USD file whose attached Rhai scenario ends
# in `emit("<CHANNEL>", "PASS"|"FAIL")`. `luncosim test` runs it headless and
# with a manual clock (no window, no GPU, no realtime pacing) and
# exits 0 = PASS, 1 = FAIL, 2 = no verdict. Render-only scenes run through
# `scripts/run_render_scene_tests.sh` using the same production binary in
# GPU-full offscreen mode. Render-contract tests use the same production GPU
# host but do not request a pixel take.
#
#   ./scripts/run_scene_tests.sh              # all scenes
#   ./scripts/run_scene_tests.sh drivetrain   # only scenes matching a substring
#   ./scripts/run_scene_tests.sh --exact joint # exactly scenes/tests/joint.usda
#   ./scripts/run_scene_tests.sh --no-build   # reuse target/debug/luncosim
#   ./scripts/run_scene_tests.sh --bin /path/to/luncosim --no-build
#   ./scripts/run_scene_tests.sh -j 4         # four headless processes (default)
#   ./scripts/run_scene_tests.sh -j 1         # serial execution for diagnosis
#   ./scripts/run_scene_tests.sh --stress     # + optional diagnostic second pass
#   ./scripts/run_scene_tests.sh --headless   # only scenes that need no graphics
#   ./scripts/run_scene_tests.sh --headless --shard 2/4  # the second quarter of them
#
# Exits non-zero if ANY scene fails, produces no verdict, or hangs past
# SCENE_TIMEOUT (default 900s) IN THE GATE PASS. READINESS_TIMEOUT is a separate
# wall-clock budget for asynchronous scene materialization and Modelica startup;
# it must not shorten a valid long-running mission. SCENE_MAX_TICKS is the
# simulated-time liveness bound passed to every production scene run; it is
# deliberately independent of both wall-clock budgets.
#
# ── The gate pass vs the --stress pass ──────────────────────────────────────
#
# The GATE runs every scene with `--threads 1 --jitter 0`: one compute thread
# and an exactly-fixed manual dt. These settings make the input profile
# repeatable; they do not prove that every authoritative result is bitwise
# reproducible.
#
# `--stress` adds a SECOND, clearly separated pass over the same scenes with
# `--threads 0` (Bevy's default task-pool allocation, also used by GUI
# DefaultPlugins) and `--jitter 0.4` (seeded pseudo-random dt). It changes both
# settings, so a failure identifies stress-profile sensitivity only. Run
# separate controlled profiles to attribute thread-pool versus dt sensitivity:
#
#   --threads 1 --jitter 0.4  => vary dt while holding Compute width fixed
#   --threads 0 --jitter 0    => vary pool width while holding dt fixed
#
# The stress pass is reported SEPARATELY and does NOT affect the exit code. It
# is diagnostic, not a gate: the project has not established a whole-simulation
# repeatability contract for those profiles, and a seeded dt sequence alone
# cannot establish one.
#
# `-j/--jobs` bounds the number of independent production processes in either
# headless pass. It does not change the gate's `--threads 1`
# setting. Graphics scenes remain a separate serial acceptance pass because
# they share the offscreen renderer/GPU. Editor scenes use the production
# windowed host because preview/document/selection APIs are UI-owned.

set -uo pipefail

# The name of a scene is its file name without `.usda` or `.usdc`.
scene_name() {
    local name="${1##*/}"
    printf '%s' "${name%.usd[ac]}"
}

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT" || exit 1
# shellcheck source=python_interpreter.sh
source "$REPO_ROOT/scripts/python_interpreter.sh"
PYTHON="$(resolve_python)" || exit 2

# Acceptance runs use a throwaway configuration root, in-memory settings, and
# no runtime-overlay reads or writes. The configuration root isolates process
# settings; Twin workspace state lives beside each Twin in its .lunco folder.
export LUNCOSIM_EPHEMERAL_SETTINGS=1
export LUNCOSIM_ISOLATED_RUN=1
export LUNCOSIM_CONFIG="$REPO_ROOT/target/scene-tests/config-suite-$$"

# ── Stress-pass configuration ───────────────────────────────────────────────
STRESS=0
STRESS_THREADS=0     # 0 = use Bevy's default task-pool allocation
STRESS_JITTER=0.4    # +/- 40% dt, i.e. frame times from 10 ms to 23 ms at 60 Hz
STRESS_SEED=12345    # FIXED: repeat the stress profile's jitter dt sequence
BUILD=1
BIN="${LUNCOSIM_BIN:-target/debug/luncosim}"
JOBS=4               # independent production processes, not Bevy test threads
SCENE_API_PORT_BASE="${SCENE_API_PORT_BASE:-4900}"

# ── Per-scene wall-clock bound ──────────────────────────────────────────────
#
# Deliberately GENEROUS: this is a liveness backstop, not a performance budget.
# Its job is only to stop one wedged scene from taking the whole gate down with
# it; a scene slow enough to trip it is a finding either way. Long authored
# missions are valid, so this is intentionally larger than the startup budget.
# Override for a slower machine with `SCENE_TIMEOUT=1800 ./scripts/run_scene_tests.sh`.
SCENE_TIMEOUT="${SCENE_TIMEOUT:-900}"
READINESS_TIMEOUT="${READINESS_TIMEOUT:-420}"
SCENE_MAX_TICKS="${SCENE_MAX_TICKS:-36000}"
# One reference for every computer: the simulation has the same bits on all of them.
DETERMINISM_REFERENCE="${LUNCOSIM_DETERMINISM_REFERENCE:-$REPO_ROOT/scripts/tests/fixtures/deterministic-physics-reference.json}"

# ── Arguments ───────────────────────────────────────────────────────────────
#
# The default is convenient for a clean checkout. `--no-build` is the important
# authoring path: after a Rust build has produced the production binary, edits
# to USD/Rhai rerun against that exact binary and do not compile or restart the
# core. A binary override is explicit so a caller cannot accidentally validate
# a stale executable from another worktree.
FILTER=""
EXACT=0
HEADLESS_ONLY=0
SHARD_INDEX=1
SHARD_COUNT=1
while (($# > 0)); do
    case "$1" in
        --stress)
            STRESS=1
            shift
            ;;
        --no-build)
            BUILD=0
            shift
            ;;
        --build)
            BUILD=1
            shift
            ;;
        --exact)
            EXACT=1
            shift
            ;;
        --headless)
            HEADLESS_ONLY=1
            shift
            ;;
        --shard)
            if ! [[ "${2:-}" =~ ^([1-9][0-9]*)/([1-9][0-9]*)$ ]] \
                || ((BASH_REMATCH[1] > BASH_REMATCH[2])); then
                echo "--shard needs INDEX/COUNT, for example 2/4" >&2
                exit 2
            fi
            SHARD_INDEX="${BASH_REMATCH[1]}"
            SHARD_COUNT="${BASH_REMATCH[2]}"
            shift 2
            ;;
        --bin)
            if (($# < 2)); then
                echo "--bin needs an executable path" >&2
                exit 2
            fi
            BIN="$2"
            shift 2
            ;;
        --bin=*)
            BIN="${1#--bin=}"
            shift
            ;;
        -j|--jobs)
            if (($# < 2)); then
                echo "$1 needs a positive number" >&2
                exit 2
            fi
            JOBS="$2"
            shift 2
            ;;
        -j*)
            JOBS="${1#-j}"
            shift
            ;;
        --jobs=*)
            JOBS="${1#--jobs=}"
            shift
            ;;
        -h|--help)
            sed -n '2,48p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        --*)
            echo "unknown option: $1" >&2
            exit 2
            ;;
        *)
            if [[ -n "$FILTER" ]]; then
                echo "only one scene substring filter is supported" >&2
                exit 2
            fi
            FILTER="$1"
            shift
            ;;
    esac
done

if ! [[ "$JOBS" =~ ^[1-9][0-9]*$ ]]; then
    echo "--jobs/-j needs a positive integer: $JOBS" >&2
    exit 2
fi

if ((SHARD_COUNT > 1 && !HEADLESS_ONLY)); then
    echo "--shard divides the headless scenes; add --headless" >&2
    exit 2
fi

if ((EXACT)) && [[ -z "$FILTER" ]]; then
    echo "--exact needs a scene name or path" >&2
    exit 2
fi

# ── The scene list ──────────────────────────────────────────────────────────
#
# Paths are relative to `assets/`, exactly as `--scene` wants them.
#
# DISCOVERED, never hand-listed: everything in `assets/scenes/tests/` is a test,
# and this gate runs all of it. A hand-written array is a place tests go to die —
# eleven scenes with real scenarios sat outside the old list, passing when run by
# hand and gating nothing.
#
# not because its name ends in `_test`, and `lunco-assets`'s `is_test_asset` reads
# the same fact to keep them out of the UI's Scene menu.
#
# The production binary owns composed-USD and Rhai discovery. The shell runner
# consumes that result instead of maintaining a second scene classifier.
#
# With BUILD=1 this is the ONLY cargo invocation in the script; the runs below
# execute the built binary directly. With BUILD=0 there is no Cargo access at
# all, which is the fast script/scene iteration path.
if ((BUILD)); then
    echo "==> building luncosim test runner (one cargo invocation, -j 4)"
    if ! cargo build -q -p lunco-luncosim --bin luncosim -j 4; then
        echo "BUILD FAILED — no scenes run" >&2
        exit 2
    fi
else
    echo "==> reusing production luncosim binary (--no-build): $BIN"
fi
if [[ ! -x "$BIN" ]]; then
    echo "production binary is missing or not executable: $BIN" >&2
    exit 2
fi
if [[ ! -f "$DETERMINISM_REFERENCE" ]]; then
    echo "determinism reference is missing: $DETERMINISM_REFERENCE" >&2
    exit 2
fi
DETERMINISM_ARGS=(--determinism-reference "$DETERMINISM_REFERENCE")

# Classify through the production binary's composed-USD + Rhai discovery. This
# is the only source of truth for scene-test execution domains.
LIST_OUTPUT="$("$BIN" test --list)" || {
    echo "scene test discovery failed" >&2
    exit 2
}
SCENES=()
GRAPHICS_SCENES=()
RENDER_CONTRACT_SCENES=()
EDITOR_SCENES=()
SKIPPED_SCENES=()
while IFS=$'\t' read -r kind scene missing; do
    [[ -n "${scene:-}" ]] || continue
    # The program lacks an optional runtime this test declares.
    if [[ -n "$missing" ]]; then
        [[ "$scene" == *"$FILTER"* ]] && SKIPPED_SCENES+=("$(scene_name "$scene") — needs $missing")
        continue
    fi
    case "$kind" in
        headless) SCENES+=("$scene") ;;
        graphics) GRAPHICS_SCENES+=("$scene") ;;
        render-contract) RENDER_CONTRACT_SCENES+=("$scene") ;;
        editor) EDITOR_SCENES+=("$scene") ;;
        *) echo "unknown scene test kind '$kind' for '$scene'" >&2; exit 2 ;;
    esac
done <<< "$LIST_OUTPUT"

# A scene without a test program, or a scenario that no scene binds, is a part
# that some test names. One that nothing names is a test that never runs.
is_named() {
    local file="$1" name
    name="$(basename "$file")"
    grep -rqwF --include='*.rhai' --include='*.usda' --include='*.py' --include='*.sh' \
        --include='*.rs' --include='*.toml' --exclude="$name" \
        -e "${name%.*}" assets/scenarios assets/scenes scripts crates
}
if [[ -z "$FILTER" ]]; then
    unrun=()
    while IFS= read -r scene; do
        grep -Fq $'\t'"${scene#assets/}" <<< "$LIST_OUTPUT" || is_named "$scene" || unrun+=("$scene")
    done < <(find assets/scenes/tests -name .lunco -prune -o -name '*.usd[ac]' -print | sort)
    # A binary scene has no text to search; it binds the scenario of its own name.
    # `TEST_SCENE` names the scene that the editor gate attaches the scenario to.
    # `TEST_NOT_RUN` says why no gate can run the scenario.
    while IFS= read -r script; do
        reason="$(sed -nE 's/^const TEST_NOT_RUN = "(.+)";$/\1/p' "$script")"
        if [[ -n "$reason" ]]; then
            echo "==> NOT RUN $(basename "$script" .rhai) — $reason"
            continue
        fi
        grep -Eq "/$(basename "$script" .rhai)\.usdc$" <<< "$LIST_OUTPUT" && continue
        grep -qE '^const TEST_SCENE = "' "$script" || is_named "$script" || unrun+=("$script")
    done < <(find assets/scenarios/tests -name '*.rhai' | sort)
    if ((${#unrun[@]})); then
        echo "no test runs or names these files; give each a test scene or remove it:" >&2
        printf '  %s\n' "${unrun[@]}" >&2
        exit 2
    fi
fi

if [[ -n "$FILTER" ]]; then
    filtered=()
    for s in "${SCENES[@]}"; do
        if ((EXACT)); then
            [[ "$(scene_name "$s")" == "$FILTER" || "$s" == "$FILTER" ]] && filtered+=("$s")
        else
            [[ "$s" == *"$FILTER"* ]] && filtered+=("$s")
        fi
    done
    SCENES=("${filtered[@]}")

    filtered=()
    for s in "${GRAPHICS_SCENES[@]}"; do
        if ((EXACT)); then
            [[ "$(scene_name "$s")" == "$FILTER" || "$s" == "$FILTER" ]] && filtered+=("$s")
        else
            [[ "$s" == *"$FILTER"* ]] && filtered+=("$s")
        fi
    done
    GRAPHICS_SCENES=("${filtered[@]}")

    filtered=()
    for s in "${RENDER_CONTRACT_SCENES[@]}"; do
        if ((EXACT)); then
            [[ "$(scene_name "$s")" == "$FILTER" || "$s" == "$FILTER" ]] && filtered+=("$s")
        else
            [[ "$s" == *"$FILTER"* ]] && filtered+=("$s")
        fi
    done
    RENDER_CONTRACT_SCENES=("${filtered[@]}")

    filtered=()
    for s in "${EDITOR_SCENES[@]}"; do
        if ((EXACT)); then
            [[ "$(scene_name "$s")" == "$FILTER" || "$s" == "$FILTER" ]] && filtered+=("$s")
        else
            [[ "$s" == *"$FILTER"* ]] && filtered+=("$s")
        fi
    done
    EDITOR_SCENES=("${filtered[@]}")
fi

if ((HEADLESS_ONLY)); then
    GRAPHICS_SCENES=()
    RENDER_CONTRACT_SCENES=()
    EDITOR_SCENES=()
    shard=()
    for index in "${!SCENES[@]}"; do
        if ((index % SHARD_COUNT == SHARD_INDEX - 1)); then
            shard+=("${SCENES[$index]}")
        fi
    done
    SCENES=("${shard[@]}")
fi

if [[ ${#SCENES[@]} -eq 0 && ${#GRAPHICS_SCENES[@]} -eq 0 && ${#RENDER_CONTRACT_SCENES[@]} -eq 0 && ${#EDITOR_SCENES[@]} -eq 0 ]]; then
    for skipped in "${SKIPPED_SCENES[@]}"; do echo "skipped: $skipped" >&2; done
    echo "no runnable scene matches filter '${FILTER:-all}'" >&2
    exit 2
fi
for s in "${GRAPHICS_SCENES[@]}"; do
    echo "==> QUEUE $(scene_name "$s") — graphics assertion"
done
for s in "${RENDER_CONTRACT_SCENES[@]}"; do
    echo "==> QUEUE $(scene_name "$s") — render-contract assertion"
done
for s in "${EDITOR_SCENES[@]}"; do
    echo "==> QUEUE $(scene_name "$s") — editor assertion"
done

# ── Run each scene ──────────────────────────────────────────────────────────
LOG_DIR="target/scene-tests"
mkdir -p "$LOG_DIR"

names=()
statuses=()
details=()
overall=0

# One worker writes one result record and one log. The parent owns the ordered
# summary and exit status, so background processes never mutate shared arrays or
# interleave diagnostic output. Result files are under target/ and are atomic so
# a completed process cannot be mistaken for a partially written result.
run_one_scene() {
    local index="$1"
    local scene="$2"
    local suffix="$3"
    shift 3
    local name="$(scene_name "$scene")"
    local log="$LOG_DIR/$name${suffix}.log"
    local result="$SCENE_RESULTS_DIR/$index"
    local result_tmp="$result.tmp"
    local code status summary

    # WALL-CLOCK bounded, because `--max-ticks` is not a bound on hanging.
    # `--max-ticks` can only fire between ticks; `scenes/tests/rover_comparison`
    # can spin forever inside one physics step, so the runner must report a
    # named hang rather than wedge the complete gate.
    LUNCOSIM_CONFIG="$LOG_DIR/config-${name}${suffix}-$$-$index" \
        LUNCOSIM_BIN="$BIN" "$PYTHON" scripts/api/run_headless_scene_test.py \
        --port "$((SCENE_API_PORT_BASE + index))" --log "$log" --timeout "$SCENE_TIMEOUT" -- \
        --scene "$scene" --max-ticks "$SCENE_MAX_TICKS" \
        "${DETERMINISM_ARGS[@]}" \
        "$@" --readiness-timeout "$READINESS_TIMEOUT"
    code=$?

    # The one-line summary `luncosim test` prints last; falls back to the exit code.
    summary="$(grep -E '^luncosim test (PASS|FAIL|NO-VERDICT)' "$log" | tail -1)"
    case $code in
        0) status="PASS" ;;
        1) status="FAIL" ;;
        2) status="NO-VERDICT" ;;
        # 124 is the owned process boundary's timeout: the scene never finished. Named, not folded
        # into ERROR — a hang and a crash need different investigations.
        124) status="HUNG(${SCENE_TIMEOUT}s)" ;;
        *) status="ERROR($code)" ;;
    esac

    {
        printf '%s\n' "$status"
        printf '%s\n' "${summary:-see $log}"
    } >"$result_tmp"
    mv -f "$result_tmp" "$result"
}

run_scene_batch() {
    local phase="$1"
    local suffix="$2"
    shift 2
    local -a test_args=("$@")
    local result_dir="$LOG_DIR/.results-${phase}-$$"
    local count="${#SCENES[@]}"
    local limit="$JOBS"
    local next=0
    local running=0
    local index pid reaped status summary name
    declare -A active=()

    BATCH_NAMES=()
    BATCH_STATUSES=()
    BATCH_DETAILS=()
    if ((count == 0)); then
        return
    fi
    if ((limit > count)); then
        limit="$count"
    fi

    mkdir -p "$result_dir"
    SCENE_RESULTS_DIR="$result_dir"
    echo "==> $phase pass: ${test_args[*]} ($limit parallel production processes)"

    while ((next < count || running > 0)); do
        while ((next < count && running < limit)); do
            echo "==> START $(scene_name "${SCENES[$next]}") ($phase)"
            run_one_scene "$next" "${SCENES[$next]}" "$suffix" "${test_args[@]}" &
            active[$next]="$!"
            ((next++))
            ((running++))
        done

        if ((running > 0)); then
            # Bash reaps whichever worker finishes first. The result record is
            # the stable completion signal; scanning it also collects workers
            # that finished in the same interval and reaps their PIDs explicitly.
            wait -n || true
            reaped=0
            for index in "${!active[@]}"; do
                if [[ -f "$result_dir/$index" ]]; then
                    wait "${active[$index]}" || true
                    unset "active[$index]"
                    ((running--))
                    ((reaped++))
                fi
            done

            # A worker that dies before writing its record must not leave the
            # scheduler waiting forever. Report it as a launcher error and keep
            # the remaining scenes running.
            if ((reaped == 0)); then
                for index in "${!active[@]}"; do
                    pid="${active[$index]}"
                    if ! kill -0 "$pid" 2>/dev/null; then
                        wait "$pid" || true
                        printf 'ERROR(launcher)\nsee missing result for %s\n' "${SCENES[$index]}" >"$result_dir/$index"
                        unset "active[$index]"
                        ((running--))
                        break
                    fi
                done
            fi
        fi
    done

    # Preserve discovery order in the report even though execution completes
    # out of order.
    for ((index = 0; index < count; index++)); do
        name="$(scene_name "${SCENES[$index]}")"
        if [[ -f "$result_dir/$index" ]]; then
            IFS= read -r status < "$result_dir/$index" || status="ERROR(launcher)"
            summary="$(sed -n '2p' "$result_dir/$index")"
        else
            status="ERROR(launcher)"
            summary="see missing result for ${SCENES[$index]}"
        fi
        BATCH_NAMES+=("$name")
        BATCH_STATUSES+=("$status")
        BATCH_DETAILS+=("${summary:-see $LOG_DIR/$name${suffix}.log}")

        if [[ "$status" != "PASS" ]]; then
            echo "    $name: $status — last 20 log lines:"
            if [[ -f "$LOG_DIR/$name${suffix}.log" ]]; then
                tail -20 "$LOG_DIR/$name${suffix}.log" | sed 's/^/    | /'
            else
                echo "    | log is missing; inspect the worker launcher and result record"
            fi
        fi
    done
}

run_scene_batch "gate" "" --threads 1 --jitter 0
names=("${BATCH_NAMES[@]}")
statuses=("${BATCH_STATUSES[@]}")
details=("${BATCH_DETAILS[@]}")
for status in "${statuses[@]}"; do
    [[ "$status" == "PASS" ]] || overall=1
done

# ── GPU render pass ─────────────────────────────────────────────────────────
# Pixel render scenes are a separate acceptance class because their assertions
# are pixels, not physics telemetry. The
# helper still uses this already-built production binary and exits non-zero on
# missing assets, wrong pixels, pipeline warnings, hangs, or incomplete frames.
if [[ ${#GRAPHICS_SCENES[@]} -gt 0 ]]; then
    echo
    echo "==> GPU render pass (production offscreen renderer)"
    if ((EXACT)); then
        render_args=(--exact "$FILTER")
    else
        render_args=("$FILTER")
    fi
    if ! LUNCOSIM_BIN="$BIN" "$REPO_ROOT/scripts/run_render_scene_tests.sh" "${render_args[@]}"; then
        overall=1
    fi
fi

# ── GPU render-contract pass ───────────────────────────────────────────────
# These scenes exercise the production shader/material/render diagnostic
# boundary but intentionally do not promise a color-phase item. Running them
# through the pixel recorder would turn a correct negative shader diagnostic
# into a readiness timeout, or force the recorder to accept an empty frame.
if [[ ${#RENDER_CONTRACT_SCENES[@]} -gt 0 ]]; then
    echo
    echo "==> GPU render-contract pass (production offscreen renderer)"
    if ((EXACT)); then
        contract_args=(--exact "$FILTER")
    else
        contract_args=("$FILTER")
    fi
    if ! LUNCOSIM_BIN="$BIN" "$REPO_ROOT/scripts/run_render_contract_tests.sh" "${contract_args[@]}"; then
        overall=1
    fi
fi

# ── Production editor pass ──────────────────────────────────────────────────
if [[ ${#EDITOR_SCENES[@]} -gt 0 ]]; then
    echo
    echo "==> editor pass (production windowed host)"
    if ((EXACT)); then
        editor_args=(--exact "$FILTER")
    else
        editor_args=("$FILTER")
    fi
    if ! LUNCOSIM_BIN="$BIN" "$REPO_ROOT/scripts/run_editor_scene_tests.sh" "${editor_args[@]}"; then
        overall=1
    fi
fi

# ── Twin verification suite pass ────────────────────────────────────────────
# `luncosim twin` and the override flags are read before any app exists, so no
# scene test can observe them. The fixture has three unusable entries: status
# must name them and exit 1, and show the folder an override puts in place.
if [[ -z "$FILTER" || "twin_dependencies_status" == *"$FILTER"* ]]; then
    echo
    echo "==> Twin dependency status (luncosim twin status)"
    status_log="$LOG_DIR/twin_dependencies_status.log"
    status_twins=assets/scenes/tests/twin_dependencies
    "$BIN" twin status --json --twin "$status_twins/site" \
        --twin-override engine="$status_twins/thruster" >"$status_log" 2>&1
    status_exit=$?
    if [[ $status_exit -ne 1 ]] \
        || ! grep -q '"problem": "twin-dependency-missing"' "$status_log" \
        || ! grep -q '"overridden_by": "--twin-override"' "$status_log" \
        || ! "$BIN" twin status --twin "$status_twins/griffin" >>"$status_log" 2>&1; then
        echo "FAIL  twin_dependencies_status: expected exit 1 with the override and the unusable entries, then 0 (exit $status_exit, log $status_log)"
        overall=1
    else
        echo "PASS  twin_dependencies_status: overrides and unusable entries are listed"
    fi
fi

# `luncosim test-twin` answers with a process exit code, which no scene test
# can observe. The fixture Twin has one passing and one failing case: the suite
# must name both verdicts and exit 1; a Twin whose cases all pass exits 0.
if [[ -z "$FILTER" || "twin_verification_suite" == *"$FILTER"* ]]; then
    echo
    echo "==> Twin verification suite pass (luncosim test-twin)"
    suite_log="$LOG_DIR/twin_verification_suite.log"
    "$BIN" test-twin --twin assets/scenes/fixtures/twin_verification_suite >"$suite_log" 2>/dev/null
    suite_status=$?
    if [[ $suite_status -ne 1 ]] \
        || ! grep -q "^  PASS  Suite::Passes" "$suite_log" \
        || ! grep -q "^  FAIL  Suite::Fails" "$suite_log" \
        || ! grep -q "engine=" "$suite_log"; then
        echo "FAIL  twin_verification_suite: expected exit 1 with one PASS and one FAIL case (exit $suite_status, log $suite_log)"
        overall=1
    else
        echo "PASS  twin_verification_suite: mixed Twin reports both cases and exits 1"
    fi
    if ! "$BIN" test-twin --twin assets/scenes/tests/sysml_async_analysis >>"$suite_log" 2>/dev/null; then
        echo "FAIL  twin_verification_suite: a passing Twin must exit 0 (log $suite_log)"
        overall=1
    fi
    # A PASS does not count while a program of the scene is dead, and a declared
    # program fault must come. Both cases of this copy report PASS and must fail.
    fault_root="$(mktemp -d)"
    cp -r assets/scenes/fixtures/twin_verification_suite "$fault_root/"
    for case_script in passes fails; do
        if [[ "$case_script" == passes ]]; then
            channel=SUITE_PASSES
            start='this.task = once(|m| { throw "suite fault"; });'
        else
            channel=SUITE_FAILS
            start='expect_script_fault("a fault that never comes");'
        fi
        cat >"$fault_root/twin_verification_suite/$case_script.rhai" <<RHAI
fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    $start
}

fn on_tick(me, ctx) {
    this.ticks += 1;
    if this.ticks == 5 { report_verdict([t_true(true, "holds")], "SUITE", "$channel"); }
}
RHAI
    done
    fault_log="$LOG_DIR/twin_script_faults.log"
    "$BIN" test-twin --twin "$fault_root/twin_verification_suite" >"$fault_log" 2>/dev/null
    fault_status=$?
    if [[ $fault_status -ne 1 ]] \
        || ! grep -q "^  FAIL  Suite::Passes" "$fault_log" \
        || ! grep -q "program fault: .*passes.rhai:7: .*suite fault" "$fault_log" \
        || ! grep -q "^  FAIL  Suite::Fails" "$fault_log" \
        || ! grep -q "a fault that never comes" "$fault_log"; then
        echo "FAIL  twin_script_faults: a dead program or a missing declared fault must fail its case (exit $fault_status, log $fault_log)"
        overall=1
    else
        echo "PASS  twin_script_faults: program faults fail a case and name program and line"
    fi
    rm -rf "$fault_root"
fi

# `luncosim run` starts no simulation, so no scene test can observe it. The
# library must write the recorded text, and the starter with generated scenes
# must write the scenes it ships and pass its own cases.
if [[ -z "$FILTER" || "generated_scenes" == *"$FILTER"* ]]; then
    echo
    echo "==> generated scenes pass (luncosim run)"
    generated_log="$LOG_DIR/generated_scenes.log"
    starter=assets/starters/generated
    if "$BIN" run assets/scripting/tests/command_line/test_usd_write.rhai >"$generated_log" 2>&1; then
        echo "PASS  generated_scenes: usd_write.rhai writes the recorded text"
    else
        echo "FAIL  generated_scenes: usd_write.rhai writes another text (log $generated_log)"
        overall=1
    fi
    fresh="$(mktemp -d)"
    cp -R "$starter/." "$fresh/"
    rm -rf "$fresh/scenes" "$fresh/.lunco"
    if ! LUNCOSIM="$BIN" sh "$fresh/build.sh" >>"$generated_log" 2>&1 \
        || ! diff -r "$starter/scenes" "$fresh/scenes" >>"$generated_log" 2>&1; then
        echo "FAIL  generated_scenes: $starter does not write the scenes it ships (log $generated_log)."
        echo "      After an intended change run: LUNCOSIM=$BIN sh $starter/build.sh"
        overall=1
    elif ! LUNCOSIM="$BIN" sh "$fresh/test.sh" >>"$generated_log" 2>&1; then
        echo "FAIL  generated_scenes: $starter does not pass its own cases (log $generated_log)"
        overall=1
    else
        echo "PASS  generated_scenes: the starter writes the scenes it ships and passes its cases"
    fi
    rm -rf "$fresh"
fi

# Route runtime persistence is a separate two-launch boundary gate: the
# ordinary scene suite deliberately runs with runtime-overlay I/O disabled.
runtime_persistence_selected=0
for scene in "${SCENES[@]}"; do
    if [[ "$(scene_name "$scene")" == "route_runtime_persistence" ]]; then
        runtime_persistence_selected=1
        break
    fi
done
if ((runtime_persistence_selected)); then
    echo
    echo "==> route runtime persistence pass (manifest-backed production Twin)"
    if ! LUNCOSIM_BIN="$BIN" "$PYTHON" scripts/api/test_route_runtime_persistence.py; then
        overall=1
    fi
fi

startup_fault_selected=0
for scene in "${SCENES[@]}"; do
    if [[ "$(scene_name "$scene")" == "modelica_initialization_failure" ]]; then
        startup_fault_selected=1
        break
    fi
done
if ((startup_fault_selected)); then
    echo
    echo "==> terminal startup-fault process boundary"
    if ! LUNCOSIM_BIN="$BIN" "$PYTHON" scripts/api/test_scene_runner_startup_fault.py \
        --port "${STARTUP_FAULT_API_PORT:-4721}" --log "$LOG_DIR/startup_runtime_fault.log"; then
        overall=1
    fi
fi

# ── Summary table ───────────────────────────────────────────────────────────
total_scene_tests=$((
    ${#SCENES[@]} + ${#GRAPHICS_SCENES[@]} +
    ${#RENDER_CONTRACT_SCENES[@]} + ${#EDITOR_SCENES[@]}
))
echo
echo "================ headless scene test summary ================"
printf '%-28s %-12s %s\n' "SCENE" "RESULT" "DETAIL"
for i in "${!names[@]}"; do
    printf '%-28s %-12s %s\n' "${names[$i]}" "${statuses[$i]}" "${details[$i]}"
done
for skipped in "${SKIPPED_SCENES[@]}"; do
    printf '%-28s %-12s %s\n' "${skipped%% — *}" "SKIPPED" "${skipped#* — }"
done
echo "============================================================"
echo "logs: $LOG_DIR"

# ── OPTIONAL stress pass — DIAGNOSTIC ONLY, never gates ─────────────────────
if [[ $STRESS -eq 1 ]]; then
    echo
    echo "==> STRESS pass (DIAGNOSTIC — does NOT affect the exit code)"
    echo "    --threads $STRESS_THREADS (Bevy default pool allocation)  --jitter $STRESS_JITTER  --seed $STRESS_SEED"
    echo "    A scene GREEN in the gate and RED here is sensitive to the combined pool+dt profile."

    run_scene_batch "stress" ".stress" \
        --threads "$STRESS_THREADS" \
        --jitter "$STRESS_JITTER" \
        --seed "$STRESS_SEED"
    s_names=("${BATCH_NAMES[@]}")
    s_statuses=("${BATCH_STATUSES[@]}")
    s_details=("${BATCH_DETAILS[@]}")

    echo
    echo "============ stress pass (diagnostic, NOT a gate) =========="
    printf '%-28s %-12s %s\n' "SCENE" "STRESS" "DETAIL"
    for i in "${!s_names[@]}"; do
        printf '%-28s %-12s %s\n' "${s_names[$i]}" "${s_statuses[$i]}" "${s_details[$i]}"
    done
    echo "============================================================"
    echo "stress logs: $LOG_DIR/*.stress.log"
    echo "rerun the same stress profile:"
    echo "  $BIN test --scene <SCENE> --threads $STRESS_THREADS --jitter $STRESS_JITTER --seed $STRESS_SEED"
    echo "(note: stress changes both pool allocation and dt; use separate controlled runs to attribute a failure.)"
    echo "  $BIN test --scene <SCENE> --threads 1 --jitter $STRESS_JITTER --seed $STRESS_SEED"
    echo "  $BIN test --scene <SCENE> --threads $STRESS_THREADS --jitter 0 --seed $STRESS_SEED"
fi

if [[ $overall -eq 0 ]]; then
    echo "ALL $total_scene_tests SCENE TESTS PASSED (gate pass), ${#SKIPPED_SCENES[@]} SKIPPED"
else
    echo "SOME SCENE TESTS FAILED (gate pass)"
fi
exit $overall
