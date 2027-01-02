//! # Surface Mobility & Traction Physics
//!
//! This crate implements the core physics models for planetary rovers and
//! surface exploration vehicles.
//!
//! ## Ground interaction realizations
//! Traditional mesh-to-mesh collision for wheels is computationally expensive
//! and prone to "snagging" on terrain geometry. The crate supports two
//! realizations behind one authored tire law: raycast wheels use an analytical
//! suspension/contact point, while jointed wheels use Avian for normal contact
//! and the revolute constraint.
//! 1. **Suspension Logic**: Raycast wheels compute normal forces from their
//!    authored spring and the measured ray stroke; jointed suspension uses the
//!    standard USD prismatic-drive projection and Avian's native solver.
//! 2. **Traction Physics**: Both realizations apply the same longitudinal and
//!    lateral tire equations; only the source of the normal load and contact
//!    point differs.
//! 3. **Numeric Stability**: The raycast realization projects a single ray to
//!    avoid wheel snagging on irregular procedural terrain.
//!
//! Motion allocation is not a Rust policy. Modelica/Rhai programs publish the
//! final drive torques and wheel headings through generic ports; this crate
//! realizes those values as wheel, suspension, tire, and brake mechanics.

use avian3d::dynamics::solver::{
    schedule::SolverSystems,
    solver_body::{SolverBodies, SolverBody, SolverBodyIndex, SolverBodyInertia},
};
use avian3d::prelude::*;
use bevy::ecs::schedule::common_conditions::any_with_component;
use bevy::math::{DMat3, DQuat, DVec3};
use bevy::prelude::*;
use lunco_core::AppSceneExt;
use lunco_core::MobilityRoot;
use lunco_physics::drive::{CoordinateDrive, integrate_coordinate_drive};
use lunco_port_core::Port;
use lunco_port_core::endpoints::BRAKE_COMMAND;
use lunco_port_core::{InputPorts, OutputPorts};
use lunco_spatial::coords::{GridPos, GridRot};
use std::borrow::Borrow;
use std::collections::HashSet;

mod jointed_tire;
mod raycast_travel;
mod sensing;
mod soil_modelica;
mod soil_tire;
pub mod support_contacts;
pub mod wheel_axle;
mod wheel_spin;
pub use jointed_tire::{JointedWheelTire, apply_jointed_tire_forces};
pub use soil_tire::{SoilSideForceCurve, SoilSurfaces, WheelForceSample};
use wheel_spin::update_wheel_spin;

/// Orient an Avian contact normal so it points from the support surface toward
/// the requested body. Avian stores manifold normals from collider 1 to
/// collider 2; every wheel-contact consumer must use this one convention.
pub fn contact_normal_for_body(
    pair: &ContactPair,
    manifold: &ContactManifold,
    body: Entity,
) -> Option<DVec3> {
    if pair.body1 == Some(body) {
        Some(-manifold.normal.as_dvec3())
    } else if pair.body2 == Some(body) {
        Some(manifold.normal.as_dvec3())
    } else {
        None
    }
}

pub mod wheel_kinematics;
use wheel_kinematics::wheel_hub_pose;

/// Child endpoints for physical loss rates, in W. The force owner publishes
/// these samples; authored thermal networks consume them through PortSurface.
/// Scene hierarchy owns endpoint retirement together with the wheel.
#[derive(Component, Clone, Copy, Debug, Reflect)]
#[reflect(Component)]
pub struct WheelHeatPorts {
    pub bearing: Entity,
    pub brake: Entity,
    /// Present only when the wheel's tire-contact owner publishes physical work.
    pub tire: Option<Entity>,
    /// Actual support contact (0 or 1), consumed by thermal contact conductance.
    pub contact: Option<Entity>,
    /// Loaded contact with fixed world support, rather than another dynamic
    /// body. Published by the collider-backed tire owner only.
    pub fixed_contact: Option<Entity>,
}

/// Manages the integration of mobility physics and control observers.
pub struct LunCoMobilityPlugin;

/// Post-step boundary after the mobility-owned wheel ray hits are current.
/// Readers of `RayHits` in `FixedPostUpdate` can order after this set.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WheelRaycastResultsSet;

fn mark_wheel_ports_causal(
    trigger: On<Add<WheelRaycast>>,
    query: Query<&WheelRaycast>,
    mut commands: Commands,
) {
    let Ok(wheel) = query.get(trigger.entity) else {
        return;
    };
    for port in [wheel.drive_port, wheel.heading_port] {
        if port != Entity::PLACEHOLDER {
            commands
                .entity(port)
                .try_insert(lunco_port_core::CausalStateSink);
        }
    }
}

/// Requests a rebuild of the owning vehicle's derived raycast support geometry.
/// USD projection and authored wheel resync stamp this marker when source
/// geometry changes; the publisher consumes it after rebuilding a complete
/// root footprint.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct RaycastSupportGeometryDirty;

fn mark_raycast_support_geometry_dirty(trigger: On<Add<WheelRaycast>>, mut commands: Commands) {
    commands
        .entity(trigger.entity)
        .try_insert(RaycastSupportGeometryDirty);
}

impl Plugin for LunCoMobilityPlugin {
    fn build(&self, app: &mut App) {
        // Expose physics-backed spatial queries (Raycast, GroundHeight) so the
        // API / MCP / rhai `query()` can sense geometry without depending on avian.
        sensing::register_physics_queries(app);
        raycast_travel::install(app);
        // Bridge avian collision / trigger-volume events onto the telemetry bus
        // so scripts can react via `on_event` instead of polling distance().
        sensing::register_collision_event_bridge(app);

        app.init_scene_resource::<DifferentialSolverOrder>()
            .add_systems(
                PhysicsSchedule,
                prepare_differential_order
                    .after(SolverSystems::PrepareSolverBodies)
                    .before(SolverSystems::PrepareJoints),
            )
            .register_type::<Suspension>()
            .register_type::<WheelRaycast>()
            .register_type::<WheelHeatPorts>()
            .register_type::<WheelForceSample>()
            .register_type::<ParkingHold>()
            .add_message::<lunco_core_session::BodyPoseCorrected>()
            .register_type::<JointedWheelTire>()
            .register_type::<TireLateralStiffnessGraph>()
            .register_type::<DifferentialCoupling>()
            .register_type::<WheelBodyMount>()
            .register_type::<RaycastMassContribution>()
            .add_observer(mark_wheel_ports_causal)
            .add_observer(mark_raycast_support_geometry_dirty)
            // A vehicle's mass must not depend on which `drivetrain` variant
            // realizes its wheels. Mass preparation must land even while
            // physics is held — a rover that spawns during a cinematic hold is
            // still the same rover.
            .add_systems(FixedUpdate, fold_raycast_wheel_mass)
            // A raycast suspension is a physics model without Avian colliders.
            // Publish its support geometry through the physics contract once the
            // USD-to-mobility projection has created the wheel entities. Terrain
            // consumes only that contract and never inspects mobility types.
            .add_systems(
                Update,
                publish_raycast_support_footprints
                    .in_set(lunco_physics::PhysicsSupportSet::Publish),
            )
            .add_systems(
                Update,
                initialize_raycast_wheel_contact_diagnostics
                    .after(publish_raycast_support_footprints),
            )
            // Raycast ownership is topology-driven. Refresh each caster's
            // exclusion set when its caster is admitted or Avian's joint graph
            // changes, so articulated suspensions ignore every collider in
            // their connected assembly rather than only the immediate parent.
            .add_systems(
                Update,
                sync_raycast_assembly_filters
                    .after(publish_raycast_support_footprints)
                    .after(initialize_raycast_wheel_contact_diagnostics),
            )
            // G5 rocker-bogie differential — separate set: it doesn't read the
            // control ports, only couples two rocker hinges. Idle unless a
            // `DifferentialCoupling` exists, so it's free for every other vehicle.
            .add_systems(
                // The differential is a substep constraint. It runs before the
                // native revolute pass so native hinge alignment and limits
                // close the same XPBD iteration.
                SubstepSchedule,
                solve_differential_gear
                    .in_set(
                        avian3d::dynamics::solver::xpbd::XpbdSolverSystems::SolveUserConstraints,
                    )
                    .run_if(any_with_component::<DifferentialCoupling>)
                    // Same live-physics gate as the wheel systems: a frozen scene
                    // must not have its linkage projected while it is mounting.
                    .run_if(lunco_physics::physics_is_live),
            )
            .add_systems(
                FixedUpdate,
                (
                    reseat_parking_holds_of_corrected_bodies,
                    apply_wheel_suspension,
                    update_raycast_support_state,
                    // HEADING, then SOLVE THE TIRE, then APPLY IT. Heading first so the
                    // contact basis is this tick's heading; the spin solve produces the
                    // patch force; `apply_wheel_drive` only hands it to the body. The
                    // previous ordering (drive → heading → spin) meant the chassis
                    // force was built from last tick's heading and from a spin it could not
                    // see, which is what forced the two independent force fudges.
                    apply_wheel_heading,
                    update_wheel_spin,
                    apply_wheel_drive,
                    publish_raycast_wheel_contact_diagnostics,
                    apply_jointed_tire_forces,
                )
                    .chain()
                    // Read the actuator `Port` AFTER wire propagation has carried this
                    // tick's command into it (same fixed tick), so actuation isn't
                    // delayed an extra tick. See `lunco_core_runtime::ControlDacSet`.
                    .after(lunco_core_runtime::ControlDacSet)
                    .run_if(
                        // Run wherever physics is live. On a pure client this used to be
                        // skipped entirely (replicated rovers are server-authoritative
                        // proxies); predict-own now lets the client locally simulate the
                        // ONE rover it possesses. We don't gate by role here — the owned
                        // rover is the only `Dynamic` chassis on a client (every other
                        // replicated body is pinned `Kinematic` by `force_kinematic_proxies`),
                        // and the per-chassis `RigidBody::Kinematic` guard inside each wheel
                        // system already skips those. So host/standalone simulate every
                        // rover (unchanged) and a client simulates only its owned one.
                        //
                        // Transient forces are consumed only by an admitted native step.
                        lunco_physics::physics_is_live,
                    ),
            );
        // Keep command-surface synchronization and braking in the generic
        // substrate. Drive allocation is an authored Modelica/Rhai network;
        // there is deliberately no Rust vehicle policy between these ports and
        // the generic cosimulation propagation pass.
        app.add_systems(
            FixedUpdate,
            (sync_input_ports, apply_vehicle_brake)
                .chain()
                .before(lunco_core_runtime::ControlDacSet),
        );

        // Collider-backed wheels publish the native contact result after the
        // completed solve. Scenario readers on the following fixed tick see
        // an explicitly dated sample, just as they do for raycast support.
        app.add_systems(
            FixedPostUpdate,
            publish_collider_wheel_support_state
                .after(PhysicsSystems::StepSimulation)
                .run_if(lunco_physics::physics_is_live),
        );

        // Keep raycast wheels' physics `Position`/`Rotation` grid-absolute so their
        // suspension rays originate in avian's frame (not the big_space render
        // frame) — the fix for "rover rests but won't drive at an elevated site".
        // Runs in the physics schedule AFTER the step (fresh chassis pose) and
        // BEFORE the spatial query casts the rays. See the fn docs.
        app.add_systems(
            FixedPostUpdate,
            sync_raycast_wheel_physics_pose
                .after(PhysicsSystems::StepSimulation)
                .before(SpatialQuerySystems),
        );
        // Avian keeps ownership of caster pose propagation and the shared
        // SpatialQuery implementation. Suspend only mobility wheel casts in
        // its serial component loop, then recast through the same query API
        // after Avian has refreshed global ray poses. Other casters stay native.
        app.add_systems(
            FixedPostUpdate,
            suppress_native_wheel_raycasts
                .after(sync_raycast_wheel_physics_pose)
                .before(SpatialQuerySystems)
                .run_if(any_with_component::<WheelRaycast>),
        )
        .add_systems(
            FixedPostUpdate,
            sweep_wheel_ground_contacts
                .after(SpatialQuerySystems)
                .in_set(WheelRaycastResultsSet)
                .run_if(any_with_component::<WheelRaycast>),
        )
        // Publish each raycast wheel's axle state from this tick's spin and
        // the rays cast against the stepped bodies, before the snapshot, and
        // pose this World's wheel parts from it.
        .add_systems(
            FixedPostUpdate,
            (wheel_axle::publish_wheel_axle, wheel_axle::pose_wheel_parts)
                .chain()
                .after(WheelRaycastResultsSet)
                .run_if(any_with_component::<WheelRaycast>),
        );
    }
}

/// Keep a raycast suspension out of its own joint-connected mechanism.
///
/// Whatever the ray still hits carries the vehicle. A joint marked
/// [`lunco_physics::PhysicsJointFastening`] ends the mechanism, so a vehicle
/// strapped to a deck stands on it with loaded springs, and releasing the strap
/// changes nothing at the wheels.
///
/// `RayCaster`'s filter is expressed in collider entities, while the Avian
/// joint graph is expressed in rigid-body entities. The projection below is
/// the one generic bridge between those two existing runtime products: first
/// resolve the carrier's connected bodies from Avian's graph, then add every
/// collider owned by one of those bodies to the caster's filter. No vehicle
/// path, name, or drivetrain variant participates in the result.
fn sync_raycast_assembly_filters(
    joints: Option<Res<avian3d::dynamics::joints::joint_graph::JointGraph>>,
    mut raycasters: Query<
        (
            &WheelBodyMount,
            &mut RayCaster,
            Option<&mut lunco_physics::PhysicsWheelRaycastFilter>,
        ),
        With<WheelRaycast>,
    >,
    colliders: Query<(Entity, Option<&ColliderOf>), With<Collider>>,
    outside_mechanism: Query<
        (),
        Or<(
            With<raycast_travel::RaycastTravelLimit>,
            With<lunco_physics::PhysicsJointFastening>,
        )>,
    >,
    filtered_pairs: Query<&lunco_physics::FilteredPairs>,
    changed_pairs: Query<(), Changed<lunco_physics::FilteredPairs>>,
    changed_colliders: Query<Entity, Or<(Added<Collider>, Changed<ColliderOf>)>>,
    removed_colliders: RemovedComponents<Collider>,
) {
    let graph_changed = joints.as_ref().is_some_and(Res::is_changed) || !changed_pairs.is_empty();
    let collider_topology_changed = !changed_colliders.is_empty() || !removed_colliders.is_empty();
    let mut shapes_by_body = None;
    for (mount, mut raycaster, mut filter_snapshot) in &mut raycasters {
        let filter_added = filter_snapshot
            .as_ref()
            .is_some_and(|filter| filter.is_added());
        if !graph_changed && !collider_topology_changed && !raycaster.is_added() && !filter_added {
            continue;
        }

        let carrier = mount.body;
        let mut members = HashSet::from([carrier]);
        let mut pending = vec![carrier];
        if let Some(joints) = joints.as_deref() {
            while let Some(body) = pending.pop() {
                for edge in joints.joints_of(body) {
                    if outside_mechanism.contains(edge.entity) {
                        continue;
                    }
                    let connected = if edge.body1 == body {
                        edge.body2
                    } else {
                        edge.body1
                    };
                    if members.insert(connected) {
                        pending.push(connected);
                    }
                }
            }
        }

        raycaster.query_filter.excluded_entities.clear();
        raycaster
            .query_filter
            .excluded_entities
            .extend(members.iter().copied());
        // The ray stands for a tyre of the carrier, so the pairs that the
        // carrier is authored not to touch hold for it too.
        let untouched = filtered_pairs
            .get(carrier)
            .into_iter()
            .flat_map(|pairs| pairs.0.iter().copied());
        // Shapes are grouped once for all wheels: terrain collision tiles come
        // and go under a moving vehicle, and each one runs this for every wheel.
        // Avian's `RigidBodyColliders` is no substitute, since it leaves out a
        // shape that was attached before it had a `GlobalTransform`.
        let shapes = shapes_by_body.get_or_insert_with(|| {
            let mut shapes = bevy::ecs::entity::EntityHashMap::<Vec<Entity>>::default();
            for (collider, owner) in &colliders {
                let body = owner.map_or(collider, |owner| owner.body);
                shapes.entry(body).or_default().push(collider);
            }
            shapes
        });
        for named in members.into_iter().chain(untouched) {
            let owned = shapes.get(&named).into_iter().flatten().copied();
            let itself = colliders.contains(named).then_some(named);
            raycaster
                .query_filter
                .excluded_entities
                .extend(owned.chain(itself));
        }

        // Keep this allocation outside FixedUpdate. The contact publisher
        // only reads the snapshot while producing its in-place sample.
        if let Some(mut filter_snapshot) = filter_snapshot.take() {
            let mut excluded_entities = raycaster
                .query_filter
                .excluded_entities
                .iter()
                .copied()
                .collect::<Vec<_>>();
            excluded_entities.sort_by_key(|entity| entity.to_bits());
            filter_snapshot.excluded_entities = excluded_entities;
            filter_snapshot.signature =
                raycast_filter_signature(&raycaster.query_filter.excluded_entities);
        }
    }
}

/// Hash the small native exclusion set without allocating. The signature is
/// order-independent because the source is a `HashSet`; the exact sorted
/// members are copied only when this value changes.
fn raycast_filter_signature<I>(excluded_entities: I) -> u64
where
    I: IntoIterator,
    I::Item: Borrow<Entity>,
{
    excluded_entities
        .into_iter()
        .fold(0u64, |signature, entity| {
            let entity = entity.borrow();
            let bits = entity.to_bits();
            let mixed = bits ^ bits.rotate_left(29) ^ 0x9e37_79b9_7f4a_7c15;
            signature.wrapping_add(mixed.rotate_left((bits & 63) as u32))
        })
}

/// Independent carrier baseline and the last admitted ordered source set.
/// Native aggregate overrides must never become their own next baseline.
#[derive(Component, Debug, Clone)]
pub struct ReducedMassState {
    baseline: avian3d::parry::mass_properties::MassProperties,
    sources: Vec<(Entity, avian3d::parry::mass_properties::MassProperties)>,
    automatic: (bool, bool, bool),
    geometry_owner: Option<lunco_physics::body_mass::BodyMassFromColliders>,
    inputs: ReducedComputedInputs,
}

/// Computed co-simulation inputs are complete body properties, independent of
/// the aggregate's native caches. A missing cache identifies that typed owner.
#[derive(Clone, Debug, Default, PartialEq)]
struct ReducedComputedInputs {
    mass: Option<ComputedMass>,
    inertia: Option<ComputedAngularInertia>,
    center: Option<ComputedCenterOfMass>,
}

impl ReducedComputedInputs {
    #[allow(clippy::too_many_arguments)]
    fn read(
        mass: Option<&Mass>,
        computed_mass: Option<&ComputedMass>,
        mass_override: bool,
        inertia: Option<&AngularInertia>,
        computed_inertia: Option<&ComputedAngularInertia>,
        inertia_override: bool,
        center: Option<&CenterOfMass>,
        computed_center: Option<&ComputedCenterOfMass>,
        center_override: bool,
    ) -> Self {
        Self {
            mass: (mass_override && mass.is_none())
                .then(|| computed_mass.copied())
                .flatten(),
            inertia: (inertia_override && inertia.is_none())
                .then(|| computed_inertia.copied())
                .flatten(),
            center: (center_override && center.is_none())
                .then(|| computed_center.copied())
                .flatten(),
        }
    }
}

/// The authored rigid body that owns a wheel realization and the wheel's pose
/// in that body's frame. USD hierarchy is allowed to contain non-body carrier
/// prims, so a wheel's direct `ChildOf` is not a physics ownership contract.
/// The USD projector resolves this once from composed body topology; mobility
/// systems consume the result without path or name rules.
#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component)]
pub struct WheelBodyMount {
    pub body: Entity,
    pub local: lunco_core::DTransform,
}

/// Mass and authored principal inertia of a physical child that is absent as a
/// rigid body in the active reduced realization. The USD projector resolves the
/// owner and body-local pose; the fold is then the same composed mass-property
/// operation as the existing wheel fold.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component)]
pub struct RaycastMassContribution {
    pub owner: Entity,
    pub order_key: lunco_physics::PhysicsOrderKey,
    pub local: lunco_core::DTransform,
    pub mass: f64,
    /// Centre of mass in the contributing prim's canonical local frame.
    pub center_of_mass: DVec3,
    pub principal: DVec3,
    /// Principal frame in the contributing prim's canonical local frame.
    pub principal_axes: DQuat,
}

/// Resolve a wheel's authored carrier chain to the vehicle's actuator owner.
///
/// A wheel can be a direct child of the vessel root or hang from an articulated
/// link such as a rocker or bogie.  The mobility systems that apply forces use
/// the immediate rigid-body carrier; mass and initial-support publication need
/// the inverse mapping so their body-local offsets can be expressed in the
/// vessel owner's frame.  The authored `ChildOf` chain is the topology source;
/// no vehicle-specific path spelling belongs here.
fn actuator_root_and_local_transform(
    wheel: Entity,
    roots: &Query<Entity, With<MobilityRoot>>,
    parents: &Query<&ChildOf>,
    transforms: &Query<&Transform>,
) -> Option<(Entity, Transform)> {
    let mut current = wheel;
    let mut chain = Vec::new();
    let mut visited = HashSet::new();

    loop {
        if roots.get(current).is_ok() {
            let mut local = Transform::IDENTITY;
            for transform in chain.iter().rev() {
                local = local.mul_transform(*transform);
            }
            return Some((current, local));
        }
        if !visited.insert(current) {
            return None;
        }
        chain.push(transforms.get(current).copied().unwrap_or_default());
        current = parents.get(current).ok()?.parent();
    }
}

/// Publish the support envelope of the raycast physics realization.
///
/// This is intentionally owned by mobility: it knows the contact model and its
/// wheel parameters. The published component is owned by `lunco-physics`, so
/// terrain, readiness, and future support consumers do not depend on rover
/// components. Collider-backed bodies need no publisher; Avian supplies their
/// support geometry through runtime collider AABBs.
fn publish_raycast_support_footprints(
    mut commands: Commands,
    roots: Query<Option<&lunco_physics::PhysicsSupportFootprint>, With<MobilityRoot>>,
    actuator_roots: Query<Entity, With<MobilityRoot>>,
    dirty_wheels: Query<Entity, With<RaycastSupportGeometryDirty>>,
    wheels: Query<(Entity, &WheelRaycast, &Suspension)>,
    parents: Query<&ChildOf>,
    transforms: Query<&Transform>,
) {
    let mut affected_roots = HashSet::new();
    let mut resolved_dirty_wheels = Vec::new();
    for wheel in &dirty_wheels {
        if let Some((root, _)) =
            actuator_root_and_local_transform(wheel, &actuator_roots, &parents, &transforms)
        {
            affected_roots.insert(root);
            resolved_dirty_wheels.push(wheel);
        }
    }
    if affected_roots.is_empty() {
        return;
    }

    let mut contacts_by_root = std::collections::HashMap::new();
    for (wheel_entity, wheel, suspension) in &wheels {
        let Some((root, local)) =
            actuator_root_and_local_transform(wheel_entity, &actuator_roots, &parents, &transforms)
        else {
            continue;
        };
        if !affected_roots.contains(&root)
            || !wheel.wheel_radius.is_finite()
            || wheel.wheel_radius <= 0.0
        {
            continue;
        }
        contacts_by_root.entry(root).or_insert_with(Vec::new).push(
            lunco_physics::PhysicsSupportContact {
                local_offset: local.translation.as_dvec3(),
                radius: wheel.wheel_radius,
                probe_origin: local.translation.as_dvec3()
                    + local.rotation.as_dquat()
                        * DVec3::Y
                        * strut_offset(suspension.rest_length, wheel.wheel_radius),
                probe_direction: local.rotation.as_dquat() * DVec3::NEG_Y,
                probe_length: suspension.rest_length,
            },
        );
    }

    for root in affected_roots {
        let Ok(existing) = roots.get(root) else {
            continue;
        };
        let mut contacts = contacts_by_root.remove(&root).unwrap_or_default();
        contacts.sort_by(|a, b| {
            a.local_offset
                .x
                .total_cmp(&b.local_offset.x)
                .then_with(|| a.local_offset.y.total_cmp(&b.local_offset.y))
                .then_with(|| a.local_offset.z.total_cmp(&b.local_offset.z))
                .then_with(|| a.radius.total_cmp(&b.radius))
                .then_with(|| a.probe_origin.x.total_cmp(&b.probe_origin.x))
                .then_with(|| a.probe_origin.y.total_cmp(&b.probe_origin.y))
                .then_with(|| a.probe_origin.z.total_cmp(&b.probe_origin.z))
                .then_with(|| a.probe_direction.x.total_cmp(&b.probe_direction.x))
                .then_with(|| a.probe_direction.y.total_cmp(&b.probe_direction.y))
                .then_with(|| a.probe_direction.z.total_cmp(&b.probe_direction.z))
                .then_with(|| a.probe_length.total_cmp(&b.probe_length))
        });

        if contacts.is_empty() {
            if existing.is_some() {
                commands
                    .entity(root)
                    .remove::<lunco_physics::PhysicsSupportFootprint>()
                    .remove::<lunco_physics::PhysicsSupportState>();
            }
        } else {
            let footprint = lunco_physics::PhysicsSupportFootprint(contacts);
            if existing.is_none_or(|current| current != &footprint) {
                commands
                    .entity(root)
                    .try_insert((footprint, lunco_physics::PhysicsSupportState::default()));
            }
        }
    }

    for wheel in resolved_dirty_wheels {
        commands
            .entity(wheel)
            .remove::<RaycastSupportGeometryDirty>();
    }
}

/// Publish the live contact result for the raycast support footprint.
///
/// The footprint itself is authored geometry and is intentionally stable after
/// publication. Contact is a fixed-step observation of the current ray hits,
/// so it is updated separately after suspension has consumed the same hits.
/// Keeping the two values separate prevents a consumer from treating a wheel
/// probe as grounded merely because the probe exists.
fn update_raycast_support_state(
    wheels: Query<(&WheelRaycast, &Suspension, &RayHits, &WheelBodyMount)>,
    mut roots: Query<
        &mut lunco_physics::PhysicsSupportState,
        (
            With<MobilityRoot>,
            With<lunco_physics::PhysicsSupportFootprint>,
        ),
    >,
    tick: Res<lunco_core_runtime::SimTick>,
) {
    for mut state in &mut roots {
        state.active_contact_count = 0;
        state.sample_tick = tick.0;
    }

    for (_wheel, suspension, hits, mount) in &wheels {
        let grounded = hits.iter_sorted().any(|hit| {
            hit.distance.is_finite()
                && hit.normal.is_finite()
                && hit.normal.length_squared() > 1.0e-12
                && f64::from(hit.distance) < suspension.rest_length
        });
        if grounded {
            if let Ok(mut state) = roots.get_mut(mount.body) {
                state.active_contact_count = state.active_contact_count.saturating_add(1);
            }
        }
    }
}

