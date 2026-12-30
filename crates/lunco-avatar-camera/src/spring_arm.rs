use avian3d::prelude::{LayerMask, SpatialQueryFilter};
use bevy::math::DVec3;
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_avatar_camera_core::CAMERA_ZOOM_SENSITIVITY;
use lunco_camera_core::{
    CameraDefaults, CameraZoomInput, FollowAttitude, FreeFlightCamera, OrbitCamera,
    SpringArmCamera, SurfaceCamera, SurfaceRelativeMode,
    math::{
        apply_scroll_zoom, camera_decay_alpha, resolve_camera_arm_length, surface_camera_angles,
        surface_camera_rotation,
    },
};
use lunco_celestial::CelestialBodyRegistry;
use lunco_celestial::geo::orbital_axes;
use lunco_celestial::kepler::KeplerOrbit;
use lunco_celestial_spatial_core::{
    LocalGravityField, gravity_up_in_grid, surface_axes_for_grid_position,
};
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use lunco_physics::GridSpatialQuery;
use lunco_spatial::attach::local_pose_to_grid_storage;
use lunco_spatial::coords::{GridPos, grid_absolute_seeded};

use lunco_camera_core::SetCameraFollow;
use lunco_camera_core::follow_policy::{FollowFacts as F, FollowPlan, resolve_follow_plan};

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct FollowPolicyContext<'w, 's> {
    commands: Commands<'w, 's>,
    terrain: lunco_terrain_surface::GridSurfaceQuery<'w, 's>,
    drawn: lunco_terrain_surface::DrawTerrainQuery<'w, 's>,
    targets: ResMut<'w, lunco_terrain_surface::TerrainCameraTargets>,
    active_frame: Option<Res<'w, lunco_spatial::ActivePhysicsFrame>>,
    collision_settings: Res<'w, lunco_avatar_policy::AvatarCollisionSettings>,
    hooks: Res<'w, lunco_hooks::HookRegistry>,
    terrain_budget: Option<Res<'w, lunco_terrain_surface::SurfaceOcclusionBudget>>,
    subjects: Query<
        'w,
        's,
        (
            Option<&'static Name>,
            Option<&'static lunco_camera_core::CameraFollow>,
            Option<&'static lunco_core::GlobalEntityId>,
        ),
    >,
    /// Subject motion comes from the completed-tick snapshot.
    snapshots: Option<Res<'w, lunco_physics::snapshot::SimSnapshots>>,
    diagnostics: Option<ResMut<'w, lunco_core::RuntimeDiagnostics>>,
    orbits: OrbitalAxes<'w, 's>,
    rides: Query<'w, 's, (), With<crate::ride::CameraRide>>,
    bounds: crate::subject::SubjectBounds<'w, 's>,
    arms: Local<'s, ArmStates>,
}

/// The local orbital frame of a followed spacecraft.
#[derive(bevy::ecs::system::SystemParam)]
struct OrbitalAxes<'w, 's> {
    orbits: Query<'w, 's, (&'static KeplerOrbit, &'static ChildOf)>,
    registry: Option<Res<'w, CelestialBodyRegistry>>,
    time: Option<Res<'w, lunco_time::CelestialTime>>,
}

