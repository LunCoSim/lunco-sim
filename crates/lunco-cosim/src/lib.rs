//! # LunCoSim Co-Simulation Orchestration
//!
//! Connects multiple simulation models (Modelica, FMU, GMAT, Avian) via explicit wires.
//! Every engine is treated as a model with named inputs and outputs.
//!
//! ## Architecture
//!
//! Every simulation engine is just a model with named inputs and outputs:
//!
//! | Model       | Inputs                      | Outputs                          |
//! |-------------|-----------------------------|----------------------------------|
//! | **AvianSim**   | `force_y`, `force_x`        | `position_y`, `velocity_y`, ... |
//! | **SimComponent** (Modelica) | `height`, `velocity`, `g` | `netForce`, `volume`, ... |
//! | **SimComponent** (FMU)     | `current_in`            | `soc`, `voltage`, ...         |
//!
//! [`lunco_cosim_core::SimConnection`] connects any output to any input, following the FMI/SSP pattern.
//!
//! ## Example
//!
//! ```rust,ignore
//! // Wire: Modelica netForce → Avian force_y
//! commands.spawn(SimConnection {
//!     start_element: balloon_entity,
//!     start_connector: "netForce".into(),
//!     end_element: balloon_entity,
//!     end_connector: "force_y".into(),
//!     scale: 1.0,
//! });
//!
//! // Wire: Avian height → Modelica height input
//! commands.spawn(SimConnection {
//!     start_element: balloon_entity,
//!     start_connector: "position_y".into(),
//!     end_element: balloon_entity,
//!     end_connector: "height".into(),
//!     scale: 1.0,
//! });
//! ```

use std::sync::Arc;

use bevy::prelude::*;

pub mod avian;
pub mod avian_queries;
pub mod binding;
mod control_frames;
pub use control_frames::{apply_network_control_frame, replay_control_frame};
mod failure;
pub mod joint;
mod object_pause;
pub mod ports;
pub mod systems;

pub use avian::*;
pub use binding::*;
pub use joint::*;
pub use object_pause::PauseSimulationObject;
pub use ports::*;

use lunco_api::executor::finish_command_result;
use lunco_core::{DeferredCommandAppExt, PendingApiRequest};
use lunco_cosim_core::{
    BindingRevision, BrokenConnection, CosimDiagnostics, ForceActuator, PortHolds, RealtimeSafe,
    SimComponent, SimConnection, SimStatus, TorqueActuator,
};

// Typed-command machinery: command contracts are separate from the Bevy-backed
// runtime core, while the `Command` macro/reflection path remains in core. Used by the `SetPorts` command +
// observer defined below — the ONE generic vessel-control command (a batch of
// named input-port writes), driving landers, rovers, and any port-bearing vessel.
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{
    ActiveCommandId, CommandOrigin, GlobalEntityId, RuntimeClock, on_command, register_commands,
};
use lunco_cosim_core::commands::{
    PortInputBatch, ReleaseControl, ReleaseControlInputs, ReleasePort, SetPorts, SetPortsBatch,
};

fn endpoint_ready_on_add<T: Component>(
    trigger: On<Add<T>>,
    mut commands: Commands,
    mut revision: ResMut<BindingRevision>,
) {
    commands.entity(trigger.entity).try_insert((
        EndpointLifecycle::Ready,
        // This is the shared admission fact used by USD wiring: a prim is
        // eligible for endpoint resolution only after its owning backend
        // has installed its named surface. It is deliberately published
        // alongside the lifecycle state for every backend, not inferred
        // from a vehicle- or sensor-specific component.
        lunco_port_core::PortSurfaceReady,
    ));
    revision.request();
}

fn endpoint_pending_on_add<T: Component>(
    trigger: On<Add<T>>,
    mut commands: Commands,
    mut revision: ResMut<BindingRevision>,
) {
    commands
        .entity(trigger.entity)
        .try_insert(EndpointLifecycle::Pending);
    revision.request();
}

fn mark_causal_state_sink<T: Component>(trigger: On<Add<T>>, mut commands: Commands) {
    commands
        .entity(trigger.entity)
        .try_insert(lunco_port_core::CausalStateSink);
}

fn mark_joint_torque_port(
    trigger: On<Add<lunco_physics::joint::JointTorqueActuator>>,
    query: Query<&lunco_physics::joint::JointTorqueActuator>,
    mut commands: Commands,
) {
    let Ok(actuator) = query.get(trigger.entity) else {
        return;
    };
    commands
        .entity(actuator.torque_endpoint())
        .try_insert(lunco_port_core::CausalStateSink);
}

