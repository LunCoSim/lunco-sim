#!/bin/bash
# ============================================================================
# LunCoSim - Web Build Script
# ============================================================================
# Builds LunCoSim applications for WebAssembly and serves them locally
# Usage: ./scripts/build_web.sh [command] [binary]
#
# Commands:
#   build <binary>    Build WASM and generate bindings
#   serve <binary>    Start web server (requires built files)
#   all <binary>      Build and serve
#   clean             Remove build artifacts
#   help              Show this help message
#
# Profile: default is a fast dev build (no LTO). Pass --release for
#   a shippable build (thin LTO).
#
# Available binaries:
#   lunica   - Modelica Workbench IDE
#   luncosim - Full lunar-mission simulator with Modelica and DEM workers.
#              Scene assets and declared datasets load through the asset pipeline.
# ============================================================================

set -e

# Colors for output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

# Directories
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
WASM_BINDGEN="$PROJECT_DIR/.cargo-bin/bin/wasm-bindgen"
# shellcheck source=cache_dir.sh
source "$SCRIPT_DIR/cache_dir.sh"

# Print colored message
info() {
    echo -e "${BLUE}[INFO]${NC} $1"
}

success() {
    echo -e "${GREEN}[SUCCESS]${NC} $1"
}

warn() {
    echo -e "${YELLOW}[WARN]${NC} $1"
}

error() {
    echo -e "${RED}[ERROR]${NC} $1"
}

# Get binary config
get_binary_config() {
    local binary="$1"
    case "$binary" in
        lunica)
            echo "lunco-modelica-ui"
            ;;
        luncosim)
            echo "lunco-luncosim"
            ;;
        *)
            error "Unknown binary: $binary"
            error "Available binaries: lunica, luncosim"
            exit 1
            ;;
    esac
}

# The web-target name IS the cargo bin name — both `lunica` and `luncosim`
# are single cfg-gated sources that compile to desktop and wasm via
# `#[cfg(target_arch = "wasm32")]`. No `_web` aliases, no `--out-name`
# rename. Kept as a function so the build flow has one obvious seam if a
# future target ever does need a different cargo bin name.
get_cargo_bin_name() {
    echo "$1"
}

# Whether the page of an application starts threads on its own memory. Such
# a page needs the isolation headers that `serve` and the deploy's nginx send.
has_threads() {
    [ "$1" = luncosim ]
}

# Pack one Twin folder next to the wasm and echo its scenes.json entry.
#
#   $1 src   — path to the Twin folder (contains the scene .usda + assets)
#   $2 name  — dist folder name under assets/twins/  (URL-safe)
#   $3 scene — scene .usda filename within the twin
#   $4 dist  — dist root (…/dist/luncosim)
#
# Copies src → dist/assets/twins/<name>/ and prints a JSON object
# {"name":…,"path":"lunco://twins/<name>/<scene>"} on stdout (empty on failure)
# so stage_twins can assemble the scene list. `lunco://` addresses the staged
# same-origin `assets/` tree without relying on an implicit asset root.
stage_one_twin() {
    local src="$1" name="$2" scene="$3" dist="$4"
    if [ ! -d "$src" ]; then
        warn "twin source '$src' not found — skipping (scene '$name' will be absent)" >&2
        return 0
    fi
    if [ ! -f "$src/$scene" ]; then
        warn "twin '$src' has no scene '$scene' — skipping" >&2
        return 0
    fi
    local dest="$dist/assets/twins/$name"
    mkdir -p "$dest"
    # --delete keeps re-runs clean; exclude the twin's local runtime/history
    # scratch (not needed by clients, history/ holds transient .tmp files) and
    # the terrain `.cache/` raw source DTM (the baked heightmap.tif is what the
    # client fetches — the raw NAC DTM is ~2× larger and build-only).
    rsync -a --delete \
        --exclude '.lunco/' --exclude 'history/' --exclude '*.tmp' --exclude '.cache/' \
        "$src/" "$dest/" >&2
    info "Packed twin '$name' ($(du -sh "$dest" | cut -f1)) → $dest" >&2
    printf '{"name":"%s","path":"lunco://twins/%s/%s"}' "$name" "$name" "$scene"
}

# Pack the luncosim's Twin(s) and write dist/scenes.json (read by the
# index.html autoloader). See the LC_TWIN_* env docs at the call site.
stage_twins() {
    local dist="$1"
    # Prune the whole twins root first, so a twin baked by a PREVIOUS build (e.g.
    # an earlier `LC_TWIN_SRC=…/moonbase` run) does not survive into a build that
    # no longer stages it: `scenes.json` would omit it, but its ~90 MB of files
    # would still ship in the bundle. `rsync --delete` in `stage_one_twin` only
    # keeps an individually-staged twin clean; it can't remove one that isn't
    # staged this run at all. Everything under here is re-created below.
    rm -rf "$dist/assets/twins"
    # Default: do NOT bake the moonbase — on web it ships from the server on
    # connect (see SERVER_TWIN_DELIVERY_DESIGN.md), so the deploy boots a small
    # demo scene. Set LC_TWIN_SRC=/path/to/twin to bake one in (server-host
    # build / offline testing).
    local default_src="${LC_TWIN_SRC:-}"
    local default_scene="${LC_TWIN_SCENE:-moonbase_scene.usda}"

    local entries="" default_path=""
    if [ -n "$default_src" ]; then
        local name="${LC_TWIN_NAME:-}"
        if [ -z "$name" ]; then
            name="$(basename "$default_src")"
            [ "$name" = "twin" ] && name="$(basename "$(dirname "$default_src")")"
        fi
        local entry
        entry="$(stage_one_twin "$default_src" "$name" "$default_scene" "$dist")"
        if [ -n "$entry" ]; then
            entries="$entry"
            default_path="lunco://twins/$name/$default_scene"
        fi
    fi

    # Extra (non-default) twins: LC_TWIN_EXTRA="name=scene=path;name2=scene2=path2"
    if [ -n "${LC_TWIN_EXTRA:-}" ]; then
        local IFS=';'
        for spec in $LC_TWIN_EXTRA; do
            [ -n "$spec" ] || continue
            local ename="${spec%%=*}" rest="${spec#*=}"
            local escene="${rest%%=*}" esrc="${rest#*=}"
            local entry
            entry="$(stage_one_twin "$esrc" "$ename" "$escene" "$dist")"
            [ -n "$entry" ] && entries="${entries:+$entries,}$entry"
        done
    fi

    # The page joins this server unless its link asks for something else. A bare
    # `:port` is a port on the host that serves the page; LC_CONNECT=none makes a
    # page that starts alone with its default scene.
    local connect="${LC_CONNECT:-:5888}" connect_entry=""
    [ "$connect" = none ] || connect_entry="$(printf '"connect":"%s",' "$connect")"

    # Without a baked Twin the page that starts alone shows the demo scene staged
    # under assets/scenes/luncosim/. A first Twin that failed to pack leaves none.
    if [ -z "$entries" ]; then
        default_path="lunco://scenes/luncosim/crater_cup.usda"
    fi
    local default_entry=""
    [ -z "$default_path" ] || default_entry="$(printf '"default":"%s",' "$default_path")"

    # A new user begins with the scene and a few controls; LC_INTERFACE=full
    # offers every tool from the start.
    local interface="${LC_INTERFACE:-simple}" interface_entry=""
    [ "$interface" = full ] || interface_entry="$(printf '"interface":"%s",' "$interface")"
    printf '{%s%s%s"scenes":[%s]}\n' "$connect_entry" "$interface_entry" "$default_entry" "$entries" > "$dist/scenes.json"

    # The picture behind the loading steps shows the scene that the page opens:
    # LC_PICTURE names it, and the demo scene has one of its own.
    local picture="${LC_PICTURE:-}"
    [ -n "$picture" ] || [ -n "$entries" ] || picture="$PROJECT_DIR/crates/lunco-web/web/pictures/crater_cup.webp"
    local shown=null
    if [ -n "$picture" ]; then
        cp "$picture" "$dist/start.webp"
        shown="'./start.webp'"
    fi
    sed -i "s|picture: startPicture(__LC_PICTURE__)|picture: startPicture($shown)|" "$dist/index.html"
    info "Wrote scenes.json (server: $connect; default scene: ${default_path:-none})"
}

