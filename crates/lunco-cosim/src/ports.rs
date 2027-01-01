//! The cosim engine's port **backends** and their registration into the shared
//! [`PortRegistry`].
//!
//! The registry itself, its discovery/access operations, and the value types
//! ([`PortDeclarationQuery`], [`PortBackend`], [`PortDirection`]) live in
//! [`lunco_port_core::ports`] — the neutral substrate *below* every participant — so
//! that wires, the API, the inspector, and every scripting runtime read/write
//! through one surface without depending "up" into this engine. This module only
//! supplies the cosim-owned backends and registers them via
//! [`register_builtin_port_backends`].
//!
//! Built-in backends live here:
//! - **Modelica** [`SimComponent`] — slot-backed `PortMap<f64>` inputs/outputs.
//! - **Avian** rigid bodies + revolute/prismatic joints — foreign components
//!   exposed by an external spec ([`AvianPort`]/[`AvianGroup`]) rather than
//!   `#[derive]`. Adding an avian kind is one entry in [`AVIAN`] plus its group
//!   predicate, identity key, and structural invalidation hook.
//! - **SysML/hardware** single-value [`Port`]s — one bidirectional scalar each.
//! - **USD component surfaces** [`PortSurface`] — explicitly directed names
//!   backed by child [`Port`] endpoints.
//!
//! Registration order *is* resolution precedence (first match wins): Modelica,
//! avian, then the single-value ports — see [`register_builtin_port_backends`].

use avian3d::prelude::ComputedCenterOfMass;
use bevy::prelude::*;
use lunco_engineering_values::CoordinateFrameId;
use std::hash::{Hash, Hasher};
use std::sync::LazyLock;

use lunco_port_core::ports::{
    PortBackend, PortDeclarationQuery, PortDirection, PortMetadata, PortRegistry,
    PortTopologyRevision, PortTopologyState, declare_map, port_entity_map_key,
};
use lunco_port_core::{EngineUnit, InputPorts, OutputPorts, PORT_NAME, Port, PortSurface};

use lunco_cosim_core::{DeclaredOutputPorts, SimComponent, SimConnection, SimStatus};

/// One avian port: a named scalar on an avian component, with its causality,
/// physical domain, and read/write realization. Part of an [`AvianGroup`].
///
/// Avian's components are foreign types, so they are exposed by these closures
/// rather than `#[derive]`. Most ports are a one-line field read; the few
/// derived/semantic ones (joint twist, motor target) are named functions.
#[derive(Clone, Copy)]
pub struct AvianPort {
    /// Port name (e.g. `"position_y"`, `"force_y"`, `"angle"`).
    pub name: &'static str,
    /// Causality. `read_output` consults `Out`/`InOut`; `read_input`/`write`
    /// consult `In`/`InOut`.
    pub dir: PortDirection,
    /// Read the current value. `None` for a port with no readable backing.
    pub read: Option<fn(&World, Entity) -> Option<f64>>,
    /// Commit the value. `None` for a read-only state output.
    pub write: Option<fn(&mut World, Entity, f64)>,
    /// Engineering contract declared with this port. Units, frames, and bounds
    /// are explicit data; consumers never infer them from the public name.
    pub contract: AvianPortContract,
}

/// Engineering semantics declared by one Avian port owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AvianPortContract {
    /// Physical dimension and exact display unit for this scalar.
    pub unit: EngineUnit,
    /// Coordinate frame used by this scalar, when it is frame-bound.
    pub frame: AvianFrame,
    /// Owner-enforced range, including limits read from the native component.
    pub range: AvianRange,
}