/// Publish support for articulated collider-backed wheels through the same
/// dated contact contract as raycast suspension. The existing physics reader
/// owns sensor exclusion, collider ownership and native reactions; this
/// publisher only aggregates loaded wheels into their authored vehicle scope.
/// Physical wheels keep their real Avian geometry and need no raycast footprint.
fn publish_collider_wheel_support_state(
    world: &mut World,
    wheels: &mut QueryState<Entity, (With<WheelBodyMount>, With<RigidBody>, Without<WheelRaycast>)>,
    mut counts: Local<Vec<(Entity, u32)>>,
) {
    if !world.contains_resource::<ContactGraph>() {
        return;
    }
    let tick = world.resource::<lunco_core_runtime::SimTick>().0;
    counts.clear();
    for wheel in wheels.iter(world) {
        // WheelBodyMount owns the mechanical carrier. MobilityRoot is only
        // the aggregation scope; it never replaces the body receiving forces.
        let mut ancestor = world.get::<WheelBodyMount>(wheel).map(|mount| mount.body);
        let mut root = None;
        while let Some(entity) = ancestor {
            if world.get::<MobilityRoot>(entity).is_some() {
                root = Some(entity);
                break;
            }
            ancestor = world.get::<ChildOf>(entity).map(ChildOf::parent);
        }
        let Some(root) = root else { continue };
        let (touching, force) = lunco_physics::contact_from_world(world, wheel);
        let loaded = u32::from(touching && force.is_finite() && force > 0.0);
        if let Some((_, count)) = counts.iter_mut().find(|(entity, _)| *entity == root) {
            *count = count.saturating_add(loaded);
        } else {
            counts.push((root, loaded));
        }
    }
    for &(root, physical_count) in counts.iter() {
        // A mixed realization may already have this tick's raycast sample.
        // Only combine current evidence; never freshen a retained old sample.
        let raycast_count = if world
            .get::<lunco_physics::PhysicsSupportFootprint>(root)
            .is_some()
        {
            world
                .get::<lunco_physics::PhysicsSupportState>(root)
                .filter(|state| state.sample_tick == tick)
                .map_or(0, |state| state.active_contact_count)
        } else {
            0
        };
        world
            .entity_mut(root)
            .insert(lunco_physics::PhysicsSupportState {
                active_contact_count: physical_count.saturating_add(raycast_count),
                sample_tick: tick,
            });
    }
}

/// Allocate the per-wheel diagnostic component once after USD projection.
/// Fixed-step publication then mutates it in place, avoiding a deferred ECS
/// command and an archetype lookup for every wheel on every sample.
fn initialize_raycast_wheel_contact_diagnostics(
    mut commands: Commands,
    wheels: Query<(Entity, &WheelBodyMount), Without<lunco_physics::PhysicsWheelContact>>,
) {
    for (wheel_entity, mount) in &wheels {
        commands
            .entity(wheel_entity)
            .insert(lunco_physics::PhysicsWheelContact {
                owner: mount.body,
                contact_valid: false,
                hit_entity: None,
                distance_m: None,
                normal: DVec3::ZERO,
                normal_force_n: 0.0,
                suspension_rest_length_m: 0.0,
                suspension_compression_m: 0.0,
                tire_force: DVec3::ZERO,
                ray_hit_count: 0,
                valid_ray_hit_count: 0,
                raycast_filter_excluded_entity_count: 0,
                ray_origin: DVec3::ZERO,
                ray_direction: DVec3::ZERO,
                ray_max_distance_m: 0.0,
                sample_tick: 0,
            });
        commands
            .entity(wheel_entity)
            .insert(lunco_physics::PhysicsWheelRaycastFilter::default());
    }
}

/// Publish the effective native raycast result after suspension and tire force
/// application. This is deliberately a snapshot component in `lunco-physics`:
/// scene queries can expose it without coupling to this mobility realization,
/// and a future wheel implementation can publish the same evidence contract.
fn publish_raycast_wheel_contact_diagnostics(
    mut wheels: Query<(
        &WheelRaycast,
        &Suspension,
        &RayHits,
        &WheelBodyMount,
        Option<&RayCaster>,
        Option<&mut lunco_physics::PhysicsWheelRaycastFilter>,
        &mut lunco_physics::PhysicsWheelContact,
    )>,
    tick: Res<lunco_core_runtime::SimTick>,
) {
    for (wheel, suspension, hits, mount, raycaster, mut filter_snapshot, mut snapshot) in
        &mut wheels
    {
        if let (Some(raycaster), Some(mut filter_snapshot)) = (raycaster, filter_snapshot.take()) {
            let signature = raycast_filter_signature(&raycaster.query_filter.excluded_entities);
            if signature != filter_snapshot.signature
                || filter_snapshot.excluded_entities.len()
                    != raycaster.query_filter.excluded_entities.len()
            {
                let mut excluded_entities = raycaster
                    .query_filter
                    .excluded_entities
                    .iter()
                    .copied()
                    .collect::<Vec<_>>();
                excluded_entities.sort_by_key(|entity| entity.to_bits());
                filter_snapshot.excluded_entities = excluded_entities;
                filter_snapshot.signature = signature;
            }
        }
        let selected = hits.0.iter().filter(|hit| {
            hit.distance.is_finite()
                && hit.normal.is_finite()
                && hit.normal.length_squared() > 1.0e-12
        });
        let hit = selected.min_by(|left, right| {
            left.distance
                .partial_cmp(&right.distance)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let (hit_entity, distance_m, normal, contact_valid) = match hit {
            Some(hit) => (
                Some(hit.entity),
                Some(f64::from(hit.distance)),
                hit.normal.as_dvec3(),
                f64::from(hit.distance) < suspension.rest_length,
            ),
            None => (None, None, DVec3::ZERO, false),
        };
        let compression = distance_m
            .filter(|distance| *distance < suspension.rest_length)
            .map(|distance| (suspension.rest_length - distance).max(0.0))
            .unwrap_or(0.0);
        let valid_ray_hit_count = hits
            .0
            .iter()
            .filter(|hit| {
                hit.distance.is_finite()
                    && hit.normal.is_finite()
                    && hit.normal.length_squared() > 1.0e-12
            })
            .count() as u32;
        snapshot.owner = mount.body;
        snapshot.contact_valid = contact_valid;
        snapshot.hit_entity = hit_entity;
        snapshot.distance_m = distance_m;
        snapshot.normal = normal;
        snapshot.normal_force_n = wheel.last_normal_force;
        snapshot.suspension_rest_length_m = suspension.rest_length;
        snapshot.suspension_compression_m = compression;
        snapshot.tire_force = wheel.tire_force;
        snapshot.ray_hit_count = hits.0.len() as u32;
        snapshot.valid_ray_hit_count = valid_ray_hit_count;
        snapshot.raycast_filter_excluded_entity_count = raycaster
            .map(|raycaster| raycaster.query_filter.excluded_entities.len() as u32)
            .unwrap_or(0);
        snapshot.ray_origin = raycaster
            .map(|raycaster| raycaster.global_origin())
            .unwrap_or(DVec3::ZERO);
        snapshot.ray_direction = raycaster
            .map(|raycaster| raycaster.global_direction().as_dvec3())
            .unwrap_or(DVec3::ZERO);
        snapshot.ray_max_distance_m = raycaster
            .map(|raycaster| f64::from(raycaster.max_distance))
            .unwrap_or(0.0);
        snapshot.sample_tick = tick.0;
    }
}

/// Recompute reduced mass from an independent baseline when its source set changes.
///
/// Parry reduces complete body-frame tensors and centres of mass in stable
/// source order. A proxy wheel contributes its mass at the suspension mount;
/// its independent spin inertia remains owned by the wheel integrator. Other
/// physical children retain their authored COM, tensor and principal frame.
///
/// The complete native candidate is validated before any component changes.
/// Missing preparation or invalid physical data raises a runtime fault and
/// holds integration rather than publishing a partial mass-property update.
pub fn fold_raycast_wheel_mass(
    mut commands: Commands,
    q_wheels: Query<(
        Entity,
        &WheelRaycast,
        &WheelBodyMount,
        Option<&lunco_physics::PhysicsOrderKey>,
    )>,
    q_contributions: Query<(Entity, &RaycastMassContribution)>,
    changed_contributions: Query<Entity, Changed<RaycastMassContribution>>,
    changed_mounts: Query<Entity, Changed<WheelBodyMount>>,
    changed_keys: Query<Entity, Changed<lunco_physics::PhysicsOrderKey>>,
    mut removed_keys: RemovedComponents<lunco_physics::PhysicsOrderKey>,
    mut bodies: ParamSet<(
        Query<(
            Option<&Mass>,
            Option<&ComputedMass>,
            Has<NoAutoMass>,
            Option<&AngularInertia>,
            Option<&ComputedAngularInertia>,
            Has<NoAutoAngularInertia>,
            Option<&CenterOfMass>,
            Option<&ComputedCenterOfMass>,
            Has<NoAutoCenterOfMass>,
            &ReducedMassState,
            Entity,
        )>,
        Query<
            (
                Entity,
                Option<&mut Mass>,
                Option<&ComputedMass>,
                Has<NoAutoMass>,
                Option<&mut AngularInertia>,
                Has<NoAutoAngularInertia>,
                Option<&CenterOfMass>,
                Option<&ComputedCenterOfMass>,
                Option<&ComputedAngularInertia>,
                Has<NoAutoCenterOfMass>,
                Option<&ReducedMassState>,
                Option<&lunco_physics::body_mass::BodyMassFromColliders>,
            ),
            Or<(With<RigidBody>, With<Mass>, With<ComputedMass>)>,
        >,
    )>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut physics_time: Option<ResMut<Time<Physics>>>,
) {
    use avian3d::parry::{mass_properties::MassProperties, math::Pose};
    use lunco_physics::body_mass::{checked_mass_properties, native_mass_properties};

    // WheelRaycast also contains continuously updated spin/contact state.
    // Compare only its physical mass to the admitted source, so settled ticks
    // do not allocate, sort identities, or reconstruct tensors.
    let source_count = q_wheels.iter().count() + q_contributions.iter().count();
    // Only the bodies that carry a reduction, not every body of the scene.
    let reduced = bodies.p0();
    let admitted_count: usize = reduced.iter().map(|body| body.9.sources.len()).sum();
    let inputs_changed = reduced.iter().any(
        |(
            mass,
            computed_mass,
            mass_override,
            inertia,
            computed_inertia,
            inertia_override,
            center,
            computed_center,
            center_override,
            state,
            _,
        )| {
            state.inputs
                != ReducedComputedInputs::read(
                    mass,
                    computed_mass,
                    mass_override,
                    inertia,
                    computed_inertia,
                    inertia_override,
                    center,
                    computed_center,
                    center_override,
                )
        },
    );
    let keys_removed = removed_keys.read().count() != 0;
    let changed = source_count != admitted_count
        || inputs_changed
        || !changed_contributions.is_empty()
        || !changed_mounts.is_empty()
        || !changed_keys.is_empty()
        || keys_removed
        || q_wheels.iter().any(|(entity, wheel, mount, _)| {
            let Ok((.., state, _)) = reduced.get(mount.body) else {
                return true;
            };
            let Some((_, source)) = state.sources.iter().find(|(source, _)| *source == entity)
            else {
                return true;
            };
            source.inv_mass != wheel.mass.recip() || source.local_com != mount.local.translation
        });
    if !changed {
        return;
    }
    let reduced: Vec<Entity> = reduced.iter().map(|body| body.10).collect();
    let mut q_body = bodies.p1();

    let order = match lunco_physics::ordered_physics_entities(
        q_wheels
            .iter()
            .map(|(entity, _, _, key)| (entity, key))
            .chain(
                q_contributions
                    .iter()
                    .map(|(entity, contribution)| (entity, Some(&contribution.order_key))),
            ),
        "raycast wheel mass fold",
    ) {
        Ok(order) => order,
        Err(invalid) => {
            lunco_physics::report_invalid_physics_order(
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                physics_time.as_deref_mut(),
                "physics-wheel-order-invalid",
                &invalid,
            );
            return;
        }
    };
    let mut carriers = Vec::new();
    let mut pending = HashSet::new();
    let mut additions_by_carrier = std::collections::HashMap::<
        Entity,
        Vec<(Entity, Result<MassProperties, &'static str>)>,
    >::new();
    for entity in order {
        let (owner, contribution) = if let Ok((_, wheel, mount, _)) = q_wheels.get(entity) {
            if wheel.mass == 0.0 {
                pending.insert(mount.body);
                continue;
            }
            (
                mount.body,
                checked_mass_properties(
                    mount.local.translation,
                    wheel.mass,
                    DVec3::ZERO,
                    DQuat::IDENTITY,
                ),
            )
        } else if let Ok((_, contribution)) = q_contributions.get(entity) {
            let properties = checked_mass_properties(
                contribution.center_of_mass,
                contribution.mass,
                contribution.principal,
                contribution.principal_axes,
            )
            .and_then(|properties| {
                if !contribution.local.translation.is_finite()
                    || !contribution.local.rotation.is_finite()
                    || !contribution.local.rotation.is_normalized()
                {
                    return Err("mass contribution has an invalid body-local mount");
                }
                Ok(properties.transform_by(&Pose::from_parts(
                    contribution.local.translation,
                    contribution.local.rotation.normalize(),
                )))
            });
            (contribution.owner, properties)
        } else {
            continue;
        };
        if !q_body.contains(owner) {
            continue;
        }
        if !additions_by_carrier.contains_key(&owner) {
            carriers.push(owner);
        }
        additions_by_carrier
            .entry(owner)
            .or_default()
            .push((entity, contribution));
    }
    // Sources can be deleted or reparented. Carriers with no remaining source
    // must still restore their independent baseline and native ownership.
    for entity in reduced {
        if !carriers.contains(&entity) {
            carriers.push(entity);
        }
    }
    for carrier in carriers {
        if pending.contains(&carrier) {
            continue;
        }
        let Ok((
            _,
            mass,
            computed_mass,
            mass_authored,
            inertia,
            inertia_authored,
            com_override,
            com_computed,
            computed_inertia,
            center_authored,
            state,
            geometry_owner,
        )) = q_body.get_mut(carrier)
        else {
            continue;
        };
        let inputs = ReducedComputedInputs::read(
            mass.as_deref(),
            computed_mass,
            mass_authored,
            inertia.as_deref(),
            computed_inertia,
            inertia_authored,
            com_override,
            com_computed,
            center_authored,
        );
        let mass_authored = mass_authored && !geometry_owner.is_some_and(|owner| owner.mass);
        let inertia_authored =
            inertia_authored && !geometry_owner.is_some_and(|owner| owner.inertia);
        let center_authored = center_authored && !geometry_owner.is_some_and(|owner| owner.center);
        let sources = additions_by_carrier
            .remove(&carrier)
            .unwrap_or_default()
            .into_iter()
            .map(|(entity, properties)| properties.map(|properties| (entity, properties)))
            .collect::<Result<Vec<_>, _>>();
        if let (Some(state), Ok(sources)) = (state, &sources) {
            if state.sources == *sources && state.inputs == inputs {
                continue;
            }
        }
        let candidate = (|| {
            let sources = sources?;
            let baseline = if let Some(state) = state {
                state.baseline
            } else {
                let carrier_mass = if let Some(mass) = mass.as_deref().filter(|_| mass_authored) {
                    f64::from(mass.0)
                } else {
                    f64::from(
                        computed_mass
                            .filter(|mass| mass.is_finite())
                            .ok_or("carrier has no admitted mass baseline")?
                            .value(),
                    )
                };
                let center = com_override
                    .map(|c| c.0.as_dvec3())
                    .or_else(|| com_computed.map(|c| c.0.as_dvec3()))
                    .ok_or("carrier has no admitted centre-of-mass baseline")?;
                let (principal, frame) = if let Some(inertia) = inertia.as_deref() {
                    (inertia.principal.as_dvec3(), inertia.local_frame.as_dquat())
                } else {
                    lunco_physics::body_mass::computed_inertia_principal_d(
                        computed_inertia
                            .filter(|inertia| inertia.is_finite())
                            .ok_or("carrier has no admitted inertia baseline")?,
                    )?
                };
                if !frame.is_finite() || !frame.is_normalized() {
                    return Err("carrier has an invalid principal frame");
                }
                checked_mass_properties(center, carrier_mass, principal, frame.normalize())?
            };
            let mut total = lunco_physics::body_mass::sum_mass_properties(
                std::iter::once(baseline).chain(sources.iter().map(|(_, properties)| *properties)),
            )?;
            if let Some(mass) = inputs.mass {
                let automatic_inertia = state
                    .map(|state| state.automatic.1)
                    .unwrap_or(!inertia_authored);
                total.set_mass(
                    f64::from(mass.value()),
                    automatic_inertia && inputs.inertia.is_none(),
                );
            }
            let (principal, frame) = if let Some(inertia) = inputs.inertia {
                lunco_physics::body_mass::computed_inertia_principal_d(&inertia)?
            } else {
                (DVec3::ZERO, DQuat::IDENTITY)
            };
            let total = lunco_physics::body_mass::ColliderMassOverrides {
                principal: inputs.inertia.map(|_| principal),
                principal_axes: inputs.inertia.map(|_| frame),
                center: inputs.center.map(|center| center.0.as_dvec3()),
                ..default()
            }
            .apply(total)?;
            native_mass_properties(&total).map(|native| (native, baseline, sources))
        })();
        let ((new_mass, new_inertia, new_center), baseline, sources) = match candidate {
            Ok(candidate) => candidate,
            Err(detail) => {
                if let Some(holds) = holds.as_deref_mut() {
                    holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
                }
                if let Some(time) = physics_time.as_deref_mut() {
                    use avian3d::schedule::PhysicsTime;
                    time.pause();
                    time.advance_by(std::time::Duration::ZERO);
                }
                if let Some(faults) = faults.as_deref_mut() {
                    faults.raise(
                        "physics-reduced-mass-invalid",
                        Some(carrier),
                        "reduced physical mass",
                        detail,
                    );
                }
                error!("refusing reduced mass candidate for {carrier:?}: {detail}");
                return;
            }
        };
        if inputs.mass.is_none() {
            if let Some(mut mass) = mass {
                *mass = new_mass;
            } else {
                commands.entity(carrier).try_insert(new_mass);
            }
        }
        if inputs.inertia.is_none() {
            if let Some(mut inertia) = inertia {
                *inertia = new_inertia;
            } else {
                commands.entity(carrier).try_insert(new_inertia);
            }
        }
        let automatic = state.map(|state| state.automatic).unwrap_or((
            !mass_authored,
            !inertia_authored,
            !center_authored,
        ));
        let original_geometry_owner = state
            .map(|state| state.geometry_owner)
            .unwrap_or(geometry_owner.copied());
        if inputs.center.is_none() {
            commands.entity(carrier).try_insert(new_center);
        }
        if sources.is_empty() {
            commands.entity(carrier).try_remove::<ReducedMassState>();
            if let Some(mut owner) = original_geometry_owner {
                owner.mass &= inputs.mass.is_none();
                owner.inertia &= inputs.inertia.is_none();
                owner.center &= inputs.center.is_none();
                commands.entity(carrier).try_insert(owner);
            } else {
                if automatic.0 && inputs.mass.is_none() {
                    commands.entity(carrier).try_remove::<(Mass, NoAutoMass)>();
                }
                if automatic.1 && inputs.inertia.is_none() {
                    commands
                        .entity(carrier)
                        .try_remove::<(AngularInertia, NoAutoAngularInertia)>();
                }
                if automatic.2 && inputs.center.is_none() {
                    commands
                        .entity(carrier)
                        .try_remove::<(CenterOfMass, NoAutoCenterOfMass)>();
                }
            }
        } else {
            if geometry_owner.is_some() {
                commands
                    .entity(carrier)
                    .try_insert(lunco_physics::body_mass::BodyMassFromColliders::default());
            }
            commands.entity(carrier).try_insert((
                NoAutoMass,
                NoAutoCenterOfMass,
                NoAutoAngularInertia,
                ReducedMassState {
                    baseline,
                    sources,
                    automatic,
                    geometry_owner: original_geometry_owner,
                    inputs,
                },
            ));
        }
    }
}

/// How far ABOVE the axle a raycast wheel's suspension ray starts — the STRUT TOP.
///
/// THE WHEEL PRIM IS THE AXLE, in both realizations. A raycast strut hangs the hub
/// `rest_length` below its cast origin and the tire holds the hub `wheel_radius`
/// above the ground, so at rest the strut occupies exactly `rest_length −
/// wheel_radius` and its top sits that far above the authored mount. Casting from
/// there puts the hub AT the authored mount at rest, which is where the physical
/// realization's wheel body actually is.
///
/// This used to be baked into the asset instead: `raycast_drivetrain.usda` authored
/// the wheel prims 0.5 m higher than `physical_drivetrain.usda` so the raycast rover
/// would end up at a plausible ride height. One rover then had two mount heights and
/// two centre-of-mass heights depending on a variant switch — and 0.5 m was not even
/// the 0.3 m the authored spring implies. Deriving it here means a suspension swap
/// (`rocker.usda`, `rigid.usda`) moves the strut with it, and nothing needs re-typing.
///
/// A `rigid` mount (`rest_length` 0) returns `−wheel_radius`: its strut top is the
/// contact patch, which is where a wheel bolted straight to the hull touches down.
/// The ray itself starts at [`suspension_ray_origin`].
pub fn strut_offset(rest_length: f64, wheel_radius: f64) -> f64 {
    rest_length - wheel_radius
}

/// Distance the suspension ray travels before it reaches the strut top.
///
/// A ray that starts below the ground surface cannot find that surface. When the
/// strut top lies below the hub (`rest_length < wheel_radius`), any penetration
/// deeper than the rest length would put it there, so the ray starts at the hub
/// instead. [`sweep_wheel_ground_contacts`] subtracts this lead-in: every
/// [`RayHits`] distance of a wheel is measured from the strut top, and is negative
/// when the ground is above it.
pub fn suspension_ray_lead_in(rest_length: f64, wheel_radius: f64) -> f64 {
    (wheel_radius - rest_length).max(0.0)
}

/// Height above the hub at which the suspension ray starts: the strut top, or
/// the hub when the strut top is below it.
pub fn suspension_ray_origin(rest_length: f64, wheel_radius: f64) -> f64 {
    strut_offset(rest_length, wheel_radius) + suspension_ray_lead_in(rest_length, wheel_radius)
}

/// Return the query length for a suspension ray that must reach `length`: the
/// lead-in plus the authored rest length.
///
/// Avian accepts a ray hit only when `distance < max_distance`. A freshly
/// settled wheel is intentionally placed at exactly its authored rest length,
/// so using that length as the query bound makes that valid contact
/// disappear because of a strict boundary comparison (and because authored
/// USD values have already crossed the f32/f64 boundary once). The added
/// micrometre-scale margin is numerical query tolerance only: suspension
/// compression and force still use the authored `rest_length`, so it cannot
/// create physical travel or load.
pub fn suspension_ray_max_distance(length: f64) -> f64 {
    if !length.is_finite() || length <= 0.0 {
        return length;
    }
    length + 1.0e-6 * length.max(1.0)
}

/// Upper clamp on the suspension force magnitude (N) applied per spring.
/// Bounds the spring+damping sum so a deeply-compressed strut or a numerical
/// velocity spike can't inject an explosive impulse that launches the rover.
const MAX_SUSPENSION_FORCE_N: f64 = 100_000.0;

// ── Pure force laws (unit-tested; the numerically-sensitive bits live here) ─────

/// Contact friction opposing the slip *velocity vector*. Continuous through zero
/// (no dead-band) so a near-stationary wheel is still damped — a slip dead-band
/// left sub-threshold motion undamped and produced a stiction limit-cycle (the
/// steering jitter). Linear `-k·slip` below the Coulomb cone, saturating at it.
/// While `braking`, a locked wheel grips at the FULL cone (opposing all sliding)
/// so it actually decelerates the chassis.
/// Wheel traction basis projected into the contact plane defined by `normal`.
///
/// Returns `(forward, right)`: orthonormal vectors spanning the plane ⟂ to the
/// contact `normal`, with `forward` the wheel heading projected into that plane
/// and `right = forward × normal`. For an upright wheel (where `normal` is the
/// wheel's own up, so the heading already lies in the plane) this reproduces the
/// raw `(wheel_forward, wheel_right)` — existing rovers are byte-for-byte
/// unchanged. For a **leaning single-track vehicle** the contact normal tilts
/// with the lean, so decomposing slip/drive in this basis gives the correct
/// longitudinal/lateral split instead of assuming a flat patch. Falls back to
/// the raw vectors if the heading is parallel to the normal (degenerate).
pub fn contact_plane_basis(
    wheel_forward: DVec3,
    wheel_right: DVec3,
    normal: DVec3,
) -> (DVec3, DVec3) {
    let n = normal.normalize_or_zero();
    if n == DVec3::ZERO {
        return (wheel_forward, wheel_right);
    }
    let forward = (wheel_forward - n * wheel_forward.dot(n))
        .try_normalize()
        .unwrap_or(wheel_forward);
    let right = forward.cross(n).try_normalize().unwrap_or(wheel_right);
    (forward, right)
}

/// Collider-backed wheel traction follows its signed physical axle. Projecting
/// the chassis heading instead reverses traction as the chassis pitches through
/// vertical, although the axle and positive motor coordinate stay unchanged.
/// Retain the heading basis for degenerate sidewall contacts, where axle and
/// normal are parallel and no circumferential rolling tangent is defined.
pub fn jointed_contact_plane_basis(
    wheel_forward: DVec3,
    axle: DVec3,
    coordinate_sign: f64,
    normal: DVec3,
) -> (DVec3, DVec3) {
    let n = normal.normalize_or_zero();
    let Some(forward) = (coordinate_sign * axle.cross(n)).try_normalize() else {
        return contact_plane_basis(wheel_forward, axle, normal);
    };
    (forward, forward.cross(n).normalize_or_zero())
}

/// Whether a solved contact carries a physical normal load. Tire, drive and
/// parking consumers share this scale-independent boundary; a sub-newton load
/// remains a contact and contributes its proportionate friction capacity.
pub(crate) fn contact_has_positive_load(normal_force: f64) -> bool {
    normal_force.is_finite() && normal_force > 0.0
}

/// The standard PhysX tire lateral-stiffness graph projected into the shared
/// LunCo tire law.
///
/// USD authors `(minimum normalized load, maximum lateral stiffness)` through
/// `physxVehicleTire:lateralStiffnessGraph` and the reference load through
/// `physxVehicleTire:restLoad`. The graph is linear from zero load to its
/// plateau, exactly as the PhysX schema defines it. `max_stiffness` is an
/// absolute force-per-radian value; it is not a LunCo-specific normalized
/// coefficient.
#[derive(Clone, Copy, Debug, Default, PartialEq, Reflect)]
pub struct TireLateralStiffnessGraph {
    /// Normalized tire load at which the graph reaches its plateau.
    pub minimum_normalized_load: f64,
    /// Plateau lateral stiffness, N/rad.
    pub max_stiffness: f64,
    /// Authored rest load used to normalize the current contact load, N.
    pub rest_load: f64,
}

impl TireLateralStiffnessGraph {
    /// Evaluate the standard graph at one current normal load.
    pub fn stiffness_at_load(self, normal_force: f64) -> f64 {
        if !(normal_force.is_finite()
            && normal_force > 0.0
            && self.max_stiffness.is_finite()
            && self.max_stiffness > 0.0
            && self.rest_load.is_finite()
            && self.rest_load > 0.0
            && self.minimum_normalized_load.is_finite()
            && self.minimum_normalized_load >= 0.0)
        {
            return 0.0;
        }
        let scale = if self.minimum_normalized_load > 0.0 {
            (normal_force / self.rest_load / self.minimum_normalized_load).min(1.0)
        } else {
            1.0
        };
        self.max_stiffness * scale
    }
}

/// Standard PhysX minimum tire slip denominators, in canonical m/s: the
/// longitudinal floor with and without drive/brake torque, and the lateral
/// floor of the slip angle `atan(v_lat / max(|v_long|, |omega r|, lateral))`.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct TireSlipDenominators {
    pub active_mps: f64,
    pub passive_mps: f64,
    pub lateral_mps: f64,
}

impl Default for TireSlipDenominators {
    fn default() -> Self {
        Self {
            active_mps: 0.1,
            passive_mps: 4.0,
            lateral_mps: 1.0,
        }
    }
}

impl TireSlipDenominators {
    pub fn minimum(self, active: bool) -> f64 {
        if active {
            self.active_mps
        } else {
            self.passive_mps
        }
    }
}

/// Resolve longitudinal and lateral slip into one Coulomb-limited
/// contact-patch force.
///
/// `longitudinal_stiffness` is force per dimensionless slip. Longitudinal slip
/// is `longitudinal_slip_speed / longitudinal_reference_speed`. The vehicle's
/// positive active/passive denominator bounds this longitudinal reference;
/// `lateral_stiffness_graph` is evaluated at this contact's normal load using
/// the standard PhysX graph. `rolling_reference_speed` is derived by the wheel
/// realization as `max(|v_hub,long|, |omega*r|)`: the actual longitudinal
/// motion, including a counter-rotating pivot wheel. If translation and rotation are both
/// zero while the patch moves sideways, the angle tends to 90 degrees and the
/// ordinary Coulomb limit supplies static lateral resistance.
///
/// Rigid-tire response for a single contact carrying the entire wheel load.
/// Both native realizations use the same shear limiter. Multi-point wheels
/// distribute stiffness by normal load in `soil_tire::PatchResponse`.
pub fn tire_patch_force(
    longitudinal_stiffness: f64,
    longitudinal_slip_speed: f64,
    longitudinal_reference_speed: f64,
    rolling_reference_speed: f64,
    lateral_speed: f64,
    normal_force: f64,
    friction_mu: f64,
    lateral_stiffness_graph: TireLateralStiffnessGraph,
) -> (f64, f64) {
    if normal_force <= 0.0 {
        return (0.0, 0.0);
    }

    let longitudinal_force =
        longitudinal_stiffness * (longitudinal_slip_speed / longitudinal_reference_speed);

    let lateral_force = if lateral_stiffness_graph.max_stiffness > 0.0 {
        let slip_angle = libm::atan2(-lateral_speed, rolling_reference_speed.abs());
        lateral_stiffness_graph.stiffness_at_load(normal_force) * slip_angle
    } else {
        0.0
    };

    limit_tire_shear(
        longitudinal_force,
        lateral_force,
        friction_mu.max(0.0) * normal_force,
    )
}

fn limit_tire_shear(longitudinal_force: f64, lateral_force: f64, cone: f64) -> (f64, f64) {
    let magnitude = libm::hypot(longitudinal_force, lateral_force);
    if magnitude > cone {
        let scale = cone / magnitude;
        (longitudinal_force * scale, lateral_force * scale)
    } else {
        (longitudinal_force, lateral_force)
    }
}

/// Inertia one rigid body presents to an impulse at a contact point.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ContactInertia {
    inverse_mass: f64,
    /// Inverse angular inertia about the centre of mass, in world axes, 1/(kg m²).
    inverse_inertia: DMat3,
    /// World position of the centre of mass, m.
    center: DVec3,
}

impl ContactInertia {
    /// Read a dynamic body's native mass properties at its current pose.
    pub(crate) fn read(
        mass: &ComputedMass,
        inertia: &ComputedAngularInertia,
        center_of_mass: &ComputedCenterOfMass,
        position: DVec3,
        rotation: DQuat,
    ) -> Result<Self, &'static str> {
        let mass = f64::from(mass.value());
        if !(mass.is_finite() && mass > 0.0) {
            return Err("native mass must be finite and positive");
        }
        let rotation = rotation.normalize();
        let axes = DMat3::from_quat(rotation);
        let inverse_inertia = axes
            * lunco_physics::body_mass::computed_inertia_tensor_d(inertia)?.inverse()
            * axes.transpose();
        if !inverse_inertia.is_finite() {
            return Err("native inertia must be finite and positive definite");
        }
        Ok(Self {
            inverse_mass: mass.recip(),
            inverse_inertia,
            center: position + rotation * center_of_mass.0.as_dvec3(),
        })
    }

    /// The one rigid body that this and `other` form when locked together.
    pub(crate) fn welded(self, other: Self) -> Self {
        let mass = self.inverse_mass.recip() + other.inverse_mass.recip();
        let center = (self.center * self.inverse_mass.recip()
            + other.center * other.inverse_mass.recip())
            / mass;
        let about_center = |body: Self| {
            let arm = body.center - center;
            body.inverse_inertia.inverse()
                + (DMat3::from_diagonal(DVec3::splat(arm.length_squared()))
                    - DMat3::from_cols(arm * arm.x, arm * arm.y, arm * arm.z))
                    * body.inverse_mass.recip()
        };
        Self {
            inverse_mass: mass.recip(),
            inverse_inertia: (about_center(self) + about_center(other)).inverse(),
            center,
        }
    }

    /// Speed gained at `point` along the unit `direction` per unit impulse
    /// applied there in that direction: `1/m + (r×n)·I⁻¹(r×n)`, in 1/kg. Its
    /// reciprocal is the effective mass of the body at that contact.
    pub(crate) fn compliance(&self, point: DVec3, direction: DVec3) -> f64 {
        let arm = (point - self.center).cross(direction);
        self.inverse_mass + arm.dot(self.inverse_inertia * arm)
    }
}