/// Publish Modelica endpoint transitions before the end-of-frame binding
/// transaction. This is exclusive so a terminal compiler result is visible in
/// the same frame; binding itself runs in `PostUpdate`, after every USD, asset,
/// and generated-domain projection path has had a chance to publish its ports.
fn sync_model_endpoint_lifecycle(
    world: &mut World,
    models: &mut QueryState<(Entity, &'static SimComponent), Changed<SimComponent>>,
) {
    let transitions: Vec<(Entity, EndpointLifecycle)> = models
        .iter(world)
        .map(|(entity, component)| {
            let state = match &component.status {
                SimStatus::Compiling => EndpointLifecycle::Pending,
                SimStatus::Error(message) => EndpointLifecycle::Failed(message.clone()),
                _ => EndpointLifecycle::Ready,
            };
            (entity, state)
        })
        .collect();

    let mut changed = false;
    for (entity, state) in transitions {
        if world.get::<EndpointLifecycle>(entity) != Some(&state) {
            world.entity_mut(entity).insert(state);
            changed = true;
        }
    }
    if changed {
        world.resource_mut::<BindingRevision>().request();
    }
}

/// Plugin for co-simulation orchestration.
///
/// Registers [`lunco_cosim_core::SimComponent`], [`crate::AvianSim`], and
/// [`lunco_cosim_core::SimConnection`] types,
/// and adds systems for wire propagation and Avian manual stepping.
///
/// ## Usage
///
/// ```rust,ignore
/// app.add_plugins(CoSimPlugin);
/// ```
///
/// Engine plugins (e.g., `lunco-modelica-core`) depend on this crate and
/// create [`lunco_cosim_core::SimComponent`] instances when models compile.
pub struct CoSimPlugin;

/// Clear co-simulation state owned by the outgoing scene before its entities
/// are reclaimed. Port holds, binding epochs, and diagnostics contain
/// entity-scoped state and must not cross a scene replacement boundary.
fn reset_scene_state(
    mut diagnostics: ResMut<CosimDiagnostics>,
    mut holds: ResMut<PortHolds>,
    mut revision: ResMut<BindingRevision>,
    mut propagation: ResMut<systems::propagate::PropagationCache>,
) {
    *diagnostics = CosimDiagnostics::default();
    holds.clear_all();
    *revision = BindingRevision::default();
    *propagation = systems::propagate::PropagationCache::default();
}

/// Private lifetime installed by the input owner before publishing any hold.
/// It stays on ordinary release and identity changes, so only removal of the
/// actual lease or entity retires its state.
#[derive(Component)]
#[component(on_remove = retire_endpoint_hold_lease)]
struct HeldInputLease;

fn retire_endpoint_hold_lease(
    mut world: bevy::ecs::world::DeferredWorld,
    context: bevy::ecs::lifecycle::HookContext,
) {
    if let Some(mut holds) = world.get_resource_mut::<PortHolds>() {
        holds.clear_entity(context.entity);
    }
    control_frames::retire_frame_inputs(&mut world, context.entity);
}

fn ensure_endpoint_hold_lease(world: &mut World, target: Entity) {
    if world.get::<HeldInputLease>(target).is_none() {
        world.entity_mut(target).insert(HeldInputLease);
    }
}

impl Plugin for CoSimPlugin {
    fn build(&self, app: &mut App) {
        object_pause::install(app);
        app.register_deferred_command::<SetPorts>();
        app.register_deferred_command::<SetPortsBatch>();
        app.register_deferred_command::<ReleasePort>();
        app.register_deferred_command::<ReleaseControl>();
        app.init_resource::<lunco_core_session::CommandPolicyRegistry>();
        app.world_mut()
            .resource_mut::<lunco_core_session::CommandPolicyRegistry>()
            .register(
                "SetPortsBatch",
                lunco_core_session::CommandPolicy::OWNED_CONTROL,
            );
        app.world_mut()
            .resource_mut::<lunco_core_session::CommandPolicyRegistry>()
            .register(
                "ReleasePort",
                lunco_core_session::CommandPolicy::OWNED_CONTROL,
            );
        app.world_mut()
            .resource_mut::<lunco_core_session::CommandPolicyRegistry>()
            .register(
                "ReleaseControl",
                lunco_core_session::CommandPolicy::OWNED_CONTROL,
            );
        app.register_type::<SimComponent>()
            .register_type::<PortInputBatch>()
            .register_type::<PendingForces>()
            .register_type::<ForceActuator>()
            .register_type::<TorqueActuator>()
            .register_type::<lunco_physics::joint::JointTorqueActuator>()
            .register_type::<PendingActuatorCommands>()
            .register_type::<SimConnection>()
            .register_type::<lunco_cosim_core::initialization::PendingInputConnections>()
            .register_type::<RealtimeSafe>()
            .register_type::<lunco_physics::raycast::RaycastObservation>();

        lunco_port_core::register_endpoint_types(app);

        // The shared port substrate (in `lunco-port-core`, below every participant).
        // The cosim engine owns the avian/joint/Modelica/hardware backends and
        // registers them here; wires, the API, the inspector, and scripts all
        // read/write through this one registry. Registration order = resolution
        // precedence (Modelica, avian, then single-value hardware ports).
        app.add_plugins(lunco_physics::assembly::DynamicJointIslandMassPlugin);
        app.add_systems(
            lunco_cosim_core::schedule::InitializationSampling,
            lunco_physics::refresh_dynamic_joint_island_masses,
        );
        app.init_resource::<lunco_port_core::ports::PortRegistry>()
            .init_resource::<lunco_port_core::ports::PortTopologyRevision>()
            .init_resource::<lunco_port_core::ports::PortTopologyState>()
            .init_resource::<BindingRevision>();
        // Machine-readable dangling-wire report, refreshed each propagation tick
        // and surfaced via the API's `GET /api/diagnostics` (`GetBrokenConnections`).
        app.init_resource::<CosimDiagnostics>();
        // One compiled wiring/read path is shared by the normal fixed step and
        // rollback replay. The schedules invoke the same transaction, while
        // this resource keeps their change detector and dense endpoint table
        // singular.
        app.init_resource::<systems::propagate::PropagationCache>();
        // Manual control intents that outrank the wiring fabric until an
        // explicit release — without it, a `SetPorts` write on a WIRED input
        // lives less than one tick.
        app.init_resource::<PortHolds>();
        use lunco_core::AppSceneExt;
        app.init_scene_resource::<control_frames::FrameInputCache>();
        app.add_observer(control_frames::invalidate_frame_identities::<Insert<GlobalEntityId>>);
        app.add_observer(control_frames::retire_frame_identity);
        app.add_systems(lunco_core::SceneTeardown, reset_scene_state);
        app.add_observer(binding::on_add_connection)
            .add_observer(binding::on_port_surface_change)
            .add_observer(binding::on_remove_port_surface)
            // Co-sim retains every `SimComponent` output itself, with source
            // metadata. Mark it at lifecycle time so generic port telemetry does
            // not create a second, ungrouped history for the same values.
            .add_observer(endpoint_ready_on_add::<lunco_port_core::InputPorts>)
            .add_observer(endpoint_ready_on_add::<lunco_port_core::Port>)
            .add_observer(endpoint_ready_on_add::<lunco_port_core::PortSurfaceReady>)
            .add_observer(endpoint_pending_on_add::<lunco_port_core::PortSurfacePending>)
            .add_observer(endpoint_ready_on_add::<avian3d::prelude::RigidBody>)
            .add_observer(endpoint_ready_on_add::<lunco_physics::SourceColliders>)
            // Force and torque actuators are native scalar port endpoints too.
            // USD projects them after the authored wiring pass has started and
            // they are authored without a SimComponent, so admission must
            // publish the same lifecycle fact as rigid bodies and joints before
            // connection derivation can admit their wires.
            .add_observer(endpoint_ready_on_add::<ForceActuator>)
            .add_observer(endpoint_ready_on_add::<TorqueActuator>)
            .add_observer(endpoint_ready_on_add::<lunco_physics::raycast::RaycastObservation>)
            .add_observer(on_commit_session_input_ports)
            .add_observer(endpoint_ready_on_add::<avian3d::prelude::RevoluteJoint>)
            .add_observer(endpoint_ready_on_add::<avian3d::prelude::PrismaticJoint>)
            .add_observer(mark_causal_state_sink::<avian3d::prelude::RigidBody>)
            .add_observer(mark_causal_state_sink::<avian3d::prelude::RevoluteJoint>)
            .add_observer(mark_causal_state_sink::<avian3d::prelude::PrismaticJoint>)
            .add_observer(mark_causal_state_sink::<ForceActuator>)
            .add_observer(mark_causal_state_sink::<TorqueActuator>)
            .add_observer(mark_joint_torque_port)
            .add_observer(on_control_authority_changed)
            .add_observer(on_release_control_inputs);
        // Every built-in port owner installs its lifecycle hooks in the backend
        // module. Avian groups additionally carry their hooks beside their
        // predicates and port definitions, so adding a group cannot silently
        // omit invalidation.
        ports::register_builtin_port_topology(app);
        app.add_systems(
            Update,
            sync_model_endpoint_lifecycle
                .run_if(|q: Query<(), Changed<SimComponent>>| !q.is_empty()),
        );
        // Map-backed port owners can change their declared names in place while
        // also updating live values. Compare their identity keys after all
        // frame/physics writers have run; this is a structural check, not a
        // 10 Hz candidate poll. Connection membership is handled by lifecycle
        // observers and endpoint rewrites by the companion structural check.
        app.add_systems(
            PostUpdate,
            (
                ports::check_port_owner_structure,
                ports::check_connection_structure,
            ),
        );
        // One authoritative binding boundary per frame. Observers and async
        // projections only request a reconciliation; running it after `Update`
        // means a first-load connection cannot be sealed between a deferred USD
        // port spawn and its generated Modelica contract.
        app.add_systems(
            PostUpdate,
            (
                binding::observe_port_topology,
                binding::bind_connections.run_if(binding::binding_requested),
            )
                .chain(),
        );
        let (participant_ports, avian_ports) = {
            let mut registry = app
                .world_mut()
                .resource_mut::<lunco_port_core::ports::PortRegistry>();
            ports::register_builtin_port_backends(&mut registry)
        };
        app.insert_resource(participant_ports);
        app.insert_resource(avian_ports);
        app.insert_resource(lunco_cosim_core::LayeredInputWriter(write_layered_inputs));

        // Avian state ports are detected by component presence through the
        // `AVIAN` spec table. Actuator components additionally publish the
        // generic endpoint lifecycle above because USD wiring can be derived
        // before their deferred projection has installed the component.

        // CoSim runs in FixedUpdate (before Avian's FixedPostUpdate physics step).
        // Order: propagate wires first, then apply forces to Position.
        // Avian's own PhysicsSchedule runs in FixedPostUpdate — we do NOT step it
        // manually here to avoid double-stepping.
        app.configure_sets(
            FixedUpdate,
            (
                lunco_cosim_core::schedule::CosimSet::Propagate
                    .in_set(lunco_core::RuntimeCycleSet::Simulation),
                lunco_cosim_core::schedule::CosimApplySet::ApplyForces
                    .in_set(lunco_core::RuntimeCycleSet::Simulation),
            )
                .chain(),
        );

        // `CosimSet::Propagate` IS the control DAC. Nesting it inside
        // `lunco_core_runtime::ControlDacSet` is what gives that anchor its meaning:
        // every actuator that reads a `Port` orders `.after(ControlDacSet)`
        // (lunco-controller, lunco-hardware, lunco-mobility) and
        // those edges must resolve against the system that actually writes the
        // port — this one. A sibling `.before()` relationship would instead leave
        // the anchor empty and every such ordering a silent no-op, letting the
        // actuation slip a whole tick frame-to-frame and diverge host vs client
        // under prediction.
        app.configure_sets(
            FixedUpdate,
            lunco_cosim_core::schedule::CosimSet::Propagate
                .in_set(lunco_core_runtime::ControlDacSet),
        );

        // Rollback replay re-simulates the owned rover's unacked inputs by running
        // `RollbackReplay` + `PhysicsSchedule` per replayed input. Propagation is
        // part of the actuation chain that schedule mirrors: without it the
        // replayed actuators read port values nobody re-derived for the replayed
        // tick, so the replay's forces differ from the host's and prediction
        // diverges on exactly the body rollback exists to keep in sync. Same
        // nesting as `FixedUpdate` so the `.after(ControlDacSet)` mirrors in
        // lunco-hardware / lunco-mobility keep their relative order.
        app.configure_sets(
            lunco_core_runtime::RollbackReplay,
            lunco_cosim_core::schedule::CosimSet::Propagate
                .in_set(lunco_core_runtime::ControlDacSet),
        );
        app.add_systems(
            lunco_core_runtime::RollbackReplay,
            systems::propagate::propagate_connections
                .in_set(lunco_cosim_core::schedule::CosimSet::Propagate),
        );
        app.add_systems(
            lunco_core_runtime::RollbackReplay,
            lunco_physics::refresh_dynamic_joint_island_masses
                .in_set(lunco_cosim_core::schedule::CosimSet::Propagate)
                .before(systems::propagate::propagate_connections),
        );
        app.add_systems(
            lunco_core_runtime::RollbackReplay,
            avian::apply_joint_torque_actuators
                .after(lunco_core_runtime::ControlDacSet)
                .run_if(resource_exists::<Time<avian3d::prelude::Physics>>),
        );

        app.add_systems(
            FixedUpdate,
            lunco_physics::refresh_dynamic_joint_island_masses
                .in_set(lunco_cosim_core::schedule::CosimSet::Propagate)
                .before(systems::propagate::propagate_connections)
                .run_if(lunco_time::simulation_is_running),
        );
        app.add_systems(
            FixedUpdate,
            (
                systems::propagate::propagate_connections
                    .in_set(lunco_cosim_core::schedule::CosimSet::Propagate)
                    .run_if(lunco_time::simulation_is_running),
                // The avian boundary consumers: apply solved joint torques and
                // drain net force/torque ports plus USD-authored point-force
                // mounts into Avian's `Forces`.
                // Additionally gated on `physics_is_live`: this is the one system
                // here that writes into avian's FORCE ACCUMULATOR, which only the
                // physics step clears. A physics hold (a frozen cinematic beat)
                // leaves `FixedUpdate` running by design, so ungated this kept
                // draining thruster force AND TORQUE into the accumulator with
                // nothing consuming it, then discharged the whole integral on the
                // single step that released the hold. Torque, unlike gravity,
                // accumulates about the COM and so discharges as SPIN — the measured
                // ~25 rad/s transient on episode 1's lander/rover stack. The
                // `propagate_connections` above is deliberately not gated on
                // `Time<Physics>`: it moves VALUES around the cosim graph rather
                // than accumulating one, a physics-held beat still wants a live
                // graph, and its network gating is
                // PER TARGET (`peer_simulates`) rather than per process — a client
                // must keep propagating into the bodies it locally predicts, or the
                // predicted rover's command never reaches its actuators.
                //
                // Both consumers apply force only to the bodies this peer's
                // solver integrates (`avian::LocallySimulatedBodies`): on a
                // client those are the bodies it simulates ahead of the host.
                avian::apply_joint_torque_actuators
                    .in_set(lunco_cosim_core::schedule::CosimApplySet::ApplyForces)
                    .before(avian::apply_pending_forces)
                    .run_if(resource_exists::<Time<avian3d::prelude::Physics>>),
                avian::apply_pending_forces
                    .in_set(lunco_cosim_core::schedule::CosimApplySet::ApplyForces)
                    // `resource_exists` FIRST, for the same reason the sensors
                    // below carry it: `physics_is_live` reads `Res<Time<Physics>>`
                    // unconditionally, so without avian the run condition itself
                    // hard-errors instead of gating. Headless cosim with no avian
                    // then skips force application, which is the intent.
                    // Run while a physics clock exists, including during a
                    // hold: `apply_pending_forces` drains commands without
                    // applying them while the clock is stopped, so a command
                    // sampled during loading cannot become a later impulse.
                    .run_if(resource_exists::<Time<avian3d::prelude::Physics>>),
            ),
        );

        // Avian outputs (position/velocity, attitude, angular velocity, and
        // contacts) are read on demand through the resolver. They are native
        // solver facts, so no semantic sensor snapshot is maintained.
        //
        // A raw ray is the one exception: the query API must run after Avian
        // writeback. It is sampled in FixedPostUpdate and consumed by the next
        // co-simulation propagation tick. The physics resource gate keeps
        // headless cosim without Avian safe.
        app.add_systems(
            FixedPostUpdate,
            lunco_physics::raycast::sample_raycast_observations
                .run_if(resource_exists::<Time<avian3d::prelude::Physics>>)
                .after(avian3d::prelude::PhysicsSystems::Writeback),
        );
        // Solver construction must see the mounted ray at the admitted initial
        // pose too. Waiting for FixedPostUpdate publishes the unsampled default
        // as t=0 and only repairs the sensor after the first physics interval.
        app.add_systems(
            lunco_cosim_core::schedule::InitializationSampling,
            lunco_physics::raycast::sample_raycast_observations
                .run_if(resource_exists::<Time<avian3d::prelude::Physics>>),
        );

        // The authored ray BEAM is drawn by `lunco-render-bevy`'s `sensor_beams`,
        // not here: naming `Gizmos`/`GizmoConfigStore` dragged
        // `bevy_gizmos → bevy_render → wgpu + naga` into every build, including the
        // `--no-ui` server and the wasm worker. The raw Avian query is simulation,
        // must run headless, and stays here
        // — the render layer reads its stored result and re-casts nothing.
        // See `docs/architecture/render-decoupling.md`.

        app.add_systems(Update, systems::collider::sync_collider);

        // A model's own variables — the INTERNAL Modelica state included — become
        // retained, plottable history without anyone authoring a channel per
        // variable. Runs AFTER propagation so a sample is the post-step value the
        // rest of the frame sees, never the previous tick's. See `telemetry.rs`
        // for the namespace that keeps it out of authored channels' buffers and
        // for the rate/retention/memory arithmetic.
        // Register the typed command observers generated below (the
        // `register_commands!` list turns into `register_all_commands(app)`).
        register_all_commands(app);
    }
}

#[cfg(test)]
mod binding_lifecycle_tests {
    use super::*;
    use avian3d::prelude::RevoluteJoint;
    use lunco_cosim_core::{BoundConnection, ConnectionBinding};
    use lunco_port_core::ports::PortDirection;

    #[test]
    fn port_topology_revision_tracks_owner_lifecycle_not_live_values() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let before_add = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        let entity = app
            .world_mut()
            .spawn(lunco_port_core::InputPorts::new(&["throttle"]))
            .id();
        let after_add = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_add, before_add);
        app.update();
        let after_initial_check = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_eq!(after_initial_check, after_add);

        let registry = app
            .world()
            .resource::<lunco_port_core::ports::PortRegistry>()
            .clone();
        assert!(
            registry
                .write_port(app.world_mut(), entity, "throttle", 0.5)
                .is_ok()
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<lunco_port_core::ports::PortTopologyRevision>()
                .0,
            after_initial_check,
            "live port writes must not invalidate the declared surface"
        );

        app.world_mut()
            .get_mut::<lunco_port_core::InputPorts>(entity)
            .unwrap()
            .values
            .insert("arm".into(), 0.0);
        app.update();
        let after_shape_change = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_shape_change, after_initial_check);

        app.world_mut().despawn(entity);
        let after_remove = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_remove, after_shape_change);
    }

    #[test]
    fn set_ports_enforces_live_revolute_joint_angle_metadata_bounds() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);
        let joint = app
            .world_mut()
            .spawn((
                GlobalEntityId::from_raw(10),
                RevoluteJoint::new(Entity::PLACEHOLDER, Entity::PLACEHOLDER)
                    .with_angle_limits(-0.7, 1.2),
            ))
            .id();
        let registry = app
            .world()
            .resource::<lunco_port_core::ports::PortRegistry>()
            .clone();

        let angle = registry
            .input_port_metadata(app.world(), joint, "angle")
            .expect("the commanded angle has an input owner");
        assert_eq!(angle.unit.as_ref().map(|unit| unit.id()), Some("rad"));
        assert!((angle.min.expect("lower limit") + 0.7).abs() < 1.0e-6);
        assert!((angle.max.expect("upper limit") - 1.2).abs() < 1.0e-6);
        assert!(angle.writable);

        let angle_owner = registry
            .entity_port_owners(app.world(), joint)
            .into_iter()
            .find(|owner| owner.name == "angle")
            .expect("the revolute joint has one coalesced angle owner");
        assert_eq!(angle_owner.direction, PortDirection::InOut);
        assert!(angle_owner.metadata.writable);
        assert!((angle_owner.metadata.min.expect("owner lower limit") + 0.7).abs() < 1.0e-6);
        assert!((angle_owner.metadata.max.expect("owner upper limit") - 1.2).abs() < 1.0e-6);

        let rejection = control_frames::commit_local_action(
            app.world_mut(),
            &registry,
            joint,
            lunco_core_session::PortControlAction::Writes(vec![("angle".into(), 1.21)]),
            0,
            0,
            false,
        )
        .expect_err("an out-of-range target is rejected before it is applied");
        assert!(rejection.contains("1.2"));
        assert_eq!(
            app.world()
                .get::<RevoluteJoint>(joint)
                .unwrap()
                .motor
                .target_position,
            0.0,
            "validation must finish before any batch write is applied"
        );
        assert!(app.world().resource::<PortHolds>().is_empty());

        control_frames::commit_local_action(
            app.world_mut(),
            &registry,
            joint,
            lunco_core_session::PortControlAction::Writes(vec![("angle".into(), 1.2)]),
            0,
            0,
            false,
        )
        .expect("the inclusive upper bound is a valid target");
        assert_eq!(
            app.world()
                .get::<RevoluteJoint>(joint)
                .unwrap()
                .motor
                .target_position,
            1.2
        );
    }

    #[test]
    fn set_ports_batch_validates_every_target_before_committing_any_write() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);
        let first_id = GlobalEntityId::from_raw(10);
        let second_id = GlobalEntityId::from_raw(20);
        let first = app
            .world_mut()
            .spawn((
                first_id,
                RevoluteJoint::new(Entity::PLACEHOLDER, Entity::PLACEHOLDER)
                    .with_angle_limits(-1.0, 1.0),
            ))
            .id();
        let second = app
            .world_mut()
            .spawn((
                second_id,
                RevoluteJoint::new(Entity::PLACEHOLDER, Entity::PLACEHOLDER)
                    .with_angle_limits(-1.0, 1.0),
            ))
            .id();
        let registry = app
            .world()
            .resource::<lunco_port_core::ports::PortRegistry>()
            .clone();
        let invalid = [
            (first_id, vec![("angle".to_owned(), 0.5)]),
            (second_id, vec![("angle".to_owned(), 1.1)]),
        ];

        let error = apply_port_input_transaction(
            app.world_mut(),
            &registry,
            &[first, second],
            &invalid,
            false,
        )
        .expect_err("one invalid target rejects the complete transaction");
        assert!(error.0.contains("1"));
        assert_eq!(
            app.world()
                .get::<RevoluteJoint>(first)
                .unwrap()
                .motor
                .target_position,
            0.0
        );
        assert_eq!(
            app.world()
                .get::<RevoluteJoint>(second)
                .unwrap()
                .motor
                .target_position,
            0.0
        );
        assert!(app.world().resource::<PortHolds>().is_empty());

        let valid = [
            (first_id, vec![("angle".to_owned(), 0.5)]),
            (second_id, vec![("angle".to_owned(), -0.5)]),
        ];
        apply_port_input_transaction(app.world_mut(), &registry, &[first, second], &valid, false)
            .expect("all validated target writes commit together");
        assert_eq!(
            app.world()
                .get::<RevoluteJoint>(first)
                .unwrap()
                .motor
                .target_position,
            0.5
        );
        assert_eq!(
            app.world()
                .get::<RevoluteJoint>(second)
                .unwrap()
                .motor
                .target_position,
            -0.5
        );
    }

    #[test]
    fn port_name_set_key_tracks_sim_component_topology_without_live_samples() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let entity = app.world_mut().spawn(SimComponent::default()).id();
        app.update();
        let after_admission = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;

        app.world_mut()
            .get_mut::<SimComponent>(entity)
            .unwrap()
            .outputs
            .insert("thrust".into(), 1.0);
        app.update();
        let after_port_added = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_port_added, after_admission);

        app.world_mut()
            .get_mut::<SimComponent>(entity)
            .unwrap()
            .outputs
            .insert("thrust".into(), 2.0);
        app.update();
        assert_eq!(
            app.world()
                .resource::<lunco_port_core::ports::PortTopologyRevision>()
                .0,
            after_port_added,
            "a changed scalar sample must not invalidate the port table"
        );

        app.world_mut()
            .get_mut::<SimComponent>(entity)
            .unwrap()
            .outputs
            .remove("thrust");
        app.update();
        assert_ne!(
            app.world()
                .resource::<lunco_port_core::ports::PortTopologyRevision>()
                .0,
            after_port_added,
            "removing a declared port must invalidate the port table"
        );
    }

    #[test]
    fn port_topology_revision_tracks_value_to_membership_mobility_changes() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let entity = app
            .world_mut()
            .spawn((
                lunco_core::Mobility::Dynamic,
                avian3d::prelude::Position::default(),
            ))
            .id();
        app.update();
        let before_transition = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        let registry = app
            .world()
            .resource::<lunco_port_core::ports::PortRegistry>()
            .clone();
        assert!(
            registry
                .entity_port_owners(app.world(), entity)
                .iter()
                .all(|port| port.name != "position_x" || port.direction != PortDirection::In)
        );

        *app.world_mut()
            .get_mut::<lunco_core::Mobility>(entity)
            .unwrap() = lunco_core::Mobility::Kinematic;
        app.update();

        let after_transition = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_transition, before_transition);
        assert!(
            registry
                .entity_port_owners(app.world(), entity)
                .iter()
                .any(|port| { port.name == "position_x" && port.direction == PortDirection::In })
        );
    }

    #[test]
    fn avian_topology_key_tracks_optional_backing_components_without_sampling_values() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let entity = app
            .world_mut()
            .spawn((
                avian3d::prelude::RigidBody::Dynamic,
                avian3d::prelude::Position::default(),
            ))
            .id();
        app.update();
        let registry = app
            .world()
            .resource::<lunco_port_core::ports::PortRegistry>()
            .clone();
        let before_remove = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        let initial_key = registry.entity_port_topology_key(app.world(), entity);
        assert!(
            registry
                .entity_port_infos(app.world(), entity)
                .iter()
                .any(|port| { port.name == "position_x" && port.value == Some(0.0) })
        );

        app.world_mut()
            .entity_mut(entity)
            .remove::<avian3d::prelude::Position>();
        app.update();
        let after_remove = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_remove, before_remove);
        assert_ne!(
            registry.entity_port_topology_key(app.world(), entity),
            initial_key,
            "a backing-component removal must change the cached candidate key"
        );
        assert!(
            registry
                .entity_port_infos(app.world(), entity)
                .iter()
                .any(|port| { port.name == "position_x" && port.value.is_none() })
        );

        app.world_mut()
            .entity_mut(entity)
            .insert(avian3d::prelude::Position::default());
        app.update();
        let after_position = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_position, after_remove);
        assert_eq!(
            registry.entity_port_topology_key(app.world(), entity),
            initial_key,
            "restoring the same structural surface must restore the same key"
        );
        assert!(
            registry
                .entity_port_infos(app.world(), entity)
                .iter()
                .any(|port| { port.name == "position_x" && port.value == Some(0.0) })
        );

        app.world_mut()
            .get_mut::<avian3d::prelude::Position>(entity)
            .unwrap()
            .0
            .x = 10.0;
        app.update();
        assert_eq!(
            app.world()
                .resource::<lunco_port_core::ports::PortTopologyRevision>()
                .0,
            after_position,
            "live Avian samples must not invalidate the declared surface"
        );

        app.world_mut()
            .entity_mut(entity)
            .remove::<avian3d::prelude::Position>();
        app.update();
        let after_second_remove = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_second_remove, after_position);
        assert!(
            registry
                .entity_port_infos(app.world(), entity)
                .iter()
                .any(|port| { port.name == "position_x" && port.value.is_none() })
        );
    }

    #[test]
    fn port_topology_revision_tracks_connection_structure_not_affine_values() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let source = app.world_mut().spawn_empty().id();
        let target = app.world_mut().spawn_empty().id();
        let before_add = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        let edge = app
            .world_mut()
            .spawn(SimConnection {
                start_element: source,
                start_connector: "output".into(),
                start_is_input: false,
                end_element: target,
                end_connector: "input".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();
        let after_add = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_add, before_add);
        app.update();
        let after_initial_check = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_eq!(after_initial_check, after_add);

        app.world_mut()
            .get_mut::<SimConnection>(edge)
            .unwrap()
            .scale = 2.0;
        app.update();
        assert_eq!(
            app.world()
                .resource::<lunco_port_core::ports::PortTopologyRevision>()
                .0,
            after_initial_check,
            "changing an affine value must not invalidate connection topology"
        );

        app.world_mut()
            .get_mut::<SimConnection>(edge)
            .unwrap()
            .end_connector = "other_input".into();
        app.update();
        let after_rewire = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_rewire, after_initial_check);

        app.world_mut().despawn(edge);
        let after_remove = app
            .world()
            .resource::<lunco_port_core::ports::PortTopologyRevision>()
            .0;
        assert_ne!(after_remove, after_rewire);
    }

    #[test]
    fn model_ready_transition_binds_waiting_edge_in_the_same_update() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let mut source_component = SimComponent::default();
        source_component.inputs.insert("target_mount_x".into(), 0.0);
        let source = app.world_mut().spawn(source_component).id();

        let mut target_component = SimComponent {
            status: SimStatus::Compiling,
            ..Default::default()
        };
        target_component.inputs.insert("target_mount_x".into(), 0.0);
        let target = app.world_mut().spawn(target_component).id();

        let edge = app
            .world_mut()
            .spawn(SimConnection {
                start_element: source,
                start_connector: "target_mount_x".into(),
                start_is_input: true,
                end_element: target,
                end_connector: "target_mount_x".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();

        app.update();
        assert!(app.world().get::<BoundConnection>(edge).is_none());

        app.world_mut()
            .get_mut::<SimComponent>(target)
            .unwrap()
            .status = SimStatus::Idle;
        app.update();

        assert!(app.world().get::<BoundConnection>(edge).is_some());
    }

    #[test]
    fn admitted_revolute_joint_binds_waiting_angle_edge() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let mut controller = SimComponent::default();
        controller.outputs.insert("yaw".into(), 0.0);
        let controller = app.world_mut().spawn(controller).id();
        let body0 = app.world_mut().spawn_empty().id();
        let body1 = app.world_mut().spawn_empty().id();
        let hinge = app.world_mut().spawn(RevoluteJoint::new(body0, body1)).id();
        let edge = app
            .world_mut()
            .spawn(SimConnection {
                start_element: controller,
                start_connector: "yaw".into(),
                start_is_input: false,
                end_element: hinge,
                end_connector: "angle".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();

        // The joint's Add observer publishes its lifecycle through Commands;
        // the subsequent Update is the reactive binding transaction, not a
        // fixed-step retry.
        app.update();
        app.update();

        assert!(app.world().get::<BoundConnection>(edge).is_some());
    }

    #[test]
    fn admitted_force_actuator_rebinds_waiting_command_edge() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let mut controller = SimComponent::default();
        controller.outputs.insert("thrust".into(), 0.0);
        let controller = app.world_mut().spawn(controller).id();
        let actuator = app.world_mut().spawn_empty().id();
        let edge = app
            .world_mut()
            .spawn(SimConnection {
                start_element: controller,
                start_connector: "thrust".into(),
                start_is_input: false,
                end_element: actuator,
                end_connector: "force_command".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();

        app.update();
        assert!(app.world().get::<BoundConnection>(edge).is_none());

        app.world_mut().entity_mut(actuator).insert(ForceActuator {
            local_position: bevy::math::DVec3::ZERO,
            direction_local: bevy::math::DVec3::Y,
            max_force_n: 100.0,
        });
        app.update();
        app.update();

        assert!(
            app.world()
                .get::<lunco_port_core::PortSurfaceReady>(actuator)
                .is_some()
        );
        assert!(app.world().get::<BoundConnection>(edge).is_some());
    }

    #[test]
    fn late_joint_admission_rebinds_an_edge_after_its_epoch_sealed() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let mut controller = SimComponent::default();
        controller.outputs.insert("yaw".into(), 0.0);
        let controller = app.world_mut().spawn(controller).id();
        let hinge = app.world_mut().spawn_empty().id();
        let edge = app
            .world_mut()
            .spawn(SimConnection {
                start_element: controller,
                start_connector: "yaw".into(),
                start_is_input: false,
                end_element: hinge,
                end_connector: "angle".into(),
                scale: 1.0,
                offset: 0.0,
            })
            .id();

        app.update();
        app.world_mut()
            .resource_mut::<BindingRevision>()
            .seal_epoch();
        binding::bind_connections(app.world_mut());
        assert_eq!(
            app.world().get::<ConnectionBinding>(edge),
            Some(&ConnectionBinding::Failed)
        );

        let body0 = app.world_mut().spawn_empty().id();
        let body1 = app.world_mut().spawn_empty().id();
        app.world_mut()
            .entity_mut(hinge)
            .insert(RevoluteJoint::new(body0, body1));
        app.update();
        app.update();

        assert!(app.world().get::<BoundConnection>(edge).is_some());
    }

    #[test]
    fn scene_port_surface_ready_enters_the_generic_endpoint_lifecycle() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let entity = app
            .world_mut()
            .spawn(lunco_port_core::PortSurfaceReady)
            .id();
        app.update();

        assert_eq!(
            app.world().get::<EndpointLifecycle>(entity),
            Some(&EndpointLifecycle::Ready)
        );
    }

    #[test]
    fn native_actuator_port_enters_the_generic_endpoint_lifecycle() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let entity = app
            .world_mut()
            .spawn(ForceActuator {
                local_position: bevy::math::DVec3::ZERO,
                direction_local: bevy::math::DVec3::Y,
                max_force_n: 1.0,
            })
            .id();
        app.update();

        assert_eq!(
            app.world().get::<EndpointLifecycle>(entity),
            Some(&EndpointLifecycle::Ready)
        );
        assert!(
            app.world()
                .get::<lunco_port_core::PortSurfaceReady>(entity)
                .is_some()
        );
    }

    #[test]
    fn endpoint_lease_retirement_clears_only_its_holds() {
        let mut world = World::new();
        world.init_resource::<PortHolds>();
        world.init_resource::<CosimDiagnostics>();
        world.init_resource::<lunco_port_core::ports::PortTopologyRevision>();
        let mut registry = lunco_port_core::ports::PortRegistry::default();
        let (_, avian_ports) = ports::register_builtin_port_backends(&mut registry);
        world.insert_resource(avian_ports);
        let retired = world
            .spawn((
                GlobalEntityId::from_raw(10),
                lunco_port_core::InputPorts::new(&["force_x", "force_y"]),
            ))
            .id();
        let surviving = world
            .spawn((
                GlobalEntityId::from_raw(20),
                lunco_port_core::InputPorts::new(&["force_x"]),
            ))
            .id();
        control_frames::commit_local_action(
            &mut world,
            &registry,
            retired,
            lunco_core_session::PortControlAction::Writes(vec![("force_x".into(), 4.0)]),
            0,
            0,
            false,
        )
        .unwrap();
        control_frames::commit_local_action(
            &mut world,
            &registry,
            retired,
            lunco_core_session::PortControlAction::Writes(vec![("force_y".into(), 2.0)]),
            0,
            0,
            true,
        )
        .unwrap();
        control_frames::commit_local_action(
            &mut world,
            &registry,
            surviving,
            lunco_core_session::PortControlAction::Writes(vec![("force_x".into(), 8.0)]),
            0,
            0,
            false,
        )
        .unwrap();
        assert!(world.get::<HeldInputLease>(retired).is_some());
        let revision = world.resource::<PortHolds>().membership_revision();

        world.entity_mut(retired).remove::<GlobalEntityId>();
        assert_eq!(
            world.resource::<PortHolds>().get(retired, "force_x"),
            Some(4.0)
        );
        assert_eq!(
            world.resource::<PortHolds>().membership_revision(),
            revision
        );
        // Removing the remaining public endpoint data still leaves the owning
        // lease. Its removal hook runs even when it is the last component.
        world
            .entity_mut(retired)
            .remove::<lunco_port_core::InputPorts>();
        assert_eq!(
            world.resource::<PortHolds>().get(retired, "force_x"),
            Some(4.0)
        );
        world.entity_mut(retired).despawn();

        let holds = world.resource::<PortHolds>();
        assert_eq!(holds.get(retired, "force_x"), None);
        assert_eq!(holds.get(retired, "force_y"), None);
        assert_eq!(holds.get(surviving, "force_x"), Some(8.0));
        assert!(holds.membership_revision() > revision);
    }

    #[test]
    fn scene_teardown_clears_scene_owned_cosim_state() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);

        let entity = app.world_mut().spawn_empty().id();
        {
            let mut diagnostics = app.world_mut().resource_mut::<CosimDiagnostics>();
            let broken = BrokenConnection {
                entity,
                global_id: None,
                port: "drive_left".into(),
                has_port_surface: true,
                dropped_value: Some(1.0),
                failure: None,
            };
            diagnostics.record_fault(broken.clone());
            diagnostics.mark_landed(entity, "drive_right");
            diagnostics.pending.push(broken.clone());
            diagnostics.broken.push(broken);
            diagnostics.report_once("target:entity:0:drive_left");
        }
        app.world_mut()
            .resource_mut::<PortHolds>()
            .hold(entity, "throttle", 0.5);
        app.world_mut().resource_mut::<BindingRevision>().request();

        lunco_core::run_scene_teardown(app.world_mut());

        let diagnostics = app.world().resource::<CosimDiagnostics>();
        assert!(diagnostics.pending.is_empty());
        assert!(diagnostics.broken.is_empty());
        assert!(diagnostics.faults.is_empty());
        assert!(diagnostics.landed.is_empty());
        assert!(
            app.world_mut()
                .resource_mut::<CosimDiagnostics>()
                .report_once("target:entity:0:drive_left")
        );
        assert!(app.world().resource::<PortHolds>().is_empty());
        assert!(!app.world().resource::<BindingRevision>().pending());
    }
}