impl AvianPortContract {
    pub const DIMENSIONLESS: Self = Self::new(
        EngineUnit::Dimensionless,
        AvianFrame::None,
        AvianRange::Unbounded,
    );
    pub const LENGTH: Self = Self::new(EngineUnit::Meter, AvianFrame::None, AvianRange::Unbounded);
    pub const LENGTH_WORLD: Self = Self::new(
        EngineUnit::Meter,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const LENGTH_BODY: Self = Self::new(
        EngineUnit::Meter,
        AvianFrame::OwningBody,
        AvianRange::Unbounded,
    );
    pub const SPEED: Self = Self::new(
        EngineUnit::MeterPerSecond,
        AvianFrame::None,
        AvianRange::Unbounded,
    );
    pub const SPEED_WORLD: Self = Self::new(
        EngineUnit::MeterPerSecond,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const ACCELERATION_WORLD: Self = Self::new(
        EngineUnit::MeterPerSecondSquared,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const ACCELERATION: Self = Self::new(
        EngineUnit::MeterPerSecondSquared,
        AvianFrame::None,
        AvianRange::Unbounded,
    );
    pub const ACCELERATION_BODY: Self = Self::new(
        EngineUnit::MeterPerSecondSquared,
        AvianFrame::OwningBody,
        AvianRange::Unbounded,
    );
    pub const ANGLE_WORLD: Self = Self::new(
        EngineUnit::Radian,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const ROTATION_WORLD: Self = Self::new(
        EngineUnit::Dimensionless,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const JOINT_ANGLE: Self = Self::new(
        EngineUnit::Radian,
        AvianFrame::None,
        AvianRange::RevoluteLimits,
    );
    pub const ANGULAR_SPEED_WORLD: Self = Self::new(
        EngineUnit::RadianPerSecond,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const JOINT_ANGULAR_SPEED: Self = Self::new(
        EngineUnit::RadianPerSecond,
        AvianFrame::None,
        AvianRange::Unbounded,
    );
    pub const FORCE: Self = Self::new(EngineUnit::Newton, AvianFrame::None, AvianRange::Unbounded);
    pub const FORCE_WORLD: Self = Self::new(
        EngineUnit::Newton,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const FORCE_BODY: Self = Self::new(
        EngineUnit::Newton,
        AvianFrame::OwningBody,
        AvianRange::Unbounded,
    );
    pub const JOINT_FORCE: Self =
        Self::new(EngineUnit::Newton, AvianFrame::None, AvianRange::Unbounded);
    pub const JOINT_TORQUE: Self = Self::new(
        EngineUnit::NewtonMeter,
        AvianFrame::None,
        AvianRange::Unbounded,
    );
    pub const FORCE_ACTUATOR: Self = Self::new(
        EngineUnit::Newton,
        AvianFrame::None,
        AvianRange::ForceActuatorLimit,
    );
    pub const TORQUE_WORLD: Self = Self::new(
        EngineUnit::NewtonMeter,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const TORQUE_ACTUATOR: Self = Self::new(
        EngineUnit::NewtonMeter,
        AvianFrame::None,
        AvianRange::TorqueActuatorLimit,
    );
    pub const MASS: Self = Self::new(EngineUnit::Kilogram, AvianFrame::None, AvianRange::Positive);
    /// Avian's linear or angular damping coefficient.
    pub const DAMPING: Self = Self::new(
        EngineUnit::PerSecond,
        AvianFrame::None,
        AvianRange::NonNegative,
    );
    pub const INERTIA_BODY: Self = Self::new(
        EngineUnit::KilogramMeterSquared,
        AvianFrame::OwningBody,
        AvianRange::Positive,
    );
    pub const DISPLACEMENT: Self = Self::new(
        EngineUnit::Meter,
        AvianFrame::None,
        AvianRange::PrismaticLimits,
    );
    pub const JOINT_SPEED: Self = Self::new(
        EngineUnit::MeterPerSecond,
        AvianFrame::None,
        AvianRange::Unbounded,
    );
    pub const RAY_DISTANCE: Self =
        Self::new(EngineUnit::Meter, AvianFrame::None, AvianRange::Unbounded);
    pub const RAY_POSITION: Self = Self::new(
        EngineUnit::Meter,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const RAY_NORMAL: Self = Self::new(
        EngineUnit::Dimensionless,
        AvianFrame::PhysicsWorld,
        AvianRange::Unbounded,
    );
    pub const RAY_TIME: Self =
        Self::new(EngineUnit::Second, AvianFrame::None, AvianRange::Unbounded);
    pub const RAY_ORIGIN: Self = Self::new(
        EngineUnit::Meter,
        AvianFrame::ObservedBody,
        AvianRange::Unbounded,
    );
    pub const RAY_DIRECTION: Self = Self::new(
        EngineUnit::Dimensionless,
        AvianFrame::ObservedBody,
        AvianRange::Unbounded,
    );

    pub const fn new(unit: EngineUnit, frame: AvianFrame, range: AvianRange) -> Self {
        Self { unit, frame, range }
    }
}

/// Frame identity rule for an Avian port's declared value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvianFrame {
    None,
    PhysicsWorld,
    OwningBody,
    ObservedBody,
}

/// Bounds sourced from the owning physics component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvianRange {
    Unbounded,
    /// Positive native solver values with finite reciprocal storage.
    Positive,
    /// Zero or positive native solver values.
    NonNegative,
    RevoluteLimits,
    PrismaticLimits,
    ForceActuatorLimit,
    TorqueActuatorLimit,
}

/// A group of avian ports gated on a component's presence — one avian kind
/// (rigid body, revolute joint, prismatic joint, …). Declared in
/// [`crate::avian`] / [`crate::joint`] and folded into the avian [`PortBackend`]
/// below. Adding a kind (a raw physics query, a D6 joint, …) is one entry in [`AVIAN`]
/// plus its group declaration, structural key, and invalidation hook.
pub struct AvianGroup {
    /// Does `entity` belong to this group (carry the gating component)?
    pub present: fn(&World, Entity) -> bool,
    /// Append every entity that can belong to this group to `out`.
    pub entities: fn(&mut World, &mut Vec<Entity>),
    /// Return the identity key for the ports emitted by this group on `entity`.
    ///
    /// The key is zero when the group is absent and must ignore live samples.
    /// It must still include structural backing-component presence for ports
    /// whose `read` callback can return `None`; the backend candidate key is
    /// what lets the UI rebuild a row when that backing component appears or
    /// disappears.
    pub topology_key: fn(&World, Entity) -> u64,
    /// Owning physics subsystem, reported with every port in this group.
    pub source: &'static str,
    /// The ports this kind exposes.
    pub ports: &'static [AvianPort],
    /// Install the lifecycle and structural checks that can change this group.
    ///
    /// Keeping this beside the group declaration makes adding a new Avian port
    /// family an atomic change: its candidate predicate, ports, and invalidation
    /// owner cannot drift into a separate application-composition list.
    pub install_topology: fn(&mut App),
}

/// The avian backend table: every avian kind we expose, in one place.
///
/// Ordered by LAYER, because the two layers answer different questions. The first
/// ones are PHYSICS — what the solver knows about a body, a collider or a joint,
/// exposed because the thing exists and nobody had to author an instrument to
/// notice. The last are INSTRUMENTS — authored in USD, mounted at a point,
/// read by onboard control. Instruments CONSUME the physics layer; they do not
/// compete with it, which is why the touchdown switch and the collider contact
/// ports share one computation (`lunco_physics::contact_of`).
pub(crate) const AVIAN: &[AvianGroup] = &[
    crate::avian::RIGID_BODY_GROUP,
    crate::avian::KINEMATIC_POSITION_GROUP,
    crate::avian::FORCE_ACTUATOR_GROUP,
    crate::avian::TORQUE_ACTUATOR_GROUP,
    crate::avian::COLLIDER_CONTACT_GROUP,
    crate::avian::COLLIDER_MASS_GROUP,
    crate::avian::WHEEL_GROUP,
    crate::joint::REVOLUTE_JOINT_GROUP,
    crate::joint::PRISMATIC_JOINT_GROUP,
    crate::avian_queries::RAYCAST_GROUP,
];

/// Immutable name candidates derived from the authoritative table, in its
/// declaration order. Entity membership is checked live by every consumer.
static AVIAN_NAMED_SLOTS: LazyLock<std::collections::HashMap<&'static str, Vec<u64>>> =
    LazyLock::new(|| {
        let mut names: std::collections::HashMap<&'static str, Vec<u64>> =
            std::collections::HashMap::new();
        for (group_index, group) in AVIAN.iter().enumerate() {
            for (port_index, port) in group.ports.iter().enumerate() {
                names
                    .entry(port.name)
                    .or_default()
                    .push(avian_slot(group_index, port_index));
            }
        }
        names
    });

/// Select the first live declaration with the requested name and causality.
/// Unrelated groups are excluded by immutable schema facts, never by cached ECS state.
fn avian_named_port(
    world: &World,
    entity: Entity,
    name: &str,
    accepts: impl Fn(PortDirection) -> bool,
) -> Option<(u64, &'static AvianGroup, &'static AvianPort)> {
    AVIAN_NAMED_SLOTS.get(name)?.iter().find_map(|&slot| {
        let group = &AVIAN[(slot >> 16) as usize];
        let port = &group.ports[(slot & 0xffff) as usize];
        (accepts(port.dir) && (group.present)(world, entity)).then_some((slot, group, port))
    })
}

/// Install every Avian group's own topology watcher.
///
/// The group table is the authoritative composition point for Avian ports. A
/// group cannot be added without also providing the lifecycle/structural hook
/// that keeps the durable UI invalidation generation correct.
pub(crate) fn register_avian_port_topology(app: &mut App) {
    for group in AVIAN {
        (group.install_topology)(app);
    }
}

fn avian_list(world: &World, entity: Entity, out: &mut PortDeclarationQuery<'_>) {
    if let Some(name) = out.requested_name() {
        if let Some((slot, _, port)) = avian_named_port(world, entity, name, |direction| {
            out.accepts_direction(direction)
        }) {
            out.declare(port.name, port.dir, Some(slot));
        }
        return;
    }
    for (group_index, group) in AVIAN.iter().enumerate() {
        if !(group.present)(world, entity) {
            continue;
        }
        for (port_index, p) in group.ports.iter().enumerate() {
            // The group owns this declared contract regardless of whether its
            // backing state currently has a sample. `PortInfo.value` carries
            // sample availability without changing port identity.
            out.declare(p.name, p.dir, Some(avian_slot(group_index, port_index)));
        }
    }
}

fn avian_entities(world: &mut World, out: &mut Vec<Entity>) {
    for group in AVIAN {
        (group.entities)(world, out);
    }
}

fn avian_topology_key(world: &World, entity: Entity) -> u64 {
    AVIAN.iter().enumerate().fold(0u64, |key, (index, group)| {
        key ^ (group.topology_key)(world, entity).rotate_left((index * 8) as u32)
    })
}

/// Native joint limits use signed infinities for an unbounded side. Port
/// metadata uses None; retain other nonfinite bounds for contract diagnostics.
fn joint_port_bounds(min: f64, max: f64) -> (Option<f64>, Option<f64>) {
    (
        (min != f64::NEG_INFINITY).then_some(min),
        (max != f64::INFINITY).then_some(max),
    )
}

fn avian_metadata(
    world: &World,
    entity: Entity,
    name: &str,
    direction: PortDirection,
    slot: Option<u64>,
) -> PortMetadata {
    let slot = slot.expect("Avian declarations supply their table slot");
    let group = &AVIAN[(slot >> 16) as usize];
    let port = if direction == PortDirection::InOut {
        avian_coalesced_metadata_port(group, name)
            .expect("coalesced Avian declaration has its shared engineering contract")
    } else {
        &group.ports[(slot & 0xffff) as usize]
    };
    let (min, max) = match port.contract.range {
        AvianRange::Unbounded => (None, None),
        AvianRange::Positive => (
            Some(f64::from(f32::MIN_POSITIVE)),
            Some(f64::from(f32::MIN_POSITIVE).recip()),
        ),
        AvianRange::NonNegative => (Some(0.0), None),
        AvianRange::RevoluteLimits => world
            .get::<avian3d::prelude::RevoluteJoint>(entity)
            .and_then(|joint| joint.angle_limit)
            .map_or((None, None), |limit| {
                joint_port_bounds(limit.min as f64, limit.max as f64)
            }),
        AvianRange::PrismaticLimits => world
            .get::<avian3d::prelude::PrismaticJoint>(entity)
            .and_then(|joint| joint.limits)
            .map_or((None, None), |limit| {
                joint_port_bounds(limit.min as f64, limit.max as f64)
            }),
        AvianRange::ForceActuatorLimit => world
            .get::<lunco_cosim_core::ForceActuator>(entity)
            .map_or((None, None), |actuator| {
                (Some(0.0), Some(actuator.max_force_n))
            }),
        AvianRange::TorqueActuatorLimit => world
            .get::<lunco_cosim_core::TorqueActuator>(entity)
            .map_or((None, None), |actuator| {
                (Some(-actuator.max_torque_nm), Some(actuator.max_torque_nm))
            }),
    };
    // Validate native representability before any atomic input commit. Force
    // accumulators retain f64 samples, but their admitted values must also fit
    // the native solver that consumes them. Kinematic world positions stay f64.
    let (min, max) = if port.write.is_some()
        && (matches!(
            port.name,
            "mass"
                | "linear_damping"
                | "angular_damping"
                | "inertia_xx"
                | "inertia_yy"
                | "inertia_zz"
                | "com_x"
                | "com_y"
                | "com_z"
                | "angle"
                | "displacement"
        ) || lunco_physics::force_ports::is_physics_force_port(port.name))
    {
        let native_max = f64::from(f32::MAX);
        (
            Some(min.unwrap_or(-native_max).max(-native_max)),
            Some(max.unwrap_or(native_max).min(native_max)),
        )
    } else {
        (min, max)
    };
    let writable = port.write.is_some()
        && match port.name {
            lunco_physics::joint::JOINT_ANGLE_PORT
                if world
                    .get::<avian3d::prelude::RevoluteJoint>(entity)
                    .is_some() =>
            {
                world
                    .get::<lunco_physics::joint::JointTorqueActuator>(entity)
                    .is_none()
            }
            "inertia_xx" | "inertia_yy" | "inertia_zz" => {
                crate::avian::scalar_inertia_writable(world, entity)
            }
            "com_x" | "com_y" | "com_z" => world.get::<ComputedCenterOfMass>(entity).is_some(),
            _ => true,
        };
    PortMetadata::scalar(
        direction,
        Some(port.contract.unit.reference()),
        min,
        max,
        group.source,
        if port.name == lunco_physics::joint::JOINT_ANGLE_PORT
            && world
                .get::<lunco_physics::joint::JointTorqueActuator>(entity)
                .is_some()
        {
            "external effort owner"
        } else if port.write.is_some() {
            "control owner"
        } else {
            "physics solver"
        },
        writable,
        match port.contract.frame {
            AvianFrame::None => None,
            AvianFrame::PhysicsWorld => Some(
                CoordinateFrameId::new("lunco:physics-world").expect("static frame id is valid"),
            ),
            AvianFrame::OwningBody => world
                .get::<lunco_core::GlobalEntityId>(entity)
                .map(|identity| identity.get())
                .map(|identity| format!("lunco:entity/{identity}/body"))
                .and_then(|frame| CoordinateFrameId::new(frame).ok()),
            AvianFrame::ObservedBody => world
                .get::<lunco_physics::raycast::RaycastObservation>(entity)
                .and_then(|observation| observation.body_global_id)
                .map(|identity| format!("lunco:entity/{identity}/body"))
                .and_then(|frame| CoordinateFrameId::new(frame).ok()),
        },
    )
}

/// Resolve metadata for a backend owner declaration. `entity_port_owners`
/// coalesces an owner's separate input and output declarations with the same
/// public name into `InOut`; in that case the Avian port table must provide one
/// shared engineering contract for both sides. The input declaration supplies
/// write authority, while the output declaration supplies the measured sample.
fn avian_coalesced_metadata_port(group: &AvianGroup, name: &str) -> Option<&'static AvianPort> {
    let find = |direction| {
        group
            .ports
            .iter()
            .find(|port| port.name == name && port.dir == direction)
    };

    if let Some(port) = find(PortDirection::InOut) {
        return Some(port);
    }
    match (find(PortDirection::In), find(PortDirection::Out)) {
        (Some(input), Some(output)) => {
            debug_assert_eq!(
                input.contract, output.contract,
                "Avian input/output declarations for `{name}` must share one owner contract"
            );
            Some(input)
        }
        (Some(port), None) | (None, Some(port)) => Some(port),
        (None, None) => None,
    }
}

/// Encode an avian slot: `(group index << 16) | port index` into [`AVIAN`]. The
/// slot is a process-local [`lunco_port_core::ports::ResolvedPort`] locator — never
/// serialized (see the value model note in `lunco_port_core::ports`).
fn avian_slot(group_index: usize, port_index: usize) -> u64 {
    ((group_index as u64) << 16) | (port_index as u64)
}

/// Decode an avian slot back to its `'static` [`AvianPort`] (groups are `const`).
/// `None` if the slot is out of range (a stale slot from a bumped table).
fn avian_decode(slot: u64) -> Option<&'static AvianPort> {
    let gi = (slot >> 16) as usize;
    let pi = (slot & 0xffff) as usize;
    AVIAN.get(gi)?.ports.get(pi)
}

/// Resolve the first avian port named `name` whose causality satisfies `dir_ok`
/// to its [`avian_slot`]. The shared immutable name index narrows candidates;
/// live membership and table precedence choose the owner on every admission.
fn avian_resolve(
    world: &World,
    entity: Entity,
    name: &str,
    dir_ok: fn(PortDirection) -> bool,
) -> Option<u64> {
    avian_named_port(world, entity, name, dir_ok).map(|(slot, _, _)| slot)
}

fn avian_resolve_output(world: &World, entity: Entity, name: &str) -> Option<u64> {
    avian_resolve(world, entity, name, |d| {
        matches!(d, PortDirection::Out | PortDirection::InOut)
    })
}

fn avian_resolve_input(world: &World, entity: Entity, name: &str) -> Option<u64> {
    avian_resolve(world, entity, name, |d| {
        matches!(d, PortDirection::In | PortDirection::InOut)
    })
}

/// Read the value at a resolved avian slot. The port's `read` does the single
/// component access, returning `None` if that component was removed since
/// resolution — so a stale slot degrades to "no value" (skipped), never a wrong
/// read.
fn avian_read_slot(world: &World, entity: Entity, slot: u64) -> Option<f64> {
    avian_decode(slot)?.read?(world, entity)
}

fn avian_write_slot(world: &mut World, entity: Entity, slot: u64, value: f64) {
    let port = avian_decode(slot).expect("prepared Avian slot remains live through commit");
    let write = port
        .write
        .expect("prepared writable Avian port has an owner write operation");
    write(world, entity, value);
}

// The name-based ops are DERIVED from the resolve→slot model (no duplicated scan):
// resolve once, then read/write by slot.
fn avian_read_output(world: &World, entity: Entity, name: &str) -> Option<f64> {
    avian_read_slot(world, entity, avian_resolve_output(world, entity, name)?)
}

fn avian_read_input(world: &World, entity: Entity, name: &str) -> Option<f64> {
    avian_read_slot(world, entity, avian_resolve_input(world, entity, name)?)
}

/// Engine-neutral `SimComponent` — slot-backed `inputs`/`outputs`.
fn sim_component_topology_key(
    component: &SimComponent,
    declared: u64,
    signal_contract: Option<u64>,
) -> u64 {
    let inputs = component.inputs.topology_key();
    let outputs = component.outputs.topology_key();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    component.model_name.hash(&mut hasher);
    inputs.hash(&mut hasher);
    outputs.hash(&mut hasher);
    declared.hash(&mut hasher);
    signal_contract.hash(&mut hasher);
    hasher.finish()
}

/// Only this backend's completed session publishes model outputs. Other port
/// owners on the same entity can publish independently during preparation.
fn published_sim_outputs(component: &SimComponent) -> Option<&lunco_cosim_core::ScalarPortMap> {
    (!matches!(component.status, SimStatus::Compiling | SimStatus::Error(_)))
        .then_some(&component.outputs)
}

const SIMCOMPONENT_BACKEND: PortBackend = PortBackend {
    list_entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<SimComponent>>()
                .iter(world),
        );
    },
    topology_key: |world, entity| {
        world.get::<SimComponent>(entity).map_or(0, |component| {
            sim_component_topology_key(
                component,
                world
                    .get::<DeclaredOutputPorts>(entity)
                    .map(|ports| ports.topology_key())
                    .unwrap_or(0),
                world
                    .get::<lunco_port_core::ScalarPortContracts>(entity)
                    .map(|layout| layout.topology_key()),
            )
        })
    },
    declare_ports: |w, e, out| {
        if let Some(c) = w.get::<SimComponent>(e) {
            declare_map(out, &c.outputs, PortDirection::Out, |_| true);
            if out.accepts_direction(PortDirection::Out)
                && let Some(declared) = w.get::<DeclaredOutputPorts>(e)
            {
                if let Some(name) = out.requested_name() {
                    if declared.names().contains(name) && !c.outputs.contains_key(name) {
                        out.declare(name, PortDirection::Out, None);
                    }
                } else {
                    for name in declared.names() {
                        if !c.outputs.contains_key(name) {
                            out.declare(name, PortDirection::Out, None);
                        }
                    }
                }
            }
            declare_map(out, &c.inputs, PortDirection::In, |_| true);
        }
    },
    metadata: |world, entity, name, direction, _slot| {
        let source = "Co-simulation participant";
        let authority = if matches!(direction, PortDirection::Out) {
            "solver"
        } else {
            "controller / wire"
        };
        world
            .get::<lunco_port_core::ScalarPortContracts>(entity)
            .and_then(|contracts| contracts.get(name))
            .map(|contract| contract.metadata(direction, source, authority))
            .unwrap_or_else(|| {
                PortMetadata::scalar(direction, None, None, None, source, authority, true, None)
            })
    },
    read_output: |w, e, n| {
        w.get::<SimComponent>(e)
            .and_then(published_sim_outputs)
            .and_then(|outputs| outputs.get(n).copied())
    },
    read_input: |w, e, n| {
        w.get::<SimComponent>(e)
            .and_then(|c| c.inputs.get(n).copied())
    },
    initial_expression: None,

    read_slot: Some(|world, entity, slot| {
        published_sim_outputs(world.get::<SimComponent>(entity)?)?
            .get_slot(slot)
            .copied()
    }),
    read_input_slot: Some(|world, entity, slot| {
        world
            .get::<SimComponent>(entity)?
            .inputs
            .get_slot(slot)
            .copied()
    }),
    write_slot: Some(|world, entity, slot, value| {
        let mut component = world
            .get_mut::<SimComponent>(entity)
            .expect("prepared participant input still has its SimComponent");
        let changed = component
            .bypass_change_detection()
            .inputs
            .set_slot_existing(slot, value)
            .expect("prepared Modelica input slot remains live through commit");
        if changed {
            component.set_changed();
        }
    }),
};

/// Avian rigid bodies + revolute/prismatic joints, folded from the [`AVIAN`]
/// spec table. Exposes the resolve→slot fast path: registered behind
/// `SimComponent`, its name reads otherwise pay a `get::<SimComponent>` miss plus
/// up to six group-presence checks + a name scan — resolution collapses that to a
/// single component access per tick.
const AVIAN_BACKEND: PortBackend = PortBackend {
    list_entities: avian_entities,
    topology_key: avian_topology_key,
    declare_ports: avian_list,
    metadata: avian_metadata,
    read_output: avian_read_output,
    read_input: avian_read_input,

    initial_expression: Some(|world, entity, name, direction| {
        use lunco_port_core::ports::{PortInitialExpression, PortInitialSource};
        // A dynamic body is held kinematic, with zero velocity, until its
        // authored start state is installed. That placeholder is not an
        // initial condition: a participant initialized from it starts from
        // rest and then fails certification against the real velocity.
        if direction == PortDirection::Out
            && world
                .get::<lunco_core::PhysicsStatePending>(entity)
                .is_some()
        {
            return Ok(PortInitialSource::Pending);
        }
        if name != "dynamic_joint_island_mass_kg" || direction != PortDirection::Out {
            return Ok(PortInitialSource::Sample);
        }
        let Some(members) = world
            .get_resource::<lunco_physics::DynamicJointIslandMasses>()
            .and_then(|masses| masses.initial_members(entity))
        else {
            return Ok(PortInitialSource::Pending);
        };
        Ok(PortInitialSource::Expression(PortInitialExpression {
            constant: 0.0,
            terms: members
                .iter()
                .map(|member| lunco_port_core::ports::PortInitialTerm {
                    entity: *member,
                    name: "mass".into(),
                    direction: PortDirection::In,
                    coefficient: 1.0,
                })
                .collect(),
        }))
    }),

    read_slot: Some(avian_read_slot),
    read_input_slot: Some(avian_read_slot),
    write_slot: Some(avian_write_slot),
};

fn write_port_value(world: &mut World, entity: Entity, value: f64) {
    let mut port = world
        .get_mut::<Port>(entity)
        .expect("prepared authored port endpoint remains live through commit");
    let changed = {
        let port = port.bypass_change_detection();
        let changed = port.value.to_bits() != value.to_bits();
        if changed {
            port.value = value;
        }
        changed
    };
    if changed {
        port.set_changed();
    }
}

fn scalar_endpoint_metadata(
    world: &World,
    endpoint: Entity,
    direction: PortDirection,
    source: &'static str,
    authority: &'static str,
) -> PortMetadata {
    world
        .get::<lunco_port_core::ScalarPortContracts>(endpoint)
        .and_then(|contracts| contracts.get(PORT_NAME))
        .map(|contract| contract.metadata(direction, source, authority))
        .unwrap_or_else(|| {
            lunco_port_core::ScalarPortContract::default().metadata(direction, source, authority)
        })
}

fn scalar_endpoint_contract_key(world: &World, endpoint: Entity) -> u64 {
    world
        .get::<lunco_port_core::ScalarPortContracts>(endpoint)
        .map_or(0, |contracts| contracts.topology_key())
}

fn endpoint_contracts_key<'a>(
    world: &World,
    ports: impl Iterator<Item = (&'a str, Entity)>,
) -> u64 {
    let mut entries = ports.collect::<Vec<_>>();
    entries.sort_by(|left, right| left.0.cmp(right.0));
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for (name, endpoint) in entries {
        name.hash(&mut hash);
        scalar_endpoint_contract_key(world, endpoint).hash(&mut hash);
    }
    hash.finish()
}

/// SysML/hardware [`Port`] — one bidirectional `f64` scalar named `value`.
///
/// The value crosses this backend unchanged in both directions: a Modelica model
/// on the far side of a [`lunco_cosim_core::SimConnection`] exchanges `f64`, and so does the
/// port it is wired to.
const PORT_BACKEND: PortBackend = PortBackend {
    list_entities: |world, out| {
        out.extend(world.query_filtered::<Entity, With<Port>>().iter(world));
    },
    topology_key: |world, entity| {
        u64::from(world.get::<Port>(entity).is_some()) ^ scalar_endpoint_contract_key(world, entity)
    },
    declare_ports: |w, e, out| {
        if w.get::<Port>(e).is_some() {
            out.declare(PORT_NAME, PortDirection::InOut, Some(0));
        }
    },
    metadata: |world, entity, _name, direction, _slot| {
        scalar_endpoint_metadata(world, entity, direction, "scalar endpoint", "port owner")
    },
    read_output: |w, e, n| {
        if n != PORT_NAME {
            return None;
        }
        w.get::<Port>(e).map(|p| p.value)
    },
    read_input: |w, e, n| {
        if n != PORT_NAME {
            return None;
        }
        w.get::<Port>(e).map(|p| p.value)
    },
    initial_expression: None,

    read_slot: Some(|world, entity, slot| {
        (slot == 0)
            .then(|| world.get::<Port>(entity).map(|port| port.value))
            .flatten()
    }),
    read_input_slot: Some(|world, entity, slot| {
        (slot == 0)
            .then(|| world.get::<Port>(entity).map(|port| port.value))
            .flatten()
    }),
    write_slot: Some(|world, entity, slot, value| {
        assert_eq!(slot, 0, "prepared scalar Port slot is valid");
        write_port_value(world, entity, value);
    }),
};

/// Generic runtime output surface backed by child [`Port`] entities.
///
/// Imperative producers use this when their authored `outputs:*` values are
/// not owned by a `SimComponent` (for example an authored drivetrain program).
/// The producer's
/// output names remain visible to the common port registry, but they are
/// read-only here: commands enter through [`InputPorts`], and a producer owns
/// the writes to its outputs.
const OUTPUT_PORTS_BACKEND: PortBackend = PortBackend {
    list_entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<OutputPorts>>()
                .iter(world),
        );
    },
    topology_key: |world, entity| {
        let Some(outputs) = world.get::<OutputPorts>(entity) else {
            return 0;
        };
        let names = output_ports_topology_key(outputs);
        let live = outputs
            .ports
            .values()
            .filter(|port_entity| world.get::<Port>(**port_entity).is_some())
            .count() as u64;
        names
            ^ live.rotate_left(47)
            ^ endpoint_contracts_key(
                world,
                outputs
                    .ports
                    .iter()
                    .map(|(name, endpoint)| (name, *endpoint)),
            )
    },
    declare_ports: |world, entity, out| {
        let Some(outputs) = world.get::<OutputPorts>(entity) else {
            return;
        };
        declare_map(out, &outputs.ports, PortDirection::Out, |endpoint| {
            endpoint.is_some_and(|endpoint| world.get::<Port>(endpoint).is_some())
        });
    },
    metadata: |world, entity, _name, direction, slot| {
        let endpoint = world
            .get::<OutputPorts>(entity)
            .and_then(|ports| {
                ports
                    .ports
                    .get_slot(slot.expect("runtime output declarations supply a slot"))
            })
            .copied()
            .expect("metadata requires a declared runtime output");
        scalar_endpoint_metadata(world, endpoint, direction, "runtime producer", "producer")
    },
    read_output: |world, entity, name| {
        world
            .get::<OutputPorts>(entity)
            .and_then(|outputs| outputs.get(name))
            .and_then(|port_entity| world.get::<Port>(port_entity))
            .map(|port| port.value)
    },
    read_input: |_world, _entity, _name| None,
    initial_expression: None,

    read_slot: Some(|world, entity, slot| {
        let port_entity = world
            .get::<OutputPorts>(entity)?
            .ports
            .get_slot(slot)
            .copied()?;
        world.get::<Port>(port_entity).map(|port| port.value)
    }),
    read_input_slot: None,
    write_slot: None,
};

fn output_ports_topology_key(outputs: &OutputPorts) -> u64 {
    port_entity_map_key(outputs.ports.iter()) ^ outputs.ports.topology_key().rotate_left(29)
}

fn port_surface_topology_key(surface: &PortSurface) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut ports = surface.ports.iter().collect::<Vec<_>>();
    ports.sort_by(|left, right| left.0.cmp(right.0));
    for (name, port) in ports {
        name.hash(&mut hasher);
        port.direction.hash(&mut hasher);
        port.endpoint.hash(&mut hasher);
    }
    hasher.finish() ^ surface.ports.topology_key().rotate_left(29)
}

