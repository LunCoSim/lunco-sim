#!/usr/bin/env bash
#
# Record one offscreen LunCoSim take on a rented Vast.ai GPU, bring it back, and
# destroy the machine.
#
#   scripts/cloud_record.sh --scene scenes/luncosim/lander_cinematic.usda \
#       --frames 1500 --out ~/Videos/lander.mp4
#   scripts/cloud_record.sh ... --max-usd 0.50      # spending limit for this run
#   scripts/cloud_record.sh ... --dry-run           # show the machine and price only
#
# It uses a published Linux build (the newest nightly, or --release TAG) and the
# scenes packaged in it. The rented host can read everything on the machine, so
# the script sends no credentials and no private Twin.
#
# The spending limit is a time limit: rental price, disk and expected traffic
# decide how long the machine may live. Three things enforce it: this script
# destroys the machine on every exit, a detached local timer destroys it if the
# script is killed, and a timer on the machine destroys it if this computer is
# off.
#
# Needs: vastai (logged in, with your SSH key on the account), jq, curl, ssh,
# scp, ffprobe.

set -euo pipefail

scene="" frames="" out="" release="" fps=30 size=1920x1080 quality=high
max_usd=1.00 max_minutes=60 min_vram=10 dry_run=0 skip=""
repo=LunCoSim/lunco-sim
asset=LunCoSim-Linux-x86_64.AppImage
image=ubuntu:24.04
disk=20
traffic_gb=1.0          # packages, build and take, down and up together

usage() { sed -n '3,25p' "$0" | sed 's/^# \{0,1\}//'; }
die() { echo "cloud_record: $*" >&2; exit 1; }
say() { echo "[$(date +%H:%M:%S)] $*"; }

while [ $# -gt 0 ]; do
    case "$1" in
        --scene) scene=$2; shift 2 ;;
        --frames) frames=$2; shift 2 ;;
        --out) out=$2; shift 2 ;;
        --release) release=$2; shift 2 ;;
        --fps) fps=$2; shift 2 ;;
        --size) size=$2; shift 2 ;;
        --quality) quality=$2; shift 2 ;;
        --max-usd) max_usd=$2; shift 2 ;;
        --max-minutes) max_minutes=$2; shift 2 ;;
        --min-vram) min_vram=$2; shift 2 ;;
        --skip-offers) skip=$2; shift 2 ;;      # comma-separated offer ids
        --dry-run) dry_run=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option $1 (see --help)" ;;
    esac
done
[ -n "$scene" ] && [ -n "$frames" ] && [ -n "$out" ] || { usage >&2; exit 2; }
[[ $scene =~ ^[A-Za-z0-9_./-]+$ ]] || die "--scene must be a plain path inside assets/"
[[ $frames =~ ^[1-9][0-9]*$ && $fps =~ ^[1-9][0-9]*$ ]] || die "--frames and --fps must be whole numbers"
[[ $size =~ ^[0-9]+x[0-9]+$ ]] || die "--size must look like 1920x1080"
[[ $quality =~ ^(low|balanced|high)$ ]] || die "--quality must be low, balanced or high"
[[ $out == *.mp4 ]] || die "--out must end in .mp4"
[ ! -e "$out" ] || die "$out exists; choose a new name"
for tool in vastai jq curl ssh scp ffprobe; do
    command -v "$tool" >/dev/null || die "$tool is not installed"
done

