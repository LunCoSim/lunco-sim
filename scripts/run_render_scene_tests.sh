#!/usr/bin/env bash
#
# Run the GPU-backed scene tests whose Rhai observer declares `TEST_KIND =
# "graphics"`.
# The production luncosim binary is still the test subject: this script only
# supplies the offscreen capture contract and checks the authored render
# expectations against the frames and diagnostics it produced.
#
# The headless gate calls this script after building target/debug/luncosim. It
# can also be run directly after that binary has been built:
#
#   ./scripts/run_render_scene_tests.sh
#   ./scripts/run_render_scene_tests.sh hdri
#   ./scripts/run_render_scene_tests.sh --exact hdri
#   RENDER_QUALITY=balanced ./scripts/run_render_scene_tests.sh hdri
#
# RENDER_FRAMES is intentionally small. The render assertions are about settled
# scene state, not an animation sequence; the recorder's readiness gate waits
# for asynchronous visual assets before these frames begin.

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

# Render acceptance runs are throwaway by design. Do not load or write a
# developer's settings or Twin runtime overlay while exercising a fixture.
export LUNCOSIM_EPHEMERAL_SETTINGS=1
export LUNCOSIM_ISOLATED_RUN=1

BIN="${LUNCOSIM_BIN:-target/debug/luncosim}"
# Ends a hung process. A test that waits for loading reports its own stall.
RENDER_TIMEOUT="${RENDER_TIMEOUT:-900}"
RENDER_FRAMES="${RENDER_FRAMES:-3}"
RENDER_SIZE="${RENDER_SIZE:-320x180}"
RENDER_QUALITY="${RENDER_QUALITY:-high}"
RENDER_API_PORT="${RENDER_API_PORT:-4103}"
RUN_ID="$(date +%Y%m%dT%H%M%S)-$$"
LOG_DIR="target/scene-tests"
RENDER_ROOT="$LOG_DIR/render"
export LUNCOSIM_CONFIG="$REPO_ROOT/$LOG_DIR/config-render-suite-$RUN_ID"

if [[ ! -x "$BIN" ]]; then
    echo "render scene gate: production binary is missing or not executable: $BIN" >&2
    echo "build it first with: cargo build -j 4 -p lunco-luncosim --bin luncosim" >&2
    exit 2
fi

if ! [[ "$RENDER_FRAMES" =~ ^[1-9][0-9]*$ ]]; then
    echo "render scene gate: RENDER_FRAMES must be a positive integer" >&2
    exit 2
fi
case "$RENDER_QUALITY" in
    low|balanced|high) ;;
    *)
        echo "render scene gate: RENDER_QUALITY must be low, balanced, or high" >&2
        exit 2
        ;;
esac
if ! [[ "$RENDER_API_PORT" =~ ^[1-9][0-9]*$ && "$RENDER_API_PORT" -le 65535 ]]; then
    echo "render scene gate: RENDER_API_PORT must be a valid TCP port" >&2
    exit 2
fi
if [[ "$RENDER_SIZE" != *x* ]]; then
    echo "render scene gate: RENDER_SIZE must be WxH" >&2
    exit 2
fi
RENDER_WIDTH="${RENDER_SIZE%x*}"
RENDER_HEIGHT="${RENDER_SIZE#*x}"
if ! [[ "$RENDER_WIDTH" =~ ^[1-9][0-9]*$ && "$RENDER_HEIGHT" =~ ^[1-9][0-9]*$ ]]; then
    echo "render scene gate: RENDER_SIZE must contain positive dimensions" >&2
    exit 2
fi

# Pixel assertions use ImageMagick's image decoder, not a guessed file-size
# threshold. A PNG can be large and still be a black frame; these checks inspect
# the actual rendered pixels. The render gate is intentionally explicit about
# this host prerequisite instead of silently downgrading to "file exists".
# ImageMagick 7 ships `magick`; ImageMagick 6 ships `convert`. The version probe
# rejects Windows' unrelated System32 `convert` disk tool.
if command -v magick >/dev/null 2>&1; then
    IMAGEMAGICK=(magick)
elif convert -version 2>/dev/null | grep -q ImageMagick; then
    IMAGEMAGICK=(convert)
else
    echo "render scene gate: ImageMagick (magick or convert) is required for pixel assertions" >&2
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
            echo "render scene gate: unknown option: $1" >&2
            exit 2
            ;;
        *)
            if [[ -n "$FILTER" ]]; then
                echo "render scene gate: only one scene filter is supported" >&2
                exit 2
            fi
            FILTER="$1"
            shift
            ;;
    esac