# Check prerequisites
check_prerequisites() {
    info "Checking prerequisites..."
    
    # Check Rust
    if ! command -v rustc &> /dev/null; then
        error "Rust is not installed. Install from https://rustup.rs/"
        exit 1
    fi
    
    # Check wasm32 target
    if ! rustup target list --installed | grep -q wasm32-unknown-unknown; then
        warn "wasm32-unknown-unknown target not found. Installing..."
        rustup target add wasm32-unknown-unknown
        success "wasm32-unknown-unknown target installed"
    else
        success "wasm32-unknown-unknown target is installed"
    fi
    
    # The CLI must have the exact version of the library the modules are linked
    # with, so the project keeps its own copy in .cargo-bin.
    local bindgen_version
    bindgen_version=$(grep -A1 '^name = "wasm-bindgen"$' "$PROJECT_DIR/Cargo.lock" | sed -n 's/^version = "\(.*\)"$/\1/p')
    if [ "$("$WASM_BINDGEN" --version 2>/dev/null)" != "wasm-bindgen $bindgen_version" ]; then
        info "Installing wasm-bindgen CLI $bindgen_version into .cargo-bin..."
        cargo install --force --locked --root "$PROJECT_DIR/.cargo-bin" wasm-bindgen-cli --version "$bindgen_version"
    fi
    success "wasm-bindgen CLI $bindgen_version is installed"

    if ! command -v python3 &> /dev/null; then
        warn "Python 3 is not installed: 'serve' needs it"
    fi
}

# Should we rebuild the off-thread worker bundle?
#
# The worker bin is owned by `lunco-modelica-execution`. Source and dependency
# revisions govern whether its Cargo output can be reused; HTML and asset-only
# edits do not require recompiling the worker.
#
# Heuristic: rebuild iff any `.rs` or `Cargo.toml` under any watched
# source root is newer than the existing `lunica_worker.wasm` cargo output.
# `find -newer` is cheap (one stat per file). False positive on a
# changed third-party crate version is fine — that's a real rebuild.
# False negative on a manual `cargo clean` is mitigated by the
# `[ ! -f "$worker_wasm" ]` short-circuit below.
#
# Watched roots include `crates/` and local path dependencies declared by the
# root manifest, including the maintained third-party compiler/composer sources.
# Each root's `target/` is pruned to keep the scan source-only.
#
# Set `WORKER_REBUILD=force` to override (e.g. switching profiles).
should_rebuild_worker() {
    local worker_wasm="$1"
    if [ "${WORKER_REBUILD:-}" = "force" ]; then
        return 0
    fi
    if [ ! -f "$worker_wasm" ]; then
        return 0
    fi

    # Lockfile revisions capture registry/Git dependency changes that the local
    # source-root scan cannot observe.
    if [ -f "$PROJECT_DIR/Cargo.lock" ] && [ "$PROJECT_DIR/Cargo.lock" -nt "$worker_wasm" ]; then
        return 0
    fi

    # Collect watch roots: crates/ + each [patch] checkout root (collapse
    # `.../crates/<crate>` path entries to their checkout, dedupe).
    local -a roots=("$PROJECT_DIR/crates")
    local rel root
    while IFS= read -r rel; do
        root=$(cd "$PROJECT_DIR" && realpath "${rel%%/crates/*}" 2>/dev/null) || continue
        [ -d "$root" ] && roots+=("$root")
    done < <(grep -oE 'path = "[^"]+"' "$PROJECT_DIR/Cargo.toml" 2>/dev/null \
                 | sed -E 's/.*path = "([^"]+)".*/\1/' | sort -u)

    # First source file (target/ pruned) newer than the worker wasm wins.
    local r newer
    for r in $(printf '%s\n' "${roots[@]}" | sort -u); do
        [ -d "$r" ] || continue
        newer=$(find "$r" -type d -name target -prune -o \
            \( -name '*.rs' -o -name 'Cargo.toml' \) -newer "$worker_wasm" -print -quit 2>/dev/null)
        [ -n "$newer" ] && return 0
    done
    return 1
}