/// USD-authored component ports backed by child scalar [`Port`] endpoints.
const PORT_SURFACE_BACKEND: PortBackend = PortBackend {
    list_entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, (With<PortSurface>, With<lunco_port_core::PortSurfaceReady>)>()
                .iter(world),
        );
    },
    topology_key: |world, entity| {
        world
            .get::<PortSurface>(entity)
            .map(|surface| {
                port_surface_topology_key(surface)
                    ^ endpoint_contracts_key(
                        world,
                        surface
                            .ports
                            .iter()
                            .map(|(name, port)| (name, port.endpoint)),
                    )
            })
            .unwrap_or(0)
    },
    declare_ports: |world, entity, out| {
        let Some(surface) = world.get::<PortSurface>(entity) else {
            return;
        };
        if let Some(name) = out.requested_name() {
            if let Some(authored) = surface.ports.get(name)
                && world.get::<Port>(authored.endpoint).is_some()
            {
                out.declare(name, authored.direction, surface.ports.resolve_slot(name));
            }
            return;
        }
        let mut ports = surface.ports.iter().collect::<Vec<_>>();
        ports.sort_by(|left, right| left.0.cmp(right.0));
        for (name, authored) in ports {
            if world.get::<Port>(authored.endpoint).is_some() {
                out.declare(name, authored.direction, surface.ports.resolve_slot(name));
            }
        }
    },
    metadata: |world, entity, _name, direction, slot| {
        let endpoint = world
            .get::<PortSurface>(entity)
            .and_then(|surface| {
                surface
                    .ports
                    .get_slot(slot.expect("component port declarations supply a slot"))
            })
            .map(|port| port.endpoint)
            .expect("metadata requires a declared component port");
        scalar_endpoint_metadata(
            world,
            endpoint,
            direction,
            "USD component",
            match direction {
                PortDirection::In => "connected input",
                PortDirection::Out => "component state",
                PortDirection::InOut => "component / connection",
            },
        )
    },
    read_output: |world, entity, name| {
        let authored = world.get::<PortSurface>(entity)?.ports.get(name)?;
        if !matches!(
            authored.direction,
            PortDirection::Out | PortDirection::InOut
        ) {
            return None;
        }
        world
            .get::<Port>(authored.endpoint)
            .map(|endpoint| endpoint.value)
    },
    read_input: |world, entity, name| {
        let authored = world.get::<PortSurface>(entity)?.ports.get(name)?;
        if !matches!(authored.direction, PortDirection::In | PortDirection::InOut) {
            return None;
        }
        world
            .get::<Port>(authored.endpoint)
            .map(|endpoint| endpoint.value)
    },
    initial_expression: None,

    read_slot: Some(|world, entity, slot| {
        let authored = world.get::<PortSurface>(entity)?.ports.get_slot(slot)?;
        if !matches!(
            authored.direction,
            PortDirection::Out | PortDirection::InOut
        ) {
            return None;
        }
        world
            .get::<Port>(authored.endpoint)
            .map(|endpoint| endpoint.value)
    }),
    read_input_slot: Some(|world, entity, slot| {
        let authored = world.get::<PortSurface>(entity)?.ports.get_slot(slot)?;
        if !matches!(authored.direction, PortDirection::In | PortDirection::InOut) {
            return None;
        }
        world
            .get::<Port>(authored.endpoint)
            .map(|endpoint| endpoint.value)
    }),
    write_slot: Some(|world, entity, slot, value| {
        let authored = world
            .get::<PortSurface>(entity)
            .and_then(|surface| surface.ports.get_slot(slot))
            .copied()
            .expect("prepared authored surface slot remains live through commit");
        assert!(
            matches!(authored.direction, PortDirection::In | PortDirection::InOut),
            "prepared authored surface slot remains an input through commit"
        );
        write_port_value(world, authored.endpoint, value);
    }),
};

