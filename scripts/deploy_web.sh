#!/usr/bin/env bash
# ============================================================================
# LunCoSim — Web Deploy Script
# ============================================================================
# Pre-compresses wasm/JS/HTML with brotli + gzip, then rsyncs the
# whole `dist/<bin>/` tree to a remote server over SSH.
#
# Usage:
#     ./scripts/deploy_web.sh <user@host:/remote/path>
#     # or:
#     DEPLOY_TARGET="user@host:/var/www/lunco" ./scripts/deploy_web.sh
#     # build a different binary first:
#     BIN=luncosim ./scripts/deploy_web.sh user@host:/path
#
# Environment variables:
#     BIN              binary name (default: lunica)
#     DEPLOY_TARGET    rsync destination (overrides positional arg)
#     SSH_PORT         non-default SSH port (passed via -e "ssh -p N")
#     EXTRA_RSYNC      extra rsync args, e.g. "-n" for dry-run
#
# What gets compressed:
#     *.wasm  *.js  *.html  *.json  *.css  *.svg
#         → sibling .gz (gzip max)
#     *.zst (already zstd-compressed) — left alone, recompressing
#         actually grows them.
#
# Server side: nginx with `gzip_static on;` will serve the `.gz`
# sibling automatically when the client sends
# `Accept-Encoding: gzip`. Make sure `application/wasm` is mapped
# correctly — see the config snippet at the end of this script's
# output.
# ============================================================================

set -euo pipefail

# ── Colors ─────────────────────────────────────────────────────────────
RED='\033[0;31m'; GREEN='\033[0;32m'; YELLOW='\033[1;33m'
BLUE='\033[0;34m'; NC='\033[0m'
info()    { echo -e "${BLUE}[INFO]${NC} $*"; }
success() { echo -e "${GREEN}[SUCCESS]${NC} $*"; }
warn()    { echo -e "${YELLOW}[WARN]${NC} $*"; }
error()   { echo -e "${RED}[ERROR]${NC} $*" >&2; }

# ── Config ─────────────────────────────────────────────────────────────
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

TARGET="${DEPLOY_TARGET:-${1:-}}"
TYPE="${2:-${BIN:-lunica}}"
CUSTOM_PATH="${3:-}"
SSH_PORT="${SSH_PORT:-}"
EXTRA_RSYNC="${EXTRA_RSYNC:-}"

if [ -z "$TARGET" ]; then
    error "No deploy target."
    cat >&2 <<EOF

Usage:
    $0 <user@host[:path]> [type] [custom_path]

Types:
    lunica    - Web workbench IDE (default)
    luncosim   - Web simulation luncosim
    server    - Native headless luncosim server (binary + assets)

Examples:
    # Deploy lunica to ~/lunica:
    $0 rod@38.242.231.159:~/lunica

    # Deploy luncosim (web client) to ~/luncosim:
    $0 rod@38.242.231.159:~/luncosim luncosim

    # Deploy native server (binary + assets) to a path you choose:
    $0 rod@38.242.231.159 server ~/luncosim-server
EOF
    exit 2
fi

# Split TARGET into HOST and PATH if it contains a colon
HOST="$TARGET"
PATH_PART=""
if [[ "$TARGET" =~ : ]]; then
    HOST="${TARGET%%:*}"
    PATH_PART="${TARGET#*:}"
fi

# Determine final remote path
REMOTE_PATH=""
if [ -n "$CUSTOM_PATH" ]; then
    REMOTE_PATH="$CUSTOM_PATH"
elif [ -n "$PATH_PART" ]; then
    REMOTE_PATH="$PATH_PART"
else
    error "No remote path provided."
    cat >&2 <<EOF

Error: You must specify a target path, either as part of the target argument
(e.g., user@host:/path/to/dir) or as a custom path argument.

Usage:
    $0 <user@host[:path]> [type] [custom_path]
EOF
    exit 2
fi

# Determine source directory and validate bundle
if [ "$TYPE" = "server" ]; then
    DIST_DIR="$PROJECT_DIR/dist/server"
    if [ ! -x "$DIST_DIR/luncosim" ] || [ ! -d "$DIST_DIR/assets" ]; then
        error "No server bundle at $DIST_DIR (missing luncosim binary or assets/)"
        info  "Build it first:  ./scripts/build.sh luncosim-server --release"
        exit 1
    fi
else
    DIST_DIR="$PROJECT_DIR/dist/$TYPE"
    if [ ! -d "$DIST_DIR" ]; then
        error "No bundle at $DIST_DIR"
        info  "Build it first:  ./scripts/build_web.sh build $TYPE --release  (then deploy)"
        exit 1
    fi
fi

# ── Pre-compression ────────────────────────────────────────────────────
# Walk every file we care about and produce sibling .br / .gz copies.
# Servers configured with brotli_static / gzip_static serve them at
# request time without compressing on-the-fly. Wasm typically shrinks
# ~4× under brotli; HTML/JS/JSON are similar.
#
# We *skip* files already in efficient final formats (zstd, brotli,
# gzip, png, jpg, woff2). Recompressing them is pure overhead and
# typically grows the output.