/// Observer for [`SetPorts`]: external live inputs are validated and admitted
/// through the session queue; simulation-clock Rhai and direct triggers without
/// a producer identity retain their existing immediate path. Both paths apply named
/// values through the [`PortRegistry`], the single dispatch for Modelica
/// `SimComponent` inputs, `InputPorts`, hardware `Port`s, and future backends.
/// `write_port` needs `&mut World`, so the observer clones the cheap registry
/// and defers mutation through a `Commands` world closure. External results
/// acknowledge admission; the fixed-tick owner applies the value later.
///
/// On control-path latency ("input at tick N → wheels at tick N"), two halves:
///
/// 1. **Producer ordering (not in this crate) — DECLARED.** `drive_from_bindings`
///    (`lunco-controller`) and other generic input producers register
///    with an explicit `.before(lunco_core_runtime::ControlDacSet)` edge, so the
///    `SetPorts` they emit is flushed — and the source `Port` written — before
///    propagation carries it across the `Wire` and the wheel systems read it.
///    Any NEW input-producer system must carry the same edge, or an unrelated
///    `.after()` anywhere in the fixed graph can silently move its actuation a
///    whole tick.
/// 2. **This write-through.** The observer cannot apply the writes itself:
///    `PortRegistry::write_port` takes `&mut World`, and an EXCLUSIVE system
///    cannot be an observer in Bevy (`bevy_ecs`'s own
///    `exclusive_system_cannot_be_observer` test asserts the panic), while
///    `DeferredWorld` gives no `&mut World`. Removing the second defer therefore
///    requires a `DeferredWorld`-shaped backend signature in
///    `lunco_port_core::ports` — a port-substrate change, out of scope here. Note the queued
///    closure is appended to the SAME command queue that is being flushed, so it
///    lands within that flush; the ordering risk is (1), not this hop.
#[on_command(SetPorts)]
fn on_set_ports(
    trigger: On<SetPorts>,
    registry: Res<lunco_port_core::ports::PortRegistry>,
    active_id: Res<ActiveCommandId>,
    pending_request: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) {
    let reg = registry.clone();
    let target = cmd.target;
    let writes = cmd.writes.clone();
    let producer_id = cmd.producer_id;
    let seq = cmd.seq;
    let tick = cmd.tick;
    let command_id = active_id.get();
    let origin = active_id.origin();
    let program_setpoint = authored_twin_program_setpoint(origin);
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let admission_correlation_id = correlation_id
            .or(command_id)
            .unwrap_or_else(|| OpId::new().0);
        if let Some(CommandOrigin::Network { session_id }) = origin {
            let result = if producer_id.is_some() {
                Err("network control uses its authenticated session; omit producer_id".to_owned())
            } else {
                control_frames::buffer_network_action(
                    world,
                    &reg,
                    target,
                    lunco_core_session::PortControlAction::Writes(writes),
                    seq,
                    tick,
                    session_id,
                )
            };
            finish_command_result(
                world,
                command_id,
                correlation_id,
                result.map(|()| Ack::new(OpId::new())),
                lunco_api_core::ApiErrorCode::CommandRejected,
            );
            return;
        }
        let should_admit = should_admit_port_input(world, target, origin, producer_id);
        if should_admit {
            let result = validate_port_input_writes(world, &reg, target, &writes)
                .map_err(|message| (message, lunco_api_core::ApiErrorCode::CommandRejected))
                .and_then(|_| {
                    admit_port_input(
                        world,
                        target,
                        "SetPorts",
                        producer_id,
                        origin,
                        admission_correlation_id,
                        lunco_core_session::SessionInputPayload::PortInputWrites {
                            writes,
                            correlation_id: admission_correlation_id,
                        },
                    )
                });
            match result {
                Ok(ack) => finish_command_result(
                    world,
                    command_id,
                    correlation_id,
                    Ok(ack),
                    lunco_api_core::ApiErrorCode::CommandRejected,
                ),
                Err((message, error_code)) => finish_command_result(
                    world,
                    command_id,
                    correlation_id,
                    Err(message),
                    error_code,
                ),
            }
            return;
        }

        // Simulation-clock Rhai and fixed-step controller/network producers
        // remain in their existing deterministic pass. Their source inputs
        // are captured at the owning boundary instead of logging resolved
        // actuator writes a second time.
        match control_frames::commit_local_action(
            world,
            &reg,
            target,
            lunco_core_session::PortControlAction::Writes(writes),
            seq,
            tick,
            program_setpoint,
        ) {
            Ok(()) => finish_command_result(
                world,
                command_id,
                correlation_id,
                Ok(Ack::new(OpId::new())),
                lunco_api_core::ApiErrorCode::InternalError,
            ),
            Err(message) => finish_command_result(
                world,
                command_id,
                correlation_id,
                Err(message),
                lunco_api_core::ApiErrorCode::CommandRejected,
            ),
        }
    });
}