# Build the WASM binary
build_wasm() {
    local binary="$1"
    local crate="$2"

    # `BUILD_PROFILE` is exported by `main` once the CLI args are
    # parsed. Defaults to the fast web-dev profile (no LTO, parallel
    # codegen units, incremental); `--release` flips it to web-release
    # for a shippable build.
    local profile="${BUILD_PROFILE:-web-dev}"
    info "Building $binary for WebAssembly..."
    info "Crate: $crate"
    info "Target: wasm32-unknown-unknown"
    info "Profile: $profile"

    # Select the application's UI and transport-free API features explicitly.
    # lunica owns `api`; luncosim owns `api-transport`. Browser transport comes
    # from the target-selected JS bridge, without native `transport-http`.
    #
    # `--cfg=web_sys_unstable_apis` is REQUIRED for wgpu's WebGPU backend on
    # wasm (web-sys's `Gpu*` bindings are gated behind that flag). Without it
    # `navigator.gpu.requestAdapter()` silently returns null and bevy_render
    # panics with "Unable to find a GPU!" — even when the browser fully
    # supports WebGPU. egui's pipeline requires WebGPU here, so this flag is
    # mandatory, not optional.
    local cargo_bin
    cargo_bin=$(get_cargo_bin_name "$binary")
    # `ui` is REQUIRED for the web GUI builds: since the egui-ectomy refactor it
    # is a real cargo feature (egui/winit/workbench live behind it, no longer
    # unconditional deps). `--no-default-features` strips it, so we re-add it
    # explicitly — without it the wasm build links no window/egui (lunco_workbench
    # unresolved) and degrades to a headless server in the browser. LunCoSim
    # enables its explicit `ui` feature here.
    #
    # luncosim carries the optional multiplayer wire (lightyear WebTransport,
    # client-only on wasm); lunica does not. The page joins the server
    # that `scenes.json` names (`stage_twins`), or the one its link names
    # (`?connect=host#<digest>`, see `NetworkMode::from_url`).
    local wasm_features="api,ui"
    # LunCoSim enables its API bridge and networking feature. Celestial data is never compiled
    # into the wasm; the browser loads scene assets and declared datasets through
    # the runtime asset pipeline.
    if [ "$binary" = "luncosim" ]; then
        wasm_features="api-transport,networking,ui"
        # Opt the client-prediction diagnostics into the browser build with
        # NET_DIAG=1 (off by default — same `net-diag` cargo feature as native).
        # Output lands in the browser console as `[net-diag …]` lines; mute a
        # given run with `LUNCO_NET_DIAG=0`. See lunco-networking/src/diagnostics.rs.
        if [ "${NET_DIAG:-0}" != "0" ]; then
            wasm_features="$wasm_features,net-diag"
            info "net-diag ENABLED for this web build (jitter/velocity/correction census → browser console)"
        fi
    fi
    # `getrandom_backend="wasm_js"`: ahash (via egui → catppuccin-egui →
    # lunco-theme) pulls getrandom 0.3 and lightyear 0.27's RNG (rand 0.10 in
    # lightyear_link) pulls getrandom 0.4 — both refuse to compile for
    # wasm32-unknown-unknown unless a backend is named. This cfg is version-
    # agnostic (covers 0.3 and 0.4 alike); the matching `wasm_js` *feature* is
    # enabled per-version on getrandom in the crates' wasm deps (lunco-luncosim /
    # lunco-networking). Both cfg and feature are required.
    # `${wasm_features:+--features ...}` omits the flag entirely when empty
    # (the web luncosim build uses the explicit networking + UI features above).
    # `simd128`: the vector instructions that every browser with shared memory has.
    local wasm_flags="${RUSTFLAGS:-} --cfg=web_sys_unstable_apis --cfg=getrandom_backend=\"wasm_js\" -Ctarget-feature=+simd128"
    local page_flags="$wasm_flags"
    if has_threads "$binary"; then
        # The simulation runs on a thread of the page (docs/architecture/63): the
        # module's memory is shared, and the standard library is built for it,
        # which the compiler offers as an unstable option.
        page_flags+=" -Ctarget-feature=+atomics,+bulk-memory,+mutable-globals"
        page_flags+=" -Clink-arg=--shared-memory -Clink-arg=--import-memory"
        page_flags+=" -Clink-arg=--max-memory=4294967296"
        local symbol
        for symbol in __wasm_init_tls __tls_size __tls_align __tls_base; do
            page_flags+=" -Clink-arg=--export=$symbol"
        done
        # Dependencies that link a module of their own do not have this one.
        page_flags+=" -Clink-arg=--export-if-defined=lunco_thread_wait32"
        rustup component list --installed | grep -q '^rust-src' || rustup component add rust-src
        RUSTC_BOOTSTRAP=1 RUSTFLAGS="$page_flags" \
            cargo build -Zbuild-std=std,panic_abort --profile "$profile" --target wasm32-unknown-unknown --bin "$cargo_bin" -p "$crate" --no-default-features --features "$wasm_features"
    else
        RUSTFLAGS="$page_flags" \
            cargo build --profile "$profile" --target wasm32-unknown-unknown --bin "$cargo_bin" -p "$crate" --no-default-features ${wasm_features:+--features "$wasm_features"}
    fi

    # Off-thread Modelica worker bundle, a module and memory of its own.
    # Without it every rumoca compile (a few seconds for non-trivial models)
    # blocks the thread that asks for it. Both
    # binaries that embed the Modelica workbench need it — lunica is
    # the workbench, luncosim embeds it as the Design workspace.
    case "$binary" in
        lunica|luncosim)
            local base_target_dir
            base_target_dir=$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)
            local worker_wasm="$base_target_dir/wasm32-unknown-unknown/$profile/lunica_worker.wasm"
            if should_rebuild_worker "$worker_wasm"; then
                info "Building companion worker bundle: lunica_worker"
                # The worker is a headless core binary, regardless of which
                # main bundle is asking for it.
                RUSTFLAGS="$wasm_flags" \
                    cargo build --profile "$profile" --target wasm32-unknown-unknown --bin lunica_worker -p lunco-modelica-execution --no-default-features
            else
                # See should_rebuild_worker rustdoc — finding "newer" .rs
                # under crates/ forces a rebuild even when the diff was in a
                # sibling script.
                info "Worker bundle up-to-date; skipping cargo build (set WORKER_REBUILD=force to override)"
            fi
            # Off-thread DEM bake worker (`dem_worker` in `lunco-terrain-bake`).
            # Same rationale as the Modelica worker: wasm32 has no threads, so the
            # ~40 MB GeoTIFF decode + crater stamp would freeze the page. Runs the
            # SAME `bake_grid` the native async task uses; streamed twin terrains
            # (moonbase) need it. Built for lunica+luncosim alongside lunica_worker.
            local dem_worker_wasm="$base_target_dir/wasm32-unknown-unknown/$profile/dem_worker.wasm"
            if should_rebuild_worker "$dem_worker_wasm"; then
                info "Building companion worker bundle: dem_worker"
                RUSTFLAGS="$wasm_flags" \
                    cargo build --profile "$profile" --target wasm32-unknown-unknown --bin dem_worker -p lunco-terrain-bake
            else
                info "DEM worker bundle up-to-date; skipping cargo build"
            fi
            ;;
    esac

    if [ $? -eq 0 ]; then
        success "WASM binary built successfully"
    else
        error "Build failed"
        exit 1
    fi
}

