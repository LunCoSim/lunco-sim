//! `QueryPhysicsState` — read the generic live physics admission state.
//!
//! This is intentionally a small diagnostic surface rather than a vehicle
//! adapter. It reports the body mode, velocities, sleeping/readiness markers,
//! authored USD identity, and any published support footprint. Twin-authored
//! tests can therefore explain a release or admission failure through the
//! public query path without reaching into private ECS components.

use avian3d::prelude::{
    AngularInertia, AngularVelocity, CenterOfMass, ColliderDisabled, ComputedAngularInertia,
    ComputedCenterOfMass, ComputedMass, ConstantLinearAcceleration, LinearVelocity, Mass,
    NoAutoAngularInertia, NoAutoCenterOfMass, NoAutoMass, PhysicsLengthUnit, RigidBody,
    SimpleCollider, SleepThreshold, SleepTimer, Sleeping, SleepingDisabled, TimeToSleep,
};
use bevy::ecs::system::SystemState;
use bevy::prelude::*;
use lunco_api::queries::{
    ApiQueryProvider, ApiQueryRegistry, SimulationQueryReadScope, parse_selected_names,
};
use lunco_api::{ApiQueryError, ApiQueryResult, api_param_u64};
use lunco_api_core::{ApiErrorCode, ApiValue, api_value};
use lunco_core::{
    GlobalEntityId, GlobalEntityIndex, PhysicsPoseAuthoritative, PhysicsStatePending,
    PhysicsStateReady,
};
use lunco_physics::{
    PhysicsInitializationInvalid, PhysicsInitializationPaused, PhysicsInitializationPending,
    PhysicsObjectPaused, PhysicsPoseSeeded, PhysicsSupportFootprint, PhysicsSupportState,
    PhysicsWheelContact, PhysicsWheelRaycastFilter,
};
use lunco_usd_avian_contracts::ShouldBeDynamic;
use lunco_usd_bevy_scene::UsdPrimPath;

type WheelContactQuery<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static PhysicsWheelContact),
    bevy::ecs::query::Allow<bevy::ecs::entity_disabling::Disabled>,
>;

/// `QueryPhysicsState { id, fields? }` → generic live body/admission state, or
/// only its entries named in `fields`.
pub struct QueryPhysicsStateProvider {
    // Access metadata belongs to this World's provider registration. Values,
    // ownership and entity lifetimes are read from the live contact query.
    contacts: std::sync::Mutex<SystemState<WheelContactQuery<'static, 'static>>>,
}

fn count<F: bevy::ecs::query::QueryFilter>(world: &World) -> usize {
    QueryState::<(), F>::try_new(world).map_or(0, |mut matching| matching.iter(world).count())
}

/// `PhysicsPerformance` — read-only solver timing and topology population.
///
/// The query is intentionally generic and available to Rhai/HTTP/headless
/// hosts.  It reports the last Avian step together with the live ECS population
/// so a Twin can distinguish a slow solver from a stalled co-simulation worker
/// or a leaking joint lifecycle without reaching into private resources. The
/// counters are sampled on demand; callers should not poll this on every fixed
/// step unless they are deliberately profiling the query itself.
pub struct PhysicsPerformanceProvider;