#[on_command(SetPortsBatch)]
fn on_set_ports_batch(
    trigger: On<SetPortsBatch>,
    registry: Res<lunco_port_core::ports::PortRegistry>,
    active_id: Res<ActiveCommandId>,
    pending_request: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) {
    let command = trigger.event();
    let input_batches = command.batches.clone();
    let producer_id = command.producer_id;
    let registry = registry.clone();
    let command_id = active_id.get();
    let origin = active_id.origin();
    let program_setpoint = authored_twin_program_setpoint(origin);
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let shared_client_input = world
            .get_resource::<lunco_core_session::NetworkRole>()
            .is_some_and(|role| !role.is_authoritative())
            && input_batches.iter().any(|batch| !local_embodiment_port_input(world, batch.target));
        if matches!(origin, Some(CommandOrigin::Network { .. })) || shared_client_input {
            let message = "SetPortsBatch requires authoritative simulation or exclusively local embodiments; ordered network controls are single-target SetPorts, ReleasePort and ReleaseControl".to_owned();
            warn!("[cosim] {message}");
            finish_command_result(world, command_id, correlation_id, Err(message), lunco_api_core::ApiErrorCode::CommandRejected);
            return;
        }
        let admission_correlation_id = correlation_id
            .or(command_id)
            .unwrap_or_else(|| OpId::new().0);
        let result =
            canonicalize_port_input_batches(world, input_batches).and_then(|(targets, batches)| {
                let should_admit = targets
                    .iter()
                    .any(|target| should_admit_port_input(world, *target, origin, producer_id));
                let transaction = lunco_core_session::SessionInputPayload::PortInputTransaction {
                    batches: batches
                        .iter()
                        .map(
                            |(target, writes)| lunco_core_session::PortInputTargetWrites {
                                target: *target,
                                writes: writes.clone(),
                            },
                        )
                        .collect(),
                    correlation_id: admission_correlation_id,
                };
                if should_admit {
                    validate_port_input_transaction(world, &registry, &targets, &batches)?;
                    admit_port_inputs(
                        world,
                        &targets,
                        "SetPortsBatch",
                        producer_id,
                        origin,
                        admission_correlation_id,
                        transaction,
                    )
                } else {
                    apply_port_input_transaction(
                        world,
                        &registry,
                        &targets,
                        &batches,
                        program_setpoint,
                    )
                    .map(|()| Ack::new(OpId::new()))
                }
            });
        match result {
            Ok(ack) => finish_command_result(
                world,
                command_id,
                correlation_id,
                Ok(ack),
                lunco_api_core::ApiErrorCode::CommandRejected,
            ),
            Err((message, error_code)) => {
                finish_command_result(world, command_id, correlation_id, Err(message), error_code)
            }
        }
    });
}

fn authored_twin_program_setpoint(origin: Option<CommandOrigin>) -> bool {
    matches!(
        origin,
        Some(CommandOrigin::Rhai { context, .. })
            if context.route.is_some_and(authored_twin_program_route)
                && matches!(
                    (context.route.map(|route| route.cycle), context.clock),
                    (Some(lunco_core::RuntimeCycle::Lifecycle), RuntimeClock::None)
                        | (Some(lunco_core::RuntimeCycle::Simulation), RuntimeClock::Simulation)
                )
    )
}