# Generate JavaScript bindings and assemble the shippable bundle.
#
# Layout (matches Rust/wasm conventions):
#   target/wasm32-unknown-unknown/release/<bin>.wasm   — cargo output
#   target/web/<bin>/                                  — wasm-bindgen output (intermediate)
#   dist/<bin>/                                        — final bundle served to browsers
#   crates/<crate>/web/index.html                      — source HTML template
generate_bindings() {
    local binary="$1"
    local crate="$2"
    # ONE shared index.html template for every app — lives with the rest
    # of the web library in crates/lunco-web/web/. Per-app differences are
    # filled in below by substituting __LC_BUNDLE__ / __LC_NAME__.
    local index_html="$PROJECT_DIR/crates/lunco-web/web/index.html"

    # Dynamically find the target directory in case it's overridden in .cargo/config.toml
    local base_target_dir=$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)
    local profile="${BUILD_PROFILE:-web-dev}"
    local cargo_out_dir="$base_target_dir/wasm32-unknown-unknown/$profile"
    local bindgen_out_dir="$base_target_dir/web/$binary"
    local dist_dir="$PROJECT_DIR/dist/$binary"

    info "Generating JavaScript bindings..."
    info "wasm-bindgen out: $bindgen_out_dir"
    info "Bundle dir:       $dist_dir"

    mkdir -p "$bindgen_out_dir" "$dist_dir"

    local cargo_bin
    cargo_bin=$(get_cargo_bin_name "$binary")
    # `--out-name "$binary"` normalises wasm-bindgen output to the
    # friendly name (e.g. `luncosim.js`, `sandbox_bg.wasm`) even
    # when the cargo binary is named differently (e.g. `luncosim`).
    # Downstream code (dist copy, index.html `import init from
    # './<binary>.js'`) keeps using `$binary` throughout.
    local linked="$cargo_out_dir/${cargo_bin}.wasm"
    if has_threads "$binary"; then
        # The page must never sleep on a lock that a thread holds.
        mkdir -p "$base_target_dir/web/finished"
        cargo run --quiet -p lunco-wasm-thread --features post-link --bin page_thread_waits -- \
            "$linked" "$base_target_dir/web/finished/$binary.wasm"
        linked="$base_target_dir/web/finished/$binary.wasm"
    fi
    "$WASM_BINDGEN" "$linked" \
        --out-dir "$bindgen_out_dir" \
        --target web \
        --out-name "$binary"

    if [ $? -ne 0 ]; then
        error "Binding generation failed"
        exit 1
    fi
    success "JavaScript bindings generated"

    # Assemble the bundle: bindings + index.html in one place.
    # Use a fresh dist dir so stale files from a previous binary version
    # don't get served accidentally.
    #
    # Stash the worker subdir before the wipe so the worker-bindgen
    # skip path can restore it without re-running bindgen.
    # Without this, the wipe deletes a still-up-to-date worker bundle,
    # the freshness check below sees a missing dist file, and the
    # skip can never fire.
    local stashed_worker=""
    if [ -d "$dist_dir/worker" ]; then
        stashed_worker=$(mktemp -d)
        cp -r "$dist_dir/worker"/. "$stashed_worker/"
    fi
    rm -rf "$dist_dir"
    mkdir -p "$dist_dir"
    # Recursive: wasm-bindgen emits a `snippets/` subdir (JS interop shims that
    # the generated loader imports at runtime). A non-recursive `cp` errors on
    # it under `set -e` and aborts the build before index.html / worker / library
    # are staged — leaving a half-populated dist that serves a blank page.
    cp -r "$bindgen_out_dir"/. "$dist_dir/"
    if [ -n "$stashed_worker" ]; then
        mkdir -p "$dist_dir/worker"
        cp -r "$stashed_worker"/. "$dist_dir/worker/"
        rm -rf "$stashed_worker"
    fi
    if [ -f "$index_html" ]; then
        cp "$index_html" "$dist_dir/index.html"
        # Fill the shared template's per-app placeholders:
        #   __LC_BUNDLE__ → cargo bin / wasm-bindgen out-name (e.g. lunica)
        #   __LC_NAME__   → display name (bundle, first letter upper-cased)
        local app_name="${binary}"
        [ "$binary" = "luncosim" ] && app_name="LunCoSim"
        local build_name
        build_name="$(git -C "$PROJECT_DIR" describe --always --dirty --exclude '*') of $(date -u +%F)"
        sed -i "s/__LC_BUNDLE__/$binary/g; s|__LC_NAME__|$app_name|g; s|__LC_BUILD__|$build_name|g; s|shadersUrl: __LC_SHADERS__|shadersUrl: null|" "$dist_dir/index.html"
        rm -f "$dist_dir/shaders.json"
        info "Filled template: bundle=$binary, name=$app_name"
        # Inject the actual uncompressed WASM size so the loading UI
        # can show accurate progress even when nginx serves a
        # pre-compressed .gz sibling (gzip_static on).
        local wasm_dist="$dist_dir/${binary}_bg.wasm"
        if [ -f "$wasm_dist" ]; then
            local wasm_bytes
            wasm_bytes=$(stat -c '%s' "$wasm_dist" 2>/dev/null || stat -f '%z' "$wasm_dist")
            sed -i "s/const __LC_WASM_SIZE__ = 0/const __LC_WASM_SIZE__ = $wasm_bytes/" "$dist_dir/index.html"
            info "Injected WASM size into index.html: $(awk "BEGIN{printf \"%.1f\", $wasm_bytes/1048576}") MB"
        fi
    else
        warn "No index.html found at $index_html — bundle will lack an entry point"
    fi

    # Shared web boot library — the streaming loader (lunco-boot.js) +
    # its styles (lunco-boot.css), maintained once in crates/lunco-web/.
    # Every app's index.html imports `./lunco-boot.js`, so copy them next
    # to the bundle. Missing = the page can't start, so warn loudly.
    local boot_src="$PROJECT_DIR/crates/lunco-web/web"
    if [ -f "$boot_src/lunco-boot.js" ] && [ -f "$boot_src/lunco-boot.css" ]; then
        cp "$boot_src/lunco-boot.js" "$boot_src/lunco-boot.css" "$boot_src/lunco-start.js" "$boot_src/lunco-journal.js" "$boot_src/lunco-thread.js" "$dist_dir/"
        cp -r "$boot_src/fonts" "$dist_dir/"
        info "Copied lunco-boot.{js,css}, lunco-{start,journal,thread}.js → $dist_dir/"
    else
        warn "Missing crates/lunco-web/web/lunco-boot.{js,css} — page won't boot"
    fi
    # Optional browser tool bundles are ordinary HTML/CSS/Rhai assets. They
    # are copied as a directory so a deploy can add or replace tools without
    # changing the wasm bundle or the engine command surface.
    if [ -d "$boot_src/tools" ]; then
        mkdir -p "$dist_dir/tools"
        cp -r "$boot_src/tools"/. "$dist_dir/tools/"
        info "Copied browser Rhai tools → $dist_dir/tools/"
    fi

    # Both applications load authored scenes, Modelica sources, and catalogs
    # via the Bevy AssetServer over HTTP. Copy the workspace `assets/` tree
    # next to the wasm so every runtime asset is same-origin.
    if [ -d "$PROJECT_DIR/assets" ]; then
        info "Copying assets/ → $dist_dir/assets/"
        # `.lunco/` (runtime overlay) and `history/` (edit journal) are per-session
        # state that a dev run writes into `assets/`, which is itself an open twin.
        # Excluded so a bundle never ships someone's recorded session on top of the
        # authored scene — the rule is `lunco_twin::is_runtime_state`.
        rsync -a --delete --exclude='.lunco/' --exclude='history/' --exclude='.cache/' \
            "$PROJECT_DIR/assets/" "$dist_dir/assets/"
        find "$dist_dir/assets" -type d \
            \( -name '.lunco' -o -name 'history' -o -name '.cache' \) -prune \
            -exec rm -rf {} +

        # Bundle-declared files are ordinary engine assets. Stage them after
        # copying authored assets so the final tree contains one copy at its
        # logical `lunco://` path.
        local web_cache
        web_cache="$(resolve_cache_dir)"
        mkdir -p "$web_cache" "$dist_dir/assets"
        LUNCOSIM_CACHE="$web_cache" cargo run -q -p lunco-assets -- download --bundle "${binary}-web"
        cargo run -q -p lunco-assets -- stage \
            --binary "${binary}-web" \
            --cache "$web_cache" \
            --destination "$dist_dir/assets"

        # What each USD file offers in the catalogs. The next step packs it.
        cargo run -q -p lunco-scene-catalog --bin build_usd_catalog -- \
            "$dist_dir/assets" || {
            error "failed to write assets/usd_catalog.json — the web build could offer no part or scene"
            exit 1
        }

        # The browser discovers source assets from the staged bundle manifest.
        # Its generator uses lunco_assets_runtime::discovery::scan_library,
        # the same scanner as native discovery, including runtime-state and
        # hidden-directory exclusions.
        info "Writing $dist_dir/assets/manifest.json"
        cargo run -q -p lunco-assets-runtime --bin build_asset_manifest -- \
            "$dist_dir/assets" || {
            # Without the manifest the browser cannot enumerate anything: the spawn
            # palette and the shader catalog come up empty. Fail the build rather
            # than ship a bundle whose assets are unreachable.
            error "failed to write assets/manifest.json — the web build would have an empty asset catalog"
            exit 1
        }
    fi

    # Include the deployment script in the dist bundle
    if [ -f "$PROJECT_DIR/scripts/copy_to_html_folder.sh" ]; then
        info "Copying copy_to_html_folder.sh → $dist_dir/"
        cp "$PROJECT_DIR/scripts/copy_to_html_folder.sh" "$dist_dir/"
    fi

    # Pack the Twin(s) the luncosim should offer, and write scenes.json so the
    # index.html autoloader opens the default one on boot. Dynamic, not
    # compiled in — override the source or add scenes without rebuilding:
    #   LC_TWIN_SRC=/path/to/twin        default twin folder to pack
    #                                    (optional; default = none → lightweight
    #                                     demo, moonbase arrives via server)
    #   LC_TWIN_NAME=moonbase            dist name under assets/twins/
    #   LC_TWIN_SCENE=moonbase_scene.usda   scene file within the twin
    #   LC_TWIN_EXTRA="lab=lab.usda=/path/lab;…"  extra non-default scenes
    #   LC_INTERFACE=full                every tool from the start (default: simple)
    #   LC_PICTURE=/path/to/scene.webp   shown while the page opens its scene
    # Or edit dist/luncosim/scenes.json after the build.
    if [ "$binary" = "luncosim" ]; then
        stage_twins "$dist_dir"
    else
        sed -i "s|picture: startPicture(__LC_PICTURE__)|picture: startPicture(null)|" "$dist_dir/index.html"
    fi

    # Show output size
    WASM_SIZE=$(du -h "$dist_dir/${binary}_bg.wasm" | cut -f1)
    JS_SIZE=$(du -h "$dist_dir/${binary}.js" | cut -f1)
    info "Bundle sizes: WASM=${WASM_SIZE}, JS=${JS_SIZE}"
    info "Bundle ready: $dist_dir"

    case "$binary" in
        lunica|luncosim) staged_worker=1 ;;
        *) staged_worker=0 ;;
    esac

    # ── DEM bake worker bundle (lunica + luncosim) ─────────────
    # A companion worker (independent of the Modelica one below): the off-thread
    # DEM bake. Staged under `dist/<bin>/dem-worker/` so the page can
    # `new Worker('./dem-worker/dem_worker_bootstrap.js', { type: 'module' })`.
    # Its protocol is self-contained (bytes in → heightfield out) and built from
    # the same tree, so it needs no wire-id lockstep guard. Absent → the terrain
    # code falls back to the inline (main-thread) bake automatically.
    if [ "$staged_worker" = "1" ]; then
        local dw_bin="dem_worker"
        local dw_bindgen_dir="$base_target_dir/web/$dw_bin"
        local dw_dist_dir="$dist_dir/dem-worker"
        local dw_wasm_src="$cargo_out_dir/${dw_bin}.wasm"
        if [ -f "$dw_wasm_src" ]; then
            info "Generating bindings for worker bundle: $dw_bin"
            mkdir -p "$dw_bindgen_dir"
            "$WASM_BINDGEN" "$dw_wasm_src" --out-dir "$dw_bindgen_dir" --target web
            if [ $? -ne 0 ]; then
                error "DEM worker binding generation failed"
                exit 1
            fi
            local dw_wasm_in="$dw_bindgen_dir/${dw_bin}_bg.wasm"
            rm -rf "$dw_dist_dir"
            mkdir -p "$dw_dist_dir"
            cp -r "$dw_bindgen_dir"/. "$dw_dist_dir/"
            local dw_bootstrap="$PROJECT_DIR/crates/lunco-terrain-bake/web/dem_worker_bootstrap.js"
            if [ -f "$dw_bootstrap" ]; then
                cp "$dw_bootstrap" "$dw_dist_dir/dem_worker_bootstrap.js"
            else
                warn "No dem_worker_bootstrap.js at $dw_bootstrap — DEM worker won't init"
            fi
            local dw_size
            dw_size=$(du -h "$dw_dist_dir/${dw_bin}_bg.wasm" 2>/dev/null | cut -f1)
            info "DEM worker bundle: $dw_size at $dw_dist_dir"
        else
            warn "dem_worker wasm not found at $dw_wasm_src — DEM offload disabled (inline fallback)"
        fi
    fi

    # ── Worker bundle (lunica + luncosim) ──────────────────────
    # Generate bindings for the off-thread Modelica worker and place its
    # output under `dist/<bin>/worker/` so the main page can
    # `new Worker('./worker/worker_bootstrap.js', { type: 'module' })`. The
    # worker bundle is a SECOND wasm instance — it has its own memory and
    # state — and there is no way to share Rust globals or `Arc`s with it.
    if [ "$staged_worker" = "1" ]; then
        local worker_bin="lunica_worker"
        local worker_bindgen_dir="$base_target_dir/web/$worker_bin"
        local worker_dist_dir="$dist_dir/worker"
        local worker_wasm_src="$cargo_out_dir/${worker_bin}.wasm"
        # The dist worker wasm is content-hashed (`${worker_bin}_bg-<sha>.wasm`),
        # so discover it by glob rather than a fixed name.
        local worker_wasm_dist
        worker_wasm_dist=$(ls "$worker_dist_dir/${worker_bin}_bg"*.wasm 2>/dev/null | head -1)
        # Skip the bindgen + copy work entirely if the
        # cargo output didn't move since the last dist build. Pairs
        # with the `should_rebuild_worker` cargo-build skip in
        # `build_wasm`. Set `WORKER_REBUILD=force` to override.
        #
        # The mtime test alone is NOT enough: `hash_worker_wasm` rewrites
        # the dist wasm (new mtime) on EVERY build, including this skip
        # path, so the dist file is routinely newer than the cargo output
        # even after a real recompile — the comparison then lies and the
        # stale hashed wasm survives. A git-dep rev bump (rumoca) recompiles
        # the worker but the bindgen-skip would keep shipping the OLD bundle
        # to dist → main/worker rumoca layout skew → bincode decode errors,
        # "33 docs" truncation. So ALSO refuse to skip when Cargo.lock moved
        # since the dist worker was built — same gate as should_rebuild_worker.
        local lock_moved=0
        if [ -f "$PROJECT_DIR/Cargo.lock" ] && [ -n "$worker_wasm_dist" ] \
            && [ "$PROJECT_DIR/Cargo.lock" -nt "$worker_wasm_dist" ]; then
            lock_moved=1
        fi
        # The src-wasm-vs-dist mtime test misses source-only edits: when the
        # cargo build above is itself skip-gated (or incremental leaves the
        # output mtime untouched), `worker_wasm_src` is NOT newer than the dist
        # wasm even though a `.rs` under crates/ changed — and the worker ships
        # STALE (observed: a run-loop fix in `experiments_runner.rs` never
        # reached the worker, so Fast Run kept emitting the old fixed sample
        # count). Reuse the source-aware `should_rebuild_worker` scan against
        # the DIST wasm so any newer source forces a re-bindgen.
        local worker_src_changed=0
        if should_rebuild_worker "$worker_wasm_dist"; then
            worker_src_changed=1
        fi
        # Authoritative staleness signal: does the dist worker already bake the
        # exact wire id of the freshly-staged MAIN bundle? The mtime/Cargo.lock
        # heuristics above race against content-hash rewrites (hash_worker_wasm
        # touches the dist mtime every build) and incremental builds that leave
        # the cargo output mtime untouched — the whole class of "stale worker
        # silently shipped" bugs (build_web history: Cargo.lock gate, source-edit
        # gate, …). The baked `LUNCO_WIRE_BUILD_ID` is the ground truth the
        # runtime boot handshake checks, so gate the skip on it directly: only
        # skip when the shipped worker provably matches main. If the id can't be
        # read (format drift) `worker_has_wire` stays 0 and we rebuild — safe.
        local main_wasm_dist="$dist_dir/${binary}_bg.wasm"
        local expected_wire_id="" worker_has_wire=0
        expected_wire_id=$(strings "$main_wasm_dist" 2>/dev/null \
            | grep -oE 'LUNCO_WIRE:[0-9a-f]{16}' | head -1 | sed 's/LUNCO_WIRE://')
        if [ -n "$expected_wire_id" ] && [ -n "$worker_wasm_dist" ] \
            && strings "$worker_wasm_dist" 2>/dev/null | grep -q "$expected_wire_id"; then
            worker_has_wire=1
        fi
        if [ "${WORKER_REBUILD:-}" != "force" ] \
            && [ "$lock_moved" != "1" ] \
            && [ "$worker_src_changed" != "1" ] \
            && [ "$worker_has_wire" = "1" ] \
            && [ -f "$worker_wasm_src" ] \
            && [ -n "$worker_wasm_dist" ] \
            && [ ! "$worker_wasm_src" -nt "$worker_wasm_dist" ]; then
            local worker_size
            worker_size=$(du -h "$worker_wasm_dist" | cut -f1)
            info "Worker bundle up-to-date ($worker_size, wire $expected_wire_id) — bindgen skipped"
            # Still ensure the dist wasm is content-hashed (idempotent) — a
            # bare-named worker left by an older build would otherwise persist.
            hash_worker_wasm "$worker_dist_dir" "$worker_bin"
            name_worker_wasm_in_page "$dist_dir" "$worker_bin"
            return 0
        fi
        info "Generating bindings for worker bundle: $worker_bin"
        mkdir -p "$worker_bindgen_dir" "$worker_dist_dir"
        "$WASM_BINDGEN" "$worker_wasm_src" \
            --out-dir "$worker_bindgen_dir" \
            --target web
        if [ $? -ne 0 ]; then
            error "Worker binding generation failed"
            exit 1
        fi
        rm -rf "$worker_dist_dir"
        mkdir -p "$worker_dist_dir"
        # Recursive (see the main-bundle copy): wasm-bindgen emits a `snippets/`
        # subdir; a non-recursive cp aborts the build under `set -e`.
        cp -r "$worker_bindgen_dir"/. "$worker_dist_dir/"
        # Content-hash the multi-MB `_bg.wasm` (the aggressively-cached artifact)
        # and repoint the generated loader. The `.js` shims keep stable names so
        # the Rust `install_worker("./worker/worker_bootstrap.js")` URL is
        # unaffected, and their content changes per build so a conditional GET
        # refreshes them.
        hash_worker_wasm "$worker_dist_dir" "$worker_bin"
        name_worker_wasm_in_page "$dist_dir" "$worker_bin"
        # Web Worker entry shim. wasm-bindgen --target web exports `init`
        # but doesn't run it; this tiny module imports + calls it so the
        # `#[wasm_bindgen(start)]` worker entry actually fires.
        # The worker bootstrap shim always lives next to the worker
        # source (in `lunco-modelica-ui`), regardless of which main bundle
        # is consuming it. Same file for lunica and luncosim.
        local worker_bootstrap="$PROJECT_DIR/crates/lunco-modelica-ui/web/worker_bootstrap.js"
        if [ -f "$worker_bootstrap" ]; then
            cp "$worker_bootstrap" "$worker_dist_dir/worker_bootstrap.js"
        else
            warn "No worker_bootstrap.js at $worker_bootstrap — worker won't init"
        fi
        local worker_size
        worker_size=$(du -h "$worker_dist_dir/${worker_bin}_bg"*.wasm 2>/dev/null | cut -f1 | head -1)
        info "Worker bundle: $worker_size at $worker_dist_dir"
        # Hard lockstep guard: the worker just staged MUST bake the same wire id
        # as the main bundle, or the runtime handshake rejects it and Modelica
        # compile/run silently breaks. Fail the build here instead of shipping a
        # broken pair to `serve`/deploy.
        assert_wire_lockstep \
            "$dist_dir/${binary}_bg.wasm" \
            "$(ls "$worker_dist_dir/${worker_bin}_bg"*.wasm 2>/dev/null | head -1)" \
            "$binary"
    fi
}

