//! The production headless simulation `App` on its own thread, feeding a
//! presentation World in the same process.
//!
//! A windowed host builds its window `App` first, so the window owns the
//! logger, the panic hook and the task pools, and then spawns the simulation
//! here on the secondary substrate. The simulation runs the production headless
//! runner at its own cadence and never waits for the window; the two `App`s
//! share nothing but the presentation boundary. [`SimulationThread::join`]
//! (or dropping the handle) stops the simulation and joins its thread, and the
//! simulation dropping its feed ends the presentation `App`.
//!
//! In a browser the thread is a Web Worker on the memory of the page
//! ([`lunco_wasm_thread`]). The page cannot wait, so it asks
//! `SimulationThread::build_error` and `SimulationReady::poll` between its other
//! events, and dropping the handle ends the worker where it is.

use bevy::prelude::*;
use crossbeam_channel::{Receiver, TryRecvError};

use crate::presentation_world::{SimulationEnd, install_presentation_feed};

/// The stack of the simulation's browser thread, as large as the stack of the
/// main thread of a desktop program.
#[cfg(target_arch = "wasm32")]
const BROWSER_STACK_BYTES: u32 = 8 * 1024 * 1024;

/// The simulation `App` running on its own thread.
#[cfg(target_arch = "wasm32")]
pub struct SimulationThread {
    started: Receiver<std::io::Result<()>>,
    /// Closing it stops the simulation.
    _stop: crossbeam_channel::Sender<()>,
    _thread: lunco_wasm_thread::Thread,
}

/// The simulation `App` running on its own thread.
#[cfg(not(target_arch = "wasm32"))]
pub struct SimulationThread {
    stop: Option<crossbeam_channel::Sender<()>>,
    handle: Option<std::thread::JoinHandle<AppExit>>,
}

/// Held by the simulation `App`; closes when the window drops its handle.
#[derive(Resource)]
struct SimulationStop(Receiver<()>);

#[cfg(target_arch = "wasm32")]
impl SimulationThread {
    /// Start a browser thread that builds the headless simulation, as the
    /// desktop's `spawn` does, and runs it. `failed` hears on the page when the
    /// thread cannot start or stops with an error.
    pub fn spawn(
        startup_scene: Option<String>,
        twin_roots: lunco_assets_core::TwinRoots,
        settings: lunco_settings::Settings,
        end: SimulationEnd,
        configure: impl FnOnce(&mut App) + Send + 'static,
        failed: impl Fn(String) + 'static,
    ) -> std::io::Result<Self> {
        let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
        let (startup, started) = crossbeam_channel::bounded(1);
        let run = move || match build(startup_scene, twin_roots, settings, end, stopped, configure)
        {
            Ok(mut app) => {
                let _ = startup.send(Ok(()));
                // The runner goes on in the thread's event loop.
                lunco_assets_runtime::run_asset_app(&mut app);
            }
            Err(error) => {
                let _ = startup.send(Err(error));
            }
        };
        let thread = lunco_wasm_thread::spawn("simulation", BROWSER_STACK_BYTES, run, failed)
            .map_err(|error| std::io::Error::other(format!("{error:?}")))?;
        Ok(Self {
            started,
            _stop: stop,
            _thread: thread,
        })
    }

    /// Why the simulation `App` could not be built, told once.
    pub fn build_error(&self) -> Option<std::io::Error> {
        self.started.try_recv().ok()?.err()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl SimulationThread {
    /// Build the headless simulation on a new thread with `startup_scene` and
    /// the window's Twin mount registry `twin_roots`, so both Worlds read the
    /// Twins the simulation mounts. `settings` is the window's shared settings
    /// handle. Let `configure` add host settings, install
    /// the simulation end of the
    /// presentation boundary and run it with the production headless runner.
    /// Returns once the simulation `App` is built, or with the reason it could
    /// not be.
    pub fn spawn(
        startup_scene: Option<String>,
        twin_roots: lunco_assets_core::TwinRoots,
        settings: lunco_settings::Settings,
        end: SimulationEnd,
        configure: impl FnOnce(&mut App) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
        let (startup, started) = crossbeam_channel::bounded::<std::io::Result<()>>(1);
        let handle = std::thread::Builder::new()
            .name("simulation".into())
            .spawn(move || {
                let mut app =
                    match build(startup_scene, twin_roots, settings, end, stopped, configure) {
                        Ok(app) => app,
                        Err(error) => {
                            let _ = startup.send(Err(error));
                            return AppExit::error();
                        }
                    };
                let _ = startup.send(Ok(()));
                let exit = lunco_assets_runtime::run_asset_app(&mut app);
                if exit.is_error() {
                    error!("[simulation] the simulation App exited with {exit:?}");
                }
                exit
            })?;
        started
            .recv()
            .map_err(|_| std::io::Error::other("the simulation thread exited during startup"))??;
        Ok(Self {
            stop: Some(stop),
            handle: Some(handle),
        })
    }
}

fn build(
    startup_scene: Option<String>,
    twin_roots: lunco_assets_core::TwinRoots,
    settings: lunco_settings::Settings,
    end: SimulationEnd,
    stopped: Receiver<()>,
    configure: impl FnOnce(&mut App),
) -> std::io::Result<App> {
    let mut app = crate::build_secondary_headless_app(startup_scene, twin_roots, settings)?;
    configure(&mut app);
    #[cfg(all(
        feature = "api-transport",
        feature = "transport-http",
        not(target_arch = "wasm32")
    ))]
    if let Some(error) = app
        .world_mut()
        .remove_resource::<lunco_api_transport::transports::HttpServerStartupError>()
    {
        return Err(std::io::Error::other(format!(
            "cannot start HTTP API on {}:{}: {}",
            std::net::Ipv4Addr::LOCALHOST,
            error.port,
            error.message
        )));
    }
    install_presentation_feed(&mut app, end);
    app.insert_resource(SimulationStop(stopped))
        .add_systems(First, stop_when_window_closes)
        .add_plugins(lunco_luncosim_simulation::LunCoSimHeadlessPlugin {
            execution_mode: lunco_core_runtime::SimulationExecutionMode::Realtime,
        });
    Ok(app)
}

fn stop_when_window_closes(stop: Res<SimulationStop>, mut exit: MessageWriter<AppExit>) {
    if matches!(stop.0.try_recv(), Err(TryRecvError::Disconnected)) {
        exit.write(AppExit::Success);
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl SimulationThread {
    /// Stop the simulation, join its thread and return how its `App`
    /// exited; a panicked thread is an error exit.
    pub fn join(mut self) -> AppExit {
        self.stop_and_join()
    }

    fn stop_and_join(&mut self) -> AppExit {
        drop(self.stop.take());
        let Some(handle) = self.handle.take() else {
            return AppExit::Success;
        };
        handle.join().unwrap_or_else(|_| {
            error!("[simulation] the simulation thread panicked");
            AppExit::error()
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for SimulationThread {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}