fn authored_twin_program_route(route: lunco_core::RuntimeRoute) -> bool {
    route.scope == lunco_core::RuntimeScope::Twin
        && matches!(
            route.cycle,
            lunco_core::RuntimeCycle::Lifecycle | lunco_core::RuntimeCycle::Simulation
        )
}

fn authored_twin_program_producer(producer: lunco_core_session::SessionInputProducer) -> bool {
    matches!(
        producer,
        lunco_core_session::SessionInputProducer::Rhai { route, .. }
            if route.is_some_and(authored_twin_program_route)
    )
}

fn should_admit_port_input(
    world: &World,
    target: Entity,
    origin: Option<CommandOrigin>,
    producer_id: Option<u64>,
) -> bool {
    // Local embodiment commands belong to the unpaused interaction clock.
    if local_embodiment_port_input(world, target) {
        return false;
    }
    match origin {
        Some(CommandOrigin::ApiTransport | CommandOrigin::Network { .. }) => true,
        Some(CommandOrigin::LocalUser { .. }) => world.get::<GlobalEntityId>(target).is_some(),
        Some(CommandOrigin::Rhai { context, .. }) => {
            context.clock != RuntimeClock::Simulation
                && (context
                    .route
                    .is_some_and(|route| route.scope == lunco_core::RuntimeScope::Twin)
                    || world.get::<GlobalEntityId>(target).is_some())
        }
        None => producer_id.is_some(),
    }
}

fn local_embodiment_port_input(world: &World, target: Entity) -> bool {
    world
        .get::<lunco_embodiment_core::roles::LocalEmbodiment>(target)
        .is_some()
}

fn unique_target_global_id(
    world: &World,
    target: Entity,
    operation: &str,
) -> Result<GlobalEntityId, String> {
    let target_id = world
        .get::<GlobalEntityId>(target)
        .copied()
        .ok_or_else(|| format!("{operation} requires a stable target identity"))?;
    let mut matches = world
        .iter_entities()
        .filter(|entity| entity.get::<GlobalEntityId>() == Some(&target_id));
    let uniquely_resolved = matches
        .next()
        .is_some_and(|entity| entity.id() == target && matches.next().is_none());
    if !uniquely_resolved {
        return Err(format!(
            "{operation} target identity {target_id} does not resolve uniquely"
        ));
    }
    Ok(target_id)
}

fn admit_port_input(
    world: &mut World,
    target: Entity,
    input_name: &str,
    requested_producer_id: Option<u64>,
    origin: Option<CommandOrigin>,
    correlation_id: u64,
    payload: lunco_core_session::SessionInputPayload,
) -> Result<Ack, (String, lunco_api_core::ApiErrorCode)> {
    admit_port_inputs(
        world,
        &[target],
        input_name,
        requested_producer_id,
        origin,
        correlation_id,
        payload,
    )
}

fn admit_port_inputs(
    world: &mut World,
    targets: &[Entity],
    input_name: &str,
    requested_producer_id: Option<u64>,
    origin: Option<CommandOrigin>,
    correlation_id: u64,
    payload: lunco_core_session::SessionInputPayload,
) -> Result<Ack, (String, lunco_api_core::ApiErrorCode)> {
    if correlation_id == 0 {
        return Err((
            format!("{input_name} input correlation id must be nonzero"),
            lunco_api_core::ApiErrorCode::CommandRejected,
        ));
    }
    if targets.is_empty() {
        return Err((
            format!("{input_name} requires at least one target"),
            lunco_api_core::ApiErrorCode::CommandRejected,
        ));
    }
    let producer = lunco_core_session::SessionInputProducer::from_command_origin(
        origin,
        requested_producer_id,
        input_name,
    )
    .map_err(|message| (message, lunco_api_core::ApiErrorCode::CommandRejected))?;
    let target_gids = targets
        .iter()
        .map(|target| world.get::<GlobalEntityId>(*target).copied())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| {
            (
                format!("live {input_name} admission requires stable target identities"),
                lunco_api_core::ApiErrorCode::CommandRejected,
            )
        })?;
    if target_gids
        .windows(2)
        .any(|pair| pair[0].get() >= pair[1].get())
    {
        return Err((
            format!("{input_name} target identities must be strictly sorted and unique"),
            lunco_api_core::ApiErrorCode::CommandRejected,
        ));
    }
    for (target, target_gid) in targets.iter().zip(&target_gids) {
        let mut matches = world
            .iter_entities()
            .filter(|entity| entity.get::<GlobalEntityId>() == Some(target_gid));
        let uniquely_resolved = matches
            .next()
            .is_some_and(|entity| entity.id() == *target && matches.next().is_none());
        if !uniquely_resolved {
            return Err((
                format!("live {input_name} target identity {target_gid} does not resolve uniquely"),
                lunco_api_core::ApiErrorCode::CommandRejected,
            ));
        }
    }
    let target_gid = target_gids[0];
    if let lunco_core_session::SessionInputPayload::PortInputTransaction { batches, .. } = &payload
        && batches.first().map(|batch| batch.target) != Some(target_gid)
    {
        return Err((
            "SetPortsBatch record target must be its first stable-ID participant".to_owned(),
            lunco_api_core::ApiErrorCode::CommandRejected,
        ));
    }
    let scene_generation = world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .and_then(lunco_core::SceneTransitionCoordinator::completed_generation)
        .ok_or_else(|| {
            (
                format!(
                    "{input_name} live-session admission requires a committed scene generation"
                ),
                lunco_api_core::ApiErrorCode::InternalError,
            )
        })?;
    let effective_tick = world
        .get_resource::<lunco_core_runtime::SimTick>()
        .map(|tick| tick.0)
        .ok_or_else(|| {
            (
                format!("{input_name} live-session admission requires SimTick"),
                lunco_api_core::ApiErrorCode::InternalError,
            )
        })?
        .checked_add(1)
        .ok_or_else(|| {
            (
                format!("{input_name} effective simulation tick exhausted"),
                lunco_api_core::ApiErrorCode::InternalError,
            )
        })?;
    if !world.contains_resource::<lunco_control_core::SimulationInputOrderAllocator>() {
        return Err((
            format!(
                "{input_name} live-session admission requires the shared input-order allocator"
            ),
            lunco_api_core::ApiErrorCode::InternalError,
        ));
    }
    if !world.contains_resource::<lunco_core_session::PendingSessionInputs>() {
        return Err((
            format!("{input_name} live-session admission queue is unavailable"),
            lunco_api_core::ApiErrorCode::InternalError,
        ));
    }
    let admission = world
        .resource_scope(
            |world, mut pending: Mut<lunco_core_session::PendingSessionInputs>| {
                let mut order =
                    world.resource_mut::<lunco_control_core::SimulationInputOrderAllocator>();
                pending.admit(
                    &mut order,
                    producer,
                    target_gid,
                    scene_generation,
                    effective_tick,
                    payload,
                    origin,
                )
            },
        )
        .map_err(|message| (message, lunco_api_core::ApiErrorCode::CommandRejected))?;

    let admission = lunco_hooks::HookValue::map([
        (
            "scene_generation",
            lunco_hooks::HookValue::UInt(admission.scene_generation),
        ),
        (
            "effective_tick",
            lunco_hooks::HookValue::UInt(admission.effective_tick),
        ),
        ("sequence", lunco_hooks::HookValue::UInt(admission.sequence)),
    ]);
    Ok(Ack::with_data(
        OpId::new(),
        lunco_hooks::HookValue::map([
            (
                "target_gids",
                lunco_hooks::HookValue::Array(
                    target_gids
                        .iter()
                        .map(|target| lunco_hooks::HookValue::UInt(target.get()))
                        .collect(),
                ),
            ),
            (
                "producer_kind",
                lunco_hooks::HookValue::str(producer.kind()),
            ),
            (
                "producer_id",
                producer
                    .stable_id()
                    .map_or(lunco_hooks::HookValue::Unit, lunco_hooks::HookValue::UInt),
            ),
            (
                "correlation_id",
                lunco_hooks::HookValue::UInt(correlation_id),
            ),
            ("admission", admission),
        ]),
    ))
}

fn canonicalize_port_input_batches(
    world: &mut World,
    batches: Vec<PortInputBatch>,
) -> Result<
    (Vec<Entity>, Vec<(GlobalEntityId, Vec<(String, f64)>)>),
    (String, lunco_api_core::ApiErrorCode),