/// Fraction of a hold-anchor offset the parking law removes per fixed step.
///
/// The velocity term of the parking law is a damper `c = m/dt`, with `m` the
/// effective mass at the contact: it removes the measured slip in one step.
/// The spring that this damper damps critically satisfies `c = 2·√(k·m)`, so
/// `k = m/(4·dt²)`. With the slip removed each step, the offset then follows
/// `x' = (1 − k·dt²/m)·x = (1 − ¼)·x`: it decays without overshoot.
const PARKING_HOLD_SPRING_PER_STEP: f64 = 0.25;

/// Where a locked wheel's contact patch is held on its support.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct ParkingAnchor {
    /// Rigid body carrying the anchor; `None` is fixed world geometry.
    pub support: Option<Entity>,
    /// Anchor in the support body frame, or in world axes for fixed geometry, m.
    pub support_point: DVec3,
    /// Patch point in the frame of a collider-backed wheel body, m. A raycast
    /// wheel has no body of its own and measures its patch with the suspension
    /// ray on every step.
    pub wheel_point: Option<DVec3>,
}

/// Static-friction memory of one locked wheel.
///
/// The anchor exists while the brake holds the patch inside its friction cone
/// and brake capacity. It is dropped when the patch slips, loses contact,
/// changes support or the brake releases, and when a correction moves the
/// wheel's body ([`lunco_core_session::BodyPoseCorrected`]).
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Component, Default)]
pub struct ParkingHold {
    pub anchor: Option<ParkingAnchor>,
}

/// Drop the hold anchor of every wheel on a body that a correction moved.
///
/// The anchor is where the patch stood before the correction; the spring of
/// the parking law would pull the body back there. The parking law of this
/// step seats a new anchor where the wheel now stands.
fn reseat_parking_holds_of_corrected_bodies(
    mut corrected: MessageReader<lunco_core_session::BodyPoseCorrected>,
    mut q_holds: Query<(Entity, &mut ParkingHold)>,
    q_parents: Query<&ChildOf>,
) {
    let bodies: bevy::platform::collections::HashSet<Entity> =
        corrected.read().map(|message| message.body).collect();
    if bodies.is_empty() {
        return;
    }
    for (wheel, mut hold) in &mut q_holds {
        if hold.anchor.is_some()
            && (bodies.contains(&wheel)
                || q_parents
                    .iter_ancestors(wheel)
                    .any(|ancestor| bodies.contains(&ancestor)))
        {
            hold.anchor = None;
        }
    }
}

/// One locked contact as the parking law reads it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ParkingContact {
    pub gravity: DVec3,
    pub normal: DVec3,
    pub normal_force: f64,
    /// Mass whose weight this contact carries, kg: the supported body's mass
    /// apportioned by measured normal load. Suction or aerodynamic preload is
    /// not mass.
    pub supported_mass: f64,
    /// This contact's fraction of the measured support load of that body.
    pub load_share: f64,
    pub friction_mu: f64,
    /// Force the brake torque can react at this patch, N.
    pub brake_force: f64,
    /// Patch velocity relative to its support, m/s.
    pub slip_velocity: DVec3,
    /// Patch displacement from its hold anchor, m.
    pub anchor_offset: Option<DVec3>,
}

/// The parking law's force and whether static friction holds the patch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ParkingForce {
    pub force: DVec3,
    /// The request fits the friction cone and the brake capacity.
    pub holding: bool,
}

/// Resolve the friction force of a locked wheel at one contact.
///
/// The force balances the contact's share of tangential gravity and removes
/// the measured slip, plus [`PARKING_HOLD_SPRING_PER_STEP`] of the anchor
/// offset, within one step. `compliance` returns the inverse effective mass of
/// the braked body, and of a dynamic support, at this contact along a unit
/// direction (see [`ContactInertia::compliance`]). Each contact corrects its
/// `load_share` of that effective mass. For shares that sum to at most one
/// over a body's contacts the corrections never add kinetic energy: the
/// impulses `J_i = −s_i·v_i/K_ii` change it by
/// `Σ J_i·v_i + ½·JᵀKJ ≤ −½·Σ s_i·|v_i|²/K_ii`, because
/// `JᵀKJ ≤ Σ J_iᵀK_iiJ_i/s_i` for the positive semi-definite contact matrix `K`.
/// A single contact removes its own slip exactly.
///
/// The request is capped by the authored friction cone and by the brake
/// capacity; an under-gripped surface still slides.
pub(crate) fn parking_brake_force(
    contact: &ParkingContact,
    compliance: impl Fn(DVec3) -> f64,
    dt: f64,
) -> ParkingForce {
    const RELEASED: ParkingForce = ParkingForce {
        force: DVec3::ZERO,
        holding: false,
    };
    let ParkingContact {
        gravity,
        normal,
        normal_force,
        supported_mass,
        load_share,
        friction_mu,
        brake_force,
        slip_velocity,
        anchor_offset,
    } = *contact;
    if dt <= 0.0
        || !dt.is_finite()
        || !gravity.is_finite()
        || !slip_velocity.is_finite()
        || anchor_offset.is_some_and(|offset| !offset.is_finite())
    {
        return RELEASED;
    }
    let normal = normal.normalize_or_zero();
    if normal == DVec3::ZERO {
        return RELEASED;
    }
    if normal_force <= 0.0
        || friction_mu <= 0.0
        || supported_mass <= 0.0
        || !supported_mass.is_finite()
        || load_share <= 0.0
        || !load_share.is_finite()
    {
        return RELEASED;
    }

    let tangent = |vector: DVec3| vector - normal * vector.dot(normal);
    let tangent_velocity = tangent(slip_velocity);
    // Patch velocity to remove this step: the slip, plus the anchor offset
    // expressed as the velocity that returns its spring share in one step.
    let correction = tangent_velocity
        + anchor_offset.map_or(DVec3::ZERO, |offset| {
            tangent(offset) * (PARKING_HOLD_SPRING_PER_STEP / dt)
        });
    let mut requested = -tangent(gravity) * supported_mass;
    if let Some(direction) = correction.try_normalize() {
        let compliance = compliance(direction);
        if !(compliance.is_finite() && compliance > 0.0) {
            return RELEASED;
        }
        requested -= correction * (load_share / (compliance * dt));
    }
    // A sliding contact cannot propel its own slip. A held patch is elastic:
    // its anchor returns the work stored in it.
    if anchor_offset.is_none() {
        let slip_squared = tangent_velocity.length_squared();
        if slip_squared > 0.0 {
            let propelling_work = requested.dot(tangent_velocity);
            if propelling_work > 0.0 {
                requested -= tangent_velocity * (propelling_work / slip_squared);
            }
        }
    }
    let available = (friction_mu * normal_force).min(brake_force.max(0.0));
    let magnitude = requested.length();
    if !magnitude.is_finite() {
        return RELEASED;
    }
    if magnitude <= available {
        ParkingForce {
            force: requested,
            holding: true,
        }
    } else {
        ParkingForce {
            force: requested * (available / magnitude),
            holding: false,
        }
    }
}

/// Hold physics and report a braked body whose mass properties cannot size a
/// contact correction.
pub(crate) fn report_contact_inertia_error(
    body: Entity,
    detail: &'static str,
    holds: Option<&mut lunco_physics::PhysicsHolds>,
    faults: Option<&mut lunco_core::RuntimeFaults>,
) {
    if let Some(holds) = holds {
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
    }
    if let Some(faults) = faults {
        faults.raise(
            "physics-wheel-inertia-invalid",
            Some(body),
            "parking contact inertia",
            detail,
        );
    }
}

/// A mechanical interval ending at the implicit contact-force stage. Splitting
/// at a brake stop prevents reversal chatter and retains the finite braking work.
#[derive(Clone, Copy, Debug, Default)]
pub struct AxleInterval {
    pub start_speed: f64,
    pub speed: f64,
    pub brake_torque: f64,
    pub duration: f64,
}

/// One axle step contains at most one zero-speed crossing for the monotone tire
/// law and constant drive command. No allocation or independent thermal state.
#[derive(Clone, Copy, Debug)]
pub struct AxleStep {
    pub speed: f64,
    pub intervals: [AxleInterval; 2],
}

/// Keep the rounding remainder until the contact torque is known. A saturated
/// contact can exactly cancel the leading term of the applied torque.
fn axle_torque_balance(a: f64, b: f64, c: f64) -> impl Fn(f64) -> f64 {
    let mut terms = [a, b, c];
    terms.sort_unstable_by(|a, b| b.abs().total_cmp(&a.abs()));
    let [large, medium, small] = terms;
    // Pair opposite signs first so an intermediate sum cannot overflow
    // when the final sum is representable.
    let (second, third) = if large.is_sign_negative() == medium.is_sign_negative()
        && large.is_sign_negative() != small.is_sign_negative()
    {
        (small, medium)
    } else {
        (medium, small)
    };
    let pair = large + second;
    let pair_error = second - (pair - large);
    let total = pair + third;
    // FastTwoSum recovers the rounding error by subtracting the larger
    // addend first. Cancellation in the first sum can change this order.
    let total_error = if pair.abs() >= third.abs() {
        third - (total - pair)
    } else {
        pair - (total - third)
    };
    let remainder = pair_error + total_error;
    move |contact| (total - contact) + remainder
}

/// Backward-Euler axle balance with viscous drag and passive Coulomb braking.
/// `traction_torque(speed)` includes the final combined friction cone. The
/// bound is the sum of each contact's `radius * mu * load`. Brake stopping is
/// resolved inside the interval; thermal work uses its angular displacement,
/// rather than the zero terminal speed. Contact/bearing rates use the implicit
/// stage. Numerical integration work is separate from physical friction heat.
pub fn solve_axle_step(
    speed: f64,
    inertia: f64,
    bearing_damping: f64,
    drive_torque: f64,
    brake_limit: f64,
    traction_bound: f64,
    dt: f64,
    traction_torque: impl Fn(f64) -> f64,
) -> Result<AxleStep, &'static str> {
    solve_axle_step_with_roundoff(
        speed,
        inertia,
        bearing_damping,
        drive_torque,
        brake_limit,
        traction_bound,
        dt,
        traction_torque,
        |_| 0.0,
    )
}

/// The native tire additionally certifies its floating-point evaluation error.
/// This bound is consulted only when the root bracket reaches adjacent f64
/// speeds, never as a relaxed ordinary convergence target.
pub(crate) fn solve_axle_step_with_roundoff(
    speed: f64,
    inertia: f64,
    bearing_damping: f64,
    drive_torque: f64,
    brake_limit: f64,
    traction_bound: f64,
    dt: f64,
    traction_torque: impl Fn(f64) -> f64,
    contact_roundoff: impl Fn(f64) -> f64,
) -> Result<AxleStep, &'static str> {
    if ![
        speed,
        inertia,
        bearing_damping,
        drive_torque,
        brake_limit,
        traction_bound,
        dt,
    ]
    .into_iter()
    .all(f64::is_finite)
        || inertia <= 0.0
        || dt <= 0.0
        || bearing_damping < 0.0
        || brake_limit < 0.0
        || traction_bound < 0.0
    {
        return Err(
            "axle requires finite state, positive inertia/time and nonnegative passive coefficients",
        );
    }
    let rest_contact = traction_torque(0.0);
    if !rest_contact.is_finite() {
        return Err("axle contact torque is not finite");
    }
    if traction_bound == 0.0 && rest_contact != 0.0 {
        return Err("axle contact torque exceeds its zero bound");
    }
    let rest_torque = drive_torque - rest_contact;
    if !rest_torque.is_finite() {
        return Err("axle contact torque is not finite");
    }
    let advance = |old: f64, h: f64, brake: f64| -> Result<f64, &'static str> {
        let inertial_rate = inertia / h;
        if !inertial_rate.is_finite() || inertial_rate <= 0.0 {
            return Err("axle inertial coefficient is not representable");
        }
        let diagonal = inertial_rate + bearing_damping;
        if !diagonal.is_finite() || diagonal <= 0.0 {
            return Err("axle step is not representable");
        }
        let momentum_rate = inertial_rate * old;
        // A subnormal momentum term can lose bits on either side of unit
        // inertia/time. In that range solve the balance in speed units.
        let carry_speed = momentum_rate.abs() < f64::MIN_POSITIVE;
        let momentum_error = inertial_rate.mul_add(old, -momentum_rate);
        let balance = axle_torque_balance(
            if carry_speed { 0.0 } else { momentum_rate },
            drive_torque,
            brake,
        );
        let torque_unit = if carry_speed { diagonal } else { 1.0 };
        let slope = diagonal / torque_unit;
        let speed_from_torque = |net: f64| {
            if carry_speed && old != 0.0 && net.abs() <= f64::MIN_POSITIVE {
                // Scale by exact powers of two and add the applied torque
                // before division. The diagonal's spacing normalizes even
                // subnormal coefficients without rounding their ratio first.
                const SCALE: f64 = (1_u64 << f64::MANTISSA_DIGITS) as f64;
                let unit = diagonal - diagonal.next_down();
                let numerator = (inertial_rate / unit).mul_add(old * SCALE, (net * SCALE) / unit);
                return (numerator / (diagonal / unit)) / SCALE;
            }
            inertial_rate.mul_add(old, net) / diagonal
        };
        let rhs_at = |contact| {
            let net = balance(contact);
            if carry_speed {
                speed_from_torque(net)
            } else {
                net + momentum_error
            }
        };
        // With no contact torque, the linear balance has a unique solution.
        // Its correctly rounded speed may be subnormal (or zero), in which
        // case recomputing the torque residual cannot certify the division
        // using a relative tolerance. No traction iteration is needed.
        if traction_bound == 0.0 {
            let speed = if brake == 0.0 {
                speed_from_torque(drive_torque)
            } else {
                rhs_at(0.0) / slope
            };
            if !speed.is_finite() {
                return Err("axle step is not representable");
            }
            let contact = if speed == 0.0 {
                rest_contact
            } else {
                traction_torque(speed)
            };
            if !contact.is_finite() {
                return Err("axle contact torque is not finite");
            }
            if contact != 0.0 {
                return Err("axle contact torque exceeds its zero bound");
            }
            return Ok(speed);
        }
        let mut lower = rhs_at(traction_bound) / slope;
        let mut upper = rhs_at(-traction_bound) / slope;
        if ![lower, upper].into_iter().all(f64::is_finite) || lower > upper {
            return Err("axle step is not representable");
        }
        let evaluate = |trial: f64| -> Result<(f64, f64), &'static str> {
            let contact = if trial == 0.0 {
                rest_contact
            } else {
                traction_torque(trial)
            };
            let target = rhs_at(contact);
            let inertial = slope * trial;
            let residual = inertial - target;
            if !residual.is_finite() {
                return Err("axle contact residual is not finite");
            }
            Ok((residual, inertial.abs().max(target.abs())))
        };
        let converged = |residual: f64, scale: f64| {
            residual == 0.0 || residual.abs() <= scale * (64.0 * f64::EPSILON)
        };
        // Zero and the speed predicted by the cached rest contact give cheap
        // probes. Narrow only with an evaluated residual of the actual law.
        let rest_target = rhs_at(rest_contact);
        if !rest_target.is_finite() {
            return Err("axle contact residual is not finite");
        }
        if lower < 0.0 && upper > 0.0 {
            if rest_target == 0.0 {
                return Ok(0.0);
            }
            if rest_target > 0.0 {
                lower = 0.0;
            } else {
                upper = 0.0;
            }
        }
        let prediction = (rest_target / slope).clamp(lower, upper);
        let (residual, scale) = evaluate(prediction)?;
        if converged(residual, scale) {
            return Ok(prediction);
        }
        // Residuals at the bracket ends, for interpolation. The contact law is
        // monotone, so the residual rises at least `slope` per unit speed and
        // the root lies within `|residual| / slope` of an evaluated speed: one
        // such step from the prediction normally crosses the root, bracketing
        // it tightly. Where it does not, it still narrows its own side, and
        // the physical bound closes the other.
        let (mut lower_residual, mut upper_residual) = (None, None);
        if residual > 0.0 {
            upper = prediction;
            upper_residual = Some(residual);
        } else {
            lower = prediction;
            lower_residual = Some(residual);
        }
        let probe = (prediction - residual / slope).clamp(lower, upper);
        if probe > lower && probe < upper {
            let (residual, scale) = evaluate(probe)?;
            if converged(residual, scale) {
                return Ok(probe);
            }
            if residual > 0.0 {
                upper = probe;
                upper_residual = Some(residual);
            } else {
                lower = probe;
                lower_residual = Some(residual);
            }
        }
        let lower_residual = match lower_residual {
            Some(residual) => residual,
            None => {
                let (residual, scale) = evaluate(lower)?;
                if converged(residual, scale) {
                    return Ok(lower);
                }
                residual
            }
        };
        let upper_residual = match upper_residual {
            Some(residual) => residual,
            None => {
                let (residual, scale) = evaluate(upper)?;
                if converged(residual, scale) {
                    return Ok(upper);
                }
                residual
            }
        };
        let (mut lower_residual, mut upper_residual) = (lower_residual, upper_residual);
        // Within either sign, IEEE-754 magnitude bits are ordered by speed,
        // so the bracket width in representable speeds is their distance.
        let representable_width =
            |lower: f64, upper: f64| lower.abs().to_bits().abs_diff(upper.abs().to_bits());
        // Each contact-law evaluation is a full algebraic solve, so the root
        // is searched by Illinois regula falsi inside the bracket, which
        // converges superlinearly on this monotone residual. After
        // `STALLED_STEPS` interpolations in a row that do not halve the
        // bracket's representable width, one step bisects it, so the bracket
        // still halves at least every `STALLED_STEPS + 1` steps.
        const STALLED_STEPS: u32 = 3;
        let mut stalled = 0;
        let mut retained = None;
        for _ in 0..=(STALLED_STEPS + 1) * 64 {
            let width = representable_width(lower, upper);
            // Bisect representable speeds rather than real-valued interval
            // widths, which can take over 1,000 halvings to reach a root near
            // zero from a physical load bound.
            let magnitude = f64::from_bits(lower.abs().to_bits().midpoint(upper.abs().to_bits()));
            let bisection = if upper <= 0.0 { -magnitude } else { magnitude };
            let adjacent = bisection == lower || bisection == upper;
            let interpolated = (stalled < STALLED_STEPS
                && !adjacent
                && upper_residual > lower_residual)
                .then(|| {
                    lower + (upper - lower) * (-lower_residual / (upper_residual - lower_residual))
                })
                .filter(|trial| trial.is_finite() && *trial > lower && *trial < upper);
            let middle = interpolated.unwrap_or(bisection);
            let (residual, scale) = evaluate(middle)?;
            if converged(residual, scale) {
                return Ok(middle);
            }
            if middle == lower || middle == upper {
                // At adjacent representable speeds no further refinement is
                // possible. Slip subtracts nearly equal rolling/contact speeds;
                // certify that evaluation error against the admitted contact
                // torque range, while retaining the tighter ordinary target.
                let certify =
                    |trial: f64, residual: f64, scale: f64| -> Result<bool, &'static str> {
                        let evaluation_error = contact_roundoff(trial);
                        if !evaluation_error.is_finite() || evaluation_error < 0.0 {
                            return Err("axle contact evaluation error is invalid");
                        }
                        // The physical bracket can round to a single speed, and a
                        // relative tolerance can itself underflow. Include one
                        // representable interval in the solved speed coordinate.
                        let speed_resolution = [trial.next_up() - trial, trial - trial.next_down()]
                            .into_iter()
                            .filter(|spacing| spacing.is_finite())
                            .fold(0.0_f64, f64::max);
                        let torque_error =
                            (traction_bound * (64.0 * f64::EPSILON)).max(evaluation_error);
                        let resolution = slope * speed_resolution;
                        if !resolution.is_finite() {
                            return Err("axle speed resolution is not representable");
                        }
                        Ok(residual.abs()
                            <= (scale * (64.0 * f64::EPSILON))
                                .max(torque_error / torque_unit)
                                .max(resolution))
                    };
                let middle_ok = certify(middle, residual, scale)?;
                // Magnitude-bit bisection rounds its midpoint toward zero.
                // The other adjacent speed can have a smaller residual, so
                // certify both and choose the best admissible endpoint.
                let other = if middle == lower { upper } else { lower };
                if other != middle {
                    let (other_residual, other_scale) = evaluate(other)?;
                    if (!middle_ok || other_residual.abs() < residual.abs())
                        && certify(other, other_residual, other_scale)?
                    {
                        return Ok(other);
                    }
                }
                if middle_ok {
                    return Ok(middle);
                }
                break;
            }
            // Illinois: an end kept twice in a row has its residual halved,
            // so the interpolation does not stall against that end.
            let kept_lower = residual > 0.0;
            if kept_lower {
                upper = middle;
                upper_residual = residual;
            } else {
                lower = middle;
                lower_residual = residual;
            }
            if interpolated.is_none() {
                stalled = 0;
                retained = None;
                continue;
            }
            if retained == Some(kept_lower) {
                if kept_lower {
                    lower_residual *= 0.5;
                } else {
                    upper_residual *= 0.5;
                }
            }
            retained = Some(kept_lower);
            stalled = if representable_width(lower, upper) > width / 2 {
                stalled + 1
            } else {
                0
            };
        }
        Err("axle contact law did not converge to a finite torque balance")
    };
    let torque_at_rest = |brake| axle_torque_balance(drive_torque, -rest_contact, brake)(0.0);
    let from_rest = |h: f64| -> Result<AxleInterval, &'static str> {
        let brake = -brake_limit * rest_torque.signum();
        let remaining = torque_at_rest(brake);
        if rest_torque == 0.0
            || (rest_torque > 0.0 && remaining <= 0.0)
            || (rest_torque < 0.0 && remaining >= 0.0)
        {
            return Ok(AxleInterval {
                start_speed: 0.0,
                speed: 0.0,
                brake_torque: -rest_torque,
                duration: h,
            });
        }
        Ok(AxleInterval {
            start_speed: 0.0,
            speed: advance(0.0, h, brake)?,
            brake_torque: brake,
            duration: h,
        })
    };
    if speed == 0.0 {
        let interval = from_rest(dt)?;
        return Ok(AxleStep {
            speed: interval.speed,
            intervals: [interval, AxleInterval::default()],
        });
    }
    let brake = -brake_limit * speed.signum();
    let candidate = advance(speed, dt, brake)?;
    let reversed = (candidate < 0.0 && speed > 0.0) || (candidate > 0.0 && speed < 0.0);
    if !reversed || brake_limit == 0.0 {
        return Ok(AxleStep {
            speed: candidate,
            intervals: [
                AxleInterval {
                    start_speed: speed,
                    speed: candidate,
                    brake_torque: brake,
                    duration: dt,
                },
                AxleInterval::default(),
            ],
        });
    }
    // The implicit endpoint at zero has no viscous torque. The constant
    // command/contact torque determines the stop time, before any reversal.
    let stop_torque = torque_at_rest(brake);
    if !stop_torque.is_finite() || stop_torque == 0.0 || stop_torque.signum() == speed.signum() {
        return Err("axle brake stop could not be resolved within the step");
    }
    // Divide before multiplying to avoid losing the angular impulse to
    // underflow. A positive stop duration can round to zero; in that case
    // the first interval has no representable duration or work.
    let larger = inertia.max(speed.abs());
    let smaller = inertia.min(speed.abs());
    let ratio = larger / stop_torque.abs();
    let stop_time = if ratio.is_finite() {
        ratio * smaller
    } else {
        (smaller / stop_torque.abs()) * larger
    };
    if !stop_time.is_finite() || stop_time > dt * (1.0 + 64.0 * f64::EPSILON) {
        return Err("axle brake stop could not be resolved within the step");
    }
    let stop_time = stop_time.min(dt);
    let first = AxleInterval {
        start_speed: speed,
        speed: 0.0,
        brake_torque: brake,
        duration: stop_time,
    };
    let second = if stop_time < dt {
        from_rest(dt - stop_time)?
    } else {
        AxleInterval::default()
    };
    Ok(AxleStep {
        speed: second.speed,
        intervals: [first, second],
    })
}

