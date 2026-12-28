//! Atomic suspension of an authored coupled system.

use std::collections::{HashMap, HashSet};

use avian3d::prelude::*;
use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::SimulationObjectPaused;
use lunco_core::{Command, GlobalEntityId, on_command, register_commands};
use lunco_cosim_core::{SimComponent, SimConnection, SimStatus};
use lunco_modelica_runtime::ModelicaModel;
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

/// Suspend a complete coupled system. A Modelica step in flight ends at its own
/// communication point and is the model's last.
/// Membership follows active dynamic joints, physical ownership and all live
/// simulation connections. Shared port connections therefore share suspension.
/// Supervisors outside that graph remain live to explain or restart the scene.
#[Command(simulation)]
pub struct PauseSimulationObject {
    /// Dynamic body from which the coupled-system closure is resolved.
    #[authz_target]
    pub target: Entity,
    /// Authored failure, damage or validity condition identity.
    pub condition: String,
    /// Measured values, engineering limits and explanation for Recent Events.
    pub detail: String,
}

fn connect(graph: &mut HashMap<Entity, Vec<Entity>>, a: Entity, b: Entity) {
    graph.entry(a).or_default().push(b);
    graph.entry(b).or_default().push(a);
}

#[on_command(PauseSimulationObject)]
fn on_pause_simulation_object(
    trigger: On<PauseSimulationObject>,
    mut commands: Commands,
    bodies: Query<(Entity, &RigidBody)>,
    entities: Query<Entity>,
    parents: Query<&ChildOf>,
    identities: Query<(
        Option<&GlobalEntityId>,
        Option<&Name>,
        Option<&SimulationObjectPaused>,
    )>,
    links: Query<(Entity, &lunco_physics::PhysicsJointLink), Without<JointDisabled>>,
    all_links: Query<(Entity, &lunco_physics::PhysicsJointLink)>,
    colliders: Query<(Entity, Option<&ColliderOf>), With<Collider>>,
    connections: Query<&SimConnection>,
    mut models: Query<(Entity, &mut ModelicaModel)>,
    mut components: Query<(Entity, &mut SimComponent)>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let result = (|| {
        if request.condition.trim().is_empty() || request.detail.trim().is_empty() {
            return Err("system pause requires a condition identity and an explanation".to_owned());
        }
        if !bodies
            .get(request.target)
            .is_ok_and(|(_, body)| *body == RigidBody::Dynamic)
        {
            return Err("system pause requires a live dynamic body".to_owned());
        }
        let (identity, name, previous) = identities
            .get(request.target)
            .map_err(|_| "system pause target no longer exists".to_owned())?;
        let identity = identity.ok_or("system pause requires a stable object identity")?;
        if previous.is_some() {
            return Ok(Ack::new(OpId::new()));
        }

        let mut graph = HashMap::new();
        // A nested rigid body starts a new ownership boundary even when it
        // remains a USD child after a joint is detached.
        for entity in &entities {
            if bodies.contains(entity) || all_links.contains(entity) {
                continue;
            }
            let mut current = entity;
            while let Ok(parent) = parents.get(current) {
                current = parent.parent();
                if bodies.contains(current) {
                    connect(&mut graph, entity, current);
                    break;
                }
            }
        }
        for (joint, link) in &links {
            for body in [link.body0, link.body1] {
                if bodies
                    .get(body)
                    .is_ok_and(|(_, mode)| *mode == RigidBody::Dynamic)
                {
                    connect(&mut graph, joint, body);
                }
            }
        }
        for connection in &connections {
            connect(&mut graph, connection.start_element, connection.end_element);
        }
        let mut members = HashSet::new();
        let mut pending = vec![request.target];
        while let Some(entity) = pending.pop() {
            if members.insert(entity) {
                if let Some(neighbors) = graph.get(&entity) {
                    pending.extend(neighbors.iter().copied());
                }
            }
        }

        // A Modelica step in flight does not refuse the pause: whether its worker
        // has answered yet depends on the load of the computer. The paused model
        // keeps the step's receipt, takes its exact result at the stop time fixed
        // when the step was sent, and starts no other step.
        for (entity, model) in &models {
            if members.contains(&entity) && model.is_compiling {
                return Err(format!(
                    "system pause requires a compiled Modelica model: {} is compiling",
                    model.model_name
                ));
            }
        }
        for (entity, component) in &components {
            if members.contains(&entity) && component.is_stepping && !models.contains(entity) {
                return Err(format!(
                    "system pause requires a completed participant boundary: {} is busy",
                    component.model_name
                ));
            }
        }

        let mut dynamic_bodies: Vec<_> = members
            .iter()
            .copied()
            .filter(|entity| {
                bodies
                    .get(*entity)
                    .is_ok_and(|(_, mode)| *mode == RigidBody::Dynamic)
            })
            .collect();
        dynamic_bodies.sort_unstable_by_key(|entity| entity.to_bits());
        lunco_physics::pause_physics_members(
            &dynamic_bodies,
            &all_links,
            &colliders,
            &mut commands,
        );
        for (entity, mut model) in &mut models {
            if members.contains(&entity) {
                model.paused = true;
                model.resume_after_compile = false;
            }
        }
        for (entity, mut component) in &mut components {
            if members.contains(&entity) {
                component.status = SimStatus::Paused;
            }
        }
        let reason = SimulationObjectPaused {
            condition: request.condition.clone(),
            detail: request.detail.clone(),
        };
        let mut ordered: Vec<_> = members.into_iter().collect();
        ordered.sort_unstable_by_key(|entity| entity.to_bits());
        for entity in &ordered {
            commands.entity(*entity).try_insert(reason.clone());
        }
        let label = name
            .map(Name::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("object {}", identity.get()));
        let explanation = format!(
            "{label}: coupled simulation paused ({} dynamic bodies, {} members). {}: {}",
            dynamic_bodies.len(),
            ordered.len(),
            request.condition,
            request.detail,
        );
        commands.trigger(TelemetryEvent {
            name: "simulation-object-paused".to_owned(),
            source: identity.get(),
            severity: Severity::Warning,
            data: TelemetryValue::String(explanation.clone()),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        });
        warn!("[cosim] {explanation}");
        Ok(Ack::new(OpId::new()))
    })();
    if let Err(detail) = &result {
        warn!("[cosim] system pause rejected: {detail}");
    }
    result
}