> {
    if batches.len() < 2 || batches.len() > lunco_port_core::ports::MAX_PORT_BATCH_TARGETS {
        return Err((
            format!(
                "SetPortsBatch requires 2..={} distinct targets",
                lunco_port_core::ports::MAX_PORT_BATCH_TARGETS
            ),
            lunco_api_core::ApiErrorCode::CommandRejected,
        ));
    }
    let mut entries = batches
        .into_iter()
        .map(|batch| {
            world
                .get::<GlobalEntityId>(batch.target)
                .copied()
                .map(|target_gid| (target_gid, batch.target, batch.writes))
                .ok_or_else(|| {
                    (
                        format!(
                            "SetPortsBatch target {:?} has no stable GlobalEntityId",
                            batch.target
                        ),
                        lunco_api_core::ApiErrorCode::CommandRejected,
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|(target_gid, _, _)| target_gid.get());
    if entries.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err((
            "SetPortsBatch target identities must be unique".to_owned(),
            lunco_api_core::ApiErrorCode::CommandRejected,
        ));
    }
    for (target_gid, target, _) in &entries {
        let mut matches = world
            .iter_entities()
            .filter(|entity| entity.get::<GlobalEntityId>() == Some(target_gid));
        let uniquely_resolved = matches
            .next()
            .is_some_and(|entity| entity.id() == *target && matches.next().is_none());
        if !uniquely_resolved {
            return Err((
                format!("SetPortsBatch target identity {target_gid} does not resolve uniquely"),
                lunco_api_core::ApiErrorCode::CommandRejected,
            ));
        }
    }
    let targets = entries.iter().map(|entry| entry.1).collect();
    let writes = entries
        .into_iter()
        .map(|(target_gid, _, writes)| (target_gid, writes))
        .collect();
    Ok((targets, writes))
}

fn validate_port_input_transaction(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    targets: &[Entity],
    batches: &[(GlobalEntityId, Vec<(String, f64)>)],
) -> Result<Vec<lunco_port_core::ports::PreparedPortWrite>, (String, lunco_api_core::ApiErrorCode)>
{
    if targets.len() < 2 || targets.len() != batches.len() {
        return Err((
            "SetPortsBatch transaction participant count is invalid".to_owned(),
            lunco_api_core::ApiErrorCode::CommandRejected,
        ));
    }
    if batches
        .windows(2)
        .any(|pair| pair[0].0.get() >= pair[1].0.get())
    {
        return Err((
            "SetPortsBatch participants must be in strictly increasing stable-ID order".to_owned(),
            lunco_api_core::ApiErrorCode::CommandRejected,
        ));
    }
    for (target, (target_id, _)) in targets.iter().zip(batches) {
        if world.get::<GlobalEntityId>(*target) != Some(target_id) {
            return Err((
                format!("SetPortsBatch target entity {target:?} no longer matches {target_id}"),
                lunco_api_core::ApiErrorCode::CommandRejected,
            ));
        }
        validate_port_input_target_state(world, *target)?;
    }
    let mut prepared = Vec::new();
    for (target, (_, writes)) in targets.iter().zip(batches) {
        prepared.extend(
            validate_port_input_writes(world, registry, *target, writes)
                .map_err(|message| (message, lunco_api_core::ApiErrorCode::CommandRejected))?,
        );
    }
    Ok(prepared)
}

fn validate_port_input_target_state(
    world: &World,
    target: Entity,
) -> Result<(), (String, lunco_api_core::ApiErrorCode)> {
    // TimeTransport is the authoritative user play/pause owner. Modelica's
    // internal readiness pause is not user intent and must not reject controls.
    let user_paused = world
        .get_resource::<lunco_time::TimeTransport>()
        .is_some_and(|transport| !transport.is_running());
    if user_paused
        && world.get::<GlobalEntityId>(target).is_some()
        && !local_embodiment_port_input(world, target)
    {
        return Err((
            "simulation is paused".to_owned(),
            lunco_api_core::ApiErrorCode::CommandRejected,
        ));
    }
    Ok(())
}

fn apply_validated_port_input_writes(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    prepared: Vec<lunco_port_core::ports::PreparedPortWrite>,
    program_setpoint: bool,
) -> Result<(), (String, lunco_api_core::ApiErrorCode)> {
    commit_prepared_port_input_writes(world, registry, prepared, program_setpoint, None)
}

fn write_layered_inputs(
    world: &mut World,
    target: Entity,
    writes: &[(String, f64)],
    origin: Option<CommandOrigin>,
) -> Result<(), String> {
    let registry = world
        .get_resource::<lunco_port_core::ports::PortRegistry>()
        .cloned()
        .ok_or("live input transaction requires PortRegistry")?;
    if !world.contains_resource::<PortHolds>() {
        return Err("live input transaction requires PortHolds".to_owned());
    }
    let prepared = validate_port_input_writes(world, &registry, target, writes)?;
    apply_validated_port_input_writes(
        world,
        &registry,
        prepared,
        authored_twin_program_setpoint(origin),
    )
    .map_err(|(message, _)| message)
}

fn commit_prepared_port_input_writes(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    prepared: Vec<lunco_port_core::ports::PreparedPortWrite>,
    program_setpoint: bool,
    replace_controls: Option<(Entity, &[(String, f64)])>,
) -> Result<(), (String, lunco_api_core::ApiErrorCode)> {
    let committed_values = prepared
        .iter()
        .map(|write| (write.entity(), write.name().to_owned(), write.value()))
        .collect::<Vec<_>>();
    let effective = prepared
        .into_iter()
        .map(|write| {
            let value = if replace_controls.is_some_and(|(target, _)| target == write.entity()) {
                write.value()
            } else {
                world.resource::<PortHolds>().effective_write(
                    write.entity(),
                    write.name(),
                    write.value(),
                    program_setpoint,
                )
            };
            if value.to_bits() == write.value().to_bits() {
                Ok(write)
            } else {
                registry.prepare_input_write(world, write.entity(), write.name(), value)
            }
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            (
                error.to_string(),
                lunco_api_core::ApiErrorCode::CommandRejected,
            )
        })?;
    registry
        .apply_prepared_input_writes(world, &effective)
        .map_err(|error| {
            (
                error.to_string(),
                lunco_api_core::ApiErrorCode::CommandRejected,
            )
        })?;
    if let Some((target, levels)) = replace_controls {
        if !levels.is_empty() {
            ensure_endpoint_hold_lease(world, target);
        }
        let mut holds = world.resource_mut::<PortHolds>();
        holds.clear_control_entity(target);
        for (name, value) in levels {
            holds.hold(target, name.clone(), *value);
        }
    }
    for (target, port, value) in committed_values {
        if replace_controls.is_none() {
            ensure_endpoint_hold_lease(world, target);
            let mut holds = world.resource_mut::<PortHolds>();
            if program_setpoint {
                holds.hold_program(target, port.clone(), value);
            } else {
                holds.hold(target, port.clone(), value);
            }
        }
        let mut diagnostics = world.resource_mut::<CosimDiagnostics>();
        diagnostics.remove_fault(target, &port);
        diagnostics.mark_landed(target, &port);
    }
    Ok(())
}

fn apply_port_input_transaction(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    targets: &[Entity],
    batches: &[(GlobalEntityId, Vec<(String, f64)>)],
    program_setpoint: bool,
) -> Result<(), (String, lunco_api_core::ApiErrorCode)> {
    let prepared = validate_port_input_transaction(world, registry, targets, batches)?;
    apply_validated_port_input_writes(world, registry, prepared, program_setpoint)
}

fn validate_port_input_writes(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    target: Entity,
    writes: &[(String, f64)],
) -> Result<Vec<lunco_port_core::ports::PreparedPortWrite>, String> {
    if writes.is_empty() {
        return Err("SetPorts requires at least one input-port write".to_owned());
    }
    if writes.len() > lunco_core_session::MAX_PORT_INPUT_WRITES_PER_TARGET {
        return Err(format!(
            "SetPorts exceeds {} writes per target",
            lunco_core_session::MAX_PORT_INPUT_WRITES_PER_TARGET
        ));
    }
    if writes
        .iter()
        .map(|(name, _)| name)
        .collect::<std::collections::HashSet<_>>()
        .len()
        != writes.len()
    {
        return Err("SetPorts port names must be unique per target".to_owned());
    }
    if writes.iter().any(|(name, _)| name.trim().is_empty()) {
        return Err("SetPorts input-port names must not be empty".to_owned());
    }
    let label = world
        .get::<Name>(target)
        .map(|name| name.to_string())
        .unwrap_or_else(|| format!("{target:?}"));
    let has_port_surface = !registry.entity_port_owners(world, target).is_empty();
    let global_id = world.get::<GlobalEntityId>(target).copied();
    let mut prepared = Vec::with_capacity(writes.len());
    for (port, value) in writes {
        match registry.prepare_input_write(world, target, port.as_str(), *value) {
            Ok(write) => {
                avian::validate_force_command_receiver(world, &write).map_err(|message| {
                    warn!("[cosim] rejected input '{port}' on {label}: {message}");
                    message
                })?;
                prepared.push(write);
            }
            Err(error) => {
                if matches!(
                    error.kind,
                    lunco_port_core::ports::PortWriteErrorKind::UnknownInput
                ) && has_port_surface
                {
                    let inserted =
                        world
                            .resource_mut::<CosimDiagnostics>()
                            .record_fault(BrokenConnection {
                                entity: target,
                                global_id,
                                port: Arc::from(port.as_str()),
                                has_port_surface: true,
                                dropped_value: Some(*value),
                                failure: Some(error.to_string()),
                            });
                    if inserted {
                        warn!(
                            "[cosim] SetPorts rejected input '{}' on {} ({:?}): {error}",
                            port, label, target,
                        );
                    }
                }
                let message = if matches!(
                    error.kind,
                    lunco_port_core::ports::PortWriteErrorKind::UnknownInput
                ) && !has_port_surface
                {
                    format!("{label} has no writable input-port surface")
                } else {
                    error.to_string()
                };
                return Err(message);
            }
        }
    }
    Ok(prepared)
}

/// Policy hook that chooses the setpoints of a vessel whose control was released.
pub const CONTROL_RELEASE_HOOK: &str = "control.input.release";

lunco_hooks::declare_hook! {
    id: CONTROL_RELEASE_HOOK,
    owner: "lunco-cosim",
    description: "Choose the command-input setpoints of a vessel when a session releases it.",
    signature: [ctx: Map],
    output: Map,
    deterministic: true,
    required: false,
    installable: true,
}

/// Ask the release policy for setpoints and write them as program setpoints.
fn apply_control_release_policy(
    world: &mut World,
    registry: &lunco_port_core::ports::PortRegistry,
    target: Entity,
    target_gid: GlobalEntityId,
) -> Result<(), String> {
    use lunco_core::{
        RuntimeClock, RuntimeCycle, RuntimeExecutionContext, RuntimePhase, RuntimeRoute,
    };
    use lunco_hooks::HookValue;

    // A client receives the host's setpoints through replication.
    if world.get_resource::<lunco_core_session::NetworkRole>()
        == Some(&lunco_core_session::NetworkRole::Client)
    {
        return Ok(());
    }
    let (Some(inputs), Some(hooks)) = (
        world.get::<lunco_port_core::InputPorts>(target),
        world.get_resource::<lunco_hooks::HookRegistry>(),
    ) else {
        return Ok(());
    };
    let values = |ports: &lunco_port_core::ports::ScalarPortMap| {
        HookValue::map(
            ports
                .iter()
                .map(|(name, value)| (name.to_string(), HookValue::Float(*value))),
        )
    };
    let ctx = HookValue::map([
        ("target", HookValue::UInt(target_gid.get())),
        (
            "claimed",
            HookValue::Bool(
                world
                    .get_resource::<lunco_core_session::SessionRegistry>()
                    .is_some_and(|sessions| sessions.owner_of(target_gid.get()).is_some()),
            ),
        ),
        ("inputs", values(&inputs.values)),
        ("rest", values(&inputs.rest)),
        (
            "program",
            HookValue::map(
                world
                    .resource::<PortHolds>()
                    .program_levels(target)
                    .into_iter()
                    .map(|(name, value)| (name, HookValue::Float(value))),
            ),
        ),
    ]);
    let tick = world
        .get_resource::<lunco_core_runtime::SimTick>()
        .ok_or("control release policy requires SimTick")?
        .0;
    let delta_seconds = world
        .get_resource::<Time<Fixed>>()
        .ok_or("control release policy requires the fixed clock")?
        .timestep()
        .as_secs_f64();
    let context = RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(RuntimeRoute::core(RuntimeCycle::Simulation)),
        phase: RuntimePhase::Behavior,
        clock: RuntimeClock::Simulation,
        time_seconds: Some(tick as f64 * delta_seconds),
        delta_seconds: Some(delta_seconds),
        sequence: Some(tick),
        producer: None,
    };
    let Some(result) = hooks.invoke_with_context(CONTROL_RELEASE_HOOK, &[ctx], context) else {
        return Ok(());
    };
    let HookValue::Map(entries) = result.map_err(|error| error.to_string())? else {
        return Err("control release policy must return a map".to_owned());
    };
    let mut writes = Vec::with_capacity(entries.len());
    for (name, value) in entries {
        let value = value
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                format!("control release policy returned no finite value for `{name}`")
            })?;
        if inputs.rest.get(name.as_str()).is_none() {
            return Err(format!(
                "control release policy names an undeclared input `{name}`"
            ));
        }
        writes.push((name, value));
    }
    if writes.is_empty() {
        return Ok(());
    }
    let prepared = validate_port_input_writes(world, registry, target, &writes)?;
    apply_validated_port_input_writes(world, registry, prepared, true)
        .map_err(|(message, _)| message)
}

fn on_commit_session_input_ports(
    trigger: On<lunco_core_session::SessionInputCommit>,
    registry: Res<lunco_port_core::ports::PortRegistry>,
    mut commands: Commands,
) {
    let commit = trigger.event();
    let payload = commit.record().payload.clone();
    let targets = commit.targets().to_vec();
    let program_setpoint = authored_twin_program_producer(commit.record().producer);
    let target_gid = commit.record().target;
    let registry = registry.clone();
    commands.queue(move |world: &mut World| {
        let Some(&target) = targets.first() else {
            world.trigger(lunco_core::RuntimeError {
                name: "cosim-session-input".to_owned(),
                message: "committed port input has no resolved target".to_owned(),
            });
            return;
        };
        let result = match payload {
            lunco_core_session::SessionInputPayload::PortInputWrites {
                writes,
                correlation_id,
            } => control_frames::commit_local_action(
                world, &registry, target, lunco_core_session::PortControlAction::Writes(writes), 0, 0, program_setpoint,
            )
            .map_err(
                |message| (correlation_id, "SetPorts", message),
            ),
            lunco_core_session::SessionInputPayload::PortInputTransaction {
                batches,
                correlation_id,
            } => {
                let ordered_batches = batches
                    .into_iter()
                    .map(|batch| (batch.target, batch.writes))
                    .collect::<Vec<_>>();
                apply_port_input_transaction(
                    world,
                    &registry,
                    &targets,
                    &ordered_batches,
                    program_setpoint,
                )
                    .map_err(|(message, _error_code)| {
                        (correlation_id, "SetPortsBatch", message)
                    })
            }
            lunco_core_session::SessionInputPayload::PortInputRelease {
                name,
                correlation_id: _,
            } => {
                control_frames::commit_local_action(world, &registry, target,
                    lunco_core_session::PortControlAction::ReleasePort(name), 0, 0, false)
                    .map_err(|message| (0, "ReleasePort", message))
            }
            lunco_core_session::SessionInputPayload::ControlInputRelease { .. } => {
                control_frames::commit_local_action(world, &registry, target,
                    lunco_core_session::PortControlAction::ReleaseControl, 0, 0, false)
                    .map_err(|message| (0, "ReleaseControl", message))
            }
            lunco_core_session::SessionInputPayload::ControlInputsReleased => {
                world
                    .resource_mut::<PortHolds>()
                    .clear_control_entity(target);
                apply_control_release_policy(world, &registry, target, target_gid)
                    .map_err(|message| (0, CONTROL_RELEASE_HOOK, message))
            }
            _ => return,
        };
        if let Err((correlation_id, command, message)) = result {
            world.trigger(lunco_core::RuntimeError {
                name: "cosim-session-input".to_owned(),
                message: format!(
                    "{command} correlation {correlation_id} for target {target_gid} failed at its admitted tick: {message}"
                ),
            });
        };
    });
}