if [ "$TYPE" != "server" ]; then
    shopt -s globstar nullglob
    # The simulator's own text formats count too: one USD scene is 11 MB as it
    # is and 2 MB compressed.
    COMPRESSIBLE_EXTS=(wasm js html json css svg ts xml txt map
        usda usd usdc rhai mo wesl wgsl sysml toml md csv geojson jsonl ttf otf)
    SKIP_EXTS=(zst br gz png jpg jpeg gif webp woff woff2 eot ico)

    is_skip_ext() {
        local ext=$1
        for s in "${SKIP_EXTS[@]}"; do [ "$ext" = "$s" ] && return 0; done
        return 1
    }
    is_compressible_ext() {
        local ext=$1
        for c in "${COMPRESSIBLE_EXTS[@]}"; do [ "$ext" = "$c" ] && return 0; done
        return 1
    }

    # Brotli is preferred (typically ~20% smaller than gzip-9 on wasm);
    # gzip is the universal fallback for clients that don't send
    # `Accept-Encoding: br` (rare in modern browsers but cheap insurance).
    HAVE_BROTLI=0
    if command -v brotli &> /dev/null; then
        HAVE_BROTLI=1
    else
        warn "brotli not installed — skipping .br siblings (install: apt install brotli)"
    fi

    info "Pre-compressing files in $DIST_DIR (gzip -9$([ $HAVE_BROTLI -eq 1 ] && echo ' + brotli -q 11'))…"
    total_raw=0
    total_gz=0
    total_br=0
    file_count=0

    while IFS= read -r -d '' f; do
        rel="${f#$DIST_DIR/}"
        base="${rel##*/}"
        ext="${base##*.}"
        [ "$base" = "$ext" ] && ext=""    # files with no extension
        is_skip_ext "$ext" && continue
        is_compressible_ext "$ext" || continue

        raw_size=$(stat -c '%s' "$f" 2>/dev/null || stat -f '%z' "$f")
        total_raw=$((total_raw + raw_size))
        file_count=$((file_count + 1))

        # -k keeps original, -f overwrites existing .gz, -n drops mtime
        # for reproducible output, -9 = max compression.
        # gzip and brotli give the copy the time of its source.
        current() { [ -f "$1" ] && [ ! "$f" -nt "$1" ] && [ ! "$1" -nt "$f" ]; }
        current "$f.gz" || gzip -kfn -9 "$f"
        gz_size=$(stat -c '%s' "$f.gz" 2>/dev/null || stat -f '%z' "$f.gz")
        total_gz=$((total_gz + gz_size))

        # -q 11 = max quality (slow but one-shot at deploy time).
        # --large_window=24 lets the encoder use a 16 MB window — meaningful
        # for the 20+ MB wasm blob. Some old decoders cap at window=22, but
        # every browser brotli decoder accepts up to 24.
        if [ $HAVE_BROTLI -eq 1 ]; then
            current "$f.br" || brotli -f -k -q 11 --large_window=24 -o "$f.br" "$f"
            br_size=$(stat -c '%s' "$f.br" 2>/dev/null || stat -f '%z' "$f.br")
            total_br=$((total_br + br_size))
        fi
    done < <(find "$DIST_DIR" -type f -print0)

    if [ $file_count -gt 0 ]; then
        raw_mb=$(awk "BEGIN{printf \"%.1f\", $total_raw/1048576}")
        gz_mb=$(awk  "BEGIN{printf \"%.1f\", $total_gz/1048576}")
        gz_ratio=$(awk  "BEGIN{printf \"%.1f\", $total_raw/$total_gz}")
        if [ $HAVE_BROTLI -eq 1 ]; then
            br_mb=$(awk    "BEGIN{printf \"%.1f\", $total_br/1048576}")
            br_ratio=$(awk "BEGIN{printf \"%.1f\", $total_raw/$total_br}")
            info "Compressed $file_count file(s): ${raw_mb} MB raw → ${gz_mb} MB gz (${gz_ratio}×), ${br_mb} MB br (${br_ratio}×)"
        else
            info "Compressed $file_count file(s): ${raw_mb} MB → ${gz_mb} MB (${gz_ratio}× smaller)"
        fi
    else
        info "No compressible files found."
    fi
fi

# ── Rsync ──────────────────────────────────────────────────────────────
RSYNC_OPTS=(
    -avz
    --delete                  # remote becomes a mirror of source
    --human-readable
    --progress
)
if [ "$TYPE" = "server" ]; then
    RSYNC_OPTS+=(--exclude='/web/')
fi

SSH_CMD="ssh"
[ -n "$SSH_PORT" ] && SSH_CMD="ssh -p $SSH_PORT"
RSYNC_OPTS+=(-e "$SSH_CMD")
# Allow EXTRA_RSYNC like "-n" (dry-run) without quoting issues.
read -r -a EXTRA_ARR <<< "$EXTRA_RSYNC"
[ ${#EXTRA_ARR[@]} -gt 0 ] && RSYNC_OPTS+=("${EXTRA_ARR[@]}")

# Trailing slash on source ↔ contents-of-dir, no slash on target.
SRC="$DIST_DIR/"
DST="$HOST:${REMOTE_PATH%/}/"

info "Uploading $SRC → $DST"
[ -n "$EXTRA_RSYNC" ] && info "Extra rsync args: $EXTRA_RSYNC"
rsync "${RSYNC_OPTS[@]}" "$SRC" "$DST"

if [ "$TYPE" = "server" ]; then
    success "Deployed server binary + assets to $HOST:$REMOTE_PATH"
    info "Nothing was restarted. Run the binary however you run it on the box."
else
    success "Deployed $TYPE web client to $HOST:$REMOTE_PATH"
fi

if [ "$TYPE" != "server" ]; then
    info "nginx settings for a web bundle: scripts/deploy/nginx-sandbox.lunco.space.conf"
    info "(gzip_static, the cache rule for hashed names, the isolation headers)"
fi