#[cfg(test)]
mod tire_patch_tests {
    use super::{
        ContactInertia, PARKING_HOLD_SPRING_PER_STEP, ParkingContact, TireLateralStiffnessGraph,
        parking_brake_force, solve_axle_step, tire_patch_force,
    };
    use bevy::math::{DMat3, DVec3};

    /// A correction of a body drops the hold anchors of its wheels, and of no
    /// other body's.
    #[test]
    fn a_corrected_body_reseats_the_holds_of_its_wheels() {
        use super::{ParkingAnchor, ParkingHold, reseat_parking_holds_of_corrected_bodies};
        use bevy::ecs::system::RunSystemOnce;
        use bevy::prelude::*;
        use lunco_core_session::BodyPoseCorrected;

        let held = ParkingHold {
            anchor: Some(ParkingAnchor {
                support: None,
                support_point: DVec3::X,
                wheel_point: Some(DVec3::ZERO),
            }),
        };
        let mut world = World::new();
        world.init_resource::<Messages<BodyPoseCorrected>>();
        let body = world.spawn_empty().id();
        let arm = world.spawn(ChildOf(body)).id();
        let wheel = world.spawn((held, ChildOf(arm))).id();
        let other_body = world.spawn_empty().id();
        let other_wheel = world.spawn((held, ChildOf(other_body))).id();

        world
            .run_system_once(reseat_parking_holds_of_corrected_bodies)
            .unwrap();
        assert_eq!(*world.entity(wheel).get::<ParkingHold>().unwrap(), held);

        world.write_message(BodyPoseCorrected { body });
        world
            .run_system_once(reseat_parking_holds_of_corrected_bodies)
            .unwrap();
        assert_eq!(
            world.entity(wheel).get::<ParkingHold>().unwrap().anchor,
            None
        );
        assert_eq!(
            *world.entity(other_wheel).get::<ParkingHold>().unwrap(),
            held
        );
    }

    #[test]
    fn unloaded_axle_accepts_correctly_rounded_subnormal_speed() {
        let inertia = 6.800000190734863;
        let damping = 0.44999998807907104;
        let dt = 1.0 / 60.0;
        for magnitude in [f64::from_bits(1), 4.837e-321, 1e-300, 1.0] {
            for drive in [-magnitude, magnitude] {
                let expected = drive / (inertia / dt + damping);
                let step =
                    solve_axle_step(0.0, inertia, damping, drive, 0.0, 0.0, dt, |_| 0.0).unwrap();
                assert_eq!(step.speed.to_bits(), expected.to_bits());
                assert_eq!(step.intervals[0].duration, dt);
            }
        }
        assert!(solve_axle_step(0.0, inertia, damping, 1.0, 0.0, 0.0, dt, |_| 0.1).is_err());
        assert!(
            solve_axle_step(
                1e300,
                f64::MIN_POSITIVE,
                1.0,
                0.0,
                0.0,
                0.0,
                f64::MAX,
                |_| 0.0
            )
            .is_err()
        );
    }

    #[test]
    fn braking_tiny_axle_speeds_does_not_reverse_or_fault() {
        let dt = 1.0 / 60.0;
        for direction in [-1.0, 1.0] {
            let driven =
                solve_axle_step(0.0, 6.8, 0.45, direction * 4.837e-321, 0.0, 0.0, dt, |_| {
                    0.0
                })
                .unwrap();
            assert_ne!(driven.speed, 0.0);
            let stopped =
                solve_axle_step(driven.speed, 6.8, 0.45, 0.0, 1500.0, 0.0, dt, |_| 0.0).unwrap();
            assert_eq!(stopped.speed, 0.0);
            assert_eq!(stopped.intervals[0].duration, 0.0);
            assert_eq!(stopped.intervals[1].duration, dt);

            let stopped =
                solve_axle_step(direction * 1e-200, 2.0, 0.0, 0.0, 1e-198, 0.0, 0.1, |_| 0.0)
                    .unwrap();
            assert_eq!(stopped.speed, 0.0);
            assert!((stopped.intervals[0].duration - 0.02).abs() < 1e-15);
        }
    }

