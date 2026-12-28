#!/usr/bin/env bash
# Update a server that `server-bootstrap.sh --deploy-user` has set up.
#
#     ./scripts/update_server.sh <user@host> [--force]
#
# Uploads dist/server and dist/luncosim to ~/lunco-release, replaces the
# installed server, assets and page, and waits until the server is ready. The
# previous version comes back when it does not become ready.
#
#     --force   update also while users are connected
#
# Build first:  ./scripts/build.sh luncosim-server --release
#               ./scripts/build_web.sh build luncosim --release
set -euo pipefail

HOST="${1:-}"; FORCE=0
[ "${2:-}" != "--force" ] || FORCE=1
if [ -z "$HOST" ] || [ "${HOST#-}" != "$HOST" ] || [ $# -gt $((1 + FORCE)) ]; then
    sed -n '2,13p' "$0" >&2
    exit 2
fi
SCRIPTS="$(cd "$(dirname "$0")" && pwd)"

ssh "$HOST" 'sudo -n -u lunco true' || {
    echo "$HOST does not let you install updates. Run server-bootstrap.sh with --deploy-user there once (DEPLOY.md)." >&2
    exit 1
}
"$SCRIPTS/deploy_luncosim_server.sh" "$HOST:lunco-release"
"$SCRIPTS/deploy_luncosim_web.sh" "$HOST:lunco-release/web"

ssh "$HOST" "FORCE=$FORCE bash -s" <<'REMOTE'
set -euo pipefail
PREFIX=/opt/lunco
API=http://127.0.0.1:4101/api
as_lunco() { sudo -n -u lunco "$@"; }
service() { sudo -n "$(command -v systemctl)" "$1" lunco-server; }
is_ready() {
    for _ in $(seq 90); do
        ! curl -sf -m 3 "$API/ready" | grep -q '"ready":true' || return 0
        sleep 1
    done
    return 1
}
# Exchange the installed files with those in $PREFIX/$1, and keep the replaced
# ones in $PREFIX/$2.
swap() {
    as_lunco bash -euc '
        cd "$1"; rm -rf "$3"; mkdir -p "$3"
        for item in luncosim-server assets web/luncosim; do
            mkdir -p "$3/$(dirname "$item")"
            mv "$item" "$3/$item"
            mv "$2/$item" "$item"
        done
        rm -rf "$2"' _ "$PREFIX" "$1" "$2"
}

main() {
# The service account cannot read this home folder, so the files go through a pipe.
as_lunco bash -euc 'rm -rf "$1/next"; mkdir -p "$1/next/web"' _ "$PREFIX"
if ! tar -C ~/lunco-release -c luncosim assets web | as_lunco tar -C "$PREFIX/next" --no-same-permissions \
    --transform 's#^luncosim$#luncosim-server#;s#^web#web/luncosim#' -x; then
    as_lunco rm -rf "$PREFIX/next"
    echo "could not copy the new version (disk full?): nothing changed" >&2
    exit 1
fi

PEERS="$(curl -s -m 5 "$API/commands" -H 'content-type: application/json' \
    -d '{"type":"ExecuteCommand","command":"NetworkStatus","params":{}}' | grep -o '"peers":[0-9]*' | cut -d: -f2 || true)"
if [ "${PEERS:-0}" -gt 0 ] && [ "$FORCE" -eq 0 ]; then
    as_lunco rm -rf "$PREFIX/next"
    echo "$PEERS connected: nothing changed. Add --force to update anyway." >&2
    exit 1
fi

service stop
swap next previous
service start || true
if is_ready; then
    echo "updated: the server is ready (previous version in $PREFIX/previous)"
    exit 0
fi
echo "the new version did not become ready; its last log lines:" >&2
sudo -n "$(command -v journalctl)" -u lunco-server -n 200 --no-pager | tail -40 >&2 || true
service stop
swap previous failed
service start
if is_ready; then
    echo "the previous version is back; the new one is in $PREFIX/failed" >&2
else
    echo "the previous version did not become ready either" >&2
fi
exit 1
}
# The script itself arrives on stdin: no command in it may read from there.
main < /dev/null
REMOTE