impl OrbitalAxes<'_, '_> {
    /// Cross-track, along-track and radial-up axes at `subject` in the axes of
    /// `grid`; `None` when neither it nor a prim above it is on an orbit.
    fn in_grid<F: bevy::ecs::query::QueryFilter>(
        &self,
        subject: Entity,
        grid: Entity,
        q_parents: &Query<&ChildOf>,
        q_grids: &Query<&Grid>,
        q_spatial: &Query<(Option<&CellCoord>, &Transform), F>,
    ) -> Option<(Vec3, Vec3, Vec3)> {
        let (registry, time) = (self.registry.as_deref()?, self.time.as_deref()?);
        let (orbit, parent) = std::iter::once(subject)
            .chain(q_parents.iter_ancestors(subject))
            .find_map(|entity| self.orbits.get(entity).ok())?;
        let body_grid = parent.parent();
        // The rotation the spacecraft was placed on its body grid with.
        let spin = q_spatial.get(body_grid).ok()?.1.rotation.as_dquat();
        let axes = orbital_axes(orbit, registry.get(orbit.body)?, time.epoch_jd)?;
        let to_grid = lunco_spatial::coords::grid_transform_between_grids(
            body_grid, grid, q_parents, q_grids, q_spatial,
        )?;
        let [cross, along, up] = axes.map(|axis| {
            to_grid
                .transform_vector(spin.inverse() * axis)
                .normalize()
                .as_vec3()
        });
        Some((cross, along, up))
    }
}

impl FollowPolicyContext<'_, '_> {
    fn report(&mut self, error: Option<String>) {
        let previous = self
            .diagnostics
            .as_deref()
            .and_then(|d| d.findings.iter().find(|f| f.producer == "camera-follow"))
            .map(|f| f.message.as_str());
        if previous == error.as_deref() {
            return;
        }
        lunco_camera_core::replace_camera_diagnostic(
            &mut self.diagnostics,
            "camera-follow",
            "SpringArmCamera",
            error,
        );
    }
}

use crate::arm::{ArmProbe, ArmState, ArmStates, raised};
use crate::collision::{VesselCollisionFilterCache, VesselCollisionTopology, VesselJoints};

/// The turning frame each following camera last rode, with the subject it
/// followed there. Easing happens inside this frame, so the camera keeps up
/// with a frame that turns at any time rate.
#[derive(Default)]
pub(crate) struct RiddenFrames(bevy::ecs::entity::EntityHashMap<(Entity, Quat)>);

/// Ease `current` towards `desired` after carrying it from the `ridden` frame
/// into `frame`. Easing against fixed axes instead leaves the view behind a
/// turning frame by an angle that changes with every uneven frame time.
fn ease_in_frame(
    current: Quat,
    ridden: Option<Quat>,
    frame: Option<Quat>,
    desired: Quat,
    alpha: f32,
) -> Quat {
    let carried = match (ridden, frame) {
        (Some(ridden), Some(frame)) => (frame * ridden.inverse() * current).normalize(),
        _ => current,
    };
    carried.slerp(desired, alpha)
}

/// Take the camera into the grid its subject has moved to, at the arm's length
/// from it and with the view it had. A spacecraft joins its planet's grid when
/// its orbit places it, which can be after the camera began to follow.
fn join_subject_grid<F: bevy::ecs::query::QueryFilter>(
    commands: &mut Commands,
    (camera, camera_grid, rotation): (Entity, Entity, Quat),
    arm: &SpringArmCamera,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform), F>,
) -> Result<(), String> {
    let grid = crate::subject::get_grid_for_entity(arm.target, q_parents, q_grids)
        .filter(|grid| *grid != camera_grid)
        .ok_or("the followed subject has no live grid")?;
    let (position, _) =
        lunco_spatial::coords::grid_relative_pose(arm.target, grid, q_parents, q_grids, q_spatial)
            .ok_or("the followed subject is not reachable from its grid")?;
    let turn = lunco_spatial::coords::grid_transform_between_grids(
        camera_grid,
        grid,
        q_parents,
        q_grids,
        q_spatial,
    )
    .map_or(bevy::math::DQuat::IDENTITY, |transform| transform.rotation);
    let rotation = (turn * rotation.as_dquat()).normalize();
    lunco_spatial::attach::migrate_to_grid_local_pose(
        commands,
        camera,
        grid,
        q_grids
            .get(grid)
            .map_err(|_| "the followed subject's grid is not live")?,
        position + rotation * DVec3::Z * arm.distance,
        rotation,
    );
    Ok(())
}