# ── The build ────────────────────────────────────────────────────────────────
releases=$(curl -fsSL "https://api.github.com/repos/$repo/releases?per_page=30")
build=$(jq -c --arg tag "$release" --arg asset "$asset" '
    map(select(if $tag == "" then (.tag_name | startswith("nightly-")) else .tag_name == $tag end))
    | sort_by(.published_at) | last
    | {tag: .tag_name} + (.assets[] | select(.name == $asset) | {url: .browser_download_url, digest})
    ' <<<"$releases")
[ -n "$build" ] && [ "$build" != null ] || die "no $asset in release '${release:-newest nightly}'"
tag=$(jq -r .tag <<<"$build"); url=$(jq -r .url <<<"$build")
sha=$(jq -r '.digest // "" | ltrimstr("sha256:")' <<<"$build")
[[ $sha =~ ^[0-9a-f]{64}$ ]] || die "release $tag publishes no SHA-256 for $asset"

# ── The machine: cheapest for a 45-minute job, traffic included ──────────────
offers=$(vastai search offers "num_gpus=1 reliability>0.985 cpu_ram>=24 cpu_cores_effective>=8 gpu_ram>=$min_vram disk_space>=$disk inet_down>300 verified=true rentable=true direct_port_count>=1" \
    -o dph_total --storage "$disk" --raw)
offer=$(jq -c --argjson gb "$traffic_gb" --argjson cap "$max_usd" --arg skip ",$skip," '
    map(select(.gpu_name | test("^RTX [345]0")))
    | map(select(.id as $i | $skip | contains(",\($i),") | not))
    | map({id, gpu: .gpu_name, dph: .dph_total, where: .geolocation, driver: .driver_version,
           traffic: ([.inet_down_cost, .inet_up_cost] | max * $gb)})
    | map(.job = .dph * 0.75 + .traffic) | map(select(.job < $cap)) | sort_by(.job) | first // empty' <<<"$offers")
[ -n "$offer" ] || die "no suitable machine fits \$$max_usd"
dph=$(jq -r .dph <<<"$offer")
life=$(jq -r --argjson cap "$max_usd" --argjson most "$max_minutes" \
    '[($cap - .traffic) / .dph * 60, $most] | min | floor * 60' <<<"$offer")
say "build   $tag"
say "machine $(jq -r '"\(.gpu), \(.where), $\(.dph*1000|round/1000)/h + about $\(.traffic*1000|round/1000) traffic (offer \(.id))"' <<<"$offer")"
say "limit   \$$max_usd: destroyed after $((life / 60)) minutes at the latest"
[ "$dry_run" = 0 ] || exit 0

# ── Rent, with all three destroy timers ──────────────────────────────────────
work=$(mktemp -d "${TMPDIR:-/tmp}/cloud-record.XXXXXX")
id="" reaper="" started=$(date +%s)
cleanup() {
    status=$?
    trap - EXIT INT TERM
    if [ -n "$id" ]; then
        for _ in 1 2 3 4 5; do
            vastai destroy instance "$id" -y --raw >/dev/null 2>&1 || true
            sleep 3
            if left=$(vastai show instances --raw 2>/dev/null) &&
                jq -e --argjson id "$id" 'type == "array" and (map(.id) | index($id) | not)' <<<"$left" >/dev/null; then
                say "machine $id destroyed; about \$$(jq -rn --argjson s $(($(date +%s) - started)) --argjson d "$dph" '$s / 3600 * $d * 1000 | round / 1000') plus traffic"
                [ -z "$reaper" ] || kill -- "-$reaper" 2>/dev/null || true
                id=""
                break
            fi
        done
        [ -z "$id" ] || echo "cloud_record: MACHINE $id MAY STILL BE RUNNING. Destroy it: vastai destroy instance $id" >&2
    fi
    rm -rf -- "$work"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

onstart="nohup sh -c 'sleep $life; while :; do curl -s -X DELETE -H \"Authorization: Bearer \$CONTAINER_API_KEY\" https://console.vast.ai/api/v0/instances/\$CONTAINER_ID/; sleep 30; done' >/dev/null 2>&1 &"
created=$(vastai create instance "$(jq -r .id <<<"$offer")" --image "$image" --disk "$disk" --ssh --direct \
    --env '-e NVIDIA_DRIVER_CAPABILITIES=all' --label luncosim-cloud-record \
    --onstart-cmd "apt-get update -qq; apt-get install -y -qq curl; $onstart" --cancel-unavail --raw)
id=$(jq -r '.new_contract // empty' <<<"$created" 2>/dev/null) || true
[ -n "$id" ] || die "Vast.ai did not start the machine: $created"
setsid nohup bash -c "sleep $((life + 60)); vastai destroy instance $id -y" >/dev/null 2>&1 &
reaper=$!
say "rented $id; waiting for it to start"

host="" port=""
for _ in $(seq 1 60); do
    info=$(vastai show instance "$id" --raw 2>/dev/null || echo '{}')
    host=$(jq -r '.public_ipaddr // empty' <<<"$info" | tr -d ' ')
    port=$(jq -r '.ports["22/tcp"][0].HostPort // empty' <<<"$info")
    [ "$(jq -r '.actual_status // empty' <<<"$info")" = running ] && [ -n "$port" ] && break
    port=""
    sleep 8
done
[ -n "$port" ] || die "machine did not start in 8 minutes: $(jq -r '.status_msg // "no message"' <<<"$info") (try --skip-offers $(jq -r .id <<<"$offer"))"
opts=(-o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=$work/known_hosts" -o ForwardAgent=no
    -o ConnectTimeout=10 -o ServerAliveInterval=15 -o LogLevel=ERROR)
remote() { ssh "${opts[@]}" -p "$port" "root@$host" "$@"; }
for n in $(seq 1 24); do
    remote true 2>/dev/null && break
    [ "$n" -lt 24 ] || die "no SSH connection to the machine"
    sleep 5
done

# ── Install and record ───────────────────────────────────────────────────────
say "installing the build"
remote bash -s -- "$url" "$sha" <<'REMOTE'
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get -o DPkg::Lock::Timeout=180 update -qq
apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends ca-certificates curl ffmpeg \
    vulkan-tools libvulkan1 libegl1 libgl1 libx11-6 libxext6 libxkbcommon0 libudev1 libcap2 libasound2t64 >/dev/null
mkdir -p /work && cd /work
curl -fsSL -o app "$1"
echo "$2  app" | sha256sum -c --quiet
chmod +x app && ./app --appimage-extract >/dev/null
gpu=$(vulkaninfo --summary 2>/dev/null | sed -n 's/^\s*deviceName\s*= //p')
echo "Vulkan devices: ${gpu:-none}"
grep -q NVIDIA <<<"$gpu" || { echo "this machine offers no NVIDIA Vulkan device" >&2; exit 1; }
REMOTE

say "recording $frames frames of $scene at $size, $fps fps, $quality quality"
record_started=$(date +%s)
remote bash -s -- "$scene" "$frames" "$fps" "$size" "$quality" <<'REMOTE'
cd /work/squashfs-root/usr/bin
nohup sh -c './luncosim --api 4101 --offscreen --render-quality "$5" --scene "$1" --record-offline /work/take.mp4 \
    --record-preset medium --record-fps "$3" --record-frames "$2" --record-size "$4" >/work/take.log 2>&1; echo $? >/work/exit' \
    record "$@" >/dev/null 2>&1 </dev/null &
REMOTE
state=""
while :; do
    [ $(($(date +%s) - started)) -lt "$life" ] || die "time limit reached before the take finished"
    sleep 15
    state=$(remote 'cat /work/exit 2>/dev/null && exit; curl -s -m 5 localhost:4101/api/commands -H "content-type: application/json" -d "{\"type\":\"ExecuteCommand\",\"command\":\"GetOfflineRecordingStatus\",\"params\":{}}" | grep -oE "\"(frame_index|startup_blocker|failure)\":(\"[^\"]*\"|[0-9]+)" | tr "\n" " "' 2>/dev/null) || state="no answer"
    [[ $state =~ ^[0-9]+$ ]] && break
    say "  ${state:-loading}"
done
wall=$(($(date +%s) - record_started))

# ── Bring it back and check it ───────────────────────────────────────────────
mkdir -p "$(dirname "$out")"
scp -q "${opts[@]}" -P "$port" "root@$host:/work/take.log" "${out%.mp4}.log" || true
[ "$state" = 0 ] || die "LunCoSim exited with $state; see ${out%.mp4}.log"
scp -q "${opts[@]}" -P "$port" "root@$host:/work/take.mp4" "$out"
got=$(ffprobe -v error -count_packets -select_streams v:0 -show_entries stream=nb_read_packets -of csv=p=0 "$out" | tr -d ',')
jq -n --arg release "$tag" --arg sha256 "$sha" --arg scene "$scene" --arg size "$size" --arg quality "$quality" \
    --argjson fps "$fps" --argjson frames "$got" --argjson record_seconds "$wall" --argjson offer "$offer" \
    '{release: $release, build_sha256: $sha256, scene: $scene, size: $size, fps: $fps, quality: $quality,
      frames: $frames, record_seconds: $record_seconds, gpu: $offer.gpu, driver: $offer.driver,
      usd_per_hour: $offer.dph}' >"${out%.mp4}.json"
[ "$got" = "$frames" ] || die "expected $frames frames, got $got; the file is kept at $out"
say "take saved: $out ($got frames, recorded in $wall s)"