#[on_command(ReleasePort)]
fn on_release_port(
    trigger: On<ReleasePort>,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) {
    let cmd = trigger.event();
    let target = cmd.target;
    let name = cmd.name.clone();
    let producer_id = cmd.producer_id;
    let seq = cmd.seq;
    let tick = cmd.tick;
    let command_id = active_id.as_ref().and_then(|active_id| active_id.get());
    let origin = active_id.as_ref().and_then(|active_id| active_id.origin());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let admission_correlation_id = correlation_id
            .or(command_id)
            .unwrap_or_else(|| OpId::new().0);
        let registry = world
            .resource::<lunco_port_core::ports::PortRegistry>()
            .clone();
        let result = if let Some(CommandOrigin::Network { session_id }) = origin {
            if producer_id.is_some() {
                Err((
                    "network control uses its authenticated session; omit producer_id".to_owned(),
                    lunco_api_core::ApiErrorCode::CommandRejected,
                ))
            } else {
                control_frames::buffer_network_action(
                    world,
                    &registry,
                    target,
                    lunco_core_session::PortControlAction::ReleasePort(name),
                    seq,
                    tick,
                    session_id,
                )
                .map(|()| Ack::new(OpId::new()))
                .map_err(|message| (message, lunco_api_core::ApiErrorCode::CommandRejected))
            }
        } else if should_admit_port_input(world, target, origin, producer_id) {
            admit_port_input(
                world,
                target,
                "ReleasePort",
                producer_id,
                origin,
                admission_correlation_id,
                lunco_core_session::SessionInputPayload::PortInputRelease {
                    name,
                    correlation_id: admission_correlation_id,
                },
            )
        } else {
            control_frames::commit_local_action(
                world,
                &registry,
                target,
                lunco_core_session::PortControlAction::ReleasePort(name),
                seq,
                tick,
                false,
            )
            .map(|()| Ack::new(OpId::new()))
            .map_err(|message| (message, lunco_api_core::ApiErrorCode::CommandRejected))
        };
        match result {
            Ok(ack) => finish_command_result(
                world,
                command_id,
                correlation_id,
                Ok(ack),
                lunco_api_core::ApiErrorCode::CommandRejected,
            ),
            Err((message, error_code)) => {
                finish_command_result(world, command_id, correlation_id, Err(message), error_code)
            }
        }
    });
}

/// Release all local input holds without changing endpoint values. External
/// producers join the fixed-tick input queue; simulation-owned calls release
/// holds at their current owner boundary.
#[on_command(ReleaseControl)]
fn on_release_control(
    trigger: On<ReleaseControl>,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
    mut commands: Commands,
) {
    let command = trigger.event();
    let target = command.target;
    let producer_id = command.producer_id;
    let seq = command.seq;
    let tick = command.tick;
    let command_id = active_id.as_ref().and_then(|active_id| active_id.get());
    let origin = active_id.as_ref().and_then(|active_id| active_id.origin());
    let correlation_id = pending_request
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    commands.queue(move |world: &mut World| {
        let admission_correlation_id = correlation_id
            .or(command_id)
            .unwrap_or_else(|| OpId::new().0);
        let registry = world
            .resource::<lunco_port_core::ports::PortRegistry>()
            .clone();
        let result = if world.get_entity(target).is_err() {
            Err((
                "ReleaseControl target no longer exists".to_owned(),
                lunco_api_core::ApiErrorCode::CommandRejected,
            ))
        } else if let Some(CommandOrigin::Network { session_id }) = origin {
            if producer_id.is_some() {
                Err((
                    "network control uses its authenticated session; omit producer_id".to_owned(),
                    lunco_api_core::ApiErrorCode::CommandRejected,
                ))
            } else {
                control_frames::buffer_network_action(
                    world,
                    &registry,
                    target,
                    lunco_core_session::PortControlAction::ReleaseControl,
                    seq,
                    tick,
                    session_id,
                )
                .map(|()| Ack::new(OpId::new()))
                .map_err(|message| (message, lunco_api_core::ApiErrorCode::CommandRejected))
            }
        } else if should_admit_port_input(world, target, origin, producer_id) {
            admit_port_input(
                world,
                target,
                "ReleaseControl",
                producer_id,
                origin,
                admission_correlation_id,
                lunco_core_session::SessionInputPayload::ControlInputRelease {
                    correlation_id: admission_correlation_id,
                },
            )
        } else {
            control_frames::commit_local_action(
                world,
                &registry,
                target,
                lunco_core_session::PortControlAction::ReleaseControl,
                seq,
                tick,
                false,
            )
            .map(|()| Ack::new(OpId::new()))
            .map_err(|message| (message, lunco_api_core::ApiErrorCode::CommandRejected))
        };
        match result {
            Ok(ack) => finish_command_result(
                world,
                command_id,
                correlation_id,
                Ok(ack),
                lunco_api_core::ApiErrorCode::CommandRejected,
            ),
            Err((message, error_code)) => {
                finish_command_result(world, command_id, correlation_id, Err(message), error_code)
            }
        }
    });
}

fn on_release_control_inputs(trigger: On<ReleaseControlInputs>, mut commands: Commands) {
    let target = trigger.event().target;
    commands.queue(move |world: &mut World| {
        if let Err(message) = admit_lifecycle_control_release(world, target) {
            world.trigger(lunco_core::RuntimeError {
                name: "session-input-admission".to_owned(),
                message,
            });
        }
    });
}

fn on_control_authority_changed(
    trigger: On<lunco_core_session::ControlAuthorityChanged>,
    targets: Query<(Entity, &GlobalEntityId)>,
    mut commands: Commands,
) {
    let mut released = trigger.event().released.clone();
    released.sort_unstable();
    released.dedup();

    for target_gid in released {
        let mut matches = targets
            .iter()
            .filter(|(_, global_id)| global_id.get() == target_gid);
        let Some((target, _)) = matches.next() else {
            // Scene teardown clears its entity-scoped control state before the
            // prim disappears. A stale session identity cannot own live input.
            continue;
        };
        if matches.next().is_some() {
            commands.trigger(lunco_core::RuntimeError {
                name: "control-input-release".to_owned(),
                message: format!(
                    "released control target identity {target_gid} resolves to multiple live entities"
                ),
            });
            continue;
        }
        commands.trigger(ReleaseControlInputs { target });
    }
}

fn admit_lifecycle_control_release(world: &mut World, target: Entity) -> Result<(), String> {
    let record = (|| {
        let target_id = unique_target_global_id(world, target, "lifecycle control release")?;
        let scene_generation = world
            .get_resource::<lunco_core::SceneTransitionCoordinator>()
            .and_then(lunco_core::SceneTransitionCoordinator::completed_generation)
            .ok_or_else(|| {
                "lifecycle control release admission requires a committed scene generation"
                    .to_owned()
            })?;
        let effective_tick = world
            .get_resource::<lunco_core_runtime::SimTick>()
            .map(|tick| tick.0)
            .ok_or_else(|| "lifecycle control release admission requires SimTick".to_owned())?
            .checked_add(1)
            .ok_or_else(|| "lifecycle control release effective tick exhausted".to_owned())?;
        if !world.contains_resource::<lunco_control_core::SimulationInputOrderAllocator>() {
            return Err(
                "lifecycle control release admission requires the shared input-order allocator"
                    .to_owned(),
            );
        }
        if !world.contains_resource::<lunco_core_session::PendingSessionInputs>() {
            return Err("lifecycle control release admission queue is unavailable".to_owned());
        }

        world.resource_scope(
            |world, mut pending: Mut<lunco_core_session::PendingSessionInputs>| {
                let mut order =
                    world.resource_mut::<lunco_control_core::SimulationInputOrderAllocator>();
                pending.admit(
                    &mut order,
                    lunco_core_session::SessionInputProducer::RuntimeLifecycle,
                    target_id,
                    scene_generation,
                    effective_tick,
                    lunco_core_session::SessionInputPayload::ControlInputsReleased,
                    None,
                )
            },
        )
    })();

    if let Err(message) = record {
        fail_session_input_capture(world, message.clone());
        return Err(message);
    }
    Ok(())
}

fn fail_session_input_capture(world: &mut World, message: String) {
    if let Some(mut stream) = world.get_resource_mut::<lunco_core_session::SessionInputStream>() {
        stream.fail(message);
    }
}

register_commands!(
    on_set_ports,
    on_set_ports_batch,
    on_release_port,
    on_release_control
);

#[cfg(test)]
mod authority_input_release_tests {
    use super::*;

    #[derive(Resource, Default)]
    struct ReleasedTargets(Vec<Entity>);

    fn record_release(trigger: On<ReleaseControlInputs>, mut released: ResMut<ReleasedTargets>) {
        released.0.push(trigger.event().target);
    }

    #[test]
    fn authority_release_maps_stable_ids_to_one_ordered_lifecycle_event() {
        let mut app = App::new();
        app.init_resource::<ReleasedTargets>()
            .add_observer(on_control_authority_changed)
            .add_observer(record_release);
        let high = app.world_mut().spawn(GlobalEntityId::from_raw(22)).id();
        let low = app.world_mut().spawn(GlobalEntityId::from_raw(11)).id();

        app.world_mut()
            .trigger(lunco_core_session::ControlAuthorityChanged {
                session: lunco_command_contracts::SessionId(5),
                target: None,
                released: vec![22, 11, 22, 99],
            });
        app.world_mut().flush();

        assert_eq!(app.world().resource::<ReleasedTargets>().0, vec![low, high]);
    }

    #[test]
    fn authored_twin_lifecycle_and_simulation_inputs_keep_the_program_hold_owner() {
        let origin = |cycle, clock| {
            let mut context = lunco_core::RuntimeExecutionContext::unclassified();
            context.route = Some(lunco_core::RuntimeRoute::twin(cycle, 7));
            context.clock = clock;
            Some(lunco_core::CommandOrigin::Rhai {
                context,
                actor: Some(GlobalEntityId::from_raw(9)),
                authority: None,
                client_local: false,
            })
        };
        assert!(authored_twin_program_setpoint(origin(
            lunco_core::RuntimeCycle::Lifecycle,
            RuntimeClock::None,
        )));
        assert!(authored_twin_program_setpoint(origin(
            lunco_core::RuntimeCycle::Simulation,
            RuntimeClock::Simulation,
        )));
        assert!(!authored_twin_program_setpoint(origin(
            lunco_core::RuntimeCycle::Lifecycle,
            RuntimeClock::Simulation,
        )));
        assert!(!authored_twin_program_setpoint(origin(
            lunco_core::RuntimeCycle::Visualization,
            RuntimeClock::Presentation,
        )));
        assert!(authored_twin_program_producer(
            lunco_core_session::SessionInputProducer::Rhai {
                route: Some(lunco_core::RuntimeRoute::twin(
                    lunco_core::RuntimeCycle::Simulation,
                    7,
                )),
                actor: Some(GlobalEntityId::from_raw(9)),
                producer_id: None,
            }
        ));
        assert!(authored_twin_program_producer(
            lunco_core_session::SessionInputProducer::Rhai {
                route: Some(lunco_core::RuntimeRoute::twin(
                    lunco_core::RuntimeCycle::Lifecycle,
                    7,
                )),
                actor: Some(GlobalEntityId::from_raw(9)),
                producer_id: None,
            }
        ));
        assert!(!authored_twin_program_producer(
            lunco_core_session::SessionInputProducer::Rhai {
                route: Some(lunco_core::RuntimeRoute::twin(
                    lunco_core::RuntimeCycle::Command,
                    7,
                )),
                actor: Some(GlobalEntityId::from_raw(9)),
                producer_id: None,
            }
        ));
        assert!(!authored_twin_program_producer(
            lunco_core_session::SessionInputProducer::ApiTransport { producer_id: 9 }
        ));
    }
}

