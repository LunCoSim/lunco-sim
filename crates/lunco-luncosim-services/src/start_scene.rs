//! A session that opens no scene of its own.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_core_runtime::{SimulationProgress, SimulationProgressKey};

/// Run the simulation although this session loads no first scene itself. A web
/// page sends it when it opens nothing or gets its scene from a server; until
/// then the clock waits for the first scene. It changes nothing once a scene
/// has begun to load.
#[Command(default, simulation)]
pub struct RunWithoutStartScene {}

#[on_command(RunWithoutStartScene)]
fn on_run_without_start_scene(
    _trigger: On<RunWithoutStartScene>,
    mut progress: ResMut<SimulationProgress>,
) -> Result<Ack, String> {
    progress.release(SimulationProgressKey::start_scene());
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_run_without_start_scene);
