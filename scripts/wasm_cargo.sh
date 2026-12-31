# Cargo for the browser binaries, with the flags of the shipped build. Source this
# file; `build_web.sh` builds with it and `check_wasm.sh` lints and links with it.

# Whether the page of an application starts threads on its own memory. Such
# a page needs the isolation headers that `serve` and the deploy's nginx send.
has_threads() {
    [ "$1" = luncosim ]
}

# Run a Cargo command for one browser binary:
#
#   wasm_cargo <binary> <cargo command> [arguments]
#
# `getrandom_backend="wasm_js"`: ahash (via egui → catppuccin-egui →
# lunco-theme) pulls getrandom 0.3 and lightyear 0.27's RNG (rand 0.10 in
# lightyear_link) pulls getrandom 0.4 — both refuse to compile for
# wasm32-unknown-unknown unless a backend is named. This cfg is version-
# agnostic (covers 0.3 and 0.4 alike); the matching `wasm_js` *feature* is
# enabled per-version on getrandom in the crates' wasm deps (lunco-luncosim /
# lunco-networking). Both cfg and feature are required.
# `web_sys_unstable_apis`: the bindings of wgpu's WebGPU backend.
# `simd128`: the vector instructions that every browser with shared memory has.
wasm_cargo() {
    local binary="$1" command="$2"
    shift 2
    local flags="${RUSTFLAGS:-} --cfg=web_sys_unstable_apis --cfg=getrandom_backend=\"wasm_js\" -Ctarget-feature=+simd128"
    if ! has_threads "$binary"; then
        RUSTFLAGS="$flags" \
            cargo "$command" --target wasm32-unknown-unknown --bin "$binary" "$@"
        return
    fi
    # The simulation runs on a thread of the page (docs/architecture/63): the
    # module's memory is shared, and the standard library is built for it,
    # which the compiler offers as an unstable option.
    flags+=" -Ctarget-feature=+atomics,+bulk-memory,+mutable-globals"
    flags+=" -Clink-arg=--shared-memory -Clink-arg=--import-memory"
    flags+=" -Clink-arg=--max-memory=4294967296"
    local symbol
    for symbol in __wasm_init_tls __tls_size __tls_align __tls_base; do
        flags+=" -Clink-arg=--export=$symbol"
    done
    # Dependencies that link a module of their own do not have this one.
    flags+=" -Clink-arg=--export-if-defined=lunco_thread_wait32"
    rustup component list --installed | grep '^rust-src' >/dev/null || rustup component add rust-src
    RUSTC_BOOTSTRAP=1 RUSTFLAGS="$flags" \
        cargo "$command" -Zbuild-std=std,panic_abort --target wasm32-unknown-unknown --bin "$binary" "$@"
}
