//! Admitting the Modelica source roots a diagram projection depends on.
//!
//! A diagram projection that names classes from source roots the engine has
//! not loaded asks the World that owns the [`SourceRootRegistry`] to admit
//! them with [`AdmitModelicaSourceRoots`]. The registry and the compile channel
//! live in the simulation World, so a window that projects diagrams sends the
//! command there like any other simulation command. Each admitted root that
//! finishes loading, or fails, is announced by the engine's `SourceRootChanged`;
//! a request the registry refuses is announced with
//! [`ModelicaSourceRootsRejected`], so the requester can show the error
//! instead of waiting for its deadline.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::DocumentId;
use lunco_modelica_core::engine_resource::ModelicaEngineHandle;
use lunco_modelica_runtime::ModelicaChannels;
use lunco_modelica_source_roots::{SourceRootRegistry, admit_compile_roots};

/// Admit the source roots `roots` that document `doc`, at document generation
/// `generation`, needs before its diagram can be projected.
#[Command(simulation)]
pub struct AdmitModelicaSourceRoots {
    pub doc: DocumentId,
    pub generation: u64,
    pub roots: Vec<String>,
}

/// An [`AdmitModelicaSourceRoots`] request for `doc` at `generation` was
/// refused: a root is unknown or failed, or its source mirror failed.
#[derive(Event, Clone, Debug)]
pub struct ModelicaSourceRootsRejected {
    pub doc: DocumentId,
    pub generation: u64,
    pub error: String,
}

#[on_command(AdmitModelicaSourceRoots)]
pub fn on_admit_modelica_source_roots(
    trigger: On<AdmitModelicaSourceRoots>,
    mut registry: ResMut<SourceRootRegistry>,
    channels: Res<ModelicaChannels>,
    engine: Res<ModelicaEngineHandle>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let AdmitModelicaSourceRoots {
        doc,
        generation,
        roots,
    } = trigger.event().clone();
    let result = admit_compile_roots(&mut registry, roots, &channels).and_then(|admitted| {
        // A busy engine is not waited on: a mirror failure it records later
        // reaches the requester as a `SourceRootChanged` reprojection.
        let Some(engine) = engine.try_lock() else {
            return Ok(());
        };
        let failures = admitted
            .iter()
            .filter_map(|root| {
                engine
                    .admitted_source_set_failure(root)
                    .map(|error| format!("{root}: {error}"))
            })
            .collect::<Vec<_>>();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "Modelica authoring source mirrors failed: {}",
                failures.join("; ")
            ))
        }
    });
    match result {
        Ok(()) => Ok(Ack::new(OpId::new())),
        Err(error) => {
            commands.trigger(ModelicaSourceRootsRejected {
                doc,
                generation,
                error: error.clone(),
            });
            Err(error)
        }
    }
}

register_commands!(on_admit_modelica_source_roots);

/// Registers [`AdmitModelicaSourceRoots`].
pub struct ModelicaSourceRootCommandsPlugin;

impl Plugin for ModelicaSourceRootCommandsPlugin {
    fn build(&self, app: &mut App) {
        register_all_commands(app);
    }
}