    #[test]
    fn balanced_drive_and_brake_preserve_small_inertial_and_contact_torques() {
        for direction in [-1.0, 1.0] {
            let speed = direction * 1e-20;
            let step = solve_axle_step(speed, 1.0, 0.0, direction * 10.0, 10.0, 0.0, 0.1, |_| 0.0)
                .unwrap();
            assert_eq!(step.speed, speed);
            let contact = |_: f64| -direction * 1e-20;
            let step = solve_axle_step(0.0, 1.0, 0.0, direction * 10.0, 10.0, 1e-20, 0.1, contact)
                .unwrap();
            assert!((step.speed / (direction * 1e-21) - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn light_axle_retains_subnormal_coasting_and_damped_speeds() {
        let least = f64::from_bits(1);
        for sign in [-1.0, 1.0] {
            for (old, damping, expected) in [(least, 0.0, least), (6.0 * least, 0.125, 3.0 * least)]
            {
                for contact in [0.0, sign] {
                    let step = solve_axle_step(
                        sign * old,
                        0.125,
                        damping,
                        contact,
                        0.0,
                        contact.abs(),
                        1.0,
                        |_| contact,
                    )
                    .unwrap();
                    assert_eq!(step.speed, sign * expected);
                }
            }
            let step =
                solve_axle_step(sign * least, 0.5, 1.5, sign * least, 0.0, 0.0, 1.0, |_| 0.0)
                    .unwrap();
            assert_eq!(step.speed, sign * least);
        }
    }

    #[test]
    fn subnormal_axle_matches_exact_linear_balance() {
        let least = f64::from_bits(1);
        // Rates are exact multiples of 1/8. Compute the numerator in
        // integer speed units so rounding happens only at the endpoint.
        for inertia in 1..=64 {
            for damping in 0..=24 {
                for old in -12..=12 {
                    let contacts: &[i32] = if old == 0 { &[-5, 0, 5] } else { &[0] };
                    for drive in -7..=7 {
                        for &contact in contacts {
                            let numerator = inertia * old + 8 * (drive - contact);
                            let expected = (numerator as f64 / (inertia + damping) as f64)
                                .round_ties_even()
                                * least;
                            let traction = contact as f64 * least;
                            let step = solve_axle_step(
                                old as f64 * least,
                                inertia as f64 / 8.0,
                                damping as f64 / 8.0,
                                drive as f64 * least,
                                0.0,
                                traction.abs(),
                                1.0,
                                |_| traction,
                            )
                            .unwrap();
                            assert_eq!(
                                step.speed, expected,
                                "inertia={inertia}/8 damping={damping}/8 old={old} drive={drive} contact={contact}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cancelling_drive_retains_the_inertial_product_remainder() {
        for old in [0.3_f64, -0.3] {
            for contact in [0.0, 0.5 * old.signum()] {
                let drive = contact - 10.0 * old;
                let expected = 10.0_f64.mul_add(old, drive - contact) / 10.0;
                let step =
                    solve_axle_step(old, 10.0, 0.0, drive, 0.0, contact.abs(), 1.0, |_| contact)
                        .unwrap();
                assert_eq!(step.speed, expected);
            }
        }
    }

    #[test]
    fn saturated_contact_preserves_incoming_speed_and_one_ulp_drive_changes() {
        let dt = 0.125;
        for direction in [-1.0, 1.0] {
            let hub = -direction;
            let contact = |speed: f64| {
                let tread = 0.5 * speed;
                0.5 * tire_patch_force(
                    128.0,
                    tread - hub,
                    tread.abs().max(1.0),
                    1.0,
                    0.0,
                    16.0,
                    1.0,
                    TireLateralStiffnessGraph::default(),
                )
                .0
            };
            for (old, drive) in [
                (direction * 1.0e-20, direction * 8.0),
                (0.0, direction * 8.0_f64.next_up()),
                (0.0, direction * 8.0_f64.next_down()),
            ] {
                let expected = old + dt * (drive - direction * 8.0);
                assert_eq!(contact(expected), direction * 8.0);
                let evaluations = std::cell::Cell::new(0);
                let step = solve_axle_step(old, 1.0, 0.0, drive, 0.0, 8.0, dt, |speed| {
                    evaluations.set(evaluations.get() + 1);
                    contact(speed)
                })
                .unwrap();
                assert!(
                    evaluations.get() <= 2,
                    "saturated contact should close on its first prediction"
                );
                assert!(
                    (step.speed / expected - 1.0).abs() <= 64.0 * f64::EPSILON,
                    "old={old:e}, drive={drive:e}, expected={expected:e}, got={:e}",
                    step.speed
                );
            }
        }
    }

    #[test]
    fn axle_selects_the_certified_adjacent_speed_with_smaller_residual() {
        let radius = 0.557645790366426;
        let velocity: f64 = 0.16241412570777158;
        let load = 138.5152004661409;
        let mu = 0.6;
        let bound = radius * mu * load;
        let initial = 0.2849261229941366;
        let inertia = 1.1491822460226429;
        let drive = -16.543510443566454;
        let contact = |speed: f64| {
            let tread = speed * radius;
            (16335.253187995047 * ((tread - velocity) / tread.abs().max(velocity.abs()).max(0.1)))
                .clamp(-mu * load, mu * load)
                * radius
        };
        let step = solve_axle_step(
            initial,
            inertia,
            0.45,
            drive,
            0.0,
            bound,
            1.0 / 60.0,
            contact,
        )
        .unwrap();
        assert_eq!(step.speed, 0.29070375955095595);
    }

    #[test]
    fn loaded_axle_resolves_roots_near_zero_across_the_float_exponent_range() {
        let radius = 0.255;
        let bound = radius * 1.5 * 200.0;
        let inertia = 6.8;
        let damping = 0.45;
        let dt = 1.0 / 60.0;
        let contact = |speed: f64| {
            let tread = speed * radius;
            tire_patch_force(
                8_000.0,
                tread,
                tread.abs().max(0.1),
                0.0,
                0.0,
                200.0,
                1.5,
                TireLateralStiffnessGraph::default(),
            )
            .0 * radius
        };
        for magnitude in [4.837e-321, 1e-300, 1e-100, 1e-30, 1.0] {
            for drive in [-magnitude, magnitude] {
                let step =
                    solve_axle_step(0.0, inertia, damping, drive, 0.0, bound, dt, contact).unwrap();
                let residual = (inertia / dt + damping) * step.speed + contact(step.speed) - drive;
                // At subnormal speeds the tread itself is quantized. The
                // residual can differ by one tread ulp times the slip gain.
                let quantization = f64::from_bits(1) * 8_000.0 * radius / 0.1;
                assert!(residual.abs() <= magnitude * 64.0 * f64::EPSILON + quantization);
                assert!(step.speed == 0.0 || step.speed.signum() == drive.signum());
            }
        }

        // A positive contact-torque bound can itself be subnormal. The
        // entire analytical bracket then rounds to one representable speed.
        let tiny_bound = 1e-322;
        for drive in [-4.837e-321, 4.837e-321] {
            let contact = |speed: f64| (10.0 * speed).clamp(-tiny_bound, tiny_bound);
            let step = solve_axle_step(0.0, inertia, damping, drive, 0.0, tiny_bound, dt, contact)
                .unwrap();
            let diagonal = inertia / dt + damping;
            let residual = diagonal * step.speed + contact(step.speed) - drive;
            assert!(residual.abs() <= diagonal * f64::from_bits(1));
            assert_eq!(step.speed.signum(), drive.signum());
        }
    }

    #[test]
    fn axle_starts_both_directions_with_standard_slip_denominators_at_tiny_and_unit_force() {
        let minimum = super::TireSlipDenominators::default().minimum(true);
        for scale in [1.0, 1e-24] {
            for drive in [-10.0, -1.0, 1.0, 10.0] {
                let drive = drive * scale;
                let patch = |speed: f64| {
                    tire_patch_force(
                        14_000.0 * scale,
                        speed * 0.4,
                        (speed * 0.4).abs().max(minimum),
                        0.0,
                        0.0,
                        400.0 * scale,
                        1.1,
                        TireLateralStiffnessGraph::default(),
                    )
                    .0
                };
                let step = solve_axle_step(
                    0.0,
                    2.0 * scale,
                    0.45 * scale,
                    drive,
                    0.0,
                    176.0 * scale,
                    1.0 / 60.0,
                    |speed| patch(speed) * 0.4,
                )
                .unwrap();
                assert!(step.speed * drive > 0.0);
                let residual =
                    (120.0 + 0.45) * scale * step.speed + patch(step.speed) * 0.4 - drive;
                assert!(residual.abs() < drive.abs() * 1e-12);
            }
        }
    }

    #[test]
    fn axle_balances_near_rolling_contact_at_representable_speed() {
        for scale in [1.0, 1e-24] {
            let radius = 0.465;
            let velocity: f64 = -0.03156994047678835;
            let initial = -0.034873556114436405;
            let drive = 3.53403831590483 * scale;
            let bound = radius * 0.6 * 400.0 * scale;
            let contact = |speed: f64| {
                tire_patch_force(
                    14_000.0 * scale,
                    speed * radius - velocity,
                    velocity.abs().max((speed * radius).abs()).max(0.1),
                    0.0,
                    0.0,
                    400.0 * scale,
                    0.6,
                    TireLateralStiffnessGraph::default(),
                )
                .0 * radius
            };
            let step = solve_axle_step(
                initial,
                1.946 * scale,
                0.45 * scale,
                drive,
                0.0,
                bound,
                1.0 / 60.0,
                contact,
            )
            .unwrap();
            let residual = (1.946 * 60.0 + 0.45) * scale * step.speed + contact(step.speed)
                - (1.946 * 60.0 * scale * initial + drive);
            assert!(residual.abs() <= bound * (64.0 * f64::EPSILON));
            assert!((step.speed - -0.0676481799699605).abs() < 1e-12);
        }
    }

    #[test]
    fn axle_rejects_a_discontinuous_contact_law_without_a_torque_balance() {
        for offset in [0.0, 1.0] {
            let result =
                solve_axle_step(offset, 2.0, 0.45, 10.0, 0.0, 176.0, 1.0 / 60.0, |speed| {
                    if speed == offset {
                        0.0
                    } else {
                        176.0 * (speed - offset).signum()
                    }
                });
            assert_eq!(
                result.unwrap_err(),
                "axle contact law did not converge to a finite torque balance"
            );
        }
    }

    #[test]
    fn axle_balance_needs_few_evaluations_of_a_smooth_contact_law() {
        // Each contact-law evaluation is a full algebraic solve in a jointed
        // tire, so the torque balance must converge superlinearly on a smooth
        // saturating law; bisecting representable speeds takes over 50.
        for (initial, drive) in [(0.0, 120.0), (2.0, -80.0), (-1.5, 0.0), (0.3, 5.0)] {
            let evaluations = std::cell::Cell::new(0_u32);
            let contact = |speed: f64| {
                evaluations.set(evaluations.get() + 1);
                176.0 * (speed * 3.0 - 0.4).tanh()
            };
            let step =
                solve_axle_step(initial, 1.946, 0.45, drive, 0.0, 176.0, 1.0 / 60.0, contact)
                    .unwrap();
            let residual = (1.946 * 60.0 + 0.45) * step.speed
                + 176.0 * (step.speed * 3.0 - 0.4).tanh()
                - (1.946 * 60.0 * initial + drive);
            assert!(
                residual.abs() <= 176.0 * (64.0 * f64::EPSILON) * 4.0,
                "initial={initial}, drive={drive}, residual={residual}"
            );
            assert!(
                evaluations.get() <= 16,
                "initial={initial}, drive={drive} took {} evaluations",
                evaluations.get()
            );
        }
    }

    #[test]
    fn axle_resolves_stiff_rolling_contact_with_rotating_housing_at_float_boundary() {
        for scale in [1.0, 1e-24] {
            let radius = 0.465;
            let housing = 0.01_f64;
            let velocity = 0.05_f64;
            let initial = velocity / radius - housing;
            let bound = radius * 0.6 * scale;
            let contact = |speed: f64| {
                let tread = (speed + housing) * radius;
                tire_patch_force(
                    14_000.0 * scale,
                    tread - velocity,
                    tread.abs().max(velocity.abs()).max(0.1),
                    0.0,
                    0.0,
                    scale,
                    0.6,
                    TireLateralStiffnessGraph::default(),
                )
                .0 * radius
            };
            let error = |speed: f64| {
                64.0 * f64::EPSILON
                    * radius
                    * 14_000.0
                    * scale
                    * (radius * (speed.abs() + housing.abs()) + velocity.abs())
                    / 0.1
            };
            let result = super::solve_axle_step_with_roundoff(
                initial,
                1.946025 * scale,
                0.45 * scale,
                0.1 * scale,
                0.0,
                bound,
                1.0 / 60.0,
                contact,
                error,
            )
            .unwrap();
            let residual = (1.946025 * 60.0 + 0.45) * scale * result.speed + contact(result.speed)
                - (1.946025 * 60.0 * scale * initial + 0.1 * scale);
            assert!(residual.abs() <= error(result.speed));
            assert!((result.speed - 0.09752872822528194).abs() < 1e-14);
        }
    }

    #[test]
    fn longitudinal_stiffness_uses_dimensionless_slip() {
        let graph = TireLateralStiffnessGraph::default();
        for speed_scale in [0.01, 1.0, 100.0] {
            let (forward, _) = tire_patch_force(
                1000.0,
                0.5 * speed_scale,
                10.0 * speed_scale,
                10.0 * speed_scale,
                0.0,
                1000.0,
                1.0,
                graph,
            );
            let (reverse, _) = tire_patch_force(
                1000.0,
                -0.5 * speed_scale,
                10.0 * speed_scale,
                10.0 * speed_scale,
                0.0,
                1000.0,
                1.0,
                graph,
            );
            assert!((forward - 50.0).abs() < 1e-12);
            assert!((reverse + 50.0).abs() < 1e-12);
        }
        assert_eq!(
            tire_patch_force(1000.0, 0.0, 0.1, 0.0, 0.0, 1000.0, 1.0, graph),
            (0.0, 0.0)
        );
    }

    #[test]
    fn rolling_speed_defines_pivot_slip_angle_without_a_threshold() {
        let graph = TireLateralStiffnessGraph {
            minimum_normalized_load: 1.0,
            max_stiffness: 2.9 * 400.0,
            rest_load: 400.0,
        };
        let (_, lateral) = tire_patch_force(0.0, 0.0, 2.0, 2.0, 1.0, 400.0, 10.0, graph);
        let expected = 2.9 * 400.0 * (-0.5_f64).atan();
        assert!((lateral - expected).abs() < 1.0e-9);
    }

    #[test]
    fn combined_force_preserves_direction_at_coulomb_limit() {
        for scale in [1.0, 1e-24] {
            let graph = TireLateralStiffnessGraph {
                minimum_normalized_load: 1.0,
                max_stiffness: 2.9 * 200.0 * scale,
                rest_load: 200.0 * scale,
            };
            let (long, lateral) = tire_patch_force(
                600.0 * scale,
                2.0,
                2.0,
                2.0,
                -1.0,
                200.0 * scale,
                1.5,
                graph,
            );
            assert!((long.hypot(lateral) - 300.0 * scale).abs() < 1e-9 * scale);
            assert!(long > 0.0 && lateral > 0.0);
        }
    }

    #[test]
    fn zero_load_has_no_patch_force() {
        assert_eq!(
            tire_patch_force(
                10.0,
                1.0,
                1.0,
                1.0,
                1.0,
                0.0,
                1.0,
                TireLateralStiffnessGraph {
                    minimum_normalized_load: 1.0,
                    max_stiffness: 1_160.0,
                    rest_load: 400.0,
                },
            ),
            (0.0, 0.0)
        );
    }

    #[test]
    fn lateral_graph_scales_stiffness_below_its_plateau_load() {
        let graph = TireLateralStiffnessGraph {
            minimum_normalized_load: 2.0,
            max_stiffness: 1_000.0,
            rest_load: 400.0,
        };
        assert_eq!(graph.stiffness_at_load(200.0), 250.0);
        assert_eq!(graph.stiffness_at_load(800.0), 1_000.0);
    }

    /// A parking contact of a point mass: its compliance is `1/mass` in
    /// every direction.
    fn parking_contact(
        gravity: DVec3,
        normal: DVec3,
        normal_force: f64,
        mass: f64,
    ) -> ParkingContact {
        ParkingContact {
            gravity,
            normal,
            normal_force,
            supported_mass: mass,
            load_share: 1.0,
            friction_mu: 1.5,
            brake_force: f64::INFINITY,
            slip_velocity: DVec3::ZERO,
            anchor_offset: None,
        }
    }

    fn tall_body() -> ContactInertia {
        ContactInertia {
            inverse_mass: 1.0 / 1_000.0,
            inverse_inertia: DMat3::from_diagonal(DVec3::new(
                1.0 / 500.0,
                1.0 / 800.0,
                1.0 / 600.0,
            )),
            center: DVec3::new(0.0, 1.0, 0.0),
        }
    }

    /// Contact-point velocity after `forces` act on a free rigid body for `dt`.
    fn stepped_contact_velocities(
        body: ContactInertia,
        velocity: DVec3,
        spin: DVec3,
        points: &[DVec3],
        forces: &[DVec3],
        dt: f64,
    ) -> (DVec3, DVec3, Vec<DVec3>) {
        let force = forces.iter().copied().sum::<DVec3>();
        let torque = points
            .iter()
            .zip(forces)
            .map(|(point, force)| (*point - body.center).cross(*force))
            .sum::<DVec3>();
        let velocity = velocity + force * body.inverse_mass * dt;
        let spin = spin + body.inverse_inertia * torque * dt;
        let contact = points
            .iter()
            .map(|point| velocity + spin.cross(*point - body.center))
            .collect();
        (velocity, spin, contact)
    }

    #[test]
    fn parking_brake_cancels_gravity_on_a_holdable_slope() {
        let gravity = DVec3::new(0.0, -1.62, -0.8);
        let normal_force = 400.0;
        let supported_mass = normal_force / 1.62;
        let parking = parking_brake_force(
            &parking_contact(gravity, DVec3::Y, normal_force, supported_mass),
            |_| 1.0 / supported_mass,
            1.0 / 60.0,
        );
        let force = parking.force;
        assert!(parking.holding);
        assert!(force.z > 0.0);
        assert!((force.y).abs() < 1.0e-12);
        assert!(force.length() <= 1.5 * normal_force + 1.0e-9);
        assert!(
            (force.z + supported_mass * gravity.z).abs() < 1.0e-9,
            "parking force must exactly balance this contact's tangential gravity share"
        );
    }

    #[test]
    fn parking_brake_holds_a_preloaded_vertical_contact() {
        for scale in [1.0, 1e-24] {
            let mut contact = parking_contact(
                DVec3::new(0.0, -9.80665, 0.0),
                DVec3::Z,
                10000.0 * scale,
                487.5 * scale,
            );
            contact.friction_mu = 1.4;
            let force = parking_brake_force(&contact, |_| 1.0 / (487.5 * scale), 1.0 / 60.0).force;
            assert!(
                (force.y - 9.80665 * 487.5 * scale).abs() < 1e-9 * scale,
                "a vertical contact must resist tangential gravity at its physical force scale"
            );
        }
    }

    #[test]
    fn parking_preload_does_not_inflate_inertial_mass() {
        let mut contact = parking_contact(DVec3::new(0.0, -9.0, -1.0), DVec3::Y, 10000.0, 100.0);
        contact.friction_mu = 1.4;
        let force = parking_brake_force(&contact, |_| 1.0 / 100.0, 1.0 / 60.0).force;
        assert!((force.z - 100.0).abs() < 1.0e-9);
        let mut contact = parking_contact(DVec3::new(0.0, -9.80665, 0.0), DVec3::Z, 1000.0, 487.5);
        contact.friction_mu = 0.2;
        let limited = parking_brake_force(&contact, |_| 1.0 / 487.5, 1.0 / 60.0);
        assert!(
            (limited.force.y - 200.0).abs() < 1.0e-9 && !limited.holding,
            "insufficient adhesion must remain friction limited and release the hold"
        );
    }

    #[test]
    fn parking_brake_opposes_residual_contact_velocity() {
        let mass = 400.0 / 1.62;
        let mut contact = parking_contact(DVec3::new(0.0, -1.62, 0.0), DVec3::Y, 400.0, mass);
        contact.slip_velocity = DVec3::new(2.0, 0.0, -1.0);
        let force = parking_brake_force(&contact, |_| 1.0 / mass, 0.1).force;
        assert!(force.x < 0.0 && force.z > 0.0);
        assert!(force.length() <= 1.5 * 400.0 + 1.0e-9);
    }

    #[test]
    fn contact_compliance_is_the_rigid_body_effective_mass() {
        let body = tall_body();
        // Contact 1 m below the centre of mass: m·h²/I = 2 about the pitch axis.
        let compliance = body.compliance(DVec3::ZERO, DVec3::Z);
        assert!((compliance - (1.0 / 1_000.0 + 1.0 / 500.0)).abs() < 1.0e-15);
        // A push through the centre of mass turns nothing.
        assert!((body.compliance(DVec3::ZERO, DVec3::Y) - 1.0 / 1_000.0).abs() < 1.0e-15);
    }

    #[test]
    fn welded_bodies_have_the_inertia_of_their_union() {
        // Two halves of a 2 m rod of 2 kg, each a point mass at its own centre
        // plus its own inertia, about the shared centre.
        let half = |x: f64| ContactInertia {
            inverse_mass: 1.0,
            inverse_inertia: DMat3::from_diagonal(DVec3::new(10.0, 12.0, 12.0)),
            center: DVec3::new(x, 0.0, 0.0),
        };
        let rod = half(-0.5).welded(half(0.5));
        assert!(rod.center.length() < 1.0e-15);
        assert!((rod.inverse_mass - 0.5).abs() < 1.0e-15);
        // 2·(1/12 + 0.5²) = 2/3 kg m² across the rod, 0.2 kg m² along it.
        assert!((rod.inverse_inertia.z_axis.z - 1.5).abs() < 1.0e-12);
        assert!((rod.inverse_inertia.x_axis.x - 5.0).abs() < 1.0e-12);
    }

    #[test]
    fn a_single_contact_removes_the_slip_of_a_tall_body_in_one_step() {
        let body = tall_body();
        let dt = 1.0 / 60.0;
        let point = DVec3::ZERO;
        let velocity = DVec3::new(0.02, 0.0, 0.05);
        let mut contact = parking_contact(DVec3::ZERO, DVec3::Y, 2_000.0, 1_000.0);
        contact.slip_velocity = velocity;
        let parking =
            parking_brake_force(&contact, |direction| body.compliance(point, direction), dt);
        assert!(parking.holding);
        let (_, _, after) =
            stepped_contact_velocities(body, velocity, DVec3::ZERO, &[point], &[parking.force], dt);
        let residual = after[0] - DVec3::Y * after[0].dot(DVec3::Y);
        // The slip direction is not a principal direction of the contact
        // matrix, so the exact cancellation holds along the slip.
        assert!(residual.dot(velocity.normalize()).abs() < 1.0e-12);
        assert!(residual.length() < velocity.length());
    }

    #[test]
    fn shared_contacts_of_a_tall_body_never_add_kinetic_energy() {
        let body = tall_body();
        let dt = 1.0 / 60.0;
        let points = [
            DVec3::new(-1.0, 0.0, -1.2),
            DVec3::new(1.0, 0.0, -1.2),
            DVec3::new(-1.0, 0.0, 1.2),
            DVec3::new(1.0, 0.0, 1.2),
        ];
        let energy = |velocity: DVec3, spin: DVec3| {
            let inertia = body.inverse_inertia.inverse();
            0.5 * velocity.length_squared() / body.inverse_mass + 0.5 * spin.dot(inertia * spin)
        };
        for (mut velocity, mut spin) in [
            (DVec3::new(0.0, 0.0, 0.05), DVec3::ZERO),
            (DVec3::new(0.03, 0.0, -0.02), DVec3::new(0.01, 0.04, -0.02)),
            (DVec3::ZERO, DVec3::new(0.05, 0.0, 0.0)),
        ] {
            for _ in 0..200 {
                let before = energy(velocity, spin);
                let forces: Vec<DVec3> = points
                    .iter()
                    .map(|point| {
                        let mut contact = parking_contact(DVec3::ZERO, DVec3::Y, 500.0, 250.0);
                        contact.load_share = 0.25;
                        contact.slip_velocity = velocity + spin.cross(*point - body.center);
                        let parking = parking_brake_force(
                            &contact,
                            |direction| body.compliance(*point, direction),
                            dt,
                        );
                        assert!(parking.holding);
                        parking.force
                    })
                    .collect();
                (velocity, spin, _) =
                    stepped_contact_velocities(body, velocity, spin, &points, &forces, dt);
                assert!(energy(velocity, spin) <= before * (1.0 + 1.0e-12));
            }
            let slip = points
                .iter()
                .map(|point| {
                    let v = velocity + spin.cross(*point - body.center);
                    (v - DVec3::Y * v.y).length()
                })
                .fold(0.0, f64::max);
            assert!(slip < 1.0e-6, "contact slip must decay, was {slip:e} m/s");
        }
    }

    #[test]
    fn hold_anchor_returns_a_quarter_of_its_offset_per_step_and_releases_on_slip() {
        let dt = 1.0 / 60.0;
        let mass = 250.0;
        let offset = DVec3::new(0.0, 0.3, 1.0e-4);
        let mut contact = parking_contact(DVec3::new(0.0, -1.62, 0.0), DVec3::Y, 405.0, mass);
        contact.anchor_offset = Some(offset);
        let parking = parking_brake_force(&contact, |_| 1.0 / mass, dt);
        assert!(parking.holding);
        // The normal part of the offset is the suspension's, not the brake's.
        assert!(parking.force.x == 0.0 && parking.force.y.abs() < 1.0e-9);
        let returned = -parking.force.z / mass * dt * dt;
        assert!((returned - PARKING_HOLD_SPRING_PER_STEP * offset.z).abs() < 1.0e-15);

        // An anchored patch may return its stored work along the motion.
        contact.slip_velocity = DVec3::new(0.0, 0.0, -1.0e-4);
        let returning = parking_brake_force(&contact, |_| 1.0 / mass, dt);
        assert!(returning.holding && returning.force.dot(contact.slip_velocity) > 0.0);

        contact.slip_velocity = DVec3::ZERO;
        contact.anchor_offset = Some(DVec3::new(0.0, 0.0, 0.05));
        let slipping = parking_brake_force(&contact, |_| 1.0 / mass, dt);
        assert!(!slipping.holding);
        assert!((slipping.force.length() - 1.5 * 405.0).abs() < 1.0e-9);

        contact.anchor_offset = Some(offset);
        contact.brake_force = 0.5;
        let capped = parking_brake_force(&contact, |_| 1.0 / mass, dt);
        assert!(!capped.holding && (capped.force.length() - 0.5).abs() < 1.0e-12);
    }

    #[test]
    fn axle_step_conserves_work_and_keeps_physical_heat_passive() {
        let graph = TireLateralStiffnessGraph {
            minimum_normalized_load: 1.0,
            max_stiffness: 1200.0,
            rest_load: 400.0,
        };
        let radius = 0.4;
        let inertia = 6.8;
        let dt = 1.0 / 60.0;
        let damping = 0.45;
        for old in [-5.0, 0.0, 5.0] {
            for drive in [-400.0, 0.0, 400.0] {
                for hub in [-2.0, 0.0, 2.0] {
                    for lateral in [-1.0, 0.0, 1.0] {
                        for load in [0.0, 455.0] {
                            for brake in [0.0, 300.0] {
                                let patch = |w: f64| {
                                    tire_patch_force(
                                        8000.0,
                                        w * radius - hub,
                                        hub.abs().max((w * radius).abs()).max(0.1),
                                        hub.abs().max((w * radius).abs()).max(0.1),
                                        lateral,
                                        load,
                                        1.5,
                                        graph,
                                    )
                                };
                                let step = solve_axle_step(
                                    old,
                                    inertia,
                                    damping,
                                    drive,
                                    brake,
                                    radius * 1.5 * load,
                                    dt,
                                    |w| patch(w).0 * radius,
                                )
                                .unwrap();
                                for interval in
                                    step.intervals.into_iter().filter(|s| s.duration > 0.0)
                                {
                                    let w = interval.speed;
                                    let old = interval.start_speed;
                                    let dt = interval.duration;
                                    let (long, lat) = patch(w);
                                    let bearing_heat = damping * w * w;
                                    let brake_heat = -interval.brake_torque * (old + w) * 0.5;
                                    let tire_heat = long * (w * radius - hub) - lat * lateral;
                                    assert!(
                                        bearing_heat >= 0.0
                                            && brake_heat >= -1.0e-8
                                            && tire_heat >= -1.0e-8
                                    );
                                    assert!(long.hypot(lat) <= 1.5 * load + 1.0e-8);
                                    let stored = inertia * (w * w - old * old) / (2.0 * dt);
                                    let numerical = inertia * (w - old).powi(2) / (2.0 * dt)
                                        + interval.brake_torque * (old - w) * 0.5;
                                    let balance = drive * w
                                        - long * hub
                                        - lat * lateral
                                        - bearing_heat
                                        - brake_heat
                                        - tire_heat
                                        - stored
                                        - numerical;
                                    assert!(
                                        balance.abs() < 1.0e-6,
                                        "discrete work residual {balance}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn axle_brake_holds_and_airborne_bearing_drag_cannot_reverse_the_shaft() {
        let stopped = solve_axle_step(0.0, 2.0, 0.45, 200.0, 300.0, 0.0, 0.1, |_| 0.0).unwrap();
        assert_eq!(stopped.speed, 0.0);
        assert_eq!(stopped.intervals[0].brake_torque, -200.0);
        let damped = solve_axle_step(1.0, 2.0, 2000.0, 0.0, 0.0, 0.0, 0.1, |_| 0.0).unwrap();
        assert!(damped.speed >= 0.0 && damped.speed < 1.0);
        assert!(solve_axle_step(1.0, 2.0, -0.45, 0.0, 0.0, 0.0, 0.1, |_| 0.0).is_err());
    }

    #[test]
    fn a_brake_stop_retains_kinetic_heat_but_static_holding_has_no_work() {
        let step = solve_axle_step(1.0, 2.0, 0.0, 0.0, 100.0, 0.0, 0.1, |_| 0.0).unwrap();
        assert_eq!(step.speed, 0.0);
        let energy = step
            .intervals
            .iter()
            .map(|s| -s.brake_torque * (s.start_speed + s.speed) * 0.5 * s.duration)
            .sum::<f64>();
        assert!((energy - 1.0).abs() < 1.0e-12);
        let holding = solve_axle_step(0.0, 2.0, 0.0, 50.0, 100.0, 0.0, 0.1, |_| 0.0).unwrap();
        assert_eq!(holding.speed, 0.0);
        assert_eq!(holding.intervals[0].start_speed, 0.0);
    }

    #[test]
    fn an_unanchored_parking_contact_never_propels_an_existing_slip() {
        let velocity = DVec3::new(0.0, 0.0, 0.001);
        let mass = 400.0 / 1.62;
        let mut contact = parking_contact(DVec3::new(0.0, -1.62, -0.8), DVec3::Y, 400.0, mass);
        contact.slip_velocity = velocity;
        let force = parking_brake_force(&contact, |_| 1.0 / mass, 1.0 / 60.0).force;
        assert!(force.dot(velocity) <= 1.0e-12);
    }

    #[test]
    fn saturated_drive_uses_current_candidate_after_a_small_residual_reversal() {
        let traction = |w: f64| (8_000.0 * (w * 0.4)).clamp(-1.5 * 455.0, 1.5 * 455.0);
        let step = solve_axle_step(
            -1.0e-3,
            6.8,
            0.0,
            400.0,
            0.0,
            0.4 * 1.5 * 455.0,
            1.0 / 60.0,
            |w| traction(w) * 0.4,
        )
        .unwrap();
        let force = traction(step.speed);
        assert!(force > 0.0);
    }
}

/// Suspension normal-force magnitude: spring `k·x` plus damping `c·v`, with the
/// DAMPING bounded to ±spring so the total stays in `[0, 2·spring]` without a
/// `.max(0)` cliff. The cliff (clamping the *total* to ≥0) dropped damping on the
/// rebound half-cycle → an undamped suspension limit-cycle (the forward+turn
/// jitter); unbounded `c·v` also spiked the force on hard hits. Bounding the
/// damping term fixes both. The total is capped at [`MAX_SUSPENSION_FORCE_N`],
/// so a wheel spawned intersecting terrain can't launch the rover.
fn suspension_force_mag(compression: f64, spring_k: f64, relative_vel: f64, damping_c: f64) -> f64 {
    let spring = compression * spring_k;
    let damping = (relative_vel * damping_c).clamp(-spring, spring);
    (spring + damping).clamp(0.0, MAX_SUSPENSION_FORCE_N)
}

/// equation, simulating the behavior of a physical tire and strut.
#[derive(Component, Debug, Default)]
struct WheelCastState {
    enabled_before_native_cast: bool,
    outline: Option<WheelOutline>,
}

/// The tire's cylinder, prepared for the ground sweep.
#[derive(Debug)]
struct WheelOutline {
    radius: f64,
    width: f64,
    axle: DVec3,
    shape: Collider,
    /// Turns the shape's own axis onto the wheel-local axle.
    basis: Quat,
}

impl WheelOutline {
    /// Width of a tire whose width is not authored: a disc in the middle plane.
    const DISC_WIDTH_M: f64 = 1.0e-3;

    /// `None` for a wheel without a radius or an axle, which has no outline.
    fn new(wheel: &WheelRaycast) -> Option<Self> {
        let axle = wheel.axle_axis.try_normalize()?;
        if !(wheel.wheel_radius.is_finite() && wheel.wheel_radius > 0.0) {
            return None;
        }
        // Avian's collider scalars are f32.
        let shape = Collider::cylinder(
            wheel.wheel_radius as f32,
            wheel.wheel_width.max(Self::DISC_WIDTH_M) as f32,
        );
        Some(Self {
            radius: wheel.wheel_radius,
            width: wheel.wheel_width,
            axle: wheel.axle_axis,
            shape,
            basis: Quat::from_rotation_arc(Vec3::Y, axle.as_vec3()),
        })
    }

    fn describes(&self, wheel: &WheelRaycast) -> bool {
        self.radius == wheel.wheel_radius
            && self.width == wheel.wheel_width
            && self.axle == wheel.axle_axis
    }
}

#[derive(Component, Debug, Clone, Reflect)]
#[require(WheelCastState, ParkingHold)]
#[reflect(Component, Default)]
pub struct WheelRaycast {
    /// Port mapping for suspension telemetry.
    pub suspension_port: Entity,
    /// Port mapping for drive torque actuation.
    pub drive_port: Entity,
    /// Port mapping for the measured shaft speed fed back to the solved network.
    pub speed_port: Entity,
    /// Port mapping for the final wheel heading command.
    pub heading_port: Entity,
    /// Radius of the tire (effectively the minimum offset from ground).
    pub wheel_radius: f64,
    /// Full authored tire width used by generic presentation consumers.
    pub wheel_width: f64,
    /// Rest rotation of the child that draws the wheel prim's own mesh, from
    /// its USD geometry basis. `None` when an authored render root draws the
    /// wheel. This is a render-boundary quaternion; physics state remains f64.
    pub visual_mount_basis: Option<Quat>,
    /// Resultant normal force from the last physics tick, used for friction calculations.
    pub last_normal_force: f64,
    /// Drives the visible spin of the wheel mesh.
    pub spin_angle: f64,
    /// wheelspin/skid, and free-runs (driven by torque vs bearing drag) in the air.
    pub spin_velocity: f64,
    /// `½·m·r²` that resists changes in spin (unless `moment_of_inertia` is set).
    pub mass: f64,
    /// When `> 0` it overrides the mass-derived `½·m·r²`.
    pub moment_of_inertia: f64,
    /// the hub in its own right — never inferred from the drive torque.
    pub bearing_damping: f64,
    /// Caps the traction torque at `μ·N`, above which the tire breaks loose.
    pub friction_mu: f64,
    /// Longitudinal force per dimensionless slip, N, before Coulomb saturation.
    pub slip_stiffness: f64,
    /// one number instead of two independently-fudged ones.
    pub tire_force: DVec3,
    /// World-frame rolling-resistance moment, committed with the tire force.
    pub tire_rolling_torque: DVec3,
    /// like ice.
    /// Standard PhysX tire lateral stiffness graph evaluated at the contact
    /// load. The force is clamped with the load-dependent Coulomb cone after
    /// the graph law is evaluated.
    pub lateral_stiffness_graph: TireLateralStiffnessGraph,
    pub soil_side_force_curve: SoilSideForceCurve,
    /// Lowest carriage speed at which `soil_side_force_curve` was measured.
    /// The soil contact blends from quasi-steady shear to that curve up to it.
    pub min_validated_speed: f64,
    /// Standard vehicle-level minimum longitudinal slip denominators, m/s.
    pub slip_denominators: TireSlipDenominators,
    /// traction torque the wheel locks and skids.
    pub brake_torque_max: f64,
    /// Heading rotation axis in the wheel's local frame
    /// (USD `lunco:wheel:headingAxis`, required).
    /// `+Y` (yaw) reproduces a flat-ground car steer; a motorcycle's
    /// raked steering head tilts this (e.g. `(0, cos θ, sin θ)`) so the front
    /// wheel steers about the fork axis, not vertical.
    pub heading_axis: DVec3,
    /// Authored wheel-local cylinder axle (`UsdGeomCylinder.axis`).
    pub axle_axis: DVec3,
    /// Fixed-step steering rotation consumed by wheel physics. The entity's
    /// `Transform` mirrors this value for presentation; physics never reads it
    /// back, since Avian interpolation may change that transform between ticks.
    pub heading_rotation: DQuat,
}

/// **USD is the sole source of a wheel's physical numbers.**
///
/// Physical parameters are zero except for documented standard longitudinal
/// slip-denominator defaults. `Default` supplies the
/// struct-update base for `WheelParams::to_wheel_raycast`, which immediately
/// overwrites all of them from the composed stage via `apply_to_raycast`. The
/// reader (`lunco_usd_sim_authoring::wheel_params`) requires each attribute and reports a
/// collected missing-attribute error, so an unauthored wheel FAILS rather than
/// silently inheriting numbers nobody wrote. A zeroed wheel that ever reaches
/// the world is therefore visibly inert (no drive, no grip) instead of quietly
/// plausible — which is the point.
///
/// `heading_axis` is `+Y` because a zero vector is not a rotation axis at all;
/// `lunco:wheel:headingAxis` is required and overwrites it.
impl Default for WheelRaycast {
    fn default() -> Self {
        Self {
            suspension_port: Entity::PLACEHOLDER,
            drive_port: Entity::PLACEHOLDER,
            speed_port: Entity::PLACEHOLDER,
            heading_port: Entity::PLACEHOLDER,
            wheel_radius: 0.0,
            wheel_width: 0.0,
            visual_mount_basis: None,
            last_normal_force: 0.0,
            spin_angle: 0.0,
            spin_velocity: 0.0,
            mass: 0.0,
            moment_of_inertia: 0.0,
            bearing_damping: 0.0,
            friction_mu: 0.0,
            slip_stiffness: 0.0,
            lateral_stiffness_graph: TireLateralStiffnessGraph::default(),
            soil_side_force_curve: Default::default(),
            min_validated_speed: 0.0,
            slip_denominators: TireSlipDenominators::default(),
            tire_force: DVec3::ZERO,
            tire_rolling_torque: DVec3::ZERO,
            brake_torque_max: 0.0,
            heading_axis: DVec3::Y,
            axle_axis: DVec3::ZERO,
            heading_rotation: DQuat::IDENTITY,
        }
    }
}

impl WheelRaycast {
    /// Where the ground touches the tire: the point at which the suspension and
    /// tire forces act, in the frame of `hub_position`.
    ///
    /// `hit` is this wheel's published contact, whose distance runs from the
    /// strut top along the wheel's local -Y to the lowest point of the tire. The
    /// contact lies on the tire's outline in its middle plane, where the outline
    /// faces the contact normal: below the hub on level ground, ahead of it on a
    /// step the wheel is climbing.
    pub fn contact_point(
        &self,
        hub_position: DVec3,
        hub_rotation: DQuat,
        rest_length: f64,
        hit: &RayHitData,
    ) -> DVec3 {
        let up = hub_rotation * DVec3::Y;
        let center = hub_position + up * (rest_length - f64::from(hit.distance));
        center - self.outline_direction(hub_rotation, hit.normal.as_dvec3()) * self.wheel_radius
    }

    /// Unit direction from the contact to the wheel's centre: the contact normal
    /// within the wheel's middle plane.
    fn outline_direction(&self, hub_rotation: DQuat, normal: DVec3) -> DVec3 {
        let axle = (hub_rotation * self.axle_axis).normalize_or_zero();
        (normal - axle * normal.dot(axle))
            .try_normalize()
            .unwrap_or(hub_rotation * DVec3::Y)
    }

    /// The tire's angular velocity about its axle in rad/s (signed: positive is
    /// forward roll). Real physical state — e.g. wheel-encoder odometry can
    /// integrate ground distance as `spin_velocity * wheel_radius`.
    #[inline]
    pub fn axle_angular_velocity(&self) -> f64 {
        self.spin_velocity
    }

    /// Surface (contact-patch) speed implied by the current spin, `ω · r` in m/s.
    /// Compare against chassis ground speed to recover the slip ratio.
    #[inline]
    pub fn surface_speed(&self) -> f64 {
        self.spin_velocity * self.wheel_radius
    }

    /// Complete rotational inertia about the axle in kg·m²: the authored tire
    /// and attached drivetrain assembly inertia (`physxVehicleWheel:moi`), or
    /// the solid-disk estimate `½·m·r²` when the field is omitted. Avian owns
    /// this state at the Modelica co-simulation boundary, so composed USD
    /// wheels author the total rather than integrating a second shaft state.
    /// Returns `None`
    /// when the runtime projection does not contain a finite, positive
    /// physical input or when the combined inertia is not usable.
    #[inline]
    pub fn axle_inertia(&self) -> Option<f64> {
        let tire = if self.moment_of_inertia.is_finite() && self.moment_of_inertia > 0.0 {
            self.moment_of_inertia
        } else {
            if !(self.wheel_radius.is_finite()
                && self.wheel_radius > 0.0
                && self.mass.is_finite()
                && self.mass > 0.0)
            {
                return None;
            }
            0.5 * self.mass * self.wheel_radius * self.wheel_radius
        };
        (tire.is_finite() && tire > 0.0).then_some(tire)
    }
}

fn report_wheel_force_error(
    commands: &mut Commands,
    error: lunco_physics::ForceAdmissionError,
    holds: Option<&mut lunco_physics::PhysicsHolds>,
    faults: Option<&mut lunco_core::RuntimeFaults>,
    physics_time: Option<&mut Time<Physics>>,
) {
    if let Some(holds) = holds {
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
    }
    if let Some(time) = physics_time {
        time.pause();
        time.advance_by(std::time::Duration::ZERO);
    }
    if let Some(faults) = faults {
        faults.raise(
            "mobility-native-force-range-invalid",
            Some(error.body),
            "wheel contact force",
            error.detail.clone(),
        );
    }
    lunco_core::trigger_runtime_error(
        commands,
        "mobility-native-force-range-invalid",
        error.detail,
    );
}

/// System solving the vertical suspension dynamics.
///
/// **Logic**: Reads the ground contact of the tire's outline. If it lies
/// within the suspension travel range, it applies an upward force to the
/// parent chassis based on the compression distance and relative velocity.
///
/// **Suspension model**: Spring-damper using Hooke's law:
/// `F = k * compression + c * relative_velocity`
/// Damping is bidirectional — it resists both compression and extension
/// to prevent oscillation. Force is only applied upward (along hit normal)
/// to avoid pulling the chassis into the ground.
///
/// **Geometry**: the wheel entity transform is the AXLE. The strut top is
/// [`strut_offset`] above it and the strut points straight down, so the contact's
/// distance runs from the strut top to the lowest point of the tire and the
/// spring is compressed when it is less than `rest_length`. For a zero-travel wheel that is any
/// penetration of the tire into the ground. The wheel visual is positioned
/// at `ground_y + wheel_radius`, which in wheel-local Y is the compression, so an
/// unloaded wheel draws exactly at its authored mount.
fn apply_wheel_suspension(
    mut q_wheels: Query<
        (
            Entity,
            Option<&lunco_physics::PhysicsOrderKey>,
            &mut WheelRaycast,
            &Suspension,
            &RayHits,
            &WheelBodyMount,
            Option<&raycast_travel::RaycastStopLoad>,
        ),
        Without<lunco_core::SimulationObjectPaused>,
    >,
    mut bodies: ParamSet<(Query<lunco_physics::AvianForceState>, Query<Forces>)>,
    q_modes: Query<(&RigidBody, Has<RigidBodyDisabled>)>,
    owners: Query<&ColliderOf>,
    mut pending: Local<Vec<lunco_physics::BodyForce>>,
    mut force_scratch: Local<lunco_physics::ForceBatchScratch>,
    mut commands: Commands,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut physics_time: Option<ResMut<Time<Physics>>>,
) {
    let order = match lunco_physics::ordered_physics_entities(
        q_wheels.iter_mut().map(|(entity, key, ..)| (entity, key)),
        "raycast wheel suspension",
    ) {
        Ok(order) => order,
        Err(invalid) => {
            lunco_physics::report_invalid_physics_order(
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                physics_time.as_deref_mut(),
                "physics-wheel-order-invalid",
                &invalid,
            );
            return;
        }
    };
    pending.clear();
    {
        let states = bodies.p0();
        for entity in order {
            let Ok((_, _, mut wheel, susp, hits, mount, stop)) = q_wheels.get_mut(entity) else {
                continue;
            };
            wheel.last_normal_force = 0.0;
            let Ok(carrier) = states.get(mount.body) else {
                continue;
            };
            let (hub, heading) = wheel_hub_pose(
                carrier.position(),
                GridRot(carrier.rotation().as_dquat()),
                mount.local.translation,
                mount.local.rotation * wheel.heading_rotation,
            );
            let contact = hits
                .iter_sorted()
                .find(|hit| hit.normal.is_finite() && hit.normal.length_squared() > 1.0e-12);
            let Some(hit) = contact else {
                continue;
            };
            let support = raycast_travel::support_body(hit.entity, &owners);
            if support == mount.body {
                continue;
            }
            let Ok(support_state) = states.get(support) else {
                continue;
            };
            let distance = f64::from(hit.distance);
            if distance >= susp.rest_length {
                continue;
            }
            let point = wheel.contact_point(hub.0, heading.0, susp.rest_length, &hit);
            let relative_velocity = carrier.velocity_at_point(GridPos(point)).as_dvec3()
                - support_state.velocity_at_point(GridPos(point)).as_dvec3();
            let force_magnitude = suspension_force_mag(
                susp.rest_length - distance,
                susp.spring_k,
                -relative_velocity.dot(hit.normal.as_dvec3()),
                susp.damping_c,
            );
            let force = hit.normal.as_dvec3() * force_magnitude;
            wheel.last_normal_force = force_magnitude + stop.map_or(0.0, |load| load.0);
            let carrier_dynamic = q_modes
                .get(mount.body)
                .is_ok_and(|(mode, disabled)| *mode == RigidBody::Dynamic && !disabled);
            if !carrier_dynamic {
                continue;
            }
            pending.push(lunco_physics::BodyForce {
                local_force: DVec3::ZERO,
                body: mount.body,
                force,
                point: Some(lunco_spatial::coords::GridPos(point)),
                torque: DVec3::ZERO,
                wake: false,
            });
            if q_modes
                .get(support)
                .is_ok_and(|(mode, disabled)| *mode == RigidBody::Dynamic && !disabled)
            {
                pending.push(lunco_physics::BodyForce {
                    local_force: DVec3::ZERO,
                    body: support,
                    force: -force,
                    point: Some(lunco_spatial::coords::GridPos(point)),
                    torque: DVec3::ZERO,
                    wake: false,
                });
            }
        }
        if let Err(error) =
            lunco_physics::prepare_force_batch(&states, &pending, &mut force_scratch)
        {
            report_wheel_force_error(
                &mut commands,
                error,
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                physics_time.as_deref_mut(),
            );
            return;
        }
    }
    if let Err(error) = lunco_physics::apply_force_batch(&mut bodies.p1(), &pending) {
        report_wheel_force_error(
            &mut commands,
            error,
            holds.as_deref_mut(),
            faults.as_deref_mut(),
            physics_time.as_deref_mut(),
        );
    }
}

/// Keep each raycast wheel's avian `Position` in the grid-ABSOLUTE physics frame
/// so its suspension `RayCaster` originates at the true chassis-up strut top —
/// not at the wheel's big_space RENDER-frame `GlobalTransform`. The caster
/// follows the solved hub frame: origin, suspension travel, contact lever and
/// wheel presentation must describe the same strut line on tilted vehicles.
///
/// avian's `update_ray_caster_positions` derives the ray origin from an entity's
/// own `Position`/`Rotation` when present, falling back to its `GlobalTransform`
/// only when they're absent. A raycast wheel now carries them (spawned in
/// `lunco-usd-sim::setup_raycast_wheel`) but is NOT a physics body, so nothing
/// else maintains them: the big_space bridge disables avian's
/// `transform_to_position` and only syncs `BridgeShadow`-carrying bodies (a bare
/// wheel has neither `RigidBody` nor `Collider`). Without this system the ray
/// would cast from the origin-relative render frame and — at an elevated site
/// (≈ +1945 m grid-absolute vs ≈ −53 m render, a ~2 km gap) — miss the terrain
/// collider entirely, leaving `last_normal_force` at 0 so `apply_wheel_drive`
/// has no positive contact load. That is the flat-sandbox-works /
/// elevated-moonbase-fails split: near the origin the two frames coincide.
///
/// We compose the chassis' solved grid-absolute pose with the wheel's local
/// transform via `wheel_hub_pose` — exactly how the suspension/drive force point
/// is built — running AFTER the physics step (fresh chassis pose) and BEFORE the
/// spatial query, so the cast sees this tick's pose.
fn sync_raycast_wheel_physics_pose(
    mut q_wheels: Query<
        (
            Entity,
            &WheelRaycast,
            &mut Position,
            &mut Rotation,
            &mut RayCaster,
            &WheelBodyMount,
            &Suspension,
        ),
        (
            With<WheelRaycast>,
            Without<lunco_core::SimulationObjectPaused>,
        ),
    >,
    q_chassis: Query<
        (
            &Position,
            &Rotation,
            &LinearVelocity,
            &AngularVelocity,
            &ComputedCenterOfMass,
            Option<&ConstantLinearAcceleration>,
        ),
        (With<RigidBody>, Without<WheelRaycast>),
    >,
    physics_time: Res<Time<Physics>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    for (wheel_entity, wheel, mut wpos, mut wrot, mut raycaster, mount, suspension) in
        q_wheels.iter_mut()
    {
        if let Ok((cpos, crot, velocity, angular_velocity, center, acceleration)) =
            q_chassis.get(mount.body)
        {
            let (hub_pos, hub_rot) = wheel_hub_pose(
                GridPos(cpos.0),
                GridRot(crot.0.as_dquat()),
                mount.local.translation,
                mount.local.rotation * wheel.heading_rotation,
            );
            // Avian transforms this local origin and NEG_Y direction by the
            // same solved hub rotation that WheelRaycast::contact_point uses.
            let ray_origin =
                DVec3::Y * suspension_ray_origin(suspension.rest_length, wheel.wheel_radius);
            let lead_in = suspension_ray_lead_in(suspension.rest_length, wheel.wheel_radius);
            // Discover a support before the next master step can cross the
            // bump stop. This extends the query only; spring/contact consumers
            // still qualify physical contact against the authored rest length.
            let lever = hub_pos.0 - (cpos.0 + crot.0.as_dquat() * center.0.as_dvec3());
            let point_velocity = velocity.0.as_dvec3() + angular_velocity.0.as_dvec3().cross(lever);
            let step = physics_time.delta_secs_f64();
            let swept_distance = point_velocity.length() * step
                + acceleration.map_or(0.0, |a| 0.5 * f64::from(a.0.length()) * step * step);
            let ray_distance =
                suspension_ray_max_distance(lead_in + suspension.rest_length + swept_distance);
            // A NaN rotation or origin poisons the cast and avian asserts on it.
            // avian's `raycast` asserts `origin.is_finite()` and takes the whole
            // app down with it. Do not leave the wheel on an old pose and let the
            // next system interpret that pose as current physics. Record the
            // invalid source as a terminal scene fault; the fault gate pauses
            // force production and the scene lifecycle owns the explicit reset.
            if !hub_pos.0.is_finite()
                || !hub_rot.0.is_finite()
                || !ray_origin.is_finite()
                || !ray_distance.is_finite()
                || ray_distance > f64::from(f32::MAX)
            {
                if let Some(holds) = holds.as_deref_mut() {
                    holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
                }
                if let Some(faults) = faults.as_deref_mut() {
                    if faults.raise(
                        "mobility-nonfinite-wheel-pose",
                        Some(wheel_entity),
                        "raycast wheel",
                        format!(
                            "hub_position={:?}, hub_rotation={:?}, ray_origin={:?}, chassis={:?}",
                            hub_pos.0, hub_rot.0, ray_origin, mount.body,
                        ),
                    ) {
                        error!(
                            "[mobility] terminal runtime failure: non-finite raycast wheel pose on {wheel_entity:?}"
                        );
                    }
                }
                continue;
            }
            // Compare-gate like the bridge's writeback: the hub pose and local
            // origin are deterministic functions of the chassis pose and the
            // wheel's local transform, so an idle chassis recomputes bit-identical
            // values — exact compare, no epsilon. Writing unconditionally dirtied
            // every wheel's physics state on every parked tick.
            if wpos.0 != hub_pos.0 {
                wpos.0 = hub_pos.0;
            }
            if raycaster.origin != ray_origin {
                raycaster.origin = ray_origin;
            }
            // Explicit Avian query scalar boundary; physical parameters remain f64.
            if raycaster.max_distance != ray_distance as f32 {
                raycaster.max_distance = ray_distance as f32;
            }
            if wrot.0 != hub_rot.0.as_quat() {
                wrot.0 = hub_rot.0.as_quat();
            }
        }
    }
}

/// Keep Avian's generic ray-pose update but prevent its serial ray loop from
/// doing the wheel casts. The configured enabled state is restored immediately
/// after the shared query pass.
fn suppress_native_wheel_raycasts(
    mut wheels: Query<(&mut RayCaster, &mut WheelCastState), With<WheelRaycast>>,
) {
    for (mut caster, mut state) in &mut wheels {
        state.enabled_before_native_cast = caster.enabled;
        caster.enabled = false;
    }
}

/// Find what each wheel stands on, by sweeping the tire's cylinder down the
/// suspension axis through Avian's collider trees.
///
/// The round outline meets a step, a ramp's edge or a gap gradually, so the hub
/// follows the path of a rolling circle. The sweep starts with the lowest point
/// of the tire at the [`RayCaster`]'s origin and uses its range and filter. The
/// result is one [`RayHits`] entry whose distance runs from the strut top to the
/// lowest point of the tire, see [`suspension_ray_lead_in`]; its normal points
/// from the contact to the wheel. [`WheelRaycast::contact_point`] gives the
/// contact itself.
///
/// A surface above the wheel's centre blocks a wheel and does not carry it. There
/// the caster's own ray, which also reaches a surface that the tire has sunk
/// into, finds the ground below the hub.
fn sweep_wheel_ground_contacts(
    mut wheels: Query<(
        Entity,
        &mut RayCaster,
        &mut RayHits,
        &mut WheelCastState,
        &WheelRaycast,
        &Suspension,
        &Rotation,
    )>,
    spatial_query: SpatialQuery,
    diagnostics: Option<ResMut<SpatialQueryDiagnostics>>,
) {
    let started = bevy::platform::time::Instant::now();
    wheels.par_iter_mut().for_each(
        |(entity, mut caster, mut hits, mut state, wheel, suspension, rotation)| {
            if state.enabled_before_native_cast {
                if caster.ignore_self {
                    caster.query_filter.excluded_entities.insert(entity);
                } else {
                    caster.query_filter.excluded_entities.remove(&entity);
                }
                if state
                    .outline
                    .as_ref()
                    .is_none_or(|outline| !outline.describes(wheel))
                {
                    state.outline = WheelOutline::new(wheel);
                }

                let travel = wheel_axle::suspension_travel(suspension, &hits);
                let lead_in = suspension_ray_lead_in(suspension.rest_length, wheel.wheel_radius);
                let swept = state.outline.as_ref().and_then(|outline| {
                    sweep_outline(
                        &spatial_query,
                        &caster,
                        outline,
                        wheel,
                        rotation.0,
                        suspension.rest_length + lead_in - travel,
                    )
                });
                let hit = swept.or_else(|| {
                    spatial_query.cast_ray(
                        caster.global_origin(),
                        caster.global_direction(),
                        caster.max_distance,
                        caster.solid,
                        &caster.query_filter,
                    )
                });
                hits.clear();
                if let Some(mut hit) = hit {
                    // Explicit Avian query scalar boundary.
                    hit.distance = (f64::from(hit.distance) - lead_in) as f32;
                    hits.push(hit);
                }
            } else if !hits.is_empty() {
                hits.clear();
            }

            caster.enabled = state.enabled_before_native_cast;
        },
    );
    if let Some(mut diagnostics) = diagnostics {
        diagnostics.update_ray_casters = started.elapsed();
    }
}

/// Sweep one wheel's outline from the caster's origin, and return the contact as
/// a ray hit with the distance that the tire's lowest point travelled.
///
/// `center_drop` is how far along the sweep the wheel's centre was after the last
/// step. A contact above it is an obstacle, not ground.
fn sweep_outline(
    spatial_query: &SpatialQuery,
    caster: &RayCaster,
    outline: &WheelOutline,
    wheel: &WheelRaycast,
    hub_rotation: Quat,
    center_drop: f64,
) -> Option<RayHitData> {
    let direction = caster.global_direction();
    let up = -direction.as_dvec3();
    let hit = spatial_query.cast_shape(
        &outline.shape,
        caster.global_origin() + up * outline.radius,
        hub_rotation * outline.basis,
        direction,
        &ShapeCastConfig {
            max_distance: caster.max_distance,
            // A wall that the tire already touches must not end the sweep.
            ignore_origin_penetration: true,
            ..ShapeCastConfig::DEFAULT
        },
        &caster.query_filter,
    )?;
    let normal = hit.normal1.as_dvec3().try_normalize()?;
    let outward = wheel.outline_direction(hub_rotation.as_dquat(), normal);
    let contact_drop = f64::from(hit.distance) + outline.radius * outward.dot(up);
    (normal.dot(up) > 0.0 && contact_drop > center_drop).then_some(RayHitData {
        entity: hit.entity,
        distance: hit.distance,
        normal: hit.normal1,
    })
}

/// System applying longitudinal drive torque and lateral friction.
///
/// **Theory**: Drive force is applied along the wheel's forward vector at the
/// world-space contact point. Both longitudinal (forward/back) and lateral
/// (side-to-side) friction are computed using a Coulomb friction model where
/// the maximum friction force is `mu * normal_force`. This prevents the rover
/// from sliding like it's on ice and limits drive force to what the tire can
/// actually grip.
///
/// A braked wheel at zero spin is a locked patch: [`parking_brake_force`]
/// replaces the rolling tire force and [`ParkingHold`] keeps its anchor on the
/// support for as long as the patch holds.
fn apply_wheel_drive(
    mut q_wheels: Query<
        (
            Entity,
            Option<&lunco_physics::PhysicsOrderKey>,
            &WheelRaycast,
            &Suspension,
            &RayHits,
            &WheelBodyMount,
            Option<&WheelHeatPorts>,
            &mut ParkingHold,
        ),
        Without<lunco_core::SimulationObjectPaused>,
    >,
    mut q_ports: ParamSet<(Query<&Port>, Query<&mut Port>)>,
    // Force must land only on a body the solver will integrate. A disabled body
    // (frozen while its program compiles, say) never has its accumulators
    // cleared, so force applied to it is stored, not spent, and discharges in
    // full on the step that eventually runs — see `lunco_physics::Integrable`.
    mut bodies: ParamSet<(Query<lunco_physics::AvianForceState>, Query<Forces>)>,
    q_traits: Query<(
        &RigidBody,
        Has<RigidBodyDisabled>,
        &ComputedMass,
        &ComputedAngularInertia,
        &ComputedCenterOfMass,
        Option<&InputPorts>,
        Option<&lunco_physics::kinematics::LocalGravity>,
    )>,
    owners: Query<&ColliderOf>,
    mut pending: Local<Vec<lunco_physics::BodyForce>>,
    mut force_scratch: Local<lunco_physics::ForceBatchScratch>,
    mut total_normal_load: Local<std::collections::HashMap<Entity, f64>>,
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut physics_time: Option<ResMut<Time<Physics>>>,
) {
    let order = match lunco_physics::ordered_physics_entities(
        q_wheels.iter().map(|(entity, key, ..)| (entity, key)),
        "raycast wheel tire force",
    ) {
        Ok(order) => order,
        Err(invalid) => {
            lunco_physics::report_invalid_physics_order(
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                physics_time.as_deref_mut(),
                "physics-wheel-order-invalid",
                &invalid,
            );
            return;
        }
    };
    let dt = time.delta_secs_f64();
    pending.clear();
    {
        let states = bodies.p0();

        // Stable summation in the same physics order used to apply contact forces.
        total_normal_load.clear();
        for entity in &order {
            if let Ok((_, _, wheel, _, hits, mount, _, _)) = q_wheels.get(*entity) {
                if hits
                    .iter_sorted()
                    .any(|hit| hit.normal.is_finite() && hit.normal.length_squared() > 1.0e-12)
                    && contact_has_positive_load(wheel.last_normal_force)
                {
                    *total_normal_load.entry(mount.body).or_default() += wheel.last_normal_force;
                }
            }
        }
        for entity in order {
            let Ok((_, _, wheel, susp, hits, mount, heat_ports, mut hold)) =
                q_wheels.get_mut(entity)
            else {
                continue;
            };
            // The anchor survives this step only if the locked patch holds.
            let mut anchor = None;
            'patch: {
                let parent_entity = mount.body;
                let (
                    Ok(forces),
                    Ok((body, disabled, mass, inertia, center_of_mass, inputs, gravity)),
                ) = (states.get(parent_entity), q_traits.get(parent_entity))
                else {
                    break 'patch;
                };
                if disabled {
                    break 'patch;
                }
                // Prescribed-motion carriers do not receive dynamic tire forces.
                if *body != RigidBody::Dynamic {
                    break 'patch;
                }
                let Some(drive_torque) = q_ports
                    .p0()
                    .get(wheel.drive_port)
                    .map(|port| port.value)
                    .ok()
                else {
                    break 'patch;
                };
                let (hub_pos_world, hub_rot_world) = wheel_hub_pose(
                    forces.position(),
                    GridRot(forces.rotation().as_dquat()),
                    mount.local.translation,
                    mount.local.rotation * wheel.heading_rotation,
                );
                // Traction only exists while the tire touches the ground.
                let Some(hit) = hits
                    .iter_sorted()
                    .find(|hit| hit.normal.is_finite() && hit.normal.length_squared() > 1.0e-12)
                else {
                    break 'patch;
                };
                let normal_force = wheel.last_normal_force;
                if !contact_has_positive_load(normal_force) {
                    break 'patch;
                }

                // The tyre force belongs at the contact point, not at the hub:
                // the wheel-radius moment sets the load transfer that the next
                // suspension sample reads.
                let contact_point =
                    wheel.contact_point(hub_pos_world.0, hub_rot_world.0, susp.rest_length, &hit);
                let support = raycast_travel::support_body(hit.entity, &owners);
                if support == parent_entity {
                    break 'patch;
                }
                let Ok(support_state) = states.get(support) else {
                    break 'patch;
                };
                let relative_velocity = forces.velocity_at_point(GridPos(contact_point)).as_dvec3()
                    - support_state
                        .velocity_at_point(GridPos(contact_point))
                        .as_dvec3();
                let braking = inputs.is_some_and(|input| input.brake_active);
                // A tire patch is a persistent contact reaction. Reapplying
                // that reaction must not wake an otherwise settled chassis;
                // Avian will consume it whenever the body is already in an
                // active island. A drive or brake command is different: it
                // is an authored wake-up event and must use the regular
                // accumulator so a parked rover responds immediately.
                let commanded = drive_torque != 0.0 || braking;
                // A locked wheel provides static friction: it balances this
                // contact's share of tangential gravity, removes the measured
                // slip and holds the patch at its anchor. The authored tire
                // friction and brake torque remain the hard limits; a slope
                // steeper than the tire can hold still slides. A locked patch
                // has one Coulomb cone, so this force replaces the rolling
                // tire force that `update_wheel_spin` solved for this tick.
                let locked_gravity = gravity.filter(|_| braking && wheel.spin_velocity == 0.0);
                let locked = locked_gravity.is_some();
                let force = if let Some(gravity) = locked_gravity {
                    let carrier_inertia = match ContactInertia::read(
                        mass,
                        inertia,
                        center_of_mass,
                        forces.position().0,
                        forces.rotation().as_dquat(),
                    ) {
                        Ok(inertia) => inertia,
                        Err(detail) => {
                            report_contact_inertia_error(
                                parent_entity,
                                detail,
                                holds.as_deref_mut(),
                                faults.as_deref_mut(),
                            );
                            return;
                        }
                    };
                    let support_position = support_state.position().0;
                    let support_rotation = support_state.rotation().as_dquat().normalize();
                    // A dynamic support receives the reaction and yields to it.
                    let support_inertia = match q_traits.get(support) {
                        Ok((mode, disabled, mass, inertia, center_of_mass, ..))
                            if *mode == RigidBody::Dynamic && !disabled =>
                        {
                            match ContactInertia::read(
                                mass,
                                inertia,
                                center_of_mass,
                                support_position,
                                support_rotation,
                            ) {
                                Ok(inertia) => Some(inertia),
                                Err(detail) => {
                                    report_contact_inertia_error(
                                        support,
                                        detail,
                                        holds.as_deref_mut(),
                                        faults.as_deref_mut(),
                                    );
                                    return;
                                }
                            }
                        }
                        _ => None,
                    };
                    let held = hold.anchor.filter(|held| held.support == Some(support));
                    let load_share = normal_force / total_normal_load[&parent_entity];
                    let parking = parking_brake_force(
                        &ParkingContact {
                            gravity: gravity.acceleration(),
                            normal: hit.normal.as_dvec3(),
                            normal_force,
                            supported_mass: f64::from(mass.value()) * load_share,
                            load_share,
                            friction_mu: wheel.friction_mu,
                            brake_force: (wheel.brake_torque_max - drive_torque.abs()).max(0.0)
                                / wheel.wheel_radius,
                            slip_velocity: relative_velocity,
                            anchor_offset: held.map(|held| {
                                contact_point
                                    - (support_position + support_rotation * held.support_point)
                            }),
                        },
                        |direction| {
                            carrier_inertia.compliance(contact_point, direction)
                                + support_inertia.map_or(0.0, |inertia| {
                                    inertia.compliance(contact_point, direction)
                                })
                        },
                        dt,
                    );
                    if parking.holding {
                        anchor = Some(held.unwrap_or(ParkingAnchor {
                            support: Some(support),
                            support_point: support_rotation.inverse()
                                * (contact_point - support_position),
                            wheel_point: None,
                        }));
                    }
                    parking.force
                } else {
                    wheel.tire_force
                };
                if locked {
                    if let Some(endpoint) = heat_ports.and_then(|ports| ports.tire) {
                        if let Ok(mut port) = q_ports.p1().get_mut(endpoint) {
                            // This is the delivered locked-patch force and
                            // its conjugate slip, not the rolling predictor.
                            port.value = -force.dot(relative_velocity);
                        }
                    }
                }
                let rolling_torque = if locked {
                    DVec3::ZERO
                } else {
                    wheel.tire_rolling_torque
                };
                pending.push(lunco_physics::BodyForce {
                    local_force: DVec3::ZERO,
                    body: parent_entity,
                    force,
                    point: Some(lunco_spatial::coords::GridPos(contact_point)),
                    torque: rolling_torque,
                    wake: commanded,
                });
                if q_traits
                    .get(support)
                    .is_ok_and(|(mode, disabled, ..)| *mode == RigidBody::Dynamic && !disabled)
                {
                    pending.push(lunco_physics::BodyForce {
                        local_force: DVec3::ZERO,
                        body: support,
                        force: -force,
                        point: Some(lunco_spatial::coords::GridPos(contact_point)),
                        torque: -rolling_torque,
                        wake: commanded,
                    });
                }
            }
            if hold.anchor != anchor {
                hold.anchor = anchor;
            }
        }
        if let Err(error) =
            lunco_physics::prepare_force_batch(&states, &pending, &mut force_scratch)
        {
            report_wheel_force_error(
                &mut commands,
                error,
                holds.as_deref_mut(),
                faults.as_deref_mut(),
                physics_time.as_deref_mut(),
            );
            return;
        }
    }
    if let Err(error) = lunco_physics::apply_force_batch(&mut bodies.p1(), &pending) {
        report_wheel_force_error(
            &mut commands,
            error,
            holds.as_deref_mut(),
            faults.as_deref_mut(),
            physics_time.as_deref_mut(),
        );
    }
}

/// Realize a controller-produced wheel heading for a raycast wheel.
///
/// Physical wheels receive the same authored scalar through a standard
/// `PhysicsRevoluteJoint` `angle` port. A raycast wheel has no joint, so this
/// small realization rotates its physics probe and visual basis. It performs
/// no command interpretation, rate limiting, or vehicle-type dispatch; those
/// belong to the authored controller.
fn apply_wheel_heading(
    mut q_wheels: Query<
        (&mut WheelRaycast, &mut Transform, &WheelBodyMount),
        Without<lunco_core::SimulationObjectPaused>,
    >,
    q_ports: Query<&Port>,
    q_chassis: Query<&RigidBody, With<RigidBody>>,
) {
    for (mut wheel, mut transform, mount) in q_wheels.iter_mut() {
        // Predict-own: this chain runs on a client too. Skip wheels of a
        // `Kinematic` chassis (replicated rovers this peer does NOT own), whose
        // local steer ports are stale and would point the wheels wrong.
        if let Ok(body) = q_chassis.get(mount.body) {
            if matches!(body, RigidBody::Kinematic) {
                continue;
            }
        }
        let Ok(heading) = q_ports.get(wheel.heading_port) else {
            continue;
        };
        if !heading.value.is_finite() {
            continue;
        }
        // Rotate about the authored wheel-local heading axis. The input is the
        // final angle in radians, not a normalized vehicle command. The
        // authored wheel attitude is already part of `WheelBodyMount.local`;
        // this quaternion carries only the changing steering rotation.
        let axis = wheel.heading_axis.normalize_or_zero();
        if axis == DVec3::ZERO || !axis.is_finite() {
            continue;
        }
        let rotation = DQuat::from_axis_angle(axis, heading.value);
        wheel.heading_rotation = rotation;
        let presentation_rotation = rotation.as_quat();
        if transform.rotation != presentation_rotation {
            transform.rotation = presentation_rotation;
        }
    }
}

/// Drive interpretation for an authored `PhysicsDriveAPI` relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Reflect)]
pub enum DifferentialDriveType {
    /// Coefficients describe a generalized force/torque.
    Force,
    /// Coefficients describe a generalized acceleration.
    Acceleration,
}

/// Authored `PhysicsDriveAPI` parameters for a gear relation. `lunco-usd-sim`
/// reads these fields into a `PendingDifferential` and
/// `resolve_differential_coupling` attaches this component.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component)]
pub struct DifferentialCoupling {
    /// Explicit authored hinge relationships, in ratio order.
    pub hinges: [Entity; 2],
    /// The chassis body the two rockers pivot against (reaction torque target).
    pub chassis: Entity,
    /// Left rocker body.
    pub rocker_a: Entity,
    /// Right rocker body.
    pub rocker_b: Entity,
    /// Authored `physxGearJoint:gearRatio` — the `r` in `θ_a = r·θ_b`.
    pub ratio: f64,
    /// Target for `θ_a − r·θ_b` (rad).
    pub rest_offset: f64,
    /// Target relation velocity (rad/s).
    pub target_velocity: f64,
    /// Coupling stiffness (N·m per rad of relation error in force mode).
    pub stiffness: f64,
    /// Coupling damping (N·m·s per rad/s of relation velocity in force mode).
    pub damping: f64,
    /// Maximum generalized force/torque. Infinity is the standard USD fallback.
    pub max_force: f64,
    /// Whether the authored coefficients are acceleration-based.
    pub drive_type: DifferentialDriveType,
}

/// Read the angular state of a native Avian revolute joint using the same
/// joint-frame construction as its XPBD solver. `Rotation` is the frame-start
/// body orientation and `delta_rotation` is the accumulated substep correction.
fn native_revolute_state(
    joint: &RevoluteJoint,
    body1_rotation: Quat,
    body2_rotation: Quat,
    body1_delta: Quat,
    body2_delta: Quat,
) -> Option<(f64, DVec3)> {
    lunco_physics::joint::revolute_coordinate(
        joint,
        (body1_delta * body1_rotation).as_dquat(),
        (body2_delta * body2_rotation).as_dquat(),
    )
}

#[derive(Resource, Default)]
struct DifferentialSolverOrder(Vec<Entity>);

fn prepare_differential_order(
    couplings: Query<(Entity, Option<&lunco_physics::PhysicsOrderKey>), With<DifferentialCoupling>>,
    mut order: ResMut<DifferentialSolverOrder>,
    mut holds: ResMut<lunco_physics::PhysicsHolds>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    mut time: ResMut<Time<Physics>>,
) {
    order.0.clear();
    match lunco_physics::ordered_physics_entities(couplings.iter(), "gear drive") {
        Ok(entities) => order.0 = entities,
        Err(invalid) => lunco_physics::report_invalid_physics_order(
            Some(&mut holds),
            Some(&mut faults),
            Some(&mut time),
            "physics-gear-order-invalid",
            &invalid,
        ),
    }
}

/// Integrate each authored gear drive once per physical substep, before hinge
/// alignment. Joints and gears share the same implicit coordinate law and the
/// later position-to-velocity projection.
fn solve_differential_gear(
    order: Res<DifferentialSolverOrder>,
    q_coupling: Query<&DifferentialCoupling>,
    q_revolute: Query<&RevoluteJoint, Without<JointDisabled>>,
    q_solver: Query<
        (
            &RigidBody,
            &Rotation,
            Has<Sleeping>,
            Option<&SolverBodyIndex>,
        ),
        Without<RigidBodyDisabled>,
    >,
    mut solver_bodies: ResMut<SolverBodies>,
    time: Res<Time<Substeps>>,
    mut holds: ResMut<lunco_physics::PhysicsHolds>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    mut physics_time: ResMut<Time<Physics>>,
) {
    if faults.active() {
        return;
    }
    for &entity in &order.0 {
        let result = (|| -> Result<(), &str> {
            let coupling = q_coupling
                .get(entity)
                .map_err(|_| "prepared gear drive no longer exists")?;
            let [joint_a, joint_b] = q_revolute
                .get_many(coupling.hinges)
                .map_err(|_| "gear requires its two explicitly authored active revolute joints")?;
            if joint_a.body1 != coupling.chassis
                || joint_a.body2 != coupling.rocker_a
                || joint_b.body1 != coupling.chassis
                || joint_b.body2 != coupling.rocker_b
            {
                return Err("gear hinge endpoints differ from admitted body topology");
            }
            let endpoints = [coupling.rocker_a, coupling.rocker_b, coupling.chassis];
            let states = q_solver
                .get_many(endpoints)
                .map_err(|_| "gear requires three distinct admitted rigid bodies")?;
            let indices =
                states.map(|(_, _, _, index)| index.copied().filter(SolverBodyIndex::is_valid));
            for (i, ((body, _, sleeping, _), index)) in states.iter().zip(indices).enumerate() {
                if let Some(index) = index {
                    if solver_bodies.get_entity(index) != Some(endpoints[i]) {
                        return Err("gear solver index does not identify its admitted endpoint");
                    }
                    if indices[..i].contains(&Some(index)) {
                        return Err("gear endpoints share a solver index");
                    }
                } else if !body.is_static() && !sleeping {
                    return Err("active movable gear endpoint has no solver state");
                }
            }
            let [(_, ra, _, _), (_, rb, _, _), (_, rc, _, _)] = states;
            let access = solver_bodies.access();
            // The entity checks above establish in-bounds, distinct indices.
            // The serial gear pass holds the resource exclusively; native static
            // and sleeping endpoints use Avian's documented zero-mobility state.
            let [a, b, c] = indices.map(|index| {
                index.map(|index| unsafe {
                    (
                        access.body_unchecked_mut(index),
                        &*access.inertia_unchecked_mut(index),
                    )
                })
            });
            let (mut dummy_a, mut dummy_b, mut dummy_c) =
                (SolverBody::DUMMY, SolverBody::DUMMY, SolverBody::DUMMY);
            let (sa, ia) = a.unwrap_or((&mut dummy_a, &SolverBodyInertia::DUMMY));
            let (sb, ib) = b.unwrap_or((&mut dummy_b, &SolverBodyInertia::DUMMY));
            let (sc, ic) = c.unwrap_or((&mut dummy_c, &SolverBodyInertia::DUMMY));
            let (angle_a, axis_a) =
                native_revolute_state(joint_a, rc.0, ra.0, sc.delta_rotation, sa.delta_rotation)
                    .ok_or("gear first hinge frame is invalid")?;
            let (angle_b, axis_b) =
                native_revolute_state(joint_b, rc.0, rb.0, sc.delta_rotation, sb.delta_rotation)
                    .ok_or("gear second hinge frame is invalid")?;
            let r = coupling.ratio;
            if !r.is_finite() || r == 0.0 {
                return Err("gear ratio must be finite and nonzero");
            }
            if ![coupling.stiffness, coupling.damping]
                .into_iter()
                .all(|value| value.is_finite() && value >= 0.0 && value <= f64::from(f32::MAX))
            {
                return Err("gear gains exceed the native solver range");
            }
            let model = match coupling.drive_type {
                DifferentialDriveType::Force => MotorModel::ForceBased {
                    stiffness: coupling.stiffness as f32,
                    damping: coupling.damping as f32,
                },
                DifferentialDriveType::Acceleration => MotorModel::AccelerationBased {
                    stiffness: coupling.stiffness as f32,
                    damping: coupling.damping as f32,
                },
            };
            integrate_coordinate_drive(
                [sa, sb, sc],
                [ia, ib, ic],
                [Vec3::ZERO; 3],
                [axis_a, -r * axis_b, -axis_a + r * axis_b].map(DVec3::as_vec3),
                CoordinateDrive {
                    model,
                    target_position: coupling.rest_offset,
                    target_velocity: coupling.target_velocity,
                    max_force: coupling.max_force,
                },
                angle_a - r * angle_b,
                time.delta_secs_f64(),
            )?;
            Ok(())
        })();
        if let Err(detail) = result {
            holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
            physics_time.pause();
            physics_time.advance_by(std::time::Duration::ZERO);
            if faults.raise(
                "physics-gear-drive-invalid",
                Some(entity),
                "gear drive",
                detail,
            ) {
                error!("[physics] refusing invalid gear drive: {detail}");
            }
            return;
        }
    }
}

#[cfg(test)]
mod mechanism_filter_tests {
    use super::*;

    /// The entities a wheel's ray ignores, for a chassis jointed to an own part
    /// and tied to a deck. The chassis is authored not to touch a hull.
    fn ignored(fastening: bool) -> (Vec<Entity>, [Entity; 4]) {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            TransformPlugin,
            PhysicsPlugins::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::mesh::MeshPlugin,
        ))
        .add_systems(Update, sync_raycast_assembly_filters);
        app.finish();
        let mut body = |y: f64| {
            app.world_mut()
                .spawn((
                    RigidBody::Dynamic,
                    Position(DVec3::new(0.0, y, 0.0)),
                    Transform::from_xyz(0.0, y as f32, 0.0),
                    Collider::cuboid(1.0, 0.2, 1.0),
                ))
                .id()
        };
        let [chassis, arm, deck, hull] = [body(2.0), body(3.0), body(0.0), body(-3.0)];
        app.world_mut()
            .entity_mut(chassis)
            .insert(lunco_physics::FilteredPairs([hull].into_iter().collect()));
        app.world_mut().spawn(FixedJoint::new(chassis, arm));
        let mut strap = app.world_mut().spawn(FixedJoint::new(chassis, deck));
        if fastening {
            strap.insert(lunco_physics::PhysicsJointFastening);
        }
        let wheel = app
            .world_mut()
            .spawn((
                WheelRaycast::default(),
                WheelBodyMount {
                    body: chassis,
                    local: Default::default(),
                },
                RayCaster::new(DVec3::ZERO, Dir3::NEG_Y),
            ))
            .id();
        app.update();
        app.update();
        let filter = &app.world().get::<RayCaster>(wheel).unwrap().query_filter;
        (
            filter.excluded_entities.iter().copied().collect(),
            [chassis, arm, deck, hull],
        )
    }

    #[test]
    fn a_wheel_feels_the_deck_its_vehicle_is_strapped_to() {
        let (ignored, [chassis, arm, deck, _]) = ignored(true);
        assert!(ignored.contains(&chassis) && ignored.contains(&arm));
        assert!(!ignored.contains(&deck), "the strapped deck is a support");
    }

    #[test]
    fn a_wheel_ignores_every_part_of_its_own_mechanism() {
        let (ignored, [chassis, arm, deck, _]) = ignored(false);
        assert!(
            [chassis, arm, deck]
                .iter()
                .all(|body| ignored.contains(body))
        );
    }

    #[test]
    fn a_wheel_ignores_what_its_vehicle_is_authored_not_to_touch() {
        let (ignored, [.., hull]) = ignored(true);
        assert!(ignored.contains(&hull));
    }

    #[test]
    fn a_wheel_ignores_every_shape_of_an_ignored_body_and_no_other() {
        let mut app = App::new();
        app.add_systems(Update, sync_raycast_assembly_filters);
        let world = app.world_mut();
        let [chassis, hull, ground] =
            std::array::from_fn(|_| world.spawn((RigidBody::Static, Collider::sphere(1.0))).id());
        let mut shape = |body| {
            world
                .spawn((Collider::sphere(1.0), ColliderOf { body }))
                .id()
        };
        let [own, hulls, tile] = [shape(chassis), shape(hull), shape(ground)];
        world
            .entity_mut(chassis)
            .insert(lunco_physics::FilteredPairs([hull].into_iter().collect()));
        let wheel = world
            .spawn((
                WheelRaycast::default(),
                WheelBodyMount {
                    body: chassis,
                    local: Default::default(),
                },
                RayCaster::new(DVec3::ZERO, Dir3::NEG_Y),
            ))
            .id();
        let ignored = |app: &App| {
            let filter = &app.world().get::<RayCaster>(wheel).unwrap().query_filter;
            let mut ignored: Vec<_> = filter.excluded_entities.iter().copied().collect();
            ignored.sort();
            ignored
        };
        let sorted = |mut entities: Vec<Entity>| {
            entities.sort();
            entities
        };
        app.update();
        assert_eq!(ignored(&app), sorted(vec![chassis, own, hull, hulls]));
        assert!(!ignored(&app).contains(&tile));

        // A shape that is removed or added later changes the list.
        app.world_mut().despawn(hulls);
        let added = app
            .world_mut()
            .spawn((Collider::sphere(1.0), ColliderOf { body: chassis }))
            .id();
        app.update();
        assert_eq!(ignored(&app), sorted(vec![chassis, own, hull, added]));
    }
}

#[cfg(test)]
mod wheel_raycast_parallel_tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    #[test]
    fn raycast_wheel_physics_pose_ignores_interpolated_transform() {
        let mut app = App::new();
        app.init_resource::<Time<Physics>>();
        app.add_systems(FixedPostUpdate, sync_raycast_wheel_physics_pose);

        let chassis_position = DVec3::new(12.0, 4.0, -8.0);
        let chassis_rotation = Quat::from_rotation_z(0.35);
        let chassis = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Position(chassis_position),
                Rotation(chassis_rotation),
            ))
            .id();

        let authored_mount = lunco_core::DTransform {
            translation: DVec3::new(1.0, -0.25, 0.75),
            rotation: DQuat::from_rotation_x(0.2),
            scale: DVec3::ONE,
        };
        let fixed_heading = DQuat::from_rotation_y(0.4);
        let render_sample = Quat::from_rotation_z(-0.9);
        let wheel = app
            .world_mut()
            .spawn((
                WheelRaycast {
                    wheel_radius: 0.35,
                    heading_rotation: fixed_heading,
                    ..default()
                },
                Position(DVec3::ZERO),
                Rotation(Quat::IDENTITY),
                RayCaster::new(DVec3::ZERO, Dir3::NEG_Y),
                WheelBodyMount {
                    body: chassis,
                    local: authored_mount,
                },
                Suspension {
                    rest_length: 0.8,
                    travel_distance: 0.8,
                    spring_k: 0.0,
                    damping_c: 0.0,
                    local_axis: DVec3::Y,
                },
                Transform::from_rotation(render_sample),
            ))
            .id();

        let (expected_position, expected_rotation) = wheel_hub_pose(
            GridPos(chassis_position),
            GridRot(chassis_rotation.as_dquat()),
            authored_mount.translation,
            authored_mount.rotation * fixed_heading,
        );
        let expected_ray_origin = DVec3::Y * strut_offset(0.8, 0.35);

        app.world_mut().run_schedule(FixedPostUpdate);

        assert_eq!(
            app.world().get::<Position>(wheel).unwrap().0,
            expected_position.0
        );
        assert_eq!(
            app.world().get::<RayCaster>(wheel).unwrap().origin,
            expected_ray_origin
        );
        assert_eq!(
            app.world().get::<Rotation>(wheel).unwrap().0,
            expected_rotation.0.as_quat()
        );
        assert_eq!(
            app.world().get::<Transform>(wheel).unwrap().rotation,
            render_sample
        );

        let (_, render_rotation) = wheel_hub_pose(
            GridPos(chassis_position),
            GridRot(chassis_rotation.as_dquat()),
            authored_mount.translation,
            authored_mount.rotation * render_sample.as_dquat(),
        );
        let render_ray_origin = render_rotation.0 * DVec3::Y * strut_offset(0.8, 0.35);
        assert_ne!(render_ray_origin, expected_rotation.0 * expected_ray_origin);
        // The ray and the suspension force must use the same contact point on
        // level ground despite vehicle tilt, mount rotation and steering heading.
        let distance = 0.63;
        let cast_contact = expected_position.0 + expected_rotation.0 * expected_ray_origin
            - expected_rotation.0 * DVec3::Y * distance;
        assert!(
            (cast_contact
                - app
                    .world()
                    .get::<WheelRaycast>(wheel)
                    .unwrap()
                    .contact_point(
                        expected_position.0,
                        expected_rotation.0,
                        0.8,
                        &RayHitData {
                            entity: Entity::PLACEHOLDER,
                            distance: distance as f32,
                            normal: (expected_rotation.0 * DVec3::Y).as_vec3(),
                        }
                    ))
            .length()
                < 1.0e-6
        );
    }

    /// One wheel on a mount that stays level while it moves over static ground.
    struct WheelTraverse {
        app: App,
        wheel: Entity,
    }

    const TRAVERSE_RADIUS_M: f64 = 0.45;
    const TRAVERSE_REST_M: f64 = 0.5;
    /// The unloaded wheel hangs 0.1 m into the level ground at zero height.
    const TRAVERSE_MOUNT_M: f64 = TRAVERSE_RADIUS_M - 0.1;

    impl WheelTraverse {
        fn over(ground: impl IntoIterator<Item = (Collider, DVec3, Quat)>) -> Self {
            let mut app = App::new();
            app.add_plugins(wheel_cast_plugins);
            app.finish();
            for (collider, position, rotation) in ground {
                app.world_mut().spawn((
                    RigidBody::Static,
                    Position(position),
                    Rotation(rotation),
                    Transform::from_translation(position.as_vec3()).with_rotation(rotation),
                    collider,
                ));
            }
            let origin = suspension_ray_origin(TRAVERSE_REST_M, TRAVERSE_RADIUS_M);
            let wheel = app
                .world_mut()
                .spawn((
                    WheelRaycast {
                        wheel_radius: TRAVERSE_RADIUS_M,
                        wheel_width: 0.3,
                        axle_axis: DVec3::Z,
                        ..default()
                    },
                    Suspension {
                        rest_length: TRAVERSE_REST_M,
                        travel_distance: 0.3,
                        spring_k: 0.0,
                        damping_c: 0.0,
                        local_axis: DVec3::Y,
                    },
                    Position(DVec3::ZERO),
                    Rotation(Quat::IDENTITY),
                    Transform::default(),
                    RayCaster::new(DVec3::Y * origin, Dir3::NEG_Y)
                        .with_max_distance(suspension_ray_max_distance(TRAVERSE_REST_M) as f32)
                        .with_max_hits(1),
                ))
                .id();
            Self { app, wheel }
        }

        /// The wheel centre's height above the level ground, and the contact.
        fn at(&mut self, x: f64) -> (f64, DVec3) {
            let hub = DVec3::new(x, TRAVERSE_MOUNT_M, 0.0);
            self.app
                .world_mut()
                .entity_mut(self.wheel)
                .insert((Position(hub), Transform::from_translation(hub.as_vec3())));
            for _ in 0..2 {
                self.app.update();
            }
            let world = self.app.world();
            let hits = world.get::<RayHits>(self.wheel).unwrap();
            let hit = hits.first().expect("the wheel stands on something");
            let contact = world
                .get::<WheelRaycast>(self.wheel)
                .unwrap()
                .contact_point(hub, DQuat::IDENTITY, TRAVERSE_REST_M, hit);
            (
                TRAVERSE_MOUNT_M + TRAVERSE_REST_M - f64::from(hit.distance),
                contact,
            )
        }
    }

    fn wheel_cast_plugins(app: &mut App) {
        app.add_plugins((
            MinimalPlugins,
            TransformPlugin,
            PhysicsPlugins::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::mesh::MeshPlugin,
        ))
        .add_systems(
            FixedPostUpdate,
            suppress_native_wheel_raycasts
                .before(SpatialQuerySystems)
                .run_if(any_with_component::<WheelRaycast>),
        )
        .add_systems(
            FixedPostUpdate,
            sweep_wheel_ground_contacts
                .after(SpatialQuerySystems)
                .run_if(any_with_component::<WheelRaycast>),
        )
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            34,
        )));
    }

    fn slab(x: [f64; 2], top: f64) -> (Collider, DVec3, Quat) {
        let center = DVec3::new((x[0] + x[1]) / 2.0, top - 0.5, 0.0);
        let shape = Collider::cuboid((x[1] - x[0]) as f32, 1.0, 4.0);
        (shape, center, Quat::IDENTITY)
    }

    /// Centre height of a circle resting on the ground at zero height and on
    /// points of the edges `(x, height)`.
    fn rolling_circle(x: f64, ground: f64, edges: &[(f64, f64)]) -> f64 {
        edges
            .iter()
            .filter(|(edge, _)| (x - edge).abs() < TRAVERSE_RADIUS_M)
            .map(|(edge, height)| height + (TRAVERSE_RADIUS_M.powi(2) - (x - edge).powi(2)).sqrt())
            .fold(ground + TRAVERSE_RADIUS_M, f64::max)
    }

    #[test]
    fn a_wheel_rolls_over_a_step_and_a_gap_like_a_circle() {
        const STEP_M: f64 = 0.12;
        // One 60 Hz step at 1.2 m/s.
        const ADVANCE_M: f64 = 0.02;
        const SPRING_N_PER_M: f64 = 50_000.0;
        const DAMPING_NS_PER_M: f64 = 2_000.0;
        let ground = [
            slab([-4.0, 0.0], 0.0),
            slab([0.0, 1.0], STEP_M),
            slab([1.12, 4.0], STEP_M),
        ];
        let mut traverse = WheelTraverse::over(ground);
        let mut last: Option<f64> = None;
        let mut forces = Vec::new();
        for step in -40..100 {
            let x = f64::from(step) * ADVANCE_M + 0.001;
            let (height, contact) = traverse.at(x);
            let expected = if x < 0.0 {
                rolling_circle(x, 0.0, &[(0.0, STEP_M)])
            } else if x <= 1.0 || x >= 1.12 {
                STEP_M + TRAVERSE_RADIUS_M
            } else {
                rolling_circle(x, -1.0, &[(1.0, STEP_M), (1.12, STEP_M)])
            };
            assert!(
                (height - expected).abs() < 1.0e-3,
                "at x={x} the wheel's centre is {height} m high, a circle's {expected} m"
            );
            let center = DVec3::new(x, height, 0.0);
            assert!((contact.distance(center) - TRAVERSE_RADIUS_M).abs() < 1.0e-6);
            // The steepest part of this path is where the outline meets the step.
            let jump = last.map_or(0.0, |last| (height - last).abs());
            assert!(jump < 0.025, "the hub jumps {jump} m in one step at x={x}");
            last = Some(height);
            let normal = (center - contact) / TRAVERSE_RADIUS_M;
            forces.push(suspension_force_mag(
                height - TRAVERSE_MOUNT_M,
                SPRING_N_PER_M,
                -normal.x * ADVANCE_M * 60.0,
                DAMPING_NS_PER_M,
            ));
        }
        // A wheel that jumps onto the step loads the spring with its whole height
        // in one step. A rolling one never has half of that, and no step stands
        // out from both of its neighbours.
        let whole_step = SPRING_N_PER_M * STEP_M;
        for window in forces.windows(3) {
            let [before, now, after] = [window[0], window[1], window[2]];
            assert!(
                (now - before).abs() < 0.5 * whole_step,
                "{before} N to {now} N"
            );
            let spike = now - before.max(after);
            assert!(spike < 0.05 * whole_step, "{before} N, {now} N, {after} N");
        }
    }

    #[test]
    fn a_wheel_rolls_over_the_edge_of_a_ramp() {
        let slope = 0.25_f64;
        let rotation = Quat::from_rotation_z(slope as f32);
        let half = DVec3::new(2.0, 0.5, 2.0);
        // The ramp's upper surface starts at the origin and rises towards +x,
        // where it ends in an edge over the level ground.
        let center = rotation.as_dquat() * DVec3::new(half.x, -half.y, 0.0);
        let edge = rotation.as_dquat() * DVec3::new(2.0 * half.x, 0.0, 0.0);
        let ground = [
            slab([-4.0, 12.0], 0.0),
            (Collider::cuboid(4.0, 1.0, 4.0), center, rotation),
        ];
        let mut traverse = WheelTraverse::over(ground);
        for step in -40..40 {
            let x = f64::from(step) * 0.02 + 0.001;
            // The mount stands still, so the ramp is felt only while it is low.
            if x * slope.tan() > 0.15 {
                break;
            }
            let (height, _) = traverse.at(x);
            let on_ramp = x * slope.tan() + TRAVERSE_RADIUS_M / slope.cos();
            let expected = if x > -edge.x {
                on_ramp.max(TRAVERSE_RADIUS_M)
            } else {
                TRAVERSE_RADIUS_M
            };
            assert!(
                (height - expected).abs() < 1.0e-3,
                "at x={x} the wheel's centre is {height} m high, a circle's {expected} m"
            );
        }
    }

    #[test]
    fn a_wall_does_not_lift_a_wheel() {
        let ground = [slab([-4.0, 0.0], 0.0), slab([0.0, 2.0], 0.6)];
        let mut traverse = WheelTraverse::over(ground);
        for x in [-1.0, -0.44, -0.3, -0.1] {
            let (height, _) = traverse.at(x);
            assert!(
                (height - TRAVERSE_RADIUS_M).abs() < 1.0e-3,
                "x={x}: {height}"
            );
        }
    }

    #[test]
    fn a_wheel_without_an_outline_casts_the_ray_and_a_disabled_one_nothing() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            TransformPlugin,
            PhysicsPlugins::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::mesh::MeshPlugin,
        ))
        .add_systems(
            FixedPostUpdate,
            suppress_native_wheel_raycasts
                .before(SpatialQuerySystems)
                .run_if(any_with_component::<WheelRaycast>),
        )
        .add_systems(
            FixedPostUpdate,
            sweep_wheel_ground_contacts
                .after(SpatialQuerySystems)
                .run_if(any_with_component::<WheelRaycast>),
        );
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            34,
        )));
        app.finish();

        app.world_mut().spawn((
            RigidBody::Static,
            Position(DVec3::new(0.0, -0.5, 0.0)),
            Rotation(Quat::IDENTITY),
            Transform::from_xyz(0.0, -0.5, 0.0),
            Collider::cuboid(10.0, 1.0, 10.0),
        ));
        let wheel = app
            .world_mut()
            .spawn((
                WheelRaycast::default(),
                Suspension {
                    rest_length: 5.0,
                    travel_distance: 5.0,
                    spring_k: 0.0,
                    damping_c: 0.0,
                    local_axis: DVec3::Y,
                },
                Position(DVec3::new(0.0, 2.0, 0.0)),
                Rotation(Quat::IDENTITY),
                Transform::from_xyz(0.0, 2.0, 0.0),
                RayCaster::new(DVec3::ZERO, Dir3::NEG_Y)
                    .with_max_distance(5.0)
                    .with_max_hits(1),
            ))
            .id();
        let generic = app
            .world_mut()
            .spawn((
                Position(DVec3::new(2.0, 2.0, 0.0)),
                Rotation(Quat::IDENTITY),
                Transform::from_xyz(2.0, 2.0, 0.0),
                RayCaster::new(DVec3::ZERO, Dir3::NEG_Y)
                    .with_max_distance(5.0)
                    .with_max_hits(1),
            ))
            .id();

        for _ in 0..4 {
            app.update();
        }

        let wheel_hits = app.world().get::<RayHits>(wheel).unwrap();
        assert_eq!(wheel_hits.len(), 1);
        assert!(
            (wheel_hits[0].distance - 2.0).abs() < 1.0e-9,
            "wheel hit distance was {}; position={:?}; origin={:?}; direction={:?}",
            wheel_hits[0].distance,
            app.world().get::<Position>(wheel).unwrap().0,
            app.world().get::<RayCaster>(wheel).unwrap().global_origin(),
            app.world()
                .get::<RayCaster>(wheel)
                .unwrap()
                .global_direction()
        );
        assert_eq!(app.world().get::<RayHits>(generic).unwrap().len(), 1);
        assert_eq!(wheel_hits, app.world().get::<RayHits>(generic).unwrap());
        assert!(app.world().get::<RayCaster>(wheel).unwrap().enabled);

        app.world_mut()
            .get_mut::<RayCaster>(wheel)
            .unwrap()
            .disable();
        for _ in 0..2 {
            app.update();
        }
        assert!(app.world().get::<RayHits>(wheel).unwrap().is_empty());
        assert!(!app.world().get::<RayCaster>(wheel).unwrap().enabled);
        assert_eq!(app.world().get::<RayHits>(generic).unwrap().len(), 1);
    }
}

/// Authored raycast-wheel suspension parameters.
///
/// Jointed suspension does not use this component: a physical prismatic joint
/// reads its standard `PhysicsDriveAPI:linear` directly through the USD/Avian
/// bridge, leaving Avian as the sole solver for that degree of freedom.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component, Default)]
pub struct Suspension {
    /// target static length of the strut.
    pub rest_length: f64,
    /// Maximum compression from the uncompressed wheel mount, m.
    pub travel_distance: f64,
    /// Stiffness (N/m).
    pub spring_k: f64,
    /// Dampening (Ns/m).
    pub damping_c: f64,
    /// Direction of extension.
    pub local_axis: DVec3,
}

impl Default for Suspension {
    fn default() -> Self {
        Self {
            rest_length: 0.4,
            travel_distance: 0.4,
            spring_k: 50000.0,
            damping_c: 2000.0,
            local_axis: DVec3::Y,
        }
    }
}

// ── Drive command ports ─────────────────────────────────────────────────────────

/// Derive each endpoint's input surface from its intent binding: for any entity
/// that has both [`InputPorts`] and a [`lunco_control_core::ControlBinding`], ensure every
/// bound port exists in `InputPorts.values` (seeded `0.0`).
///
/// This is what lets the command vocabulary be **data, not a Rust literal**: a
/// vessel's `Controls` profile (→ its `ControlBinding`) declares exactly which
/// command ports it accepts, and the strict command backend then admits writes to
/// those and no others. Additive (never removes keys) and idempotent, so it's safe to
/// run on `Changed<ControlBinding>` regardless of which reader stamped the binding or
/// the surface, and regardless of spawn order.
fn sync_input_ports(
    mut q: Query<
        (&lunco_control_core::ControlBinding, &mut InputPorts),
        Or<(
            Changed<lunco_control_core::ControlBinding>,
            Added<InputPorts>,
        )>,
    >,
) {
    for (binding, mut inputs) in q.iter_mut() {
        for port in binding.ports() {
            if !inputs.values.contains_key(port) {
                inputs.values.insert(port.to_string(), 0.0);
            }
        }
    }
}

// ── Vehicle brake boundary ────────────────────────────────────────────────────

/// Apply the vessel-wide brake command independently of drive allocation.
///
/// A vehicle may expose an [`OutputPorts`] index, but braking is a
/// mechanism shared by all authored drive networks: it owns
/// [`InputPorts::brake_active`] (used by the tire solve) and the discrete
/// `brake` actuator port. The drive allocation and steering laws remain in the
/// authored Modelica/Rhai network; this function only realizes the brake input
/// at the generic vehicle boundary.
fn apply_vehicle_brake(
    mut q: Query<(&mut InputPorts, Option<&OutputPorts>)>,
    mut q_ports: Query<&mut Port>,
) {
    for (mut inputs, actuators) in &mut q {
        let brake_active = inputs.cmd(BRAKE_COMMAND) > 0.5;
        inputs.brake_active = brake_active;
        if let Some(actuators) = actuators {
            if let Some(port_b) = actuators.get("brake") {
                if let Ok(mut port) = q_ports.get_mut(port_b) {
                    port.value = if inputs.brake_active { 1.0 } else { 0.0 };
                }
            }
        }
    }
}

#[cfg(test)]
mod raycast_wheel_mass_tests {
    //! The vehicle must mass the same whichever `drivetrain` variant realizes its
    //! wheels. See [`fold_raycast_wheel_mass`].
    use super::*;

    #[test]
    fn automatic_carrier_uses_prepared_mass_and_publishes_complete_override() {
        let mut app = App::new();
        app.add_systems(Update, fold_raycast_wheel_mass);
        let body = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                ComputedMass::new(1000.0),
                ComputedAngularInertia::new(Vec3::splat(10.0)),
                ComputedCenterOfMass(Vec3::ZERO),
            ))
            .id();
        assert!(app.world().get::<Mass>(body).is_none());
        app.world_mut().spawn((
            WheelRaycast {
                mass: 25.0,
                ..default()
            },
            WheelBodyMount {
                body,
                local: lunco_core::DTransform {
                    translation: DVec3::Y,
                    ..lunco_core::DTransform::IDENTITY
                },
            },
            lunco_physics::PhysicsOrderKey("inline/automatic-carrier/wheel".to_owned()),
        ));
        app.update();
        assert_eq!(app.world().get::<Mass>(body).unwrap().0, 1025.0);
        assert!(app.world().get::<NoAutoMass>(body).is_some());
        assert!(app.world().get::<NoAutoAngularInertia>(body).is_some());
        let center = app.world().get::<CenterOfMass>(body).unwrap().0;
        assert!((center.y - 25.0 / 1025.0).abs() < 1e-7);
        let tensor = app.world().get::<AngularInertia>(body).unwrap().tensor();
        assert!(
            (tensor.diagonal()
                - Vec3::new(10.0 + 25_000.0 / 1025.0, 10.0, 10.0 + 25_000.0 / 1025.0,))
            .abs()
            .max_element()
                < 1e-4
        );
    }

    /// Build a skid-rover-shaped chassis with four raycast wheels at the mounts
    /// `skid_rover.usda` authors — (±1.0, −0.65, ±1.225), the SAME mounts the
    /// `physical` variant's wheel bodies get, because the wheel prim is the axle
    /// in both realizations. Runs the fold; returns (mass, inertia, centre of mass).
    fn fold_a_four_wheel_rover(wheel_mass: f64) -> (f32, Vec3, Vec3) {
        let mut app = App::new();
        app.add_systems(Update, fold_raycast_wheel_mass);

        let chassis = app
            .world_mut()
            .spawn((
                MobilityRoot,
                OutputPorts::default(),
                Mass(1000.0),
                NoAutoMass,
                AngularInertia {
                    principal: Vec3::new(1028.0, 1354.0, 341.0),
                    ..default()
                },
                NoAutoAngularInertia,
                CenterOfMass(Vec3::ZERO),
            ))
            .id();

        for (x, z) in [(-1.0, -1.225), (1.0, -1.225), (-1.0, 1.225), (1.0, 1.225)] {
            let local = lunco_core::DTransform {
                translation: DVec3::new(x, -0.65, z),
                ..lunco_core::DTransform::IDENTITY
            };
            let wheel = app
                .world_mut()
                .spawn((
                    WheelRaycast {
                        mass: wheel_mass,
                        wheel_radius: 0.4,
                        ..default()
                    },
                    lunco_physics::PhysicsOrderKey(format!("test-wheel/{x}/{z}")),
                    local.as_bevy_transform(),
                    WheelBodyMount {
                        body: chassis,
                        local,
                    },
                    ChildOf(chassis),
                ))
                .id();
            let _ = wheel;
        }

        app.update();

        let mass = app.world().get::<Mass>(chassis).unwrap().0;
        let inertia = app
            .world()
            .get::<AngularInertia>(chassis)
            .unwrap()
            .tensor()
            .diagonal();
        let com = app
            .world()
            .get::<CenterOfMass>(chassis)
            .map(|c| c.0)
            .unwrap_or(Vec3::ZERO);
        (mass, inertia, com)
    }

    #[test]
    fn a_raycast_rover_masses_the_same_as_its_physical_twin() {
        // The physical twin is chassis 1000 kg + four 25 kg wheel bodies. The
        // raycast rover's wheels are kinematic proxies avian never weighs, so
        // without the fold the same USD file massed 1000 kg — a 10% vehicle
        // change caused by nothing but a variant switch.
        let (mass, _, _) = fold_a_four_wheel_rover(25.0);
        assert!((mass - 1100.0).abs() < 1e-3, "expected 1100 kg, got {mass}");
    }

    #[test]
    fn the_mass_acts_where_the_wheels_hang_it() {
        // A physical rover's four wheel bodies hang at the axle and PULL THE
        // COMBINED CENTRE OF MASS DOWN — avian does that arithmetic for free
        // because they are bodies. The raycast rover's proxies are not, so its
        // mass kept acting at the chassis centre: same total, same tensor, wrong
        // place. CoM height is load transfer, so the two rovers would still have
        // cornered differently with every other number matched.
        //
        //   (1000·0 + 4·25·(−0.65)) / 1100 = −65/1100 = −0.0590909… m
        let (_, _, com) = fold_a_four_wheel_rover(25.0);
        assert!(
            (com.y as f64 + 65.0 / 1100.0).abs() < 1e-6,
            "expected CoM y = -0.0590909, got {}",
            com.y
        );
        // x and z must cancel: the mounts are symmetric (±1.0, ±1.225), and a
        // rover whose mass drifted sideways would pull in a straight line.
        assert!(
            com.x.abs() < 1e-6 && com.z.abs() < 1e-6,
            "symmetric mounts must cancel, got {com:?}"
        );
    }

    #[test]
    fn the_wheels_arrive_at_their_mounts_not_at_the_centre_of_mass() {
        // Mass alone was measured and made the suite WORSE (heading 56.3° → 61.7°
        // against a physical twin at 51°): a heavier rover that was no harder to
        // turn. Each wheel must bring its parallel-axis term `m·d²` at its
        // authored mount, which grows the yaw tensor FASTER than the mass.
        let (mass, inertia, _) = fold_a_four_wheel_rover(25.0);

        // Measured from the COMBINED centre (y = −0.0590909), not from the body
        // origin — the authored tensor is about the chassis centre and that centre
        // has just moved, so the chassis contributes a term of its own.
        //   chassis: 1000·(0.0590909²) = 3.4917 about x and z, 0 about y
        //   wheel at (±1.0, −0.5909091, ±1.225): m·(y²+z²), m·(x²+z²), m·(x²+y²)
        //     = 25·(0.349174 + 1.500625), 25·(1.0 + 1.500625), 25·(1.0 + 0.349174)
        //     = 46.2450, 62.5156, 33.7293   → ×4 → 184.980, 250.063, 134.917
        let expected = Vec3::new(
            1028.0 + 3.4917355 + 184.97986,
            1354.0 + 250.0625,
            341.0 + 3.4917355 + 134.91736,
        );
        assert!(
            (inertia - expected).abs().max_element() < 1e-2,
            "expected {expected:?}, got {inertia:?}"
        );

        // The point of the whole exercise: yaw inertia must rise FASTER than mass,
        // or the rover gets heavier without getting harder to turn.
        let mass_ratio = mass / 1000.0;
        let yaw_ratio = inertia.y / 1354.0;
        assert!(
            yaw_ratio > mass_ratio,
            "yaw inertia grew {yaw_ratio:.4}× but mass grew {mass_ratio:.4}×"
        );
    }

    #[test]
    fn a_wheel_whose_parameters_have_not_landed_yet_defers_the_fold() {
        // `WheelParams::apply_to_raycast` can land a tick after the component. A
        // wheel still reading zero mass means the vehicle is not ready; wait
        // for its parameters rather than publishing a partial aggregate.
        let (mass, inertia, com) = fold_a_four_wheel_rover(0.0);
        assert_eq!(mass, 1000.0, "folded before the wheel parameters arrived");
        assert_eq!(inertia, Vec3::new(1028.0, 1354.0, 341.0));
        assert_eq!(
            com,
            Vec3::ZERO,
            "centre of mass moved before the fold was due"
        );
    }

    #[test]
    fn folding_twice_does_not_double_the_rover() {
        let mut app = App::new();
        app.add_systems(Update, fold_raycast_wheel_mass);
        let chassis = app
            .world_mut()
            .spawn((
                MobilityRoot,
                OutputPorts::default(),
                Mass(1000.0),
                NoAutoMass,
                AngularInertia::new(Vec3::ONE),
                NoAutoAngularInertia,
                CenterOfMass(Vec3::ZERO),
            ))
            .id();
        app.world_mut().spawn((
            WheelRaycast {
                mass: 25.0,
                ..default()
            },
            lunco_physics::PhysicsOrderKey("test-wheel/one".to_owned()),
            WheelBodyMount {
                body: chassis,
                local: lunco_core::DTransform::IDENTITY,
            },
            Transform::default(),
            ChildOf(chassis),
        ));

        app.update();
        app.update();
        app.update();

        assert!((app.world().get::<Mass>(chassis).unwrap().0 - 1025.0).abs() < 1e-3);
    }

    #[test]
    fn articulated_wheel_mass_is_found_through_its_carrier() {
        let mut app = App::new();
        app.add_systems(Update, fold_raycast_wheel_mass);
        let chassis = app
            .world_mut()
            .spawn((
                MobilityRoot,
                OutputPorts::default(),
                Mass(1000.0),
                NoAutoMass,
                AngularInertia::new(Vec3::ONE),
                NoAutoAngularInertia,
                CenterOfMass(Vec3::ZERO),
            ))
            .id();
        let rocker = app
            .world_mut()
            .spawn((
                Mass(50.0),
                NoAutoMass,
                AngularInertia::new(Vec3::ONE),
                NoAutoAngularInertia,
                CenterOfMass(Vec3::ZERO),
                Transform::from_translation(Vec3::new(0.0, -0.2, 0.5)),
                ChildOf(chassis),
            ))
            .id();
        let local = lunco_core::DTransform {
            translation: DVec3::new(0.0, -0.65, -1.2),
            ..lunco_core::DTransform::IDENTITY
        };
        app.world_mut().spawn((
            WheelRaycast {
                mass: 25.0,
                ..default()
            },
            lunco_physics::PhysicsOrderKey("test-wheel/articulated".to_owned()),
            WheelBodyMount {
                body: rocker,
                local,
            },
            local.as_bevy_transform(),
            ChildOf(rocker),
        ));

        app.update();

        let chassis_mass = app.world().get::<Mass>(chassis).unwrap().0;
        let rocker_mass = app.world().get::<Mass>(rocker).unwrap().0;
        let com = app
            .world()
            .get::<CenterOfMass>(rocker)
            .map(|c| c.0)
            .unwrap_or(Vec3::ZERO);
        assert!((chassis_mass - 1000.0).abs() < 1e-3);
        assert!((rocker_mass - 75.0).abs() < 1e-3);
        assert!((com.y + 0.65 * 25.0 / 75.0).abs() < 1e-6);
        assert!((com.z + 1.2 * 25.0 / 75.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod force_law_tests {
    //! Regression guards for the numerically-sensitive wheel force laws. Each
    //! test pins a property whose violation previously caused a jitter or a
    //! broken control (the comments name the bug).
    use super::*;
    use bevy::math::{DQuat, DVec3};
    use lunco_spatial::coords::VehicleFrame;

    #[test]
    fn contact_point_follows_authored_strut_geometry() {
        let hub = DVec3::new(2.0, 3.0, 4.0);
        let rotation = DQuat::from_rotation_z(core::f64::consts::FRAC_PI_2);

        let wheel = WheelRaycast {
            wheel_radius: 0.4,
            axle_axis: DVec3::Z,
            ..default()
        };
        let contact = |normal: Vec3| {
            let hit = RayHitData {
                entity: Entity::PLACEHOLDER,
                distance: 0.25,
                normal,
            };
            wheel.contact_point(hub, rotation, 1.2, &hit)
        };

        // The strut top lies 0.8 m along local +Y and the lowest point of the
        // tire 0.25 m from it along local -Y. Under this rotation those
        // directions are -X and +X.
        assert!((contact(Vec3::NEG_X) - DVec3::new(1.45, 3.0, 4.0)).length() < 1.0e-6);
        // A contact at the side of the outline, and one tilted along the axle.
        assert!((contact(Vec3::Y) - DVec3::new(1.05, 2.6, 4.0)).length() < 1.0e-6);
        assert!(
            (contact(Vec3::new(-0.8, 0.0, 0.6)) - DVec3::new(1.45, 3.0, 4.0)).length() < 1.0e-6
        );
    }

    #[test]
    fn suspension_query_includes_the_authored_rest_endpoint() {
        let rest = 0.7;
        let query = suspension_ray_max_distance(rest);

        assert!(query > rest);
        assert!((query - rest - 1.0e-6).abs() < 1.0e-12);
        assert_eq!(suspension_ray_max_distance(0.0), 0.0);
        assert!(suspension_ray_max_distance(f64::NAN).is_nan());
    }

    #[test]
    fn authored_brake_command_reaches_the_generic_brake_port() {
        let mut app = App::new();
        app.add_systems(Update, apply_vehicle_brake);

        let brake_port = app.world_mut().spawn(Port::default()).id();
        let mut inputs = InputPorts::new(&["throttle", "steer", "brake"]);
        inputs.values.insert("brake".to_string(), 1.0);
        let vehicle = app
            .world_mut()
            .spawn((
                inputs,
                OutputPorts::new(std::collections::HashMap::from([(
                    "brake".to_string(),
                    brake_port,
                )])),
            ))
            .id();

        app.update();

        assert!(app.world().get::<InputPorts>(vehicle).unwrap().brake_active);
        assert_eq!(app.world().get::<Port>(brake_port).unwrap().value, 1.0);
    }

    #[test]
    fn generated_network_control_surface_releases_brake_without_output_ports() {
        let mut app = App::new();
        app.add_systems(Update, apply_vehicle_brake);

        let mut inputs = InputPorts::new(&["throttle", "steer", "brake"]);
        inputs.values.insert("brake".to_string(), 0.0);
        inputs.brake_active = true;
        let vehicle = app.world_mut().spawn(inputs).id();

        app.update();

        assert!(!app.world().get::<InputPorts>(vehicle).unwrap().brake_active);
    }

    // ── Single-track lean: contact-plane traction basis ─────────────────────
    #[test]
    fn contact_basis_upright_matches_flat_wheel() {
        // Upright wheel: contact normal = world up. Basis must equal the raw
        // wheel forward/right (so existing rovers are unchanged).
        let (f, r) = contact_plane_basis(
            VehicleFrame::FORWARD_LOCAL,
            VehicleFrame::RIGHT_LOCAL,
            DVec3::Y,
        );
        assert!(
            (f - VehicleFrame::FORWARD_LOCAL).length() < 1e-9,
            "forward changed: {f:?}"
        );
        assert!(
            (r - VehicleFrame::RIGHT_LOCAL).length() < 1e-9,
            "right changed: {r:?}"
        );
    }

    #[test]
    fn contact_basis_leaned_lies_in_contact_plane() {
        // Cambered contact: normal tilted 22° off vertical. Both basis vectors
        // must lie in the plane ⟂ to the normal, stay unit, and be orthogonal.
        let n = DVec3::new(0.0, 1.0, 0.4).normalize();
        let (f, r) = contact_plane_basis(VehicleFrame::FORWARD_LOCAL, VehicleFrame::RIGHT_LOCAL, n);
        assert!(
            f.dot(n).abs() < 1e-9,
            "forward not in contact plane: {}",
            f.dot(n)
        );
        assert!(
            r.dot(n).abs() < 1e-9,
            "right not in contact plane: {}",
            r.dot(n)
        );
        assert!((f.length() - 1.0).abs() < 1e-9 && (r.length() - 1.0).abs() < 1e-9);
        assert!(f.dot(r).abs() < 1e-9, "forward/right not orthogonal");
    }

    #[test]
    fn jointed_contact_basis_retains_motor_direction_through_vertical_pitch() {
        for sign in [-1.0, 1.0] {
            for degrees in [0.0_f64, 70.0, 89.0, 90.0, 91.0, 95.0, 110.0] {
                let rotation = bevy::math::DQuat::from_rotation_x(degrees.to_radians());
                let heading = rotation * VehicleFrame::FORWARD_LOCAL;
                let axle = rotation * DVec3::X;
                let (forward, right) = jointed_contact_plane_basis(heading, axle, sign, DVec3::Y);
                assert!((forward - sign * DVec3::Z).length() < 1e-12);
                assert!(forward.dot(DVec3::Y).abs() < 1e-12);
                assert!((right.length() - 1.0).abs() < 1e-12);
                // Positive coordinate speed must roll in positive traction
                // direction, with zero material slip at the bottom contact.
                let radius = 0.465;
                let velocity = forward * radius;
                let omega = axle * sign;
                assert!((velocity + omega.cross(-radius * DVec3::Y)).length() < 1e-12);
            }
        }
    }

    // ── suspension_force_mag: bounded, never negative, damps both ways ───────
    #[test]
    fn suspension_force_is_nonnegative_and_bounded() {
        let (k, c) = (8000.0, 2800.0);
        let x = 0.05;
        let spring = x * k;
        assert!(
            suspension_force_mag(x, k, -1000.0, c) >= 0.0,
            "ground can't pull"
        );
        assert!(
            suspension_force_mag(x, k, 1000.0, c) <= 2.0 * spring + 1e-9,
            "bounded"
        );
        assert!(
            (suspension_force_mag(x, k, 0.0, c) - spring).abs() < 1e-9,
            "at rest = spring"
        );
    }

    #[test]
    fn suspension_damps_the_rebound_half_cycle() {
        // REGRESSION: `(spring + c·v).max(0)` dropped ALL damping on fast rebound
        // → an undamped suspension limit-cycle (the forward+turn jitter). A
        // moderate rebound must still be damped (force below spring), not clamped.
        let (k, c) = (8000.0, 2800.0);
        let x = 0.1;
        let spring = x * k; // 800
        let f = suspension_force_mag(x, k, -0.1, c); // c·v = -280, within ±spring
        assert!(f < spring, "rebound is damped");
        assert!(f > 0.0, "not clamped to zero");
        assert!((f - (spring - 280.0)).abs() < 1e-9);
    }
}

/// fine RK4 step (≈ the Modelica answer to many digits for this non-stiff system)
/// and compare against the real `suspension_force_mag`, stepped with the
/// production scheme (semi-implicit Euler at dt = 1/60). See
/// `docs/architecture/28-modelica-realtime-physics.md` §8 (Step 2).
///
/// What it establishes:
/// 1. **Physics + integration agree** in the gentle regime (the clamp inactive) —
///    the Rust law tracks the continuous reference to sub-cm.
/// 2. **The fixed law settles** — no sustained limit cycle.
/// 3. **The force is bounded** — on a hard landing the production law caps the
///    force at `2·k·χ`; a law without that bound spikes.
#[cfg(test)]
mod oracle {
    use super::*;

    // Quarter-car: m·χ̈ = m·g − F(χ, χ̇). χ = compression (m), χ̇ = compression rate.
    const M: f64 = 250.0; // sprung mass per wheel — quarter of a 1000 kg chassis
    const G: f64 = 9.81;
    const DT_SIM: f64 = 1.0 / 60.0; // the real FixedUpdate step
    const DT_FINE: f64 = 1.0e-4; // RK4 reference step (≈ the adaptive-solver answer)

    /// The continuous physics the Rust law approximates (QuarterCar.mo): ideal
    /// linear spring-damper, no clamp. Zero force when out of contact (χ ≤ 0).
    fn reference_force(chi: f64, chi_dot: f64, k: f64, c: f64) -> f64 {
        if chi > 0.0 {
            k * chi + c * chi_dot
        } else {
            0.0
        }
    }

    /// Integrate the reference with RK4 at a fine step → ground truth trajectory of
    /// compression χ. State = (χ, v=χ̇); χ′ = v, v′ = g − F/m.
    fn reference_chi(k: f64, c: f64, chi0: f64, v0: f64, secs: f64) -> Vec<f64> {
        let n = (secs / DT_FINE) as usize;
        let d = |chi: f64, v: f64| (v, G - reference_force(chi, v, k, c) / M);
        let (mut chi, mut v) = (chi0, v0);
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let (a1, b1) = d(chi, v);
            let (a2, b2) = d(chi + 0.5 * DT_FINE * a1, v + 0.5 * DT_FINE * b1);
            let (a3, b3) = d(chi + 0.5 * DT_FINE * a2, v + 0.5 * DT_FINE * b2);
            let (a4, b4) = d(chi + DT_FINE * a3, v + DT_FINE * b3);
            chi += DT_FINE / 6.0 * (a1 + 2.0 * a2 + 2.0 * a3 + a4);
            v += DT_FINE / 6.0 * (b1 + 2.0 * b2 + 2.0 * b3 + b4);
            out.push(chi);
        }
        out
    }

    /// Integrate a force law with the PRODUCTION scheme — semi-implicit Euler at
    /// dt = 1/60, exactly as `apply_wheel_suspension` runs. Returns the per-step
    /// compression and the applied force, so callers can probe both trajectory and
    /// force transients.
    fn step_law<F: Fn(f64, f64) -> f64>(
        force: F,
        chi0: f64,
        v0: f64,
        secs: f64,
    ) -> (Vec<f64>, Vec<f64>) {
        let n = (secs / DT_SIM) as usize;
        let (mut chi, mut v) = (chi0, v0);
        let (mut chis, mut forces) = (Vec::with_capacity(n), Vec::with_capacity(n));
        for _ in 0..n {
            let f = if chi > 0.0 { force(chi, v) } else { 0.0 };
            v += DT_SIM * (G - f / M); // semi-implicit: velocity first…
            chi += DT_SIM * v; //          …then position with the new velocity
            chis.push(chi);
            forces.push(f);
        }
        (chis, forces)
    }

    // The production force law used by every raycast wheel.
    fn fixed(k: f64, c: f64) -> impl Fn(f64, f64) -> f64 {
        move |chi, v| suspension_force_mag(chi, k, v, c)
    }

    fn max_abs_dev(a: &[f64], b_fine: &[f64]) -> f64 {
        // a is sampled at DT_SIM, b_fine at DT_FINE; compare at matching times.
        let ratio = (DT_SIM / DT_FINE).round() as usize;
        a.iter()
            .enumerate()
            .map(|(i, &x)| {
                let j = ((i + 1) * ratio - 1).min(b_fine.len() - 1);
                (x - b_fine[j]).abs()
            })
            .fold(0.0_f64, f64::max)
    }

    #[test]
    fn fixed_law_tracks_the_continuous_reference_in_the_gentle_regime() {
        // Production params, a soft settle from below equilibrium (χ_eq = 0.3066 m).
        // The clamp never engages, so the Rust law IS the continuous physics and the
        // only gap is fixed-step integration error — must stay sub-cm.
        let (k, c) = (8000.0, 2800.0);
        let (rust, _f) = step_law(fixed(k, c), 0.20, 0.0, 3.0);
        let reference = reference_chi(k, c, 0.20, 0.0, 3.0);
        let dev = max_abs_dev(&rust, &reference);
        let chi_eq = M * G / k;
        println!(
            "[oracle] gentle: max|χ_rust−χ_ref| = {dev:.5} m, χ_end = {:.4} (eq {chi_eq:.4})",
            rust.last().unwrap()
        );
        assert!(
            dev < 8.0e-3,
            "fixed law diverges from continuous reference: {dev} m"
        );
        assert!(
            (rust.last().unwrap() - chi_eq).abs() < 2.0e-3,
            "must settle at m·g/k"
        );
    }

    #[test]
    fn fixed_law_settles_no_limit_cycle() {
        // An under-damped configuration still has to decay under the authored
        // force law; this is the physical settling property the runtime needs.
        let (k, c) = (8000.0, 400.0);
        let (rust, _f) = step_law(fixed(k, c), 0.15, 0.0, 5.0);
        let win = rust.len() / 5;
        let p2p = |s: &[f64]| {
            s.iter().cloned().fold(f64::MIN, f64::max) - s.iter().cloned().fold(f64::MAX, f64::min)
        };
        let early = p2p(&rust[..win]);
        let late = p2p(&rust[rust.len() - win..]);
        println!("[oracle] settle: early p2p {early:.4} m, late p2p {late:.5} m");
        assert!(
            late < 0.15 * early,
            "ringing must decay (limit-cycle guard): {late} vs {early}"
        );
    }

    #[test]
    fn bounded_law_caps_a_hard_landing_force() {
        // Hard landing: χ starts at 0 with a fast downward (compressing) velocity.
        // The authored law must remain finite and respect its displacement-scaled
        // force bound on every active contact step.
        let (k, c) = (8000.0, 2800.0);
        let v_impact = 12.0;
        let (chi_fixed, f_fixed) = step_law(fixed(k, c), 0.0, v_impact, 0.5);
        for (chi, force) in chi_fixed.iter().zip(f_fixed.iter()).skip(1) {
            assert!(chi.is_finite() && force.is_finite());
            assert!(*force >= 0.0);
            assert!(*force <= 2.0 * k * chi.max(0.0) + 1.0);
        }
    }
}

impl lunco_core::SceneResource for DifferentialSolverOrder {}
