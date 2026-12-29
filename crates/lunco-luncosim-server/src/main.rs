//! Headless LunCo luncosim server.
//!
//! The same simulation runtime as the `luncosim` GUI — through the
//! [`lunco_luncosim_runtime`][lunco_luncosim_runtime] library — but without the GUI
//! shell. It calls `lunco_luncosim_runtime::run_headless`, which is
//! windowless (no window/winit/egui; sim + physics + cosim,
//! driven by
//! `ScheduleRunnerPlugin`). Built `-p lunco-luncosim-server`, the GUI stack isn't
//! linked at all because the core package has no GUI feature to unify.
//!
//! Networking is explicit: `--host [PORT]` admits a WebTransport listener;
//! without a networking flag the simulation runs locally. The HTTP command API
//! independently requires `--api [PORT]`.
//!
//!     target/debug/luncosim-server --host 5888 --api 4101
//!
//! The command line is checked against the launch options of
//! `lunco_luncosim_core::launch_options` before anything is built: an argument
//! that is no option of this launcher ends the run with exit code 1, and
//! `--help` lists every option.

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = lunco_luncosim_runtime::admit_twin_overrides(&args) {
        eprintln!("luncosim-server: {error}");
        return lunco_luncosim_core::AppExit::Error(
            std::num::NonZeroU8::new(2).expect("two is not zero"),
        );
    }
    lunco_luncosim_runtime::run_headless()
}