pub(crate) fn spring_arm_system(
    time: Res<Time<Real>>,
    mut q_avatar: Query<
        (
            Entity,
            &mut Transform,
            &mut CellCoord,
            &mut SpringArmCamera,
            &ChildOf,
            Option<&SurfaceRelativeMode>,
            &mut CameraZoomInput,
            &Projection,
        ),
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Without<Grid>,
            Without<OrbitCamera>,
            Without<FreeFlightCamera>,
            Without<SurfaceCamera>,
            Without<lunco_camera_core::CameraPoseLock>,
        ),
    >,
    q_spatial: Query<(Option<&CellCoord>, &Transform), Without<Embodiment>>,
    q_grids: Query<&Grid>,
    q_parents: Query<&ChildOf>,
    gravity: Res<LocalGravityField>,
    q_dragging: Query<(), With<lunco_interaction_core::GizmoDragging>>,
    q_children: Query<&Children>,
    defaults: Res<CameraDefaults>,
    keys: Res<ButtonInput<KeyCode>>,
    spatial_query: Option<GridSpatialQuery>,
    joints: VesselJoints,
    mut collision_filters: Local<VesselCollisionFilterCache>,
    mut topology: VesselCollisionTopology,
    mut policy: FollowPolicyContext,
    mut ridden: Local<RiddenFrames>,
) {
    ridden.0.retain(|camera, _| q_avatar.contains(*camera));
    policy.arms.0.retain(|camera, _| q_avatar.contains(*camera));
    if keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight) {
        return;
    }
    let dt = time.delta_secs();
    collision_filters.refresh(&joints, &mut topology);

    for (avatar_ent, mut tf, mut cell, mut arm, child_of, surface_mode, mut zoom, projection) in
        q_avatar.iter_mut()
    {
        if q_dragging.get(arm.target).is_ok() {
            continue;
        }

        let Ok(grid) = q_grids.get(child_of.0) else {
            continue;
        };
        // A ride sits beside its subject; any other grid has to hold it.
        let subject_pose = if policy.rides.contains(child_of.0) {
            lunco_spatial::coords::pose_in_grid(
                arm.target, child_of.0, &q_parents, &q_grids, &q_spatial,
            )
        } else {
            lunco_spatial::coords::grid_relative_pose(
                arm.target, child_of.0, &q_parents, &q_grids, &q_spatial,
            )
        };
        let Some((target_pos, target_rotation)) = subject_pose else {
            let joined = join_subject_grid(
                &mut policy.commands,
                (avatar_ent, child_of.0, tf.rotation),
                &arm,
                &q_parents,
                &q_grids,
                &q_spatial,
            );
            policy.report(joined.err());
            continue;
        };
        let surface_axes = surface_mode.and_then(|_| {
            gravity.body_entity.and_then(|body_entity| {
                surface_axes_for_grid_position(
                    child_of.0,
                    target_pos,
                    body_entity,
                    &q_parents,
                    &q_grids,
                    &q_spatial,
                )
            })
        });
        // A spacecraft has no ground under it: its external frame is the local
        // orbital one, which keeps the planet below all the way round.
        let reference_axes = surface_axes.or_else(|| {
            policy
                .orbits
                .in_grid(arm.target, child_of.0, &q_parents, &q_grids, &q_spatial)
        });

        let [zoom_min, zoom_max] = arm.zoom_range_m;
        apply_scroll_zoom(
            &mut arm.distance,
            &mut zoom.delta,
            CAMERA_ZOOM_SENSITIVITY,
            zoom_min,
            zoom_max,
        );

        let filter = collision_filters.filter_for(arm.target, &q_children);
        let radius = match policy.collision_settings.camera_radius(projection) {
            Ok(radius) => radius,
            Err(error) => {
                policy.report(Some(error));
                continue;
            }
        };
        let Some(native) = spatial_query.as_ref() else {
            policy.report(Some("camera follow has no native volume query".into()));
            continue;
        };
        let Some(frame) = policy.active_frame.as_deref().map(|frame| frame.0) else {
            policy.report(Some("camera follow has no active physics frame".into()));
            continue;
        };
        let Some(to_physics) = lunco_spatial::coords::grid_transform_between_grids(
            child_of.0, frame, &q_parents, &q_grids, &q_spatial,
        ) else {
            policy.report(Some("camera follow cannot resolve physics frame".into()));
            continue;
        };
        let Some(to_source) = lunco_spatial::coords::grid_transform_between_grids(
            frame, child_of.0, &q_parents, &q_grids, &q_spatial,
        ) else {
            policy.report(Some("camera follow cannot resolve source frame".into()));
            continue;
        };
        let shape = match crate::locomotion::camera_collider(radius) {
            Ok(shape) => shape,
            Err(error) => {
                policy.report(Some(error));
                continue;
            }
        };
        let probe = match Dir3::new(tf.rotation * Vec3::Z) {
            Ok(probe) => probe,
            Err(_) => {
                policy.report(Some(
                    "camera follow has an invalid obstruction direction".into(),
                ));
                continue;
            }
        };
        let obstruction = match native.cast_shape_in_grid(
            child_of.0,
            &shape,
            GridPos(target_pos),
            Quat::IDENTITY,
            probe,
            arm.distance,
            policy.collision_settings.skin_m,
            filter,
            &|entity| !policy.terrain.is_native_terrain_collider(entity),
        ) {
            Ok(hit) => hit.map(|hit| f64::from(hit.distance)),
            Err(error) => {
                policy.report(Some(error));
                continue;
            }
        };
        let damping = arm.damping.unwrap_or(defaults.damping);
        let base = FollowPlan {
            distance: arm.distance,
            yaw: f64::from(arm.yaw),
            pitch: f64::from(arm.pitch),
            height: f64::from(arm.vertical_offset),
            focus_x: 0.0,
            focus_z: 0.0,
            attitude: arm.attitude,
            track_heading: arm.track_heading,
            rotation_alpha: camera_decay_alpha(defaults.rotation_rate, damping, dt),
            position_alpha: camera_decay_alpha(defaults.position_rate, damping, dt),
        };
        let subject = policy.subjects.get(arm.target).ok();
        let body = subject
            .and_then(|s| s.2)
            .zip(policy.snapshots.as_deref())
            .and_then(|(id, snapshots)| snapshots.body(*id));
        let vector = |v: DVec3| F::Array(vec![F::Float(v.x), F::Float(v.y), F::Float(v.z)]);
        let facts = F::map([
            ("settings", base.facts()),
            ("frame", F::str("subject_grid")),
            (
                "body_velocity",
                body.map(|b| vector(b.rotation.inverse() * b.linear_velocity))
                    .unwrap_or(F::Unit),
            ),
            (
                "body_angular_velocity",
                body.map(|b| vector(b.rotation.inverse() * b.angular_velocity))
                    .unwrap_or(F::Unit),
            ),
            (
                "subject_id",
                subject
                    .and_then(|s| s.2)
                    .map(|id| F::UInt(id.get()))
                    .unwrap_or(F::Unit),
            ),
            (
                "subject_name",
                subject
                    .and_then(|s| s.0)
                    .map(|n| F::str(n.as_str()))
                    .unwrap_or(F::Unit),
            ),
            (
                "subject_follow",
                subject
                    .and_then(|s| s.1)
                    .map(|f| {
                        F::str(match f {
                            lunco_camera_core::CameraFollow::Heading => "heading",
                            lunco_camera_core::CameraFollow::Orbit => "orbit",
                            lunco_camera_core::CameraFollow::Chase => "chase",
                        })
                    })
                    .unwrap_or(F::Unit),
            ),
            ("subject_forward", vector(target_rotation * DVec3::NEG_Z)),
            ("subject_up", vector(target_rotation * DVec3::Y)),
            (
                "obstruction_distance",
                obstruction.map(F::Float).unwrap_or(F::Unit),
            ),
            ("collision_available", F::Bool(spatial_query.is_some())),
            ("delta_seconds", F::Float(f64::from(dt))),
        ]);
        let context = lunco_core::RuntimeExecutionContext {
            target_twin_id: None,
            route: Some(lunco_core::RuntimeRoute::application(
                lunco_core::RuntimeCycle::Presentation,
            )),
            phase: lunco_core::RuntimePhase::Preparation,
            clock: lunco_core::RuntimeClock::Presentation,
            time_seconds: Some(time.elapsed_secs_f64()),
            delta_seconds: Some(f64::from(dt)),
            sequence: None,
            producer: None,
        };
        let plan = match resolve_follow_plan(&policy.hooks, facts, base, context) {
            Ok(plan) => plan,
            Err(error) => {
                policy.report(Some(error));
                continue;
            }
        };
        // Angles narrow only at the render quaternion boundary.
        let yaw = plan.yaw.rem_euclid(std::f64::consts::TAU) as f32;
        let pitch = plan.pitch as f32;
        let desired_rot = match plan.attitude {
            FollowAttitude::FullAttitude => {
                target_rotation.as_quat() * Quat::from_euler(EulerRot::YXZ, yaw, pitch, 0.0)
            }
            FollowAttitude::WorldLocked => Quat::from_euler(EulerRot::YXZ, yaw, pitch, 0.0),
            FollowAttitude::Heading => {
                let target_heading_d = if plan.track_heading {
                    if let Some((east, north, up)) = reference_axes {
                        surface_camera_angles(east, north, up, target_rotation.as_quat()).0 as f64
                    } else {
                        let target_fwd_d = target_rotation.mul_vec3(Vec3::NEG_Z.as_dvec3());
                        if target_fwd_d.x.abs() > 1e-6 || target_fwd_d.z.abs() > 1e-6 {
                            -target_fwd_d.x.atan2(-target_fwd_d.z)
                        } else {
                            0.0
                        }
                    }
                } else {
                    0.0
                };
                let final_yaw = (target_heading_d + plan.yaw) as f32;
                if let Some((east, north, up)) = reference_axes {
                    surface_camera_rotation(east, north, up, final_yaw, pitch)
                } else {
                    Quat::from_euler(EulerRot::YXZ, final_yaw, pitch, 0.0)
                }
            }
        };

        let frame_rotation = reference_axes
            .filter(|_| matches!(plan.attitude, FollowAttitude::Heading))
            .map(|(east, north, up)| surface_camera_rotation(east, north, up, 0.0, 0.0));
        let up = if reference_axes.is_some() || surface_mode.is_some() {
            let Some(up) = reference_axes.map(|(_, _, up)| up).or_else(|| {
                gravity_up_in_grid(child_of.0, &gravity, &q_parents, &q_grids, &q_spatial)
            }) else {
                policy.report(Some("camera follow has no surface-relative up axis".into()));
                continue;
            };
            up.as_dvec3()
        } else {
            DVec3::Y
        };
        let lateral_focus = reference_axes
            .map(|(east, north, _)| {
                east.as_dvec3() * plan.focus_x - north.as_dvec3() * plan.focus_z
            })
            .unwrap_or(DVec3::new(plan.focus_x, 0.0, plan.focus_z));
        let vertical_offset = up * plan.height + lateral_focus;
        let previous = policy
            .arms
            .0
            .get(&avatar_ent)
            .filter(|state| state.target == arm.target)
            .cloned()
            .unwrap_or_else(|| ArmState::new(arm.target));
        let next_rotation = ease_in_frame(
            tf.rotation,
            ridden
                .0
                .get(&avatar_ent)
                .filter(|(target, _)| *target == arm.target)
                .map(|(_, rotation)| *rotation),
            frame_rotation,
            raised(desired_rot, up, previous.lift),
            plan.rotation_alpha as f32,
        );
        let offset = next_rotation.mul_vec3(Vec3::Z).as_dvec3() * plan.distance;
        let Some(current_pos) =
            grid_absolute_seeded(avatar_ent, Some(&cell), &tf, &q_parents, &q_grids)
                .map(|position| position.0)
        else {
            policy.report(Some(
                "camera follow cannot resolve its current grid pose".into(),
            ));
            continue;
        };
        let probe = ArmProbe {
            native,
            terrain: &policy.terrain,
            terrain_budget: policy
                .terrain_budget
                .as_deref()
                .map_or(0, |budget| budget.max_intervals),
            settings: &policy.collision_settings,
            filter,
            shape: &shape,
            camera_radius_m: radius,
            to_physics,
            subject: target_pos,
            subject_radius_m: policy.bounds.radius_m(arm.target).unwrap_or(0.0),
            focus_offset: vertical_offset,
            distance: plan.distance,
        };
        let resolved = (|| -> Result<(DVec3, ArmState), crate::locomotion::CameraMotionError> {
            let solved = probe.measure(next_rotation, &previous.passed)?;
            // The view turns to a new elevation from the next frame on.
            let lift = if solved.free && previous.lift == 0 {
                0
            } else {
                probe.choose_lift(desired_rot, up, &previous.passed, previous.lift)?
            };
            let ray_origin = to_source.transform_position(solved.focus);
            let boom = to_source.transform_vector(solved.boom);
            let target_len = boom.length();
            let current_len = current_pos.distance(ray_origin);
            // An obstacle can hold the camera short of an arm that is not free. Easing
            // from there would move the view with every change of the frame time.
            let final_len = if solved.free {
                resolve_camera_arm_length(current_len, target_len, plan.position_alpha)
            } else {
                target_len
            };
            let candidate = if target_len > 0.0 {
                ray_origin + boom * (final_len / target_len)
            } else {
                ray_origin
            };
            // The boom certifies visibility from the subject. A separate sweep
            // certifies the camera's actual damped/swinging travel this frame.
            crate::locomotion::resolve_camera_segment(
                avatar_ent,
                frame,
                to_physics.transform_position(current_pos),
                to_physics.transform_vector(candidate - current_pos),
                radius,
                &policy.collision_settings,
                &policy.terrain,
                policy
                    .terrain_budget
                    .as_deref()
                    .map_or(0, |budget| budget.max_intervals),
                &policy.drawn,
                &mut policy.targets,
                native,
                filter,
            )
            .map(|point| {
                (
                    to_source.transform_position(point),
                    ArmState {
                        target: arm.target,
                        lift,
                        passed: solved.passed,
                    },
                )
            })
        })();
        // A separated payload obstructs again once the whole undamped arm, from
        // the subject to the requested camera point, is clear of it.
        let departures = collision_filters.settle_departures(arm.target, |departing| {
            let mask = LayerMask(!lunco_core::NON_PHYSICAL_QUERY_LAYERS);
            let everything = SpatialQueryFilter::from_mask(mask);
            let focus = target_pos + vertical_offset;
            for (origin, delta) in [(target_pos, vertical_offset), (focus, offset)] {
                let Ok(direction) = Dir3::new(delta.as_vec3()) else {
                    continue;
                };
                let hit = native.cast_shape_in_grid(
                    child_of.0,
                    &shape,
                    GridPos(origin),
                    Quat::IDENTITY,
                    direction,
                    delta.length(),
                    policy.collision_settings.skin_m,
                    &everything,
                    &|entity| departing.contains(&entity),
                )?;
                if hit.is_some() {
                    return Ok(true);
                }
            }
            Ok::<bool, String>(false)
        });
        if let Err(error) = departures {
            policy.report(Some(error));
            continue;
        }
        let (final_pos, arm_state) = match resolved {
            Ok(solved) => {
                policy.report(None);
                solved
            }
            Err(crate::locomotion::CameraMotionError::Invalid(error)) => {
                policy.report(Some(error));
                continue;
            }
            Err(crate::locomotion::CameraMotionError::Preparation { reason, .. }) => {
                if let Some(diagnostics) = policy.diagnostics.as_deref_mut() {
                    diagnostics.replace_producer(
                        "camera-follow",
                        [lunco_core::RuntimeDiagnostic {
                            code: "camera-terrain-preparing".into(),
                            severity: lunco_core::DiagnosticSeverity::Info,
                            producer: "camera-follow".into(),
                            subject: "SpringArmCamera".into(),
                            message: reason,
                        }],
                    );
                }
                continue;
            }
        };

        // The boom's translation and orientation form one admitted rig pose.
        // Preparation must not advance the orbit while its movement is held.
        let (new_cell, new_tf) =
            local_pose_to_grid_storage(grid, final_pos, next_rotation.as_dquat());
        cell.set_if_neq(new_cell);
        if tf.translation != new_tf.translation || tf.rotation != new_tf.rotation {
            tf.translation = new_tf.translation;
            tf.rotation = new_tf.rotation;
        }
        policy.arms.0.insert(avatar_ent, arm_state);
        match frame_rotation {
            Some(rotation) => ridden.0.insert(avatar_ent, (arm.target, rotation)),
            None => ridden.0.remove(&avatar_ent),
        };
    }
}