done
if ((EXACT)) && [[ -z "$FILTER" ]]; then
    echo "render scene gate: --exact needs a scene name or path" >&2
    exit 2
fi
LIST_OUTPUT="$("$BIN" test --list)" || {
    echo "render scene gate: scene test discovery failed" >&2
    exit 2
}
SCENES=()
while IFS=$'\t' read -r kind scene missing; do
    [[ "$kind" == "graphics" && -n "${scene:-}" ]] || continue
    if [[ -n "$missing" ]]; then
        echo "==> SKIP $(scene_name "$scene") — needs $missing"
        continue
    fi
    SCENES+=("$scene")
done <<< "$LIST_OUTPUT"
if [[ -n "$FILTER" ]]; then
    filtered=()
    for scene in "${SCENES[@]}"; do
        if ((EXACT)); then
            [[ "$(scene_name "$scene")" == "$FILTER" || "$scene" == "$FILTER" ]] && filtered+=("$scene")
        else
            [[ "$scene" == *"$FILTER"* ]] && filtered+=("$scene")
        fi
    done
    SCENES=("${filtered[@]}")
fi
if [[ ${#SCENES[@]} -eq 0 ]]; then
    echo "render scene gate: no graphics scene matches '${FILTER:-all}'" >&2
    exit 2
fi

overall=0
passed=0
# The colours of the probes. The display transform of a picture softens pure
# colours, so a probe is told by its hue: the channels that are on are well above
# the others.
IS_GREEN='g > 0.3 && g > 1.5 * r && g > 1.5 * b'
IS_CYAN='g > 0.3 && g > 1.4 * r && b > 1.4 * r'
IS_BLUE='b > 0.3 && b > 1.5 * r && b > 1.5 * g'
IS_YELLOW='r > 0.3 && r > 1.2 * b && g > 1.2 * b && g > 0.7 * r'
IS_RED='r > 0.3 && r > 1.5 * g'

# take SCENE OUTPUT LOG [COMMAND...]: record SCENE, run by COMMAND if there is one.
# The scenario of a scene that watches its own take also ends it.
take() {
    local scene="$1" output="$2" log="$3"
    shift 3
    local length=(--record-frames "$RENDER_FRAMES")
    ends_its_take "$(scene_name "$scene")" && length=()
    mkdir -p "$output"
    LUNCOSIM_CONFIG="$REPO_ROOT/$LOG_DIR/config-$(basename "$output")" \
        timeout --kill-after=10 "$RENDER_TIMEOUT" "$@" \
        "$BIN" --api "$RENDER_API_PORT" --offscreen \
        --render-quality "$RENDER_QUALITY" \
        --record-offline "$output" \
        "${length[@]}" \
        --record-size "$RENDER_SIZE" \
        --scene "$scene" </dev/null >"$log" 2>&1
}

ends_its_take() {
    [[ "$1" =~ ^(lamp_beyond_camera|recording_repeats)$ ]]
}

for scene in "${SCENES[@]}"; do
    name="$(scene_name "$scene")"
    output="$RENDER_ROOT/${name}-${RUN_ID}"
    log="$LOG_DIR/${name}.render.log"

    echo "==> render $name"
    take "$scene" "$output" "$log"
    code=$?

    frame_count="$(find "$output" -maxdepth 1 -type f -name 'frame_*.png' | wc -l)"
    expected_frames="$RENDER_FRAMES"
    if ends_its_take "$name"; then
        # The scenario counts; it asks for several, so one is not enough.
        expected_frames=$((frame_count > 4 ? frame_count : 4))
    fi
    expected_last="$(printf 'frame_%06d.png' $((expected_frames - 1)))"
    first="$output/frame_000000.png"
    last="$output/$expected_last"
    reason=""

    if [[ $code -ne 0 ]]; then
        reason="production luncosim exited $code"
    elif grep -Eqi 'panicked|Encountered a panic|thread .*panicked' "$log"; then
        reason="production render reported a panic"
    elif grep -Eqi 'wgpu validation error|wgpu device lost|failed to process shader|failed to create shader module' "$log"; then
        reason="production GPU validation or shader compilation failed"
    elif ! grep -Fq "recording drained (${expected_frames} frames)" "$log"; then
        reason="recording did not drain exactly ${expected_frames} frames"
    elif [[ "$frame_count" -ne "$expected_frames" || ! -s "$first" || ! -s "$last" ]]; then
        reason="expected ${expected_frames} non-empty PNG frames, found ${frame_count}"
    elif ! file "$last" | grep -Fq 'PNG image data'; then
        reason="final output is not a PNG image"
    fi

    if [[ -z "$reason" && "$name" == "hdri" ]]; then
        if ! grep -Fq 'dome cubemap ready' "$log"; then
            reason="HDRI scene never completed its DomeLight cubemap projection"
        else
            # Inspect only the upper sky band. The previous half-frame mean could
            # pass on a bright ground horizon while the actual DomeLight sky was
            # still the uniform clear color. A textured equirectangular sky must
            # contribute tonal variation before the HDRI visual review is valid.
            sky_height=$((RENDER_HEIGHT / 4))
            read -r sky_mean sky_std < <(
                "${IMAGEMAGICK[@]}" "$last" -crop "${RENDER_WIDTH}x${sky_height}+0+0" \
                    -format '%[fx:mean] %[fx:standard_deviation]' info: 2>/dev/null
            )
            if ! awk -v mean="${sky_mean:-0}" -v std="${sky_std:-0}" \
                'BEGIN { exit !(mean + 0.0 > 0.01 && std + 0.0 > 0.01) }'; then
                reason="HDRI sky band is black or uniform (mean=${sky_mean:-unavailable}, std=${sky_std:-unavailable})"
            fi
        fi
    fi

    if [[ -z "$reason" && "$name" == "lamp_beyond_camera" ]]; then
        # The lamp lights the middle of the wall in every picture of the take,
        # and does not reach its corner.
        for picture in "$output"/frame_*.png; do
            middle=$("${IMAGEMAGICK[@]}" "$picture" -gravity center \
                -crop "$((RENDER_WIDTH / 5))x$((RENDER_HEIGHT / 5))+0+0" +repage \
                -format '%[fx:mean.g]' info: 2>/dev/null)
            corner=$("${IMAGEMAGICK[@]}" "$picture" \
                -crop "$((RENDER_WIDTH / 16))x$((RENDER_HEIGHT / 16))+0+0" +repage \
                -format '%[fx:mean.g]' info: 2>/dev/null)
            if ! awk -v middle="${middle:-0}" -v corner="${corner:-1}" \
                'BEGIN { exit !(middle > 0.2 && corner < 0.02) }'; then
                reason="the lamp's light is wrong in $(basename "$picture") (middle=${middle:-unavailable} corner=${corner:-unavailable})"
                break
            fi
        done
    fi

    if [[ -z "$reason" && "$name" == "recording_repeats" ]]; then
        # The same take on one processor core: background work ends in another
        # order and much later, and no picture may show it.
        slowly=()
        command -v taskset >/dev/null 2>&1 && slowly=(taskset -c 0)
        if cmp -s "$first" "$last"; then
            reason="the camera did not move in the take"
        elif ! take "$scene" "$output/again" "$LOG_DIR/${name}.again.log" "${slowly[@]}"; then
            reason="the second take failed; see $LOG_DIR/${name}.again.log"
        else
            for ((picture = 0; picture < 12; picture++)); do
                file="$(printf 'frame_%06d.png' "$picture")"
                if ! cmp -s "$output/$file" "$output/again/$file"; then
                    reason="$file differs between two takes of the scene"
                    break
                fi
            done
        fi
    fi

    if [[ -z "$reason" && "$name" == "shader_fallback" ]]; then
        if ! grep -Fq 'SHADER_STAGE_CONTRACT: PASS' "$log"; then
            reason="authored invalid-shader rejection verdict was not observed"
        fi
    fi

    if [[ -z "$reason" && "$name" == "terrain_shader_appearance" ]]; then
        if ! grep -Fq 'TERRAIN LOD STREAM: PASS' "$log"; then
            reason="authored terrain stream did not report a settled selected cover"
        elif ! grep -Fq 'TERRAIN PREPASS VARIANTS: PASS' "$log"; then
            reason="authored terrain camera did not enable its native prepasses"
        fi
    fi

    if [[ -z "$reason" && "$name" =~ ^(noise_continuity|regolith_detail_edges|terrain_normal_transform|shadow_cache_sampling)$ ]]; then
        # Numerical GPU panels turn red on a contract violation. Ignore the
        # frame margin; the authored panel covers the central half.
        green=$("${IMAGEMAGICK[@]}" "$last" -crop "$((RENDER_WIDTH / 2))x$((RENDER_HEIGHT / 2))+$((RENDER_WIDTH / 4))+$((RENDER_HEIGHT / 4))" \
            +repage -fx "$IS_GREEN" -format '%[fx:minima]' info: 2>/dev/null)
        if ! awk -v green="${green:-0}" 'BEGIN { exit !(green > 0.5) }'; then
            reason="GPU numerical panel contains a failure or is missing (all-green=${green:-unavailable})"
        fi
    fi

    if [[ -z "$reason" && "$name" == "sun_disc_occlusion" ]]; then
        # Authored angle/direction failures are red. Opaque depth must cover
        # exactly the left half of the sky disc while the right remains visible.
        blue=$("${IMAGEMAGICK[@]}" "$last" -fx "$IS_BLUE" -format '%[fx:mean]' info: 2>/dev/null)
        green=$("${IMAGEMAGICK[@]}" "$last" -fx "$IS_GREEN" -format '%[fx:mean]' info: 2>/dev/null)
        yellow=$("${IMAGEMAGICK[@]}" "$last" -fx "$IS_YELLOW" -format '%[fx:mean]' info: 2>/dev/null)
        red=$("${IMAGEMAGICK[@]}" "$last" -fx "$IS_RED" -format '%[fx:mean]' info: 2>/dev/null)
        left_yellow=$("${IMAGEMAGICK[@]}" "$last" -crop "$((RENDER_WIDTH / 2))x${RENDER_HEIGHT}+0+0" \
            -fx "$IS_YELLOW" -format '%[fx:mean]' info: 2>/dev/null)
        if ! awk -v blue="${blue:-0}" -v green="${green:-0}" -v yellow="${yellow:-0}" \
            -v red="${red:-1}" -v left="${left_yellow:-1}" \
            'BEGIN { exit !(blue > 0.49 && blue < 0.51 && green > 0.49 && yellow > 0.00001 && yellow < 0.002 && red < 0.00001 && left < 0.00001) }'; then
            reason="authored Sun disc or opaque occlusion failed (blue=$blue green=$green yellow=$yellow red=$red left-yellow=$left_yellow)"
        fi
    fi

    if [[ -z "$reason" && "$name" == "vertex_shadow_alignment" ]]; then
        if ! grep -Fq 'VERTEX PREPASS VARIANTS: PASS' "$log"; then
            reason="authored vertex camera did not enable its native prepasses"
        fi
    fi

    if [[ -z "$reason" && "$name" == "shared_shadow_allocation" ]]; then
        if ! grep -Fq 'SHARED SHADOW ALLOCATION: PASS' "$log"; then
            reason="authored point light and camera prepass contract did not pass"
        fi
    fi

    if [[ -z "$reason" && "$name" =~ ^(vertex_shadow_alignment|shared_shadow_allocation|sun_material_precision|sun_material_precision_dem)$ ]]; then
        # Both numerical probes must be visible; disagreement with native
        # rendering state turns a probe red.
        green_coverage=$("${IMAGEMAGICK[@]}" "$last" -fx "$IS_GREEN" \
            -format '%[fx:mean]' info: 2>/dev/null)
        cyan_coverage=$("${IMAGEMAGICK[@]}" "$last" -fx "$IS_CYAN" \
            -format '%[fx:mean]' info: 2>/dev/null)
        red_coverage=$("${IMAGEMAGICK[@]}" "$last" -fx "$IS_RED" \
            -format '%[fx:mean]' info: 2>/dev/null)
        if ! awk -v green="${green_coverage:-0}" -v cyan="${cyan_coverage:-0}" \
            -v red="${red_coverage:-1}" \
            'BEGIN { exit !(green > 0.0001 && cyan > 0.0001 && red < 0.00001) }'; then
            reason="native rendering probes failed or are missing (green=${green_coverage:-unavailable} cyan=${cyan_coverage:-unavailable} red=${red_coverage:-unavailable})"
        fi
    fi

    if [[ -z "$reason" && "$name" =~ ^(six_wheel_visual|rocker_bogie_antenna_visual|parts_attached_visual)$ ]]; then
        # These fixtures are authored visual reviews, so a successful process
        # and a PNG are not enough: reject black or empty captures by checking
        # a subject-centred region for real tonal structure.
        roi_width=$((RENDER_WIDTH / 2))
        roi_height=$((RENDER_HEIGHT * 2 / 3))
        roi_x=$((RENDER_WIDTH / 4))
        roi_y=$((RENDER_HEIGHT / 6))
        read -r subject_mean subject_std < <(
            "${IMAGEMAGICK[@]}" "$last" \
                -crop "${roi_width}x${roi_height}+${roi_x}+${roi_y}" \
                -colorspace Gray \
                -format '%[fx:mean] %[fx:standard_deviation]' info: 2>/dev/null
        )
        if ! awk -v mean="${subject_mean:-0}" -v std="${subject_std:-0}" \
            'BEGIN { exit !(mean + 0.0 > 0.08 && std + 0.0 > 0.025) }'; then
            reason="subject region is black or visually flat (mean=${subject_mean:-unavailable}, std=${subject_std:-unavailable})"
        else
            echo "    pixels — subject mean=${subject_mean} std=${subject_std}"
        fi
    fi

    if [[ -z "$reason" && "$name" == "terrain_shader_appearance" ]]; then
        # The terrain fixture is an authored appearance review, not merely a
        # tile-streaming smoke test. Check the full image and three horizontal
        # depth bands for real tonal structure so a black/flat or single-band
        # capture cannot pass on PNG existence alone.
        band_height=$((RENDER_HEIGHT / 3))
        [[ "$band_height" -gt 0 ]] || band_height=1
        near_y=$((RENDER_HEIGHT - band_height))
        read -r terrain_mean terrain_std < <(
            "${IMAGEMAGICK[@]}" "$last" -colorspace Gray \
                -format '%[fx:mean] %[fx:standard_deviation]' info: 2>/dev/null
        )
        read -r far_mean far_std < <(
            "${IMAGEMAGICK[@]}" "$last" -crop "${RENDER_WIDTH}x${band_height}+0+0" \
                -colorspace Gray -format '%[fx:mean] %[fx:standard_deviation]' info: 2>/dev/null
        )
        read -r middle_mean middle_std < <(
            "${IMAGEMAGICK[@]}" "$last" -crop "${RENDER_WIDTH}x${band_height}+0+${band_height}" \
                -colorspace Gray -format '%[fx:mean] %[fx:standard_deviation]' info: 2>/dev/null
        )
        read -r near_mean near_std < <(
            "${IMAGEMAGICK[@]}" "$last" -crop "${RENDER_WIDTH}x${band_height}+0+${near_y}" \
                -colorspace Gray -format '%[fx:mean] %[fx:standard_deviation]' info: 2>/dev/null
        )
        if ! awk \
            -v mean="${terrain_mean:-0}" -v std="${terrain_std:-0}" \
            -v far_std="${far_std:-0}" -v middle_std="${middle_std:-0}" \
            -v near_std="${near_std:-0}" \
            -v far_mean="${far_mean:-0}" -v middle_mean="${middle_mean:-0}" \
            -v near_mean="${near_mean:-0}" \
            'BEGIN {
                max = far_mean; min = far_mean;
                if (middle_mean > max) max = middle_mean;
                if (near_mean > max) max = near_mean;
                if (middle_mean < min) min = middle_mean;
                if (near_mean < min) min = near_mean;
                exit !(mean > 0.08 && std > 0.015 &&
                       far_std > 0.01 && middle_std > 0.01 && near_std > 0.01 &&
                       max - min > 0.01)
            }'; then
            reason="terrain relief bands are black, flat, or tonally indistinguishable (mean=${terrain_mean:-unavailable} std=${terrain_std:-unavailable} far=${far_std:-unavailable} middle=${middle_std:-unavailable} near=${near_std:-unavailable})"
        else
            echo "    pixels — terrain mean=${terrain_mean} std=${terrain_std} far=${far_mean}/${far_std} middle=${middle_mean}/${middle_std} near=${near_mean}/${near_std}"
        fi
    fi

    if [[ -z "$reason" && "$RENDER_QUALITY" == "high" && "$name" =~ ^sun_material_precision(_dem)?$ ]]; then
        # Keep the material resident while crossing the horizon and changing
        # the authored angle; an initial frame alone cannot exercise coalescing.
        if ! "$PYTHON" scripts/api/test_sun_material_precision.py \
            --port "$RENDER_API_PORT" --scene "$REPO_ROOT/assets/$scene" \
            --output "$output/transitions" >"$output/transitions.log" 2>&1; then
            reason="live Sun material GPU transitions failed; see $output/transitions.log"
        fi
    fi

    if [[ -z "$reason" && "$name" == "terrain_shader_appearance" ]]; then
        if ! "$PYTHON" scripts/api/test_terrain_overlay_prepasses.py \
            --port "$RENDER_API_PORT" --quality "$RENDER_QUALITY" \
            --output "$output/overlays" >"$output/overlays.log" 2>&1; then
            reason="terrain diagnostic prepass transitions failed; see $output/overlays.log"
        fi
    fi

    if [[ -n "$reason" ]]; then
        overall=1
        echo "    FAIL — $reason"
        tail -20 "$log" | sed 's/^/    | /'
    else
        passed=$((passed + 1))
        echo "    PASS — ${frame_count} production GPU frames; log=$log; output=$output"
    fi
done

echo "render scene gate: ${passed}/${#SCENES[@]} passed"
if [[ $overall -ne 0 ]]; then
    exit 1
fi
