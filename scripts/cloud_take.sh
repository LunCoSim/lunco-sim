#!/usr/bin/env bash
#
# Record one offscreen LunCoSim take on a rented GPU machine, upload it to
# Backblaze B2 and destroy the machine. It runs ON the machine, as root, from
# the start command of a Vast.ai instance (ubuntu:24.04, an NVIDIA GPU,
# NVIDIA_DRIVER_CAPABILITIES=all). Nobody logs in: everything comes in the
# environment and the result goes to DONE_URL.
#
#   SCENE         scene inside assets/, e.g. scenes/luncosim/solar_rover_demo.usda
#   FRAMES FPS SIZE QUALITY     e.g. 900 30 1920x1080 high
#   RELEASE       release tag, or empty for the newest nightly
#   LIFE          seconds until the machine is destroyed, whatever happens
#   UPLOAD_URL UPLOAD_TOKEN     the answer of B2's b2_get_upload_url: it can only
#                 add files to one bucket, for 24 hours
#   FILE_NAME     name in the bucket, e.g. takes/solar-rover-01.mp4
#   HOST_ID       optional: the Vast.ai host, repeated in the report
#   DONE_URL      gets one POST: {ok, machine, host, seconds, error,
#                 file, frames, ...}
#
# Vast.ai sets CONTAINER_ID and CONTAINER_API_KEY, a key for this machine only.
# The owner of the machine can read all of this: never pass an account key or a
# private Twin.

set -Eeuo pipefail

repo=LunCoSim/lunco-sim
asset=LunCoSim-Linux-x86_64.AppImage
work=/work
stage="starting"
result='{}'

destroy() {
    while :; do
        curl -sS -m 30 -X DELETE -H "Authorization: Bearer $CONTAINER_API_KEY" \
            "https://console.vast.ai/api/v0/instances/$CONTAINER_ID/" || true
        sleep 20
    done
}
# Own session, so it outlives this script.
export -f destroy
setsid nohup bash -c "sleep $LIFE; destroy" >/dev/null 2>&1 </dev/null &

finish() {
    status=$?
    trap - EXIT
    if [ "$status" = 0 ]; then
        body=$(jq -c '{ok: true} + .' <<<"$result")
    else
        body=$(jq -nc --arg stage "$stage" --arg log "$(tail -c 1500 "$work/take.log" 2>/dev/null | tr -cd '[:print:]\n')" \
            '{ok: false, error: "failed while \($stage)", log: $log}' 2>/dev/null) ||
            body="{\"ok\":false,\"error\":\"failed while $stage\"}"
    fi
    curl -sS -m 30 --retry 5 --retry-all-errors -X POST -H "Content-Type: application/json" -d "${body%\}},\"machine\":\"$CONTAINER_ID\",\"host\":\"${HOST_ID:-}\",\"seconds\":$SECONDS}" "$DONE_URL" || true
    destroy
}
trap finish EXIT

stage="checking the request"
[[ $SCENE =~ ^[A-Za-z0-9_./-]+$ && $FRAMES =~ ^[1-9][0-9]*$ && $FPS =~ ^[1-9][0-9]*$ ]]
[[ $SIZE =~ ^[0-9]+x[0-9]+$ && $QUALITY =~ ^(low|balanced|high)$ ]]

stage="installing packages"
export DEBIAN_FRONTEND=noninteractive
apt-get -o DPkg::Lock::Timeout=180 update -qq
apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends ca-certificates curl jq ffmpeg \
    vulkan-tools libvulkan1 libegl1 libgl1 libx11-6 libxext6 libxkbcommon0 libudev1 libcap2 libasound2t64 >/dev/null
mkdir -p "$work" && cd "$work"

stage="checking the GPU"
vulkaninfo --summary >"$work/take.log" 2>&1 || true
gpu=$(sed -n 's/^\s*deviceName\s*= \(NVIDIA.*\)/\1/p' "$work/take.log")
gpu=${gpu%%$'\n'*}
[ -n "$gpu" ]

stage="downloading LunCoSim"
build=$(curl -fsSL --retry 3 "https://api.github.com/repos/$repo/releases?per_page=30" |
    jq -ce --arg tag "${RELEASE:-}" --arg asset "$asset" '
        map(select(if $tag == "" then (.tag_name | startswith("nightly-")) else .tag_name == $tag end))
        | sort_by(.published_at) | last
        | {tag: .tag_name} + (.assets[] | select(.name == $asset)
            | {url: .browser_download_url, sha: (.digest | ltrimstr("sha256:"))})')
curl -fsSL --retry 3 -o app "$(jq -r .url <<<"$build")"
echo "$(jq -r .sha <<<"$build")  app" | sha256sum -c --quiet
chmod +x app && ./app --appimage-extract >/dev/null
cd squashfs-root/usr/bin
[ -f "assets/$SCENE" ] || { stage="looking for $SCENE in $(jq -r .tag <<<"$build")"; exit 1; }

stage="recording"
started=$SECONDS
./luncosim --offscreen --render-quality "$QUALITY" --scene "$SCENE" --record-offline "$work/take.mp4" \
    --record-preset medium --record-fps "$FPS" --record-frames "$FRAMES" --record-size "$SIZE" >"$work/take.log" 2>&1
recorded=$((SECONDS - started))

stage="checking the frames"
got=$(ffprobe -v error -count_packets -select_streams v:0 -show_entries stream=nb_read_packets -of csv=p=0 "$work/take.mp4" | tr -d ',')
[ "$got" = "$FRAMES" ] || { stage="checking the frames: expected $FRAMES, got $got"; exit 1; }

stage="uploading to Backblaze"
sha=$(sha1sum "$work/take.mp4" | cut -d' ' -f1)
name=$(jq -rn --arg n "$FILE_NAME" '$n | split("/") | map(@uri) | join("/")')
answer=$(printf 'Authorization: %s\nX-Bz-File-Name: %s\nX-Bz-Content-Sha1: %s\nContent-Type: video/mp4\n' \
    "$UPLOAD_TOKEN" "$name" "$sha" | curl -sS -X POST -H @- -T "$work/take.mp4" "$UPLOAD_URL")
jq -e --arg sha "$sha" '.contentSha1 == $sha' <<<"$answer" >/dev/null ||
    { stage="uploading to Backblaze: $(jq -r '"\(.status) \(.code) \(.message)"' <<<"$answer")"; exit 1; }

result=$(jq -nc --arg file "$FILE_NAME" --arg gpu "$gpu" --arg release "$(jq -r .tag <<<"$build")" \
    --argjson frames "$got" --argjson record_seconds "$recorded" --argjson bytes "$(stat -c %s "$work/take.mp4")" \
    '{file: $file, frames: $frames, bytes: $bytes, gpu: $gpu, release: $release, record_seconds: $record_seconds}')