# Pack the source library into a versioned, compressed bundle and place it
# next to the wasm under `dist/<bin>/library/`. Same-origin so the runtime fetcher doesn't
# need CORS configuration. Both wasm bundles may ship the same authored source
# set because both applications expose the Modelica workbench.
# Content-hash the worker wasm in dist so a rebuilt worker is never served
# stale from the browser cache. Idempotent: hashes a bare `${bin}_bg.wasm`
# (rename + repoint the generated loader) and no-ops once already hashed. Runs
# on BOTH the rebuild and up-to-date paths so the dist is always hashed.
# Hard guard against shipping a stale worker. The off-thread worker and the
# main bundle both bake `LUNCO_WIRE_BUILD_ID` (a hash of Cargo.lock + this
# crate's src/); if they disagree, the boot handshake in worker_transport
# reports "STALE WORKER" and every bincode message mis-decodes — Modelica
# compile/run is broken. The staleness heuristics in generate_bindings are
# best-effort; this is the backstop that makes a mismatched pair impossible to
# ship: it reads the id baked into each wasm and exits non-zero on mismatch.
# A main bundle without a readable id is refused as well.
assert_wire_lockstep() {
    local main_wasm="$1" worker_wasm="$2" bin="${3:-lunica}"
    local id
    id=$(strings "$main_wasm" 2>/dev/null \
        | grep -oE 'LUNCO_WIRE:[0-9a-f]{16}' | head -1 | sed 's/LUNCO_WIRE://')
    if [ -z "$id" ]; then
        error "WIRE LOCKSTEP FAILED: $(basename "$main_wasm") bakes no wire id (WIRE_ANNOUNCEMENT)."
        exit 1
    fi
    if [ -z "$worker_wasm" ] || ! strings "$worker_wasm" 2>/dev/null | grep -q "$id"; then
        error "WIRE LOCKSTEP FAILED: shipped worker does not bake main wire id $id."
        error "  A stale worker would ship → runtime 'STALE WORKER', Modelica compile/run BROKEN."
        error "  Fix: WORKER_REBUILD=force ./scripts/build_web.sh build $bin"
        exit 1
    fi
    success "Wire lockstep OK — main + worker both bake $id"
}