/// Return the identity of a connection's endpoints and port directions.
///
/// The affine transform is intentionally excluded: changing `scale` or
/// `offset` changes propagation values, not the connection topology or the
/// port candidate surface. Endpoint/name/direction edits are structural and
/// must reopen the durable port projection gate even when the component stays
/// on the same entity.
fn connection_topology_key(connection: &SimConnection) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    connection.start_element.hash(&mut hasher);
    connection.start_connector.hash(&mut hasher);
    connection.start_is_input.hash(&mut hasher);
    connection.end_element.hash(&mut hasher);
    connection.end_connector.hash(&mut hasher);
    hasher.finish()
}

/// Manual-authority sensor: the read-only `piloted` port is 1.0 when an owning
/// session has accepted controller input on this endpoint. Possession alone
/// leaves the intrinsic GNC active. Persistent controller holds, including a
/// released stick's neutral setpoint, retain manual authority until explicit
/// release. Authored program setpoints never select manual flight.
/// Session ownership and RBAC continue to arbitrate which session may write.
const PILOTED_BACKEND: PortBackend = PortBackend {
    list_entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<InputPorts>>()
                .iter(world),
        );
    },
    topology_key: |world, entity| u64::from(world.get::<InputPorts>(entity).is_some()),
    declare_ports: |w, e, out| {
        // `GlobalEntityId` names every composed USD prim, not just a vehicle.
        // The `InputPorts` surface is the architecture's already-authoritative
        // command and possession boundary (see `lunco_port_core::InputPorts`).
        // `ControlBinding` is merely an input-device adapter and `OutputPorts`
        // are mechanical output plumbing, so neither defines this port's owner.
        // Never manufacture `piloted` on meshes, joints, sensors, or arbitrary
        // Modelica children merely because they happen to have a stable id.
        if w.get::<InputPorts>(e).is_some() {
            out.declare("piloted", PortDirection::Out, Some(0));
        }
    },
    metadata: |_world, _entity, _name, direction, _slot| {
        PortMetadata::scalar(
            direction,
            None,
            Some(0.0),
            Some(1.0),
            "session registry and controller holds",
            "manual authority",
            false,
            None,
        )
    },
    read_output: |w, e, n| (n == "piloted").then(|| piloted_value(w, e)),
    read_input: |_, _, _| None,
    initial_expression: None,

    read_slot: Some(|world, entity, slot| (slot == 0).then(|| piloted_value(world, entity))),
    read_input_slot: None,
    write_slot: None,
};

