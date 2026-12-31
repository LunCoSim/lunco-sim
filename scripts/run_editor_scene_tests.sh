#!/usr/bin/env bash
#
# Run authored editor-domain scene tests through the production windowed
# luncosim. These tests exercise document/preview/selection APIs that are
# intentionally absent from the headless and offscreen hosts.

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

# Editor acceptance runs are throwaway by design. Do not load or write a
# developer's settings or Twin runtime overlay while exercising a fixture.
export LUNCOSIM_EPHEMERAL_SETTINGS=1
export LUNCOSIM_ISOLATED_RUN=1
export LUNCOSIM_CONFIG="$REPO_ROOT/target/scene-tests/config-editor-suite-$$"

# A Wayland compositor may ignore a window's resize request, which the runtime
# UI size tests depend on. Run under XWayland when the session offers it.
if [[ -n "${DISPLAY:-}" ]]; then
    unset WAYLAND_DISPLAY
fi

BIN="${LUNCOSIM_BIN:-target/debug/luncosim}"
export LUNCOSIM_BIN="$BIN"
EDITOR_TIMEOUT="${EDITOR_TIMEOUT:-120}"
EDITOR_API_PORT="${EDITOR_API_PORT:-4700}"
# Scenes run this many at a time; each app uses about 1.5 GB of memory.
EDITOR_JOBS="${EDITOR_JOBS:-3}"
LOG_DIR="target/scene-tests"

if [[ ! -x "$BIN" ]]; then
    echo "editor scene gate: production binary is missing or not executable: $BIN" >&2
    exit 2
fi
if ! [[ "$EDITOR_TIMEOUT" =~ ^[1-9][0-9]*$ ]]; then
    echo "editor scene gate: EDITOR_TIMEOUT must be a positive integer" >&2
    exit 2
fi
if ! [[ "$EDITOR_API_PORT" =~ ^[1-9][0-9]*$ && "$EDITOR_API_PORT" -le 65535 ]]; then
    echo "editor scene gate: EDITOR_API_PORT must be a valid TCP port" >&2
    exit 2
fi

if ! [[ "$EDITOR_JOBS" =~ ^[1-9][0-9]*$ ]]; then
    echo "editor scene gate: EDITOR_JOBS must be a positive integer" >&2
    exit 2
fi

FILTER=""
EXACT=0
while (($# > 0)); do
    case "$1" in
        --exact)
            EXACT=1
            shift
            ;;
        --*)
            echo "editor scene gate: unknown option: $1" >&2
            exit 2
            ;;
        *)
            if [[ -n "$FILTER" ]]; then
                echo "editor scene gate: only one scene filter is supported" >&2
                exit 2
            fi
            FILTER="$1"
            shift
            ;;
    esac
done
if ((EXACT)) && [[ -z "$FILTER" ]]; then
    echo "editor scene gate: --exact needs a scene name or path" >&2
    exit 2
fi

LIST_OUTPUT="$($BIN test --list)" || {
    echo "editor scene gate: scene test discovery failed" >&2
    exit 2
}
SCENES=()
while IFS=$'\t' read -r kind scene missing; do
    [[ "$kind" == "editor" && -n "${scene:-}" ]] || continue
    if [[ -n "$missing" ]]; then
        echo "==> SKIP $(scene_name "$scene") — needs $missing"
        continue
    fi
    SCENES+=("$scene")
done <<< "$LIST_OUTPUT"

# A scenario that names a scene is attached to that scene after it has opened.
# It acts as a user of an unchanged scene, so it runs alone in real time.
while IFS=: read -r script line; do
    scene="${line#*\"}"
    scene="${scene%%\"*}"
    # The verdict of the scene's own test would pass for the scenario's.
    if grep -Fq $'\t'"$scene" <<< "$LIST_OUTPUT"; then
        echo "editor scene gate: $script names $scene, which has a test of its own" >&2
        exit 2
    fi
    SCENES+=("$scene|${script#assets/}")
done < <(grep -HE '^const TEST_SCENE = "' assets/scenarios/tests/*.rhai)

if [[ -n "$FILTER" ]]; then
    filtered=()
    for scene in "${SCENES[@]}"; do
        if ((EXACT)); then
            name="${scene##*|}"
            name="${name%.usd[ac]}"
            [[ "$(basename "$name" .rhai)" == "$FILTER" || "$scene" == "$FILTER" ]] && filtered+=("$scene")
        else
            [[ "$scene" == *"$FILTER"* ]] && filtered+=("$scene")
        fi
    done
    SCENES=("${filtered[@]}")
fi
if [[ ${#SCENES[@]} -eq 0 ]]; then
    echo "editor scene gate: no editor scene matches '${FILTER:-all}'" >&2
    exit 2
fi
if ((EDITOR_API_PORT + ${#SCENES[@]} - 1 > 65535)); then
    echo "editor scene gate: selected scenes exceed the available API port range" >&2
    exit 2
fi

# A scene runs alone when its scenario injects window input, which a second
# window would interrupt by taking focus, or sets the transport rate to measure
# real time, which a busy machine would skew.
runs_alone() {
    local script
    [[ "$1" == *"|"* ]] && return 0
    for script in $(grep -oE '[A-Za-z0-9_./-]+\.rhai' "assets/$1" | sort -u); do
        script="${script#lunco://}"
        [[ -f "assets/$script" ]] || script="$(dirname "$1")/$script"
        grep -qE 'input_pointer|input_key|input_focus|InjectWindowInput|set_rate\(' \
            "assets/$script" 2>/dev/null && return 0
    done
    return 1
}

run_scene() {
    local scene="${1%%|*}" index="$2" name log output
    local attach=()
    # Many scenes share a file name, so the log is named by the scene path.
    name="${scene#scenes/tests/}"
    name="${name%.usd[ac]}"
    if [[ "$1" == *"|"* ]]; then
        name="$(basename "${1##*|}" .rhai)"
        attach=(--scenario "lunco://${1##*|}" --rate 1)
    fi
    name="${name//\//_}"
    log="$LOG_DIR/$name.editor.log"
    if output="$(LUNCOSIM_CONFIG="$LOG_DIR/config-${name}-$$-$index" \
        "$PYTHON" scripts/api/run_editor_scene_test.py \
        --port "$((EDITOR_API_PORT + index))" \
        --timeout "$EDITOR_TIMEOUT" \
        --scene "$scene" "${attach[@]}" \
        --log "$log" 2>&1)"; then
        : > "$RESULTS/$index.pass"
    fi
    printf '==> editor %s\n%s\n' "$name" "$output"
}

mkdir -p "$LOG_DIR"
RESULTS="$LOG_DIR/results-editor-$$"
mkdir -p "$RESULTS"
alone=()
for index in "${!SCENES[@]}"; do
    if ((EDITOR_JOBS == 1)) || runs_alone "${SCENES[$index]}"; then
        alone+=("$index")
        continue
    fi
    while (($(jobs -rp | wc -l) >= EDITOR_JOBS)); do
        wait -n
    done
    run_scene "${SCENES[$index]}" "$index" &
done
wait
for index in "${alone[@]}"; do
    run_scene "${SCENES[$index]}" "$index"
done

passed=$(find "$RESULTS" -name '*.pass' | wc -l)
rm -rf "$RESULTS"
echo "editor scene gate: ${passed}/${#SCENES[@]} passed"
((passed == ${#SCENES[@]}))