# Tell the page the name of the worker wasm, which it puts into the browser's
# cache while the application starts.
name_worker_wasm_in_page() {
    local dist="$1" bin="$2" wasm
    wasm=$(basename "$(ls "$dist/worker/${bin}_bg-"*.wasm | head -1)")
    sed -i "s|__LC_WORKER_WASM__|./worker/$wasm|" "$dist/index.html"
}

hash_worker_wasm() {
    local dir="$1" bin="$2"
    local bare="$dir/${bin}_bg.wasm"
    # Already hashed (or no wasm) → nothing to do.
    [ -f "$bare" ] || return 0
    local js="$dir/${bin}.js"
    if [ ! -f "$js" ]; then
        warn "Worker hash skipped (no loader $js)"
        return 0
    fi
    local wsha hashed
    wsha=$(sha256sum "$bare" | cut -c1-16)
    hashed="${bin}_bg-${wsha}.wasm"
    mv "$bare" "$dir/$hashed"
    # wasm-bindgen --target web references the wasm by this literal filename
    # inside the loader; repoint every occurrence.
    sed -i "s/${bin}_bg\\.wasm/${bin}_bg-${wsha}.wasm/g" "$js"
    # Drop stale bare-named precompressed siblings; they'd never match the
    # hashed request and would otherwise linger.
    rm -f "$dir/${bin}_bg.wasm.br" "$dir/${bin}_bg.wasm.gz"
    info "Worker wasm content-hashed → $hashed"
}

