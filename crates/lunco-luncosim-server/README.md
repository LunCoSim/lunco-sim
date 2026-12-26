# lunco-luncosim-server

Headless launcher for the LunCo luncosim.

The same simulation runtime as the `luncosim` GUI, linked through the
headless-safe `lunco-luncosim-runtime` and `lunco-luncosim-core` packages. The
GUI shell is not a dependency:
no winit, egui, workbench, or render/UI code is compiled for this binary.
`src/main.rs` answers `--version` and `--help`, checks the launch options and
calls `lunco_luncosim_runtime::run_headless()`.

```rust
fn main() -> lunco_luncosim_core::AppExit {
    if lunco_luncosim_core::print_version_if_requested() {
        return lunco_luncosim_core::AppExit::Success;
    }
    if let Some(exit) = lunco_luncosim_core::launch_options::answer_launch(
        lunco_luncosim_core::launch_options::Command::Server,
        &lunco_luncosim_runtime::launch_build(),
    ) {
        return exit;
    }
    lunco_luncosim_runtime::run_headless()
}
```

`run_headless()` starts the sim + physics + cosim through
`ScheduleRunnerPlugin`. Networking requires explicit `--host [PORT]` or
`--connect ADDRESS`; without either flag it runs locally. The core package has
no GUI feature to unify.

The launcher checks its command line against `lunco_luncosim_core::launch_options`
before it builds the app. An unknown option ends the launch with exit code 1, and so
does an option of the window application, such as `--camera`.
`luncosim-server --help` lists every option the server takes.

## Why a separate crate

This package is a deliberately thin launcher around the production
`lunco-luncosim-runtime` package. Keeping the launcher separate makes the
server binary select the runtime's empty default feature set while the GUI
shell retains its independent desktop feature set.

```bash
cargo run -p lunco-luncosim-server     # local headless simulation
cargo run -p lunco-luncosim-server -- --host 5888 --api 4101
cargo run -p lunco-luncosim-server -- --headless-max-speed --scene path/to/scene.usda
```

`--headless-max-speed` is a wall-clock execution mode for the production
simulation loop: it uses the same fixed timestep, port propagation, worker
transport, and causal barrier, but does not sleep between updates. It is not a
fake physics-rate multiplier and does not release a participant whose causal
step is still in flight. Use the API `Exit` command to stop a long-running
session, or use `luncosim test` when a bounded deterministic verdict is needed.

For the GUI, run `cargo run -p lunco-luncosim`.
