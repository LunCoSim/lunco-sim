//! Backend-neutral typed control commands.
//!
//! These commands describe the public control surface. The Avian-backed
//! orchestration crate installs the observers that apply them to a live port
//! registry, while controllers, networking, APIs, and authored scripts can
//! depend on these contracts without depending on that implementation.

use bevy::prelude::*;
use lunco_core::Command;

/// Release an endpoint's controller input holds at the next fixed tick.
///
/// This lifecycle event preserves authored program setpoints and physics state.
/// The authored wiring and control law decide the resulting input values.
#[derive(Event, Clone, Copy, Debug)]
pub struct ReleaseControlInputs {
    /// Endpoint whose local input holds are released.
    pub target: Entity,
}

/// Write a batch of named input ports on `target`.
///
/// This is the generic control command: a wheeled rover, a Modelica-flown
/// lander, or any other endpoint is controlled by writing the input names it
/// declares. The receiver applies writes through its authoritative port
/// backend. `seq` and `tick` carry prediction bookkeeping for networked input.
#[Command(simulation)]
pub struct SetPorts {
    /// The entity whose input ports are written.
    #[authz_target]
    pub target: Entity,
    /// `(port_name, value)` writes to apply this tick.
    pub writes: Vec<(String, f64)>,
    /// Client prediction sequence number, when the command came from a client.
    #[serde(default)]
    #[reflect(default)]
    pub seq: u32,
    /// Simulation tick associated with this command.
    #[serde(default)]
    #[reflect(default)]
    pub tick: u64,
    /// Stable producer identity for API, actorless Rhai, and direct typed
    /// inputs that are admitted to the session's next fixed tick. Twin Rhai
    /// uses its stable actor identity and omits this field. Internal
    /// fixed-step producers also omit it because their source inputs are
    /// captured at their owning boundary.
    #[serde(default)]
    #[reflect(default)]
    pub producer_id: Option<u64>,
}

/// Named input writes for one endpoint in an atomic multi-endpoint command.
#[derive(bevy::prelude::Reflect, serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct PortInputBatch {
    /// Endpoint whose inputs are written and included in authority checks.
    #[reflect(@lunco_core::AuthzTarget)]
    pub target: Entity,
    /// Named input values for this endpoint.
    pub writes: Vec<(String, f64)>,
}

/// Apply named input writes to several entities as one validated fixed-tick transaction.
/// Available on authoritative simulation hosts, or exclusively local embodiments.
/// Shared client and authenticated network batches reject without mutation;
/// ordered network controls use single-target SetPorts, ReleasePort and ReleaseControl.
#[Command(simulation)]
pub struct SetPortsBatch {
    /// Every endpoint participating in the atomic transaction and local authority checks.
    pub batches: Vec<PortInputBatch>,
    /// Stable producer identity for external producers admitted to session inputs.
    #[serde(default)]
    #[reflect(default)]
    pub producer_id: Option<u64>,
}

/// Release the named input-port holds and hand that port back to its wiring.
#[Command(simulation)]
pub struct ReleasePort {
    /// The entity whose hold is released.
    #[authz_target]
    pub target: Entity,
    /// Input-port name.
    pub name: String,
    /// Network input sequence; zero requests assignment at local commit.
    #[serde(default)]
    #[reflect(default)]
    pub seq: u32,
    /// Producer simulation tick; zero uses the local committed tick.
    #[serde(default)]
    #[reflect(default)]
    pub tick: u64,
    /// Stable producer identity for API, actorless Rhai, and direct typed
    /// releases admitted to the session's next fixed tick. Internal releases
    /// omit this field because their cause is owned by another fixed-step or
    /// lifecycle boundary.
    #[serde(default)]
    #[reflect(default)]
    pub producer_id: Option<u64>,
}

/// Release all local input holds for an endpoint and return its inputs to the
/// authored wiring. This command does not write a replacement value.
#[Command(simulation)]
pub struct ReleaseControl {
    /// The endpoint whose local input holds are released.
    #[authz_target]
    pub target: Entity,
    /// Network input sequence; zero requests assignment at local commit.
    #[serde(default)]
    #[reflect(default)]
    pub seq: u32,
    /// Producer simulation tick; zero uses the local committed tick.
    #[serde(default)]
    #[reflect(default)]
    pub tick: u64,
    /// Stable producer identity for external API, actorless Rhai, and direct
    /// typed releases admitted to the session's next fixed tick. Twin Rhai uses
    /// its stable actor identity and omits this field.
    #[serde(default)]
    #[reflect(default)]
    pub producer_id: Option<u64>,
}

/// Change a Modelica program to another of its authored models while the scene
/// runs. The models share their ports and the authored shared state, which
/// passes unchanged. The change takes place after the current tick; the scene
/// reports `PROGRAM_MODEL_CHANGED`, or `PROGRAM_MODEL_REFUSED` with the reason.
///
/// An accepted command says that the change was requested; whether the model fits
/// is known when it takes over. Without `pin` the command is refused while
/// another model is pinned, and before the running model has had its minimum
/// time.
#[Command(simulation)]
pub struct SelectProgramModel {
    /// The program prim's entity.
    #[authz_target]
    pub target: Entity,
    /// Name of the model: that of its child prim, or the program's own.
    pub model: String,
    /// Keep this model until `UnpinProgramModel`. For a person's choice.
    #[serde(default)]
    #[reflect(default)]
    pub pin: bool,
}

/// Let policy select the model of a program again after a pinned
/// `SelectProgramModel`. The running model stays until it does.
#[Command(simulation)]
pub struct UnpinProgramModel {
    /// The program prim's entity.
    #[authz_target]
    pub target: Entity,
}