#[cfg(test)]
mod control_intent_tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Resource, Default)]
    struct ControlRuntimeErrors(Vec<String>);

    fn record_control_runtime_error(
        trigger: On<lunco_core::RuntimeError>,
        mut errors: ResMut<ControlRuntimeErrors>,
    ) {
        errors.0.push(trigger.event().name.clone());
    }

    fn install_session_input_state(app: &mut App, with_committed_scene: bool, recording: bool) {
        app.init_resource::<lunco_core_session::PendingSessionInputs>()
            .init_resource::<lunco_control_core::SimulationInputOrderAllocator>()
            .insert_resource(lunco_core_runtime::SimTick(40));
        if with_committed_scene {
            let mut coordinator = lunco_core::SceneTransitionCoordinator::default();
            let request = lunco_core::SceneTransitionRequest::load("capture.usda", "/World");
            coordinator.admit(request);
            coordinator.take_admitted().expect("admitted scene request");
            let id = coordinator.start(lunco_core::SceneTransition::load("capture.usda", "/World"));
            assert!(coordinator.complete(id));
            app.insert_resource(coordinator);
        }
        if recording {
            app.init_resource::<lunco_core_session::SessionInputStream>();
            app.world_mut()
                .resource_mut::<lunco_core_session::SessionInputStream>()
                .begin(4)
                .expect("capture starts");
        }
    }

    #[test]
    fn lifecycle_control_release_commits_in_order_without_writing_values() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(CoSimPlugin)
            .init_resource::<ControlRuntimeErrors>()
            .add_observer(record_control_runtime_error);
        install_session_input_state(&mut app, true, true);
        let target = app
            .world_mut()
            .spawn((
                GlobalEntityId::from_raw(42),
                lunco_port_core::InputPorts::with_defaults([
                    ("throttle".to_owned(), 0.25),
                    ("brake".to_owned(), 0.0),
                    ("program_active".to_owned(), 1.0),
                ]),
            ))
            .id();
        app.world_mut()
            .resource_mut::<PortHolds>()
            .hold(target, "throttle", 0.25);
        app.world_mut()
            .resource_mut::<PortHolds>()
            .hold_program(target, "throttle", 0.4);
        app.world_mut()
            .resource_mut::<PortHolds>()
            .hold_program(target, "program_active", 1.0);
        app.world_mut().resource_scope(
            |world, mut pending: Mut<lunco_core_session::PendingSessionInputs>| {
                let mut order =
                    world.resource_mut::<lunco_control_core::SimulationInputOrderAllocator>();
                pending
                    .admit(
                        &mut order,
                        lunco_core_session::SessionInputProducer::DirectCommand { producer_id: 7 },
                        GlobalEntityId::from_raw(42),
                        1,
                        41,
                        lunco_core_session::SessionInputPayload::PortInputWrites {
                            writes: vec![("throttle".to_owned(), 0.75)],
                            correlation_id: 1901,
                        },
                        None,
                    )
                    .expect("earlier live write is admitted to the shared input queue");
            },
        );

        app.world_mut().trigger(ReleaseControlInputs { target });
        app.world_mut().flush();
        let pending = app
            .world()
            .resource::<lunco_core_session::PendingSessionInputs>();
        assert_eq!(pending.len(), 2);
        let queued_sequences = pending
            .entries()
            .map(|input| input.record().sequence)
            .collect::<Vec<_>>();
        assert!(queued_sequences[0] < queued_sequences[1]);
        assert_eq!(
            app.world()
                .get::<lunco_port_core::InputPorts>(target)
                .unwrap()
                .cmd("throttle"),
            0.25,
            "admission must not mutate endpoint values"
        );
        assert!(
            app.world()
                .resource::<PortHolds>()
                .get(target, "throttle")
                .is_some()
        );
        assert!(
            app.world()
                .resource::<lunco_core_session::SessionInputStream>()
                .records()
                .is_empty()
        );

        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimTick>()
            .0 = 41;
        lunco_core_session::commit_due_session_inputs(app.world_mut());

        let stream = app
            .world()
            .resource::<lunco_core_session::SessionInputStream>();
        assert_eq!(stream.records().len(), 2);
        assert_eq!(stream.records()[1].sequence, queued_sequences[1]);
        assert_eq!(
            stream.records()[1].payload,
            lunco_core_session::SessionInputPayload::ControlInputsReleased
        );
        assert_eq!(
            app.world()
                .get::<lunco_port_core::InputPorts>(target)
                .unwrap()
                .cmd("throttle"),
            0.75,
            "the preceding explicit write remains the endpoint value"
        );
        assert_eq!(
            app.world()
                .get::<lunco_port_core::InputPorts>(target)
                .unwrap()
                .cmd("brake"),
            0.0
        );
        let holds = app.world().resource::<PortHolds>();
        assert_eq!(
            holds.get(target, "throttle"),
            Some(0.4),
            "control release reveals the authored throttle setpoint"
        );
        assert_eq!(holds.get(target, "program_active"), Some(1.0));
        assert!(app.world().resource::<ControlRuntimeErrors>().0.is_empty());
    }

    /// What a controller left on one endpoint: its input values and held levels.
    fn control_state(app: &App, target: Entity) -> (f64, f64, Vec<(String, f64)>) {
        let inputs = app
            .world()
            .get::<lunco_port_core::InputPorts>(target)
            .unwrap();
        (
            inputs.cmd("throttle"),
            inputs.cmd("steer"),
            app.world().resource::<PortHolds>().control_levels(target),
        )
    }

    fn network_capture_app(recording: bool) -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(CoSimPlugin)
            .init_resource::<lunco_core_session::SessionRegistry>()
            .init_resource::<ControlRuntimeErrors>()
            .add_observer(record_control_runtime_error);
        install_session_input_state(&mut app, true, recording);
        let target = app
            .world_mut()
            .spawn((
                GlobalEntityId::from_raw(42),
                lunco_port_core::InputPorts::with_defaults([
                    ("throttle".to_owned(), 0.0),
                    ("steer".to_owned(), 0.0),
                ]),
            ))
            .id();
        (app, target)
    }

    #[test]
    fn committed_network_actions_enter_the_capture_and_replay_to_the_same_inputs() {
        use lunco_core_session::{
            InputFrame, PortControlAction, SessionInputPayload, SessionInputProducer,
        };
        let driver = lunco_command_contracts::SessionId(7);
        let (mut host, target) = network_capture_app(true);
        host.world_mut()
            .resource_mut::<lunco_core_session::SessionRegistry>()
            .claim(driver, 42)
            .unwrap();
        let frame = |seq, producer, action| InputFrame {
            seq,
            tick: 900 + u64::from(seq),
            producer,
            action,
            control_levels: Vec::new(),
            input_values: Vec::new(),
        };
        let write = |name: &str, value: f64| PortControlAction::Writes(vec![(name.into(), value)]);
        // (host tick, frame, whether the host commits it)
        let actions = [
            (40, frame(1, driver, write("throttle", 0.6)), true),
            (40, frame(2, driver, write("steer", -0.3)), true),
            (
                41,
                frame(
                    3,
                    driver,
                    PortControlAction::Writes(vec![
                        ("throttle".into(), 0.9),
                        ("missing".into(), 1.0),
                    ]),
                ),
                false,
            ),
            (
                41,
                frame(
                    4,
                    lunco_command_contracts::SessionId(8),
                    write("throttle", 1.0),
                ),
                false,
            ),
            (
                41,
                frame(5, driver, PortControlAction::ReleasePort("steer".into())),
                true,
            ),
            (
                42,
                frame(6, driver, PortControlAction::ReleaseControl),
                true,
            ),
        ];
        let mut committed_states = Vec::new();
        for (tick, frame, commits) in &actions {
            host.world_mut()
                .resource_mut::<lunco_core_runtime::SimTick>()
                .0 = *tick;
            let before = control_state(&host, target);
            let result = apply_network_control_frame(host.world_mut(), target, frame);
            assert_eq!(result.is_ok(), *commits, "frame {}: {result:?}", frame.seq);
            if *commits {
                committed_states.push((*tick, control_state(&host, target)));
            } else {
                assert_eq!(control_state(&host, target), before);
            }
        }

        let records = host
            .world()
            .resource::<lunco_core_session::SessionInputStream>()
            .records()
            .to_vec();
        assert_eq!(
            records
                .iter()
                .map(|record| (record.effective_tick, record.sequence))
                .collect::<Vec<_>>(),
            [(40, 1), (40, 2), (41, 1), (42, 1)],
            "only committed actions are recorded, in the host's tick order"
        );
        assert!(records.iter().all(|record| {
            record.target == GlobalEntityId::from_raw(42)
                && record.producer == SessionInputProducer::Network { session_id: driver }
        }));
        assert_eq!(
            records
                .iter()
                .map(|record| record.payload.clone())
                .collect::<Vec<_>>(),
            [
                SessionInputPayload::PortInputWrites {
                    writes: vec![("throttle".into(), 0.6)],
                    correlation_id: 1,
                },
                SessionInputPayload::PortInputWrites {
                    writes: vec![("steer".into(), -0.3)],
                    correlation_id: 2,
                },
                SessionInputPayload::PortInputRelease {
                    name: "steer".into(),
                    correlation_id: 5,
                },
                SessionInputPayload::ControlInputRelease { correlation_id: 6 },
            ]
        );
        assert!(host.world().resource::<ControlRuntimeErrors>().0.is_empty());

        // The records alone, consumed by the session-input commit of another
        // world, leave the endpoint as the remote driver left it on the host.
        let (mut replay, replay_target) = network_capture_app(false);
        for tick in [40, 41, 42] {
            for record in records
                .iter()
                .filter(|record| record.effective_tick == tick)
            {
                replay.world_mut().resource_scope(
                    |world, mut pending: Mut<lunco_core_session::PendingSessionInputs>| {
                        let mut order = world
                            .resource_mut::<lunco_control_core::SimulationInputOrderAllocator>();
                        pending
                            .admit(
                                &mut order,
                                record.producer,
                                record.target,
                                record.scene_generation,
                                record.effective_tick,
                                record.payload.clone(),
                                None,
                            )
                            .expect("a captured record is admissible");
                    },
                );
            }
            replay
                .world_mut()
                .resource_mut::<lunco_core_runtime::SimTick>()
                .0 = tick;
            lunco_core_session::commit_due_session_inputs(replay.world_mut());
            let on_host = committed_states
                .iter()
                .rev()
                .find(|(committed, _)| *committed == tick)
                .map(|(_, state)| state)
                .unwrap();
            assert_eq!(
                &control_state(&replay, replay_target),
                on_host,
                "tick {tick}"
            );
        }
        assert!(
            replay
                .world()
                .resource::<ControlRuntimeErrors>()
                .0
                .is_empty()
        );
    }

    #[test]
    fn lifecycle_control_release_requires_committed_scene_generation() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);
        install_session_input_state(&mut app, false, true);
        let target = app
            .world_mut()
            .spawn((
                GlobalEntityId::from_raw(42),
                lunco_port_core::InputPorts::with_defaults([
                    ("throttle".to_owned(), 0.75),
                    ("brake".to_owned(), 0.0),
                ]),
            ))
            .id();

        app.world_mut().trigger(ReleaseControlInputs { target });
        app.world_mut().flush();

        let stream = app
            .world()
            .resource::<lunco_core_session::SessionInputStream>();
        assert_eq!(
            stream.state(),
            lunco_core_session::SessionInputStreamState::Failed
        );
        assert!(
            stream
                .failure()
                .unwrap()
                .contains("committed scene generation")
        );
        assert!(stream.records().is_empty());
        let inputs = app
            .world()
            .get::<lunco_port_core::InputPorts>(target)
            .unwrap();
        assert_eq!(inputs.cmd("throttle"), 0.75);
        assert_eq!(inputs.cmd("brake"), 0.0);
    }

    #[test]
    fn release_control_clears_holds_without_writing_endpoint_values() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);
        install_session_input_state(&mut app, true, false);
        app.init_resource::<ActiveCommandId>();
        let actuator = app
            .world_mut()
            .spawn(lunco_port_core::Port { value: 0.6 })
            .id();
        let target = app
            .world_mut()
            .spawn((
                GlobalEntityId::from_raw(43),
                lunco_port_core::InputPorts::with_defaults([
                    ("throttle".to_owned(), 0.6),
                    ("brake".to_owned(), 0.2),
                ]),
                lunco_port_core::OutputPorts::new(HashMap::from([(
                    "throttle".to_owned(),
                    actuator,
                )])),
            ))
            .id();
        app.world_mut()
            .resource_mut::<PortHolds>()
            .hold(target, "throttle", 0.6);

        app.world_mut().trigger(ReleaseControl {
            seq: 0,
            tick: 0,
            target,
            producer_id: None,
        });
        app.world_mut().flush();

        let inputs = app
            .world()
            .get::<lunco_port_core::InputPorts>(target)
            .unwrap();
        assert_eq!(inputs.cmd("throttle"), 0.6);
        assert_eq!(inputs.cmd("brake"), 0.2);
        assert_eq!(
            app.world()
                .get::<lunco_port_core::Port>(actuator)
                .unwrap()
                .value,
            0.6
        );
        assert!(app.world().resource::<PortHolds>().is_empty());
    }

    #[test]
    fn set_ports_allows_solver_barrier_but_rejects_user_pause() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(CoSimPlugin);
        app.init_resource::<ActiveCommandId>();
        let target = app
            .world_mut()
            .spawn((
                lunco_core::GlobalEntityId::from_raw(7),
                lunco_port_core::InputPorts::new(&["headlights"]),
            ))
            .id();
        app.insert_resource(lunco_time::TimeTransport {
            mode: lunco_time::TransportMode::Paused,
            rate: 1.0,
        });

        app.world_mut().trigger(SetPorts {
            target,
            writes: vec![("headlights".into(), 1.0)],
            seq: 0,
            tick: 1,
            producer_id: None,
        });
        app.world_mut().flush();
        assert_eq!(
            app.world()
                .get::<lunco_port_core::InputPorts>(target)
                .unwrap()
                .cmd("headlights"),
            0.0,
            "an explicit user pause must reject scene control writes"
        );

        app.world_mut()
            .resource_mut::<lunco_time::TimeTransport>()
            .mode = lunco_time::TransportMode::Playing;
        app.init_resource::<lunco_core_runtime::SimulationBarrier>();
        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimulationBarrier>()
            .held = true;
        app.world_mut().trigger(SetPorts {
            target,
            writes: vec![("headlights".into(), 1.0)],
            seq: 0,
            tick: 2,
            producer_id: None,
        });
        app.world_mut().flush();
        assert_eq!(
            app.world()
                .get::<lunco_port_core::InputPorts>(target)
                .unwrap()
                .cmd("headlights"),
            1.0,
            "a solver synchronization barrier must not discard a control intent"
        );
    }
}