register_commands!(on_pause_simulation_object);

/// Condition identity of a pause caused by a crash.
pub(crate) const CRASH_CONDITION: &str = "structural-crash";

/// How many frames a crashed object keeps asking to pause, for example while one
/// of its Modelica models compiles. Physics holds it at rest meanwhile.
const CRASH_PAUSE_ATTEMPTS: u32 = 600;

/// Pause every crashed object while the rest of the scene runs.
///
/// A crash is judged inside the physics step, but the pause runs once the step
/// is written back: pausing disables the object's colliders, and Avian rebuilds
/// its collider tree on a task that spans the step, so a collider removed
/// mid-step would return to the tree as a stale entry. The same system runs in
/// `Update` to ask again when a participant refused the pause;
/// physics holds the crashed bodies at rest meanwhile.
fn pause_crashed_objects(
    crashed: Query<(Entity, &lunco_physics::Crashed), Without<SimulationObjectPaused>>,
    mut attempts: Local<bevy::ecs::entity::EntityHashMap<u32>>,
    mut commands: Commands,
) {
    attempts.retain(|origin, _| crashed.contains(*origin));
    for (entity, crash) in &crashed {
        if crash.origin != entity {
            continue;
        }
        let tries = attempts.entry(entity).or_default();
        *tries += 1;
        if *tries > CRASH_PAUSE_ATTEMPTS {
            continue;
        }
        commands.trigger(PauseSimulationObject {
            target: entity,
            condition: CRASH_CONDITION.to_owned(),
            detail: crash.detail.clone(),
        });
    }
}

pub(crate) fn install(app: &mut App) {
    app.register_type::<SimulationObjectPaused>()
        .add_systems(
            PhysicsSchedule,
            pause_crashed_objects
                .in_set(PhysicsSystems::Writeback)
                .after(avian3d::schedule::PhysicsStepSystems::Last)
                .before(PhysicsSystems::Last),
        )
        .add_systems(Update, pause_crashed_objects);
    register_all_commands(app);
}