/// 1.0 iff a session owns this endpoint and has accepted controller inputs.
fn piloted_value(w: &World, e: Entity) -> f64 {
    let Some(gid) = w.get::<lunco_core::GlobalEntityId>(e).map(|g| g.get()) else {
        return 0.0;
    };
    let owned = w
        .get_resource::<lunco_core_session::SessionRegistry>()
        .is_some_and(|r| r.owner_of(gid).is_some());
    let commanded = w
        .get_resource::<lunco_cosim_core::PortHolds>()
        .is_some_and(|holds| holds.has_control(e));
    if owned && commanded { 1.0 } else { 0.0 }
}

/// Detect in-place changes to the map-backed port owners without sampling every
/// owner. Bevy's change filter identifies the small set of components touched by
/// a producer; the structural key then ignores their live values. This is the
/// durable check for map-backed surfaces, while component add/remove observers
/// cover candidate membership and foreign Avian components.
pub(crate) fn check_port_owner_structure(
    input_ports: Query<(Entity, &InputPorts), Changed<InputPorts>>,
    scalar_contracts: Query<
        (Entity, &lunco_port_core::ScalarPortContracts),
        (With<Port>, Changed<lunco_port_core::ScalarPortContracts>),
    >,
    components: Query<
        (
            Entity,
            Ref<SimComponent>,
            Option<Ref<DeclaredOutputPorts>>,
            Option<Ref<lunco_port_core::ScalarPortContracts>>,
        ),
        Or<(
            Changed<SimComponent>,
            Changed<DeclaredOutputPorts>,
            Changed<lunco_port_core::ScalarPortContracts>,
        )>,
    >,
    output_ports: Query<(Entity, &OutputPorts), Changed<OutputPorts>>,
    port_surfaces: Query<(Entity, &PortSurface), Changed<PortSurface>>,
    mut state: ResMut<PortTopologyState>,
    mut revision: ResMut<PortTopologyRevision>,
) {
    for (entity, contracts) in &scalar_contracts {
        if state.changed::<lunco_port_core::ScalarPortContracts>(entity, contracts.topology_key()) {
            revision.bump();
        }
    }
    for (entity, inputs) in &input_ports {
        if state.changed::<InputPorts>(entity, inputs.values.topology_key()) {
            revision.bump();
        }
    }
    for (entity, component, declared, signal_layout) in &components {
        // A newly admitted participant can carry declarations edited while it
        // had no SimComponent. Refresh those facts even if their own change
        // tick predates this system's last run.
        let admitted = component.is_added();
        let declared_key = declared.as_ref().map_or(0, |ports| ports.topology_key());
        let (signal_contract, signal_contract_changed) =
            signal_layout.as_ref().map_or((None, false), |layout| {
                let (key, changed) = state
                    .observe_if_changed::<lunco_port_core::ScalarPortContracts>(
                        entity,
                        admitted || layout.is_changed(),
                        || layout.topology_key(),
                    );
                (Some(key), changed)
            });
        let component_changed = state.changed::<SimComponent>(
            entity,
            sim_component_topology_key(&component, declared_key, signal_contract),
        );
        if component_changed || signal_contract_changed {
            revision.bump();
        }
    }
    for (entity, outputs) in &output_ports {
        if state.changed::<OutputPorts>(entity, output_ports_topology_key(outputs)) {
            revision.bump();
        }
    }
    for (entity, surface) in &port_surfaces {
        if state.changed::<PortSurface>(entity, port_surface_topology_key(surface)) {
            revision.bump();
        }
    }
}

/// Detect in-place edits to authored connection endpoints. Add/remove
/// observers cover connection membership; this check covers rewiring a
/// `SimConnection` component without replacing it. Affine value changes are
/// deliberately excluded because they do not change topology.
pub(crate) fn check_connection_structure(
    changed: Query<(Entity, &SimConnection), Changed<SimConnection>>,
    mut state: ResMut<PortTopologyState>,
    mut revision: ResMut<PortTopologyRevision>,
) {
    for (entity, connection) in &changed {
        if state.changed::<SimConnection>(entity, connection_topology_key(connection)) {
            revision.bump();
        }
    }
}