/// The rig owns live tuning; selection and possession remain unchanged.
#[lunco_core::on_command(SetCameraFollow)]
pub(crate) fn on_set_camera_follow(
    trigger: On<SetCameraFollow>,
    local: Option<Res<lunco_embodiment_core::roles::TheLocalEmbodiment>>,
    mut rigs: Query<
        (&mut SpringArmCamera, Has<lunco_camera_core::CameraPoseLock>),
        (With<Embodiment>, With<LocalEmbodiment>),
    >,
) -> Result<lunco_core::CommandOutcome, String> {
    let request = trigger.event();
    let camera =
        lunco_embodiment_core::roles::resolve_requested_or_local(request.camera, local.as_deref())?;
    let (mut rig, locked) = rigs
        .get_mut(camera)
        .map_err(|_| "requested camera is not a live follow rig")?;
    if locked {
        return Err("camera pose is owned by another presentation mode".into());
    }
    // Validate every field before committing any of them. f32 is the explicit
    // render-rig boundary; no simulation or persisted parameter is narrowed.
    for value in [
        request.distance_m,
        request.height_m,
        request.yaw_rad,
        request.pitch_rad,
        request.damping,
    ]
    .into_iter()
    .flatten()
    {
        if !value.is_finite() || value.abs() > f32::MAX as f64 {
            return Err(
                "follow settings must be finite and representable by the render rig".into(),
            );
        }
    }
    if request.distance_m.is_some_and(|n| n <= 0.0)
        || request
            .pitch_rad
            .is_some_and(|n| n.abs() >= std::f64::consts::FRAC_PI_2)
        || request.damping.is_some_and(|n| !(0.0..1.0).contains(&n))
    {
        return Err("invalid follow distance, pitch or damping range".into());
    }
    let attitude = match request.mode.as_deref() {
        None => None,
        Some("stabilized") => Some((FollowAttitude::Heading, false)),
        Some("heading") => Some((FollowAttitude::Heading, true)),
        Some("body") => Some((FollowAttitude::FullAttitude, false)),
        _ => return Err("follow mode must be stabilized, heading or body".into()),
    };
    if let Some(n) = request.distance_m {
        rig.distance = n;
    }
    if let Some(n) = request.height_m {
        rig.vertical_offset = n as f32;
    }
    if let Some(n) = request.yaw_rad {
        rig.yaw = n.rem_euclid(std::f64::consts::TAU) as f32;
    }
    if let Some(n) = request.pitch_rad {
        rig.pitch = n as f32;
    }
    if let Some(n) = request.damping {
        rig.damping = Some(n as f32);
    }
    if let Some((attitude, track)) = attitude {
        rig.attitude = attitude;
        rig.track_heading = track;
    }
    Ok(lunco_core::CommandOutcome::Succeeded(Default::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spacecraft joins its planet's grid after the camera began to follow it:
    /// the camera goes along, an arm's length away.
    #[test]
    fn a_following_camera_joins_the_grid_its_subject_moved_to() {
        let mut app = App::new();
        let grid = |app: &mut App| {
            app.world_mut()
                .spawn((
                    Grid::new(2_000.0, 0.0),
                    CellCoord::ZERO,
                    Transform::default(),
                ))
                .id()
        };
        let scene = grid(&mut app);
        let planet = grid(&mut app);
        let subject = app
            .world_mut()
            .spawn((
                CellCoord::new(3_000, 0, 0),
                Transform::from_xyz(5.0, 0.0, 0.0),
                ChildOf(planet),
            ))
            .id();
        let arm = SpringArmCamera {
            target: subject,
            distance: 2.0,
            yaw: 0.0,
            pitch: 0.0,
            damping: None,
            vertical_offset: 0.0,
            track_heading: false,
            attitude: FollowAttitude::Heading,
            zoom_range_m: [1.0, 10.0],
        };
        let camera = app
            .world_mut()
            .spawn((CellCoord::ZERO, Transform::default(), ChildOf(scene), arm))
            .id();
        app.add_systems(
            Update,
            |mut commands: Commands,
             cameras: Query<(Entity, &ChildOf, &Transform, &SpringArmCamera)>,
             parents: Query<&ChildOf>,
             grids: Query<&Grid>,
             spatial: Query<(Option<&CellCoord>, &Transform)>| {
                for (camera, parent, transform, arm) in &cameras {
                    if parent.0 != parents.get(arm.target).unwrap().0 {
                        join_subject_grid(
                            &mut commands,
                            (camera, parent.0, transform.rotation),
                            arm,
                            &parents,
                            &grids,
                            &spatial,
                        )
                        .unwrap();
                    }
                }
            },
        );
        app.update();
        let world = app.world();
        assert_eq!(world.get::<ChildOf>(camera).unwrap().0, planet);
        assert_eq!(
            *world.get::<CellCoord>(camera).unwrap(),
            CellCoord::new(3_000, 0, 0)
        );
        let eye = world.get::<Transform>(camera).unwrap().translation;
        assert!((eye - Vec3::new(5.0, 0.0, 2.0)).length() < 1.0e-3, "{eye}");
    }

    /// A settled view stays still inside a frame that turns by uneven steps,
    /// and a changed setting still eases in.
    #[test]
    fn a_settled_view_rides_a_turning_frame_without_lag() {
        let view = Quat::from_euler(EulerRot::YXZ, 0.6, -0.3, 0.0);
        let mut angle = 0.0_f32;
        let mut frame = Quat::IDENTITY;
        let mut camera = view;
        // 1000x a low orbit is 1.1 rad/s; frame times between 4 and 30 ms.
        for step in 0..200 {
            let dt = [0.004, 0.017, 0.008, 0.030, 0.011][step % 5];
            angle += 1.1 * dt;
            let next = Quat::from_rotation_x(angle);
            let alpha = 1.0 - (-8.0 * dt).exp();
            camera = ease_in_frame(camera, Some(frame), Some(next), next * view, alpha);
            frame = next;
            let error = (frame.inverse() * camera).angle_between(view);
            assert!(error < 1.0e-3, "step {step}: {error} rad behind the frame");
        }

        let turned = Quat::from_euler(EulerRot::YXZ, 1.6, -0.3, 0.0);
        let eased = ease_in_frame(camera, Some(frame), Some(frame), frame * turned, 0.5);
        let moved = (frame.inverse() * eased).angle_between(view);
        assert!(moved > 0.3 && moved < 0.7, "a new yaw eases: {moved} rad");
    }
}