# Give the page the shaders of its first scene, which it links while it
# downloads. Without them it draws the same, some seconds later.
capture_shaders() {
    local dist_dir="$PROJECT_DIR/dist/$1"
    [ "$1" = "luncosim" ] && [ "$BUILD_PROFILE" = "web-release" ] || return 0
    if ! command -v google-chrome >/dev/null && ! command -v chromium >/dev/null; then
        warn "No Chrome or Chromium here: this page links its shaders while it opens the scene, which takes longer"
        return 0
    fi
    info "Recording the shaders of the first scene"
    python3 "$PROJECT_DIR/scripts/capture_page_shaders.py" "$dist_dir"
    sed -i "s|shadersUrl: null|shadersUrl: './shaders.json'|" "$dist_dir/index.html"
}

# Regenerate `library_index.json` (the palette's component metadata: icons,
# ports, params) for the explicitly selected source set. The indexer writes
# the index next to the source tree, where the packer then includes it.
#
# Slow (~30 s: it full-parses the selected source set), so it only runs when
# extra roots are requested (`SOURCE_LIBRARY_ROOTS`) or explicitly forced
# (`SOURCE_LIBRARY_REINDEX=force`). Default builds reuse the existing index.
build_source_library_index() {
    local binary="$1"
    case "$binary" in
        lunica|luncosim) ;;
        *) return 0 ;;
    esac
    if [ -z "${SOURCE_LIBRARY_ROOTS:-}" ] && [ "${SOURCE_LIBRARY_REINDEX:-}" != "force" ]; then
        return 0
    fi
    info "Reindexing source library → library_index.json (set SOURCE_LIBRARY_REINDEX=force to always run)..."
    cargo run -q -p lunco-modelica-assets --bin modelica_library_indexer -- -v
    if [ $? -ne 0 ]; then
        error "Source-library indexing failed"
        exit 1
    fi
    success "Source-library index regenerated"
}

build_source_library_bundle() {
    local binary="$1"
    case "$binary" in
        lunica|luncosim) ;;
        *) return 0 ;;
    esac
    # Refresh the palette index first so bundled extras carry icons/ports.
    build_source_library_index "$binary"
    local dist_dir="$PROJECT_DIR/dist/$binary"
    local library_dir="$dist_dir/library"

    # Skip the rumoca pre-parse + tar+zstd pass when nothing under
    # the selected source root is newer than the existing `manifest.json`. Pack
    # is content-addressed (`parsed-<sha>.bin.zst`), so a no-op rerun
    # produces byte-identical output anyway — the only thing the
    # script saves is ~2 s of parse + compress work.
    #
    # Override with `SOURCE_LIBRARY_REBUILD=force` for a guaranteed re-pack.
    #
    # Bust the skip on the source root and the bundler implementation:
    #   1. source files newer than the manifest — the sources changed.
    #   2. the bundler's own source newer than the manifest — its packing
    #      logic or serialization format changed.
    #   3. explicit source/exclusion configuration requested — the selected
    #      set is config-driven and not captured by mtimes, so always
    #      repack to honour the current config.
    if [ -z "${SOURCE_LIBRARY_ROOTS:-}" ] && [ -z "${SOURCE_LIBRARY_EXCLUDE:-}" ] \
        && [ "${SOURCE_LIBRARY_REBUILD:-}" != "force" ] && [ -f "$library_dir/manifest.json" ]; then
        local source_root
        source_root="$(resolve_cache_dir)/library"
        if [ -n "$source_root" ]; then
            local newer newer_bundler
            newer=$(find "$source_root" -name '*.mo' -newer "$library_dir/manifest.json" -print -quit 2>/dev/null)
            newer_bundler=$(find "$PROJECT_DIR/crates/lunco-modelica-assets/src" -name '*.rs' \
                -newer "$library_dir/manifest.json" -print -quit 2>/dev/null)
            if [ -z "$newer" ] && [ -z "$newer_bundler" ]; then
                info "Source-library bundle up-to-date ($source_root) — skipping pack (set SOURCE_LIBRARY_REBUILD=force to override)"
                return 0
            fi
        fi
    fi

    info "Packing source-library bundle for $binary..."

    # The packer receives explicit source roots. When none are supplied it
    # resolves the engine's authored source bundle from the asset cache.
    local extra_args=()
    if [ -n "${SOURCE_LIBRARY_ROOTS:-}" ]; then
        local IFS=':'
        for root in $SOURCE_LIBRARY_ROOTS; do
            [ -n "$root" ] && extra_args+=(--source-root "$root")
        done
        info "Bundling explicit source roots: $SOURCE_LIBRARY_ROOTS"
    fi

    # Exclusions are authored by the caller, never assumed by the packer.
    local exclude_libs="${SOURCE_LIBRARY_EXCLUDE-}"
    if [ -n "$exclude_libs" ]; then
        local IFS=':'
        for name in $exclude_libs; do
            [ -n "$name" ] && extra_args+=(--exclude "$name")
        done
        info "Excluding top-level packages: $exclude_libs"
    fi

    rm -rf "$library_dir"
    mkdir -p "$library_dir"
    cargo run -q -p lunco-modelica-assets --bin build_modelica_library_assets -- \
        --out "$library_dir" "${extra_args[@]}"

    if [ $? -ne 0 ]; then
        error "Source-library bundling failed"
        exit 1
    fi
    success "Source-library bundle written to $library_dir"
}

# Serve the web application from its dist bundle.
serve_web() {
    local binary="$1"
    local crate="$2"
    local dist_dir="$PROJECT_DIR/dist/$binary"
    local port="${3:-8080}"

    if [ ! -f "$dist_dir/index.html" ]; then
        error "No bundle at $dist_dir — run '$0 build $binary' first"
        exit 1
    fi

    info "Starting web server for $binary..."
    info "Serving from: $dist_dir"
    info "URL: http://localhost:$port"

    cd "$dist_dir"

    # The isolation headers allow a page to share its memory with its threads.
    python3 - "$port" <<'PYTHON'
import http.server
import sys


class Page(http.server.SimpleHTTPRequestHandler):
    def end_headers(self):
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        self.send_header("Cache-Control", "no-cache")
        super().end_headers()


http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Page).serve_forever()
PYTHON
}