/// Install the lifecycle observers owned by the built-in cosimulation port
/// providers.
///
/// Candidate membership is a component-lifecycle fact. In-place declarations
/// are handled by the two structural checks registered by [`CoSimPlugin`]; the
/// observers here only cover add/remove transitions. The Avian provider is
/// composed from [`AvianGroup`] declarations, each of which installs its own
/// component watchers and any value-to-membership check it requires.
pub(crate) fn register_builtin_port_topology(app: &mut App) {
    if !app.is_plugin_added::<lunco_port_core::ScalarPortContractsPlugin>() {
        app.add_plugins(lunco_port_core::ScalarPortContractsPlugin);
    }
    app.add_observer(lunco_port_core::ports::bump_port_topology_on_add::<InputPorts>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<InputPorts>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<OutputPorts>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<OutputPorts>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<PortSurface>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<PortSurface>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<Port>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<Port>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<SimComponent>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<SimComponent>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<DeclaredOutputPorts>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<DeclaredOutputPorts>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<SimConnection>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<SimConnection>);
    register_avian_port_topology(app);
}

/// Register the cosim engine's builtin port backends into `registry`, in
/// resolution-precedence order: Modelica/FMU `SimComponent`, avian state, then the
/// single-value hardware [`Port`]. Called from [`crate::CoSimPlugin`]. Other
/// crates (for example a script-defined component) register their own
/// backends after these.
#[derive(Resource, Clone, Copy)]
pub struct ParticipantPortBackend(pub lunco_port_core::ports::PortBackendId);

/// Native backend identity used by command admission after owner resolution.
#[derive(Resource, Clone, Copy)]
pub struct AvianPortBackend(pub lunco_port_core::ports::PortBackendId);