impl ApiQueryProvider for PhysicsPerformanceProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "PhysicsPerformance"
    }

    fn execute(&self, world: &World, _params: &ApiValue) -> ApiQueryResult {
        let Some(timing) = world.get_resource::<avian3d::diagnostics::PhysicsTotalDiagnostics>()
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "PhysicsPerformance: Avian total diagnostics are not installed",
            ));
        };
        let Some(diagnostics) = world.get_resource::<bevy::diagnostic::DiagnosticsStore>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "PhysicsPerformance: Bevy diagnostics store is not installed",
            ));
        };
        let Some(step_time_diagnostic) =
            diagnostics.get(avian3d::diagnostics::PhysicsTotalDiagnostics::STEP_TIME)
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "PhysicsPerformance: Avian total-step history is not registered",
            ));
        };
        let step_time_samples_ms = step_time_diagnostic.values().copied().collect::<Vec<_>>();
        if step_time_samples_ms.is_empty() {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "PhysicsPerformance: no completed Avian steps are available yet",
            ));
        }

        let Some(snapshots) = world.get_resource::<lunco_physics::snapshot::SimSnapshots>() else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "PhysicsPerformance: the simulation snapshot publisher is not installed",
            ));
        };
        let snapshot_cost = snapshots.cost();

        let bodies = count::<With<RigidBody>>(world);
        let dynamic = QueryState::<&RigidBody>::try_new(world).map_or(0, |mut bodies| {
            bodies.iter(world).filter(|body| body.is_dynamic()).count()
        });
        let sleeping = count::<(With<RigidBody>, With<Sleeping>)>(world);
        let colliders = count::<With<avian3d::prelude::Collider>>(world);
        let sensors = count::<(
            With<avian3d::prelude::Collider>,
            With<avian3d::prelude::Sensor>,
        )>(world);
        let joint_links = count::<With<lunco_physics::PhysicsJointLink>>(world);
        // JointGraphPlugin also admits custom EntityConstraint types. Count
        // every registered native identity separately from the built-in
        // joint types below so graph parity checks include those constraints.
        let native_joint_components =
            count::<With<avian3d::dynamics::joints::joint_graph::JointComponentId>>(world);
        let pending_joints = count::<With<lunco_physics::PhysicsJointPending>>(world);
        let detach_requests = count::<With<lunco_physics::PhysicsJointDetachRequested>>(world);
        let (detach_sets, detached_joint_paths) =
            QueryState::<&lunco_physics::PhysicsJointDetachSet>::try_new(world).map_or(
                (0, 0),
                |mut sets| {
                    sets.iter(world).fold((0, 0), |(sets, paths), set| {
                        (sets + 1, paths + set.joint_paths.len())
                    })
                },
            );
        // Avian exposes each constraint as its own component rather than
        // a common `Joint` marker. Count every shipped constraint type so
        // the result remains useful without coupling the API to one joint
        // implementation.
        let joints = count::<With<avian3d::prelude::FixedJoint>>(world)
            + count::<With<avian3d::prelude::PrismaticJoint>>(world)
            + count::<With<avian3d::prelude::RevoluteJoint>>(world)
            + count::<With<avian3d::prelude::SphericalJoint>>(world)
            + count::<With<avian3d::prelude::DistanceJoint>>(world);
        let entities = world.entities().count_spawned() as usize;

        // The native component count and graph count must agree after an
        // attach/detach transaction. A mismatch is the useful signal here:
        // it catches an edge left in Avian's island graph even when the joint
        // entity itself was already despawned.
        let Some(joint_graph) =
            world.get_resource::<avian3d::dynamics::joints::joint_graph::JointGraph>()
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "PhysicsPerformance: Avian joint graph is not installed",
            ));
        };
        let joint_graph_edges = joint_graph.graph().edge_count();
        let contact_graph = world
            .get_resource::<avian3d::prelude::ContactGraph>()
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "PhysicsPerformance: Avian contact graph is not installed",
                )
            })?;
        let mut contact_pairs = 0usize;
        let mut contact_pairs_missing_entities = 0usize;
        let mut contact_pairs_without_colliders = 0usize;
        for pair in contact_graph
            .iter_active()
            .chain(contact_graph.iter_sleeping())
        {
            contact_pairs += 1;
            let endpoints = [pair.collider1, pair.collider2].map(|entity| world.get_entity(entity));
            if endpoints.iter().any(Result::is_err) {
                contact_pairs_missing_entities += 1;
            }
            if endpoints.iter().any(|entity| {
                !entity
                    .as_ref()
                    .is_ok_and(|entity| entity.contains::<avian3d::prelude::ColliderMarker>())
            }) {
                contact_pairs_without_colliders += 1;
            }
        }
        let solver = world
            .get_resource::<avian3d::dynamics::solver::SolverDiagnostics>()
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "PhysicsPerformance: native solver diagnostics are not installed",
                )
            })?;
        let collision = world
            .get_resource::<avian3d::collision::CollisionDiagnostics>()
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::InternalError,
                    "PhysicsPerformance: native collision diagnostics are not installed",
                )
            })?;

        Ok(Some(api_value!({
            "step_number": timing.step_number,
            "step_time_ms": timing.step_time.as_secs_f64() * 1000.0,
            "step_time_samples_ms": step_time_samples_ms,
            "solver_swept_ccd_time_ms": solver.swept_ccd.as_secs_f64()*1000.0,
            "solver_prepare_constraints_time_ms": solver.prepare_constraints.as_secs_f64()*1000.0,
            "solver_solve_constraints_time_ms": solver.solve_constraints.as_secs_f64()*1000.0,
            "solver_relax_velocities_time_ms": solver.relax_velocities.as_secs_f64()*1000.0,
            "collision_broad_phase_time_ms": collision.broad_phase.as_secs_f64()*1000.0,
            "collision_narrow_phase_time_ms": collision.narrow_phase.as_secs_f64()*1000.0,
            "collision_contacts": collision.contact_count,
            "collision_recycled_contacts": collision.recycled_count,
            "entities": entities,
            "bodies": bodies,
            "dynamic_bodies": dynamic,
            "sleeping_bodies": sleeping,
            "colliders": colliders,
            "sensors": sensors,
            "joints": joints,
            "native_joint_components": native_joint_components,
            "joint_links": joint_links,
            "joint_graph_edges": joint_graph_edges,
            "contact_graph_edges": contact_graph.edges.edge_count(),
            "contact_graph_nodes": contact_graph.edges.node_count(),
            "contact_graph_pairs": contact_pairs,
            "contact_graph_pairs_missing_entities": contact_pairs_missing_entities,
            "contact_graph_pairs_without_colliders": contact_pairs_without_colliders,
            "pending_joints": pending_joints,
            "detach_requests": detach_requests,
            "detach_sets": detach_sets,
            "detached_joint_paths": detached_joint_paths,
            "snapshot_publications": snapshot_cost.count,
            "snapshot_bodies": snapshot_cost.bodies,
            "snapshot_last_ms": snapshot_cost.last.as_secs_f64() * 1000.0,
            "snapshot_mean_ms": snapshot_cost.mean().as_secs_f64() * 1000.0,
            "snapshot_max_ms": snapshot_cost.max.as_secs_f64() * 1000.0,
        })))
    }
}