# Clean build artifacts.
# We don't touch target/ globally — that's cargo's job (`cargo clean`). We
# only remove the web-specific intermediates and the dist bundle.
clean() {
    info "Cleaning web build artifacts..."
    local base_target_dir
    base_target_dir=$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)
    rm -rf "$base_target_dir/web"
    rm -rf "$PROJECT_DIR/dist"
    # Drop cargo wasm outputs from both profiles (lunica + luncosim + worker).
    for profile in web-dev web-release; do
        rm -f "$base_target_dir/wasm32-unknown-unknown/$profile/"{lunica,luncosim,lunica_worker}.wasm
        rm -f "$base_target_dir/wasm32-unknown-unknown/$profile/"{lunica,luncosim,lunica_worker}.d
    done
    success "Cleaned"
}

# Show help
show_help() {
    echo "LunCoSim - Web Build Script"
    echo ""
    echo "Usage: $0 [COMMAND] [BINARY] [PORT] [OPTIONS]"
    echo ""
    echo "Commands:"
    echo "  build <binary>    Build WASM and generate bindings"
    echo "  serve <binary>    Start web server (requires built files)"
    echo "  all <binary>      Build and serve"
    echo "  clean             Remove build artifacts"
    echo "  help              Show this help message"
    echo ""
    echo "Profile (default: fast dev build):"
    echo "  --release              Shippable build (thin LTO)"
    echo ""
    echo "Twin packing (luncosim only — CLI flags override LC_TWIN_* env vars):"
    echo "  --twin-src <path>      Twin folder to pack (default: ~/Documents/lunco/moonbase/twin)"
    echo "                         Pass empty string ('') to skip twin packing entirely"
    echo "  --twin-name <name>     Dist name under assets/twins/ (default: derived from folder)"
    echo "  --twin-scene <file>    Scene .usda file inside the twin (default: moonbase_scene.usda)"
    echo "  --twin-extra <specs>   Extra non-default twins: 'name=scene=/path;name2=scene2=/path2'"
    echo ""
    echo "Available binaries:"
    echo "  lunica       - Modelica Workbench IDE (default port: 8080)"
    echo "  luncosim      - Rover Physics Sandbox (default port: 8081)"
    echo ""
    echo "Examples:"
    echo "  $0 build lunica                              # Fast dev build"
    echo "  $0 build lunica --release                   # Shippable optimized build"
    echo "  $0 all lunica                               # Build (dev) and serve"
    echo "  $0 all luncosim 8082                         # Build and serve on custom port"
    echo "  $0 build luncosim --twin-src ~/twins/mb      # Custom moonbase twin path"
    echo "  $0 build luncosim --twin-src '' # No twin"
    echo "  $0 clean                                    # Clean all artifacts"
    echo ""
    echo "Prerequisites:"
    echo "  - Rust with wasm32-unknown-unknown target"
    echo "  - wasm-bindgen CLI (cargo install wasm-bindgen-cli)"
    echo "  - python3, for 'serve'"
}

# Main execution
main() {
    # ── Argument parsing ─────────────────────────────────────────────────────
    # Supported flags (may appear in any position):
    #   --release               use the web-release Cargo profile
    #   --twin-src  <path>      override LC_TWIN_SRC  ('' = skip packing)
    #   --twin-name <name>      override LC_TWIN_NAME
    #   --twin-scene <file>     override LC_TWIN_SCENE
    #   --twin-extra <specs>    override LC_TWIN_EXTRA
    # CLI flags win over pre-exported env vars; env vars win over defaults.
    # The three positional slots are: COMMAND  BINARY  PORT.
    export BUILD_PROFILE="web-dev"
    local positional=()
    local twin_src_flag="__unset__"
    local twin_name_flag="__unset__"
    local twin_scene_flag="__unset__"
    local twin_extra_flag="__unset__"

    local i=0 args=("$@")
    while [ $i -lt ${#args[@]} ]; do
        local arg="${args[$i]}"
        case "$arg" in
            --release)
                export BUILD_PROFILE="web-release"
                ;;
            --twin-src)
                i=$(( i + 1 )); twin_src_flag="${args[$i]:-}"
                ;;
            --twin-src=*)
                twin_src_flag="${arg#--twin-src=}"
                ;;
            --twin-name)
                i=$(( i + 1 )); twin_name_flag="${args[$i]:-}"
                ;;
            --twin-name=*)
                twin_name_flag="${arg#--twin-name=}"
                ;;
            --twin-scene)
                i=$(( i + 1 )); twin_scene_flag="${args[$i]:-}"
                ;;
            --twin-scene=*)
                twin_scene_flag="${arg#--twin-scene=}"
                ;;
            --twin-extra)
                i=$(( i + 1 )); twin_extra_flag="${args[$i]:-}"
                ;;
            --twin-extra=*)
                twin_extra_flag="${arg#--twin-extra=}"
                ;;
            *)
                positional+=("$arg")
                ;;
        esac
        i=$(( i + 1 ))
    done

    # Apply CLI twin overrides → env vars consumed by stage_twins().
    # Only override when the flag was actually supplied (distinguished from
    # the sentinel "__unset__" so that passing --twin-src '' correctly
    # sets LC_TWIN_SRC to the empty string, disabling twin packing).
    [ "$twin_src_flag"   != "__unset__" ] && export LC_TWIN_SRC="$twin_src_flag"
    [ "$twin_name_flag"  != "__unset__" ] && export LC_TWIN_NAME="$twin_name_flag"
    [ "$twin_scene_flag" != "__unset__" ] && export LC_TWIN_SCENE="$twin_scene_flag"
    [ "$twin_extra_flag" != "__unset__" ] && export LC_TWIN_EXTRA="$twin_extra_flag"

    local command="${positional[0]:-help}"
    local binary="${positional[1]:-}"
    local port="${positional[2]:-}"

    case "$command" in
        build)
            if [ -z "$binary" ]; then
                error "Binary name required"
                show_help
                exit 1
            fi
            check_prerequisites
            local crate=$(get_binary_config "$binary")
            build_wasm "$binary" "$crate"
            generate_bindings "$binary" "$crate"
            build_source_library_bundle "$binary"
            capture_shaders "$binary"
            success "Build complete! Run '$0 serve $binary' to start the server"
            ;;
        serve)
            if [ -z "$binary" ]; then
                error "Binary name required"
                show_help
                exit 1
            fi
            check_prerequisites
            local crate=$(get_binary_config "$binary")
            local default_port=8080
            if [ "$binary" = "luncosim" ]; then
                default_port=8081
            fi
            serve_web "$binary" "$crate" "${port:-$default_port}"
            ;;
        all)
            if [ -z "$binary" ]; then
                error "Binary name required"
                show_help
                exit 1
            fi
            check_prerequisites
            local crate=$(get_binary_config "$binary")
            local default_port=8080
            if [ "$binary" = "luncosim" ]; then
                default_port=8081
            fi
            build_wasm "$binary" "$crate"
            generate_bindings "$binary" "$crate"
            build_source_library_bundle "$binary"
            capture_shaders "$binary"
            serve_web "$binary" "$crate" "${port:-$default_port}"
            ;;
        clean)
            clean
            ;;
        help|--help|-h)
            show_help
            ;;
        *)
            error "Unknown command: $command"
            show_help
            exit 1
            ;;
    esac
}

main "$@"