pub fn register_builtin_port_backends(
    registry: &mut PortRegistry,
) -> (ParticipantPortBackend, AvianPortBackend) {
    let participant = ParticipantPortBackend(registry.register(SIMCOMPONENT_BACKEND));
    let avian = AvianPortBackend(registry.register(AVIAN_BACKEND));
    registry.register(PORT_BACKEND);
    registry.register(PORT_SURFACE_BACKEND);
    registry.register(OUTPUT_PORTS_BACKEND);
    registry.register(PILOTED_BACKEND);
    (participant, avian)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_engineering_values::{Dimension, Unit, UnitReference};

    #[test]
    fn connection_transform_uses_winning_metadata_before_authored_affine_terms() {
        use lunco_port_core::{ScalarPortContract, ScalarPortContracts};
        let mut world = World::new();
        let contracts = |unit| {
            ScalarPortContracts::new([(
                "signal".into(),
                ScalarPortContract {
                    unit,
                    ..Default::default()
                },
            )])
            .unwrap()
        };
        let source_unit = Unit::new("source", Dimension::LENGTH, 0.01, 10.0).unwrap();
        let target_unit = Unit::new("target", Dimension::LENGTH, 1.0, 2.0).unwrap();
        let mut source = SimComponent::default();
        source.outputs.insert("signal".into(), 100.0);
        let mut target = SimComponent::default();
        target.inputs.insert("signal".into(), 0.0);
        let source = world
            .spawn((
                source,
                contracts(Some(UnitReference::resolved(source_unit))),
            ))
            .id();
        let target = world
            .spawn((
                target,
                contracts(Some(UnitReference::resolved(target_unit))),
            ))
            .id();
        let mut registry = PortRegistry::default();
        register_builtin_port_backends(&mut registry);
        let wire = SimConnection {
            start_element: source,
            start_connector: "signal".into(),
            end_element: target,
            end_connector: "signal".into(),
            scale: 2.0,
            offset: -1.0,
            ..Default::default()
        };
        let (scale, offset) = wire.resolved_transform(&registry, &world).unwrap();
        assert_eq!((scale, offset), (0.02, 15.0));
        assert_eq!(100.0 * scale + offset, 17.0);

        world
            .entity_mut(target)
            .insert(contracts(Some(UnitReference::resolved(Unit::coherent_si(
                Dimension([0, 1, 0, 0, 0, 0, 0]),
            )))));
        assert!(
            wire.resolved_transform(&registry, &world)
                .unwrap_err()
                .contains("incompatible units")
        );
        // An unresolved unit carries identity, not a guessed conversion factor.
        world
            .entity_mut(target)
            .insert(contracts(Some(UnitReference::new("target", None).unwrap())));
        assert_eq!(
            wire.resolved_transform(&registry, &world).unwrap(),
            (2.0, -1.0)
        );
    }

    #[test]
    fn scalar_surface_aliases_share_units_bounds_and_frame_validation() {
        use lunco_port_core::{PORT_NAME, ScalarPortContract};
        let mut world = World::new();
        let endpoint = |world: &mut World, unit: EngineUnit, frame: &str| {
            world
                .spawn(
                    Port::with_contract(
                        0.0,
                        ScalarPortContract {
                            unit: Some(unit.reference()),
                            min: Some(-10.0),
                            max: Some(10.0),
                            frame: Some(CoordinateFrameId::new(frame).unwrap()),
                        },
                    )
                    .unwrap(),
                )
                .id()
        };
        let first = endpoint(&mut world, EngineUnit::NewtonMeter, "first-axis");
        let second = endpoint(&mut world, EngineUnit::NewtonMeter, "second-axis");
        let source = world
            .spawn((OutputPorts::new(std::collections::HashMap::from([(
                "effort".to_owned(),
                first,
            )])),))
            .id();
        let target = world
            .spawn((
                PortSurface::new(std::collections::HashMap::from([(
                    "effort".to_owned(),
                    lunco_port_core::PortSurfacePort::new(second, PortDirection::In),
                )])),
                lunco_port_core::PortSurfaceReady,
            ))
            .id();
        let mut registry = PortRegistry::default();
        register_builtin_port_backends(&mut registry);
        let direct = registry
            .input_port_metadata(&world, second, PORT_NAME)
            .unwrap();
        let alias = registry
            .input_port_metadata(&world, target, "effort")
            .unwrap();
        assert_eq!(alias.unit, direct.unit);
        assert_eq!(alias.frame, direct.frame);
        assert_eq!(alias.min, direct.min);
        assert_eq!(alias.max, direct.max);
        assert!(alias.validate(11.0).is_err());
        let wire = SimConnection {
            start_element: source,
            start_connector: "effort".into(),
            end_element: target,
            end_connector: "effort".into(),
            ..default()
        };
        assert!(
            wire.resolved_transform(&registry, &world)
                .unwrap_err()
                .contains("coordinate frames differ")
        );
        world
            .get_mut::<lunco_port_core::ScalarPortContracts>(second)
            .unwrap()
            .set(
                PORT_NAME.to_owned(),
                ScalarPortContract {
                    unit: Some(EngineUnit::Newton.reference()),
                    ..default()
                },
            )
            .unwrap();
        assert!(
            wire.resolved_transform(&registry, &world)
                .unwrap_err()
                .contains("unit conversion")
        );
    }

    #[test]
    fn model_output_availability_preserves_independent_native_ports() {
        let mut world = World::new();
        world.init_resource::<PortTopologyRevision>();
        let value = f64::from_bits(0x3ff0_0000_0000_0001);
        let entity = world
            .spawn((
                avian3d::prelude::RigidBody::Kinematic,
                avian3d::prelude::Position(bevy::math::DVec3::new(17.0, 2.0, 3.0)),
                SimComponent {
                    outputs: std::collections::HashMap::from([("model_output".into(), value)])
                        .into(),
                    ..Default::default()
                },
            ))
            .id();
        let mut registry = PortRegistry::default();
        register_builtin_port_backends(&mut registry);
        let slot = registry
            .resolve_output(&world, entity, "model_output")
            .unwrap();
        for status in [
            SimStatus::Idle,
            SimStatus::Running,
            SimStatus::Paused,
            SimStatus::Compiling,
            SimStatus::Error("failed session".into()),
        ] {
            let published = !matches!(status, SimStatus::Compiling | SimStatus::Error(_));
            world.get_mut::<SimComponent>(entity).unwrap().status = status;
            assert_eq!(
                registry.read_output_port(&world, entity, "model_output"),
                published.then_some(value)
            );
            assert_eq!(
                registry.read_resolved(&world, entity, &slot),
                published.then_some(value)
            );
            assert_eq!(
                registry.read_output_port(&world, entity, "position_x"),
                Some(17.0)
            );
        }
    }

    /// Measures atomic resolved writes with live units, frame and bounds.
    #[test]
    #[ignore = "manual resolved-write performance measurement"]
    fn resolved_surface_write_benchmark() {
        let mut world = World::new();
        world.init_resource::<PortTopologyRevision>();
        let mut registry = PortRegistry::default();
        register_builtin_port_backends(&mut registry);
        let mut targets = Vec::new();
        for _ in 0..128 {
            let endpoint = world
                .spawn(
                    Port::with_contract(
                        0.0,
                        lunco_port_core::ScalarPortContract {
                            unit: Some(EngineUnit::Newton.reference()),
                            min: Some(0.0),
                            max: Some(6000.0),
                            frame: Some(CoordinateFrameId::new("benchmark/body").unwrap()),
                        },
                    )
                    .unwrap(),
                )
                .id();
            let surface = world
                .spawn(PortSurface::new(std::collections::HashMap::from([(
                    "command".into(),
                    lunco_port_core::PortSurfacePort::new(endpoint, PortDirection::In),
                )])))
                .id();
            let resolved = registry.resolve_input(&world, surface, "command").unwrap();
            targets.push((surface, endpoint, resolved));
        }
        let mut buffer = lunco_port_core::ports::InputWriteBuffer::default();
        let began = std::time::Instant::now();
        for tick in 1..=6000 {
            let value = f64::from(tick);
            registry
                .input_transaction(&mut world, &mut buffer, |transaction| {
                    for (surface, _, resolved) in &targets {
                        transaction.stage_resolved(*surface, resolved, value)?;
                    }
                    Ok::<_, lunco_port_core::ports::PortWriteError>(())
                })
                .unwrap();
        }
        let elapsed = began.elapsed();
        for (_, endpoint, _) in targets {
            assert_eq!(
                world.get::<Port>(endpoint).unwrap().value.to_bits(),
                6000.0f64.to_bits()
            );
        }
        println!(
            "RESOLVED_WRITE_BENCH elapsed_ns={} writes=768000 final_bits={:016x}",
            elapsed.as_nanos(),
            6000.0f64.to_bits()
        );
    }

    #[test]
    fn named_avian_candidates_follow_table_order_and_live_membership() {
        let mut world = World::new();
        let entity = world
            .spawn((
                avian3d::prelude::RigidBody::Dynamic,
                lunco_core::Mobility::Kinematic,
            ))
            .id();
        let mut declarations = Vec::new();
        avian_list(
            &world,
            entity,
            &mut PortDeclarationQuery::all(&mut declarations),
        );
        for declaration in declarations {
            if matches!(
                declaration.direction,
                PortDirection::In | PortDirection::InOut
            ) {
                let slot = avian_resolve_input(&world, entity, &declaration.name)
                    .expect("full inspection and named input admission share the table");
                let port = avian_decode(slot).unwrap();
                assert_eq!(port.name, declaration.name);
                assert!(matches!(port.dir, PortDirection::In | PortDirection::InOut));
            }
            if matches!(
                declaration.direction,
                PortDirection::Out | PortDirection::InOut
            ) {
                let slot = avian_resolve_output(&world, entity, &declaration.name)
                    .expect("full inspection and named output admission share the table");
                let port = avian_decode(slot).unwrap();
                assert_eq!(port.name, declaration.name);
                assert!(matches!(
                    port.dir,
                    PortDirection::Out | PortDirection::InOut
                ));
            }
        }
        for (group_index, group) in AVIAN.iter().enumerate() {
            for (port_index, port) in group.ports.iter().enumerate() {
                let candidates = &AVIAN_NAMED_SLOTS[port.name];
                assert!(candidates.windows(2).all(|pair| pair[0] < pair[1]));
                assert!(candidates.contains(&avian_slot(group_index, port_index)));
            }
        }
        assert!(avian_resolve_input(&world, entity, "position_x").is_some());
        world.entity_mut(entity).remove::<lunco_core::Mobility>();
        assert!(avian_resolve_input(&world, entity, "position_x").is_none());
        assert!(avian_resolve_output(&world, entity, "position_x").is_some());
        world
            .entity_mut(entity)
            .remove::<avian3d::prelude::RigidBody>();
        assert!(avian_resolve_output(&world, entity, "position_x").is_none());
        world
            .entity_mut(entity)
            .insert(lunco_core::Mobility::Kinematic);
        assert!(avian_resolve_input(&world, entity, "position_x").is_some());
        assert!(avian_resolve_input(&world, entity, "__unknown_port__").is_none());
    }

    #[test]
    fn cached_structural_publication_tracks_units_declarations_and_readmission() {
        use lunco_engineering_values::UnitReference;
        use lunco_port_core::{ScalarPortContract, ScalarPortContracts};
        let contract = |unit| ScalarPortContract {
            unit: Some(UnitReference::identified(unit).unwrap()),
            ..Default::default()
        };

        let mut app = App::new();
        app.init_resource::<PortTopologyState>()
            .init_resource::<PortTopologyRevision>()
            .add_systems(Update, check_port_owner_structure);
        register_builtin_port_topology(&mut app);
        let mut component = SimComponent::default();
        component.outputs.insert("signal".into(), 1.0);
        let layout = ScalarPortContracts::new([("signal".into(), contract("V"))]).unwrap();
        let entity = app
            .world_mut()
            .spawn((
                component.clone(),
                layout,
                DeclaredOutputPorts::new(["pending".into()].into()),
            ))
            .id();
        app.update();
        let revision = |app: &App| app.world().resource::<PortTopologyRevision>().0;
        let seeded = revision(&app);

        app.world_mut()
            .get_mut::<SimComponent>(entity)
            .unwrap()
            .outputs
            .set("signal", 2.0);
        app.update();
        assert_eq!(revision(&app), seeded);
        let live_key = (SIMCOMPONENT_BACKEND.topology_key)(app.world(), entity);
        app.world_mut()
            .get_mut::<ScalarPortContracts>(entity)
            .unwrap()
            .set("signal".into(), contract("m"))
            .unwrap();
        assert_ne!(
            (SIMCOMPONENT_BACKEND.topology_key)(app.world(), entity),
            live_key
        );
        app.update();
        assert_eq!(revision(&app), seeded + 1);

        let mut registry = PortRegistry::default();
        register_builtin_port_backends(&mut registry);
        let resolved = registry
            .resolve_output(app.world(), entity, "signal")
            .unwrap();
        assert_eq!(
            registry.read_resolved(app.world(), entity, &resolved),
            Some(2.0)
        );
        *app.world_mut()
            .get_mut::<DeclaredOutputPorts>(entity)
            .unwrap() = DeclaredOutputPorts::new(["replacement".into()].into());
        assert_eq!(revision(&app), seeded + 1);
        assert_eq!(
            registry.read_resolved(app.world(), entity, &resolved),
            None,
            "declaration replacement invalidates a lease before scheduled revision publication"
        );
        app.update();
        assert_eq!(revision(&app), seeded + 2);
        app.world_mut()
            .get_mut::<SimComponent>(entity)
            .unwrap()
            .outputs
            .insert("new".into(), 3.0);
        app.update();
        assert_eq!(revision(&app), seeded + 3);

        // Edits outside the participant scope precede its new admission tick.
        app.world_mut().entity_mut(entity).remove::<SimComponent>();
        app.world_mut()
            .get_mut::<ScalarPortContracts>(entity)
            .unwrap()
            .set("signal".into(), contract("A"))
            .unwrap();
        *app.world_mut()
            .get_mut::<DeclaredOutputPorts>(entity)
            .unwrap() = DeclaredOutputPorts::new(["readmitted".into()].into());
        app.update();
        app.world_mut().entity_mut(entity).insert(component);
        app.update();
        let layout_key = app
            .world()
            .get::<ScalarPortContracts>(entity)
            .unwrap()
            .topology_key();
        let declared_key = lunco_port_core::ports::port_name_set_key(
            app.world()
                .get::<DeclaredOutputPorts>(entity)
                .unwrap()
                .names()
                .iter(),
        );
        let cached = app
            .world_mut()
            .resource_mut::<PortTopologyState>()
            .observe_if_changed::<SimComponent>(entity, false, || unreachable!())
            .0;
        assert_eq!(
            cached,
            sim_component_topology_key(
                app.world().get::<SimComponent>(entity).unwrap(),
                declared_key,
                Some(layout_key)
            )
        );

        app.world_mut()
            .entity_mut(entity)
            .remove::<ScalarPortContracts>();
        let after_removal = revision(&app);
        app.world_mut()
            .entity_mut(entity)
            .insert(ScalarPortContracts::default());
        app.update();
        assert!(revision(&app) > after_removal);
        let cached_layout = app
            .world_mut()
            .resource_mut::<PortTopologyState>()
            .observe_if_changed::<ScalarPortContracts>(entity, false, || unreachable!())
            .0;
        assert_eq!(
            cached_layout,
            app.world()
                .get::<ScalarPortContracts>(entity)
                .unwrap()
                .topology_key()
        );
        // A source revision can keep the unit spelling while changing its
        // conversion or limits. Cached handles must observe that full contract.
        let resolved = |scale, angle, relative, min| ScalarPortContract {
            unit: Some(UnitReference::resolved(
                lunco_engineering_values::Unit::new(
                    "declared-unit",
                    lunco_engineering_values::Dimension::NONE,
                    scale,
                    0.0,
                )
                .unwrap()
                .with_angle_power(angle)
                .with_relative_quantity(relative),
            )),
            min,
            ..Default::default()
        };
        let mut contracts =
            ScalarPortContracts::new([("signal".into(), resolved(1.0, 0, false, None))]).unwrap();
        for contract in [
            resolved(2.0, 0, false, None),
            resolved(2.0, 1, false, None),
            resolved(2.0, 1, true, None),
            resolved(2.0, 1, true, Some(0.0)),
        ] {
            let previous = contracts.topology_key();
            contracts.set("signal".into(), contract.clone()).unwrap();
            assert_ne!(contracts.topology_key(), previous);
            let admitted = contracts.topology_key();
            contracts.set("signal".into(), contract).unwrap();
            assert_eq!(contracts.topology_key(), admitted);
        }
        let invalid = ScalarPortContract {
            min: Some(2.0),
            max: Some(1.0),
            ..Default::default()
        };
        let admitted = contracts.clone();
        assert!(contracts.set("signal".into(), invalid).is_err());
        assert_eq!(contracts, admitted);
    }

    #[test]
    fn joint_port_bounds_translate_only_native_unbounded_sentinels() {
        assert_eq!(joint_port_bounds(-0.7, 1.2), (Some(-0.7), Some(1.2)));
        assert_eq!(
            joint_port_bounds(f64::NEG_INFINITY, f64::INFINITY),
            (None, None)
        );
        assert_eq!(joint_port_bounds(f64::NEG_INFINITY, 1.2), (None, Some(1.2)));
        assert_eq!(joint_port_bounds(-0.7, f64::INFINITY), (Some(-0.7), None));
        let (min, max) = joint_port_bounds(f64::INFINITY, f64::NEG_INFINITY);
        assert_eq!(min, Some(f64::INFINITY));
        assert_eq!(max, Some(f64::NEG_INFINITY));
        let (min, max) = joint_port_bounds(f64::NAN, f64::NAN);
        assert!(min.unwrap().is_nan());
        assert!(max.unwrap().is_nan());
    }

    #[test]
    fn piloted_is_exposed_only_at_a_control_boundary() {
        let mut world = World::new();
        let mesh = world.spawn(lunco_core::GlobalEntityId::from_raw(1)).id();
        let vessel = world
            .spawn((
                lunco_core::GlobalEntityId::from_raw(2),
                InputPorts::new(&["throttle"]),
            ))
            .id();
        let mut ports = PortRegistry::default();
        register_builtin_port_backends(&mut ports);

        assert!(
            ports
                .entity_port_owners(&world, mesh)
                .iter()
                .all(|port| port.name != "piloted")
        );
        assert!(
            ports
                .entity_port_owners(&world, vessel)
                .iter()
                .any(|port| port.name == "piloted")
        );
    }

    #[test]
    fn a_body_awaiting_its_start_state_offers_no_initial_sample() {
        use lunco_port_core::ports::PortInitialSource;
        let initial = AVIAN_BACKEND
            .initial_expression
            .expect("the body backend states where its initial values come from");
        let mut world = World::new();
        let body = world.spawn(lunco_core::PhysicsStatePending).id();
        // Held kinematic, the body's velocity reads the loader's zero.
        assert!(matches!(
            initial(&world, body, "velocity_x", PortDirection::Out),
            Ok(PortInitialSource::Pending)
        ));
        world
            .entity_mut(body)
            .remove::<lunco_core::PhysicsStatePending>();
        assert!(matches!(
            initial(&world, body, "velocity_x", PortDirection::Out),
            Ok(PortInitialSource::Sample)
        ));
    }

    #[test]
    fn runtime_outputs_are_read_only_and_visible_on_their_producer() {
        let mut world = World::new();
        let port = world.spawn(Port { value: 0.75 }).id();
        let producer = world
            .spawn(OutputPorts::new(std::collections::HashMap::from([(
                "drive_left".into(),
                port,
            )])))
            .id();
        let mut registry = PortRegistry::default();
        register_builtin_port_backends(&mut registry);

        assert_eq!(
            registry.read_output_port(&world, producer, "drive_left"),
            Some(0.75)
        );
        assert_eq!(
            registry
                .entity_port_infos(&world, producer)
                .into_iter()
                .find(|port| port.name == "drive_left")
                .map(|port| (port.direction, port.value)),
            Some((PortDirection::Out, Some(0.75)))
        );
        assert!(
            registry
                .write_port(&mut world, producer, "drive_left", 0.1)
                .is_err()
        );
        assert_eq!(world.get::<Port>(port).unwrap().value, 0.75);
    }

    #[test]
    fn selected_runtime_output_inspection_benchmark() {
        let mut world = World::new();
        let mut endpoints = lunco_port_core::PortMap::default();
        for index in 0..8192 {
            let endpoint = world
                .spawn(Port {
                    value: index as f64 * 0.25,
                })
                .id();
            endpoints.insert(format!("port{index:05}"), endpoint);
        }
        let producer = world.spawn(OutputPorts::new(endpoints)).id();
        let mut registry = PortRegistry::default();
        registry.register(OUTPUT_PORTS_BACKEND);
        let names = vec![
            "port08191".to_owned(),
            "missing".to_owned(),
            "port00002".to_owned(),
        ];
        let started = std::time::Instant::now();
        for _ in 0..512 {
            let rows = registry.entity_port_infos_for_names(
                std::hint::black_box(&world),
                producer,
                std::hint::black_box(&names),
            );
            assert_eq!(rows.len(), 2);
            assert_eq!(
                (rows[0].name.as_str(), rows[0].value),
                ("port00002", Some(0.5))
            );
            assert_eq!(
                (rows[1].name.as_str(), rows[1].value),
                ("port08191", Some(2047.75))
            );
        }
        println!(
            "selected_runtime_output_inspection 512_reads 8192_ports elapsed_ns={}",
            started.elapsed().as_nanos()
        );
        let endpoint = world.get::<OutputPorts>(producer).unwrap().ports["port00002"];
        world.entity_mut(endpoint).remove::<Port>();
        let rows = registry.entity_port_infos_for_names(&world, producer, &names);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "port08191");
    }

    #[test]
    fn resolved_runtime_surfaces_keep_direction_and_noop_change_detection() {
        let mut world = World::new();
        world.init_resource::<PortTopologyRevision>();
        let output = world.spawn(Port { value: 0.75 }).id();
        let producer = world
            .spawn(OutputPorts::new(std::collections::HashMap::from([(
                "drive_left".into(),
                output,
            )])))
            .id();
        let input = world.spawn(Port::default()).id();
        let surface_output = world.spawn(Port { value: 0.25 }).id();
        let surface = world
            .spawn((
                PortSurface::new(std::collections::HashMap::from([
                    (
                        "command".into(),
                        lunco_port_core::PortSurfacePort::new(input, PortDirection::In),
                    ),
                    (
                        "state".into(),
                        lunco_port_core::PortSurfacePort::new(surface_output, PortDirection::Out),
                    ),
                ])),
                lunco_port_core::PortSurfaceReady,
            ))
            .id();
        let scalar = world.spawn(Port::default()).id();
        let mut registry = PortRegistry::default();
        register_builtin_port_backends(&mut registry);

        let producer_slot = registry
            .resolve_output(&world, producer, "drive_left")
            .unwrap();
        assert_eq!(
            registry.read_resolved(&world, producer, &producer_slot),
            Some(0.75)
        );

        let output_slot = registry.resolve_output(&world, surface, "state").unwrap();
        assert_eq!(
            registry.read_resolved(&world, surface, &output_slot),
            Some(0.25)
        );
        assert!(
            registry
                .resolve_output(&world, surface, "command")
                .is_none()
        );
        let input_slot = registry.resolve_input(&world, surface, "command").unwrap();
        assert!(
            registry
                .write_resolved(&mut world, surface, &input_slot, 0.5)
                .is_ok()
        );
        assert_eq!(world.get::<Port>(input).unwrap().value, 0.5);

        let scalar_slot = registry.resolve_input(&world, scalar, PORT_NAME).unwrap();
        world.clear_trackers();
        assert!(
            registry
                .write_resolved(&mut world, scalar, &scalar_slot, 0.0)
                .is_ok()
        );
        assert!(
            !world.entity(scalar).get_ref::<Port>().unwrap().is_changed(),
            "an unchanged scalar port value must not dirty its component"
        );
        assert!(
            registry
                .write_resolved(&mut world, scalar, &scalar_slot, 1.0)
                .is_ok()
        );
        assert!(world.entity(scalar).get_ref::<Port>().unwrap().is_changed());
    }

    #[test]
    fn sim_component_input_write_reuses_declared_name_and_only_marks_changed_samples() {
        let mut world = World::new();
        world.init_resource::<PortTopologyRevision>();
        let entity = world
            .spawn(SimComponent {
                inputs: std::collections::HashMap::from([("throttle".into(), 0.5)]).into(),
                ..Default::default()
            })
            .id();
        let mut registry = PortRegistry::default();
        register_builtin_port_backends(&mut registry);

        world.clear_trackers();
        assert!(
            registry
                .write_port(&mut world, entity, "throttle", 0.5)
                .is_ok()
        );
        assert!(
            !world
                .entity(entity)
                .get_ref::<SimComponent>()
                .unwrap()
                .is_changed(),
            "writing the same sample must not invalidate SimComponent consumers"
        );

        assert!(
            registry
                .write_port(&mut world, entity, "throttle", 0.75)
                .is_ok()
        );
        assert!(
            world
                .entity(entity)
                .get_ref::<SimComponent>()
                .unwrap()
                .is_changed(),
            "a changed sample must still invalidate SimComponent consumers"
        );
        assert_eq!(
            world
                .entity(entity)
                .get::<SimComponent>()
                .unwrap()
                .inputs
                .get("throttle"),
            Some(&0.75)
        );

        world.clear_trackers();
        assert!(
            registry
                .write_port(&mut world, entity, "undeclared", 1.0)
                .is_err()
        );
    }
}