impl ApiQueryProvider for QueryPhysicsStateProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "QueryPhysicsState"
    }

    fn simulation_read_scope(&self, _params: &ApiValue) -> SimulationQueryReadScope {
        SimulationQueryReadScope::EntityTargets
    }

    fn simulation_entity_reads(&self, params: &ApiValue) -> Vec<GlobalEntityId> {
        api_param_u64(params, "id")
            .map(GlobalEntityId::from_raw)
            .into_iter()
            .collect()
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let Some(raw) = api_param_u64(params, "id") else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "QueryPhysicsState: `id` (entity id) required",
            ));
        };
        let Some(entity) = world
            .get_resource::<GlobalEntityIndex>()
            .and_then(|r| r.resolve(&GlobalEntityId::from_raw(raw)))
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("Entity {raw} not found"),
            ));
        };
        // The API registry has already resolved this id against the live World.
        // Keep the guard so a stale registry entry is still reported as a
        // normal query miss, then read the components directly. Constructing a
        // fresh `QueryState` for every script/API sample rebuilds archetype
        // access metadata on the hot path; these are immutable component reads
        // and do not need a system query at all.
        if world.get_entity(entity).is_err() {
            return Err(ApiQueryError::new(
                ApiErrorCode::EntityNotFound,
                format!("Entity {raw} not found"),
            ));
        }
        let fields = params
            .get("fields")
            .map(|_| parse_selected_names(params, "fields", self.name()))
            .transpose()?;
        // The rows of colliders and wheels are most of the answer, and are
        // built only for a caller that reads them.
        let wanted = |names: &[&str]| {
            fields
                .as_ref()
                .is_none_or(|fields| fields.iter().any(|field| names.contains(&field.as_str())))
        };
        let body = world.get::<RigidBody>(entity);
        let linear = world.get::<LinearVelocity>(entity);
        let angular = world.get::<AngularVelocity>(entity);
        let sleeping = world.get::<Sleeping>(entity).is_some();
        let sleep_threshold = world.get::<SleepThreshold>(entity);
        let length_unit = world.get_resource::<PhysicsLengthUnit>();
        let constant_acceleration = world.get::<ConstantLinearAcceleration>(entity);
        let ready = world.get::<PhysicsStateReady>(entity).is_some();
        let pending = world.get::<PhysicsStatePending>(entity).is_some();
        let object_paused = world.get::<PhysicsObjectPaused>(entity).is_some();
        let admission_requested = world.get::<ShouldBeDynamic>(entity).is_some() && !object_paused;
        let initialization_pending = world.get::<PhysicsInitializationPending>(entity).is_some();
        let initialization_invalid = world.get::<PhysicsInitializationInvalid>(entity).is_some();
        let initialization_paused = world.get::<PhysicsInitializationPaused>(entity);
        let pose_seeded = world.get::<PhysicsPoseSeeded>(entity).is_some();
        let pose_authoritative = world.get::<PhysicsPoseAuthoritative>(entity).is_some();
        let disabled = world
            .get::<avian3d::prelude::RigidBodyDisabled>(entity)
            .is_some();
        let colliders = if wanted(&[
            "collider_present",
            "collider_source_paths",
            "collider_local_bounds",
            "colliders",
            "collider_disabled",
        ]) {
            lunco_physics::collider_entities(world, entity).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let collider = !colliders.is_empty();
        let collider_source_paths = colliders
            .iter()
            .filter_map(|collider| lunco_usd_avian_contracts::collider_source(world, *collider))
            .collect::<std::collections::BTreeSet<_>>();
        let collider_local_bounds = colliders
            .iter()
            .filter_map(|collider| {
                let shape = world.get::<avian3d::prelude::Collider>(*collider)?;
                let transform = world.get::<avian3d::prelude::ColliderTransform>(*collider);
                let (position, rotation) = if *collider == entity {
                    (bevy::math::DVec3::ZERO, bevy::math::Quat::IDENTITY)
                } else {
                    let transform = transform?;
                    (transform.translation.as_dvec3(), transform.rotation)
                };
                Some(shape.aabb(position, rotation, 0.0))
            })
            .reduce(|mut bounds, next| {
                bounds.min = bounds.min.min(next.min);
                bounds.max = bounds.max.max(next.max);
                bounds
            })
            .map(|bounds| {
                api_value!({
                    "frame": "body_local",
                    "min": api_value!([bounds.min.x, bounds.min.y, bounds.min.z]),
                    "max": api_value!([bounds.max.x, bounds.max.y, bounds.max.z]),
                })
            });
        let collider_details = colliders.iter().map(|collider| {
            let position = world.get::<avian3d::prelude::Position>(*collider);
            let rotation = world.get::<avian3d::prelude::Rotation>(*collider);
            let transform = world.get::<avian3d::prelude::ColliderTransform>(*collider);
            let proxy = world.get::<avian3d::collider_tree::ColliderTreeProxyKey>(*collider)
                .and_then(|key| world.get_resource::<avian3d::collider_tree::ColliderTrees>()?.get_proxy(*key));
            let bounds = world.get::<avian3d::prelude::Collider>(*collider)
                .map(|shape| shape.aabb(bevy::math::DVec3::ZERO, bevy::math::Quat::IDENTITY, 0.0));
            api_value!({
                "source_path": lunco_usd_avian_contracts::collider_source(world, *collider),
                "body_relationship_present": world.get::<avian3d::prelude::ColliderOf>(*collider).is_some(),
                "body_is_query_body": world.get::<avian3d::prelude::ColliderOf>(*collider).is_some_and(|owner|owner.body==entity),
                "body_usd_prim_path": world.get::<avian3d::prelude::ColliderOf>(*collider).and_then(|owner|world.get::<UsdPrimPath>(owner.body)).map(|path|path.path.as_str()),
                "physics_position_m": position.map(|p| api_value!([p.0.x, p.0.y, p.0.z])),
                "physics_rotation_xyzw": rotation.map(|r| api_value!(r.0.to_array())),
                "body_local_translation_m": transform.map(|t| api_value!([t.translation.x, t.translation.y, t.translation.z])),
                "body_local_rotation_xyzw": transform.map(|t| api_value!(t.rotation.to_array())),
                "scale": transform.map(|t| api_value!([t.scale.x, t.scale.y, t.scale.z])),
                "disabled": world.get::<ColliderDisabled>(*collider).is_some(),
                "broad_phase_present": proxy.is_some(),
                "broad_phase_body_disabled": proxy.map(|proxy| proxy.flags.contains(avian3d::collider_tree::ColliderTreeProxyFlags::BODY_DISABLED)),
                "shape_local_bounds": bounds.map(|bounds| api_value!({
                    "frame": "collider_local",
                    "min": api_value!(bounds.min.to_array()),
                    "max": api_value!(bounds.max.to_array()),
                })),
            })
        }).collect::<Vec<_>>();
        let collider_disabled = collider
            && colliders
                .iter()
                .all(|collider| world.get::<ColliderDisabled>(*collider).is_some());
        let source_properties =
            world.get::<lunco_physics::body_mass::ColliderMassOverrides>(entity);
        let automatic = world.get::<lunco_physics::body_mass::BodyMassFromColliders>(entity);
        let authored_mass = match source_properties {
            Some(source) => source.mass,
            None if automatic.is_some_and(|owner| owner.mass) => None,
            None => world.get::<Mass>(entity).map(|mass| f64::from(mass.0)),
        };
        let authored_inertia = match source_properties {
            Some(source) => source.principal,
            None if automatic.is_some_and(|owner| owner.inertia) => None,
            None => world
                .get::<AngularInertia>(entity)
                .map(|inertia| inertia.principal.as_dvec3()),
        };
        let authored_center_of_mass = match source_properties {
            Some(source) => source.center,
            None if automatic.is_some_and(|owner| owner.center) => None,
            None => world
                .get::<CenterOfMass>(entity)
                .map(|center| center.0.as_dvec3()),
        };
        let mass = world.get::<ComputedMass>(entity);
        let center_of_mass = world.get::<ComputedCenterOfMass>(entity);
        let inertia = world.get::<ComputedAngularInertia>(entity);
        let tensor = inertia
            .and_then(|inertia| lunco_physics::body_mass::computed_inertia_tensor_d(inertia).ok());
        let principal = inertia.and_then(|inertia| {
            lunco_physics::body_mass::computed_inertia_principal_d(inertia).ok()
        });
        let support = world.get::<PhysicsSupportFootprint>(entity);
        let support_state = world.get::<PhysicsSupportState>(entity);
        let prim_path = world.get::<UsdPrimPath>(entity);
        let body_mode = body.map(|body| match body {
            RigidBody::Dynamic => "dynamic",
            RigidBody::Kinematic => "kinematic",
            RigidBody::Static => "static",
        });
        let support_contacts = support
            .map(|footprint| {
                footprint
                    .0
                    .iter()
                    .map(|contact| {
                        api_value!({
                            "local_offset": api_value!([
                                contact.local_offset.x,
                                contact.local_offset.y,
                                contact.local_offset.z
                            ]),
                            "radius_m": contact.radius,
                            "probe_origin": api_value!([
                                contact.probe_origin.x,
                                contact.probe_origin.y,
                                contact.probe_origin.z
                            ]),
                            "probe_direction": api_value!([
                                contact.probe_direction.x,
                                contact.probe_direction.y,
                                contact.probe_direction.z
                            ]),
                            "probe_length_m": contact.probe_length,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        // These are effective native raycast samples, not authored support
        // probes. Keep the lookup on the physics-owned snapshot component so
        // this generic query remains independent of a particular mobility
        // implementation. The result is sorted by USD wheel path to make
        // Rhai/headless evidence deterministic across ECS archetype order.
        let registry = world.get_resource::<GlobalEntityIndex>();
        let mut contacts = self.contacts.try_lock().map_err(|error| {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                format!("QueryPhysicsState: wheel-contact query is unavailable ({error})"),
            )
        })?;
        if !contacts.matches_world(world.id()) {
            return Err(ApiQueryError::new(
                ApiErrorCode::InternalError,
                "QueryPhysicsState: wheel-contact query belongs to another World",
            ));
        }
        let contact_query = contacts.get(world).map_err(|error| {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                format!("QueryPhysicsState: wheel-contact query is unavailable ({error})"),
            )
        })?;
        let mut wheel_contacts = wanted(&["wheel_contacts"])
            .then(|| contact_query.iter())
            .into_iter()
            .flatten()
            .filter_map(|(wheel_entity, contact)| {
                if contact.owner != entity {
                    return None;
                }
                let wheel_id = registry
                    .and_then(|registry| registry.id_of(wheel_entity))
                    .map(|id| id.get());
                let wheel_path = world
                    .get::<UsdPrimPath>(wheel_entity)
                    .map(|path| path.path.as_str().to_owned());
                let hit_id = contact.hit_entity.and_then(|hit| {
                    registry
                        .and_then(|registry| registry.id_of(hit))
                        .map(|id| id.get())
                });
                let hit_path = contact.hit_entity.and_then(|hit| {
                    world
                        .get::<UsdPrimPath>(hit)
                        .map(|path| path.path.as_str().to_owned())
                });
                let filter = world.get::<PhysicsWheelRaycastFilter>(wheel_entity);
                let filter_exclusions = filter
                    .map(|filter| {
                        filter
                            .excluded_entities
                            .iter()
                            .map(|excluded| {
                                let api_id = registry
                                    .and_then(|registry| registry.id_of(*excluded))
                                    .map(|id| id.get());
                                let usd_prim_path = world
                                    .get::<UsdPrimPath>(*excluded)
                                    .map(|path| path.path.as_str().to_owned());
                                api_value!({
                                    "api_id_available": api_id.is_some(),
                                    "api_id": api_id.unwrap_or(0),
                                    "usd_prim_path_available": usd_prim_path.is_some(),
                                    "usd_prim_path": usd_prim_path.unwrap_or_default(),
                                })
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                Some(api_value!({
                    "wheel_api_id": wheel_id,
                    "wheel_usd_prim_path": wheel_path,
                    "contact_valid": contact.contact_valid,
                    // Rhai telemetry uses `true` for unit pulses. Do not put
                    // nullable fields directly in mission evidence: explicit
                    // availability flags keep an absent hit distinguishable
                    // from a real boolean and make the verdict portable to
                    // JSON/Python consumers as well.
                    "hit_available": contact.hit_entity.is_some(),
                    "hit_api_id_available": hit_id.is_some(),
                    "hit_api_id": hit_id.unwrap_or(0),
                    "hit_usd_prim_path_available": hit_path.is_some(),
                    "hit_usd_prim_path": hit_path.unwrap_or_default(),
                    "distance_available": contact.distance_m.is_some(),
                    "distance_m": contact.distance_m.unwrap_or(0.0),
                    "normal": api_value!([contact.normal.x, contact.normal.y, contact.normal.z]),
                    "normal_force_n": contact.normal_force_n,
                    "suspension_rest_length_m": contact.suspension_rest_length_m,
                    "suspension_compression_m": contact.suspension_compression_m,
                    "tire_force_n": api_value!([
                        contact.tire_force.x,
                        contact.tire_force.y,
                        contact.tire_force.z
                    ]),
                    "ray_hit_count": contact.ray_hit_count,
                    "valid_ray_hit_count": contact.valid_ray_hit_count,
                    "raycast_filter_excluded_entity_count": contact.raycast_filter_excluded_entity_count,
                    "raycast_filter_exclusions_available": filter.is_some(),
                    "raycast_filter_exclusions": filter_exclusions,
                    "ray_origin": api_value!([contact.ray_origin.x, contact.ray_origin.y, contact.ray_origin.z]),
                    "ray_direction": api_value!([
                        contact.ray_direction.x,
                        contact.ray_direction.y,
                        contact.ray_direction.z
                    ]),
                    "ray_max_distance_m": contact.ray_max_distance_m,
                    "sample_tick": contact.sample_tick,
                }))
            })
            .collect::<Vec<_>>();
        drop(contacts);
        wheel_contacts.sort_by(|left, right| {
            left.get("wheel_usd_prim_path")
                .and_then(ApiValue::as_str)
                .unwrap_or("")
                .cmp(
                    right
                        .get("wheel_usd_prim_path")
                        .and_then(ApiValue::as_str)
                        .unwrap_or(""),
                )
        });
        let state = api_value!({
            "api_id": raw,
            "usd_prim_path": prim_path.map(|path| path.path.as_str()),
            "body_mode": body_mode,
            "linear_velocity_mps": linear.map(|velocity| api_value!([velocity.0.x, velocity.0.y, velocity.0.z])),
            "angular_velocity_radps": angular.map(|velocity| api_value!([velocity.0.x, velocity.0.y, velocity.0.z])),
            "sleeping": sleeping,
            "sleep_state": {
                "disabled": world.get::<SleepingDisabled>(entity).is_some(),
                "timer_s": world.get::<SleepTimer>(entity).map(|timer| timer.0),
                "required_rest_s": world.get_resource::<TimeToSleep>().map(|duration| duration.0),
                "linear_threshold_mps": sleep_threshold.zip(length_unit).map(|(threshold, unit)| f64::from(threshold.linear) * f64::from(unit.0)),
                "angular_threshold_radps": sleep_threshold.map(|threshold| threshold.angular),
            },
            "constant_linear_acceleration_mps2": constant_acceleration.map(|acceleration| api_value!([acceleration.0.x, acceleration.0.y, acceleration.0.z])),
            "physics_state_ready": ready,
            "physics_state_pending": pending,
            "physics_admission_requested": admission_requested,
            "physics_initialization_pending": initialization_pending,
            "physics_initialization_invalid": initialization_invalid,
            "physics_initialization_paused": initialization_paused.is_some(),
            "physics_initialization_penetration_m": initialization_paused.map(|paused| paused.penetration_m),
            "physics_object_paused": object_paused,
            "simulation_object_paused": world.get::<lunco_core::SimulationObjectPaused>(entity).is_some(),
            "simulation_object_pause_reason": world.get::<lunco_core::SimulationObjectPaused>(entity).map(|reason| api_value!({
                "condition": reason.condition.as_str(),
                "detail": reason.detail.as_str(),
            })),
            "physics_pose_seeded": pose_seeded,
            "physics_pose_authoritative": pose_authoritative,
            "rigid_body_disabled": disabled,
            "collider_present": collider,
            "continuous_collision_enabled": world.get::<avian3d::prelude::SweptCcd>(entity).is_none_or(|ccd| !ccd.filter.is_empty()),
            "continuous_collision_all_bodies": world.get::<avian3d::prelude::SweptCcd>(entity).is_some_and(|ccd| ccd.filter == avian3d::prelude::CcdFilter::ALL),
            "speculative_collision_distance_m": world.get::<avian3d::prelude::SpeculativeCcd>(entity).map(|ccd| f64::from(ccd.max_distance)),
            "collider_source_paths": if collider {Some(collider_source_paths.into_iter().collect::<Vec<_>>())} else {None},
            "collider_local_bounds": collider_local_bounds,
            "colliders": collider_details,
            "collider_disabled": collider_disabled,
            "authored_mass_kg": authored_mass,
            "mass_override_active": world.get::<NoAutoMass>(entity).is_some()
                && !automatic.is_some_and(|owner| owner.mass),
            "authored_inertia_principal_kgm2": authored_inertia.map(|inertia| {
                api_value!([inertia.x, inertia.y, inertia.z])
            }),
            "inertia_override_active": world.get::<NoAutoAngularInertia>(entity).is_some()
                && !automatic.is_some_and(|owner| owner.inertia),
            "authored_center_of_mass_m": authored_center_of_mass
                .map(|center| api_value!([center.x, center.y, center.z])),
            "center_of_mass_override_active": world
                .get::<NoAutoCenterOfMass>(entity)
                .is_some() && !automatic.is_some_and(|owner| owner.center),
            "mass_kg": mass.map(|mass| mass.value()),
            "computed_mass_finite": mass.is_some_and(|mass| mass.is_finite()),
            "computed_inertia_finite": tensor.is_some(),
            "center_of_mass_m": center_of_mass
                .map(|center| api_value!([center.0.x, center.0.y, center.0.z])),
            "inertia_principal_kgm2": principal.map(|(principal, _)| {
                api_value!([principal.x, principal.y, principal.z])
            }),
            // Body-local rows preserve the full physical tensor, including
            // cross terms and orientation that principal values alone omit.
            "inertia_tensor_kgm2": tensor.map(|tensor| api_value!([
                tensor.row(0).to_array(), tensor.row(1).to_array(), tensor.row(2).to_array(),
            ])),
            // A footprint is authored support geometry; a contact count is a
            // live result from the owning physics realization. Keep them
            // separate so callers cannot mistake a declared probe for ground
            // support. `null` means this body has no runtime support-state
            // producer, not that it is grounded zero times.
            "support_footprint_count": support_contacts.len(),
            "support_contact_count": support_state.map(|state| state.active_contact_count),
            "support_sample_tick": support_state.map(|state| state.sample_tick),
            "support_contacts": support_contacts,
            "wheel_contacts": wheel_contacts,
        });
        match fields {
            None => Ok(Some(state)),
            Some(fields) => select_fields(state, &fields).map(Some),
        }
    }
}

/// Keep the named entries of `state`, and refuse a name it does not have.
fn select_fields(state: ApiValue, fields: &[String]) -> Result<ApiValue, ApiQueryError> {
    if let Some(unknown) = fields.iter().find(|field| state.get(field).is_none()) {
        return Err(ApiQueryError::new(
            ApiErrorCode::DeserializationError,
            format!("QueryPhysicsState: `fields` names no field `{unknown}`"),
        ));
    }
    let ApiValue::Map(mut entries) = state else {
        return Ok(state);
    };
    entries.retain(|(name, _)| fields.contains(name));
    Ok(ApiValue::Map(entries))
}

/// Register the provider beside `QueryEntity` and `QueryUsdPrim`.
pub fn register(app: &mut App) {
    app.init_resource::<ApiQueryRegistry>();
    let world = app.world_mut();
    world.register_component::<RigidBody>();
    world.register_component::<LinearVelocity>();
    world.register_component::<AngularVelocity>();
    world.register_component::<Sleeping>();
    world.register_component::<PhysicsStateReady>();
    world.register_component::<PhysicsStatePending>();
    world.register_component::<PhysicsInitializationPending>();
    world.register_component::<PhysicsInitializationInvalid>();
    world.register_component::<PhysicsInitializationPaused>();
    world.register_component::<PhysicsObjectPaused>();
    world.register_component::<PhysicsPoseSeeded>();
    world.register_component::<PhysicsPoseAuthoritative>();
    world.register_component::<ShouldBeDynamic>();
    world.register_component::<avian3d::prelude::RigidBodyDisabled>();
    world.register_component::<SleepThreshold>();
    world.register_component::<SleepTimer>();
    world.register_component::<SleepingDisabled>();
    world.register_component::<ConstantLinearAcceleration>();
    world.register_component::<avian3d::prelude::Collider>();
    world.register_component::<ComputedMass>();
    world.register_component::<ComputedCenterOfMass>();
    world.register_component::<ComputedAngularInertia>();
    world.register_component::<PhysicsSupportFootprint>();
    world.register_component::<PhysicsSupportState>();
    world.register_component::<PhysicsWheelContact>();
    world.register_component::<PhysicsWheelRaycastFilter>();
    world.register_component::<UsdPrimPath>();
    let physics_state = QueryPhysicsStateProvider {
        contacts: std::sync::Mutex::new(SystemState::new(world)),
    };
    world
        .resource_mut::<ApiQueryRegistry>()
        .register(physics_state);
    world
        .resource_mut::<ApiQueryRegistry>()
        .register(PhysicsPerformanceProvider);
}
