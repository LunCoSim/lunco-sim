//! Free length and elevation of the follow camera's arm.
//!
//! The arm starts inside the followed vehicle, so an obstacle that the vehicle
//! touches or drives under meets the camera sphere before the arm has left the
//! vehicle's own bounds. There is no room for the camera in front of such an
//! obstacle. While the vehicle stays visible past it, the arm reaches past it;
//! an obstacle that hides the vehicle, or terrain, makes the arm look for a
//! clear elevation instead. An obstacle farther out shortens the arm.

use avian3d::prelude::{Collider, SpatialQueryFilter};
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_avatar_policy::AvatarCollisionSettings;
use lunco_physics::GridSpatialQuery;
use lunco_spatial::coords::{GridFrameTransform, GridPos};
use lunco_terrain_surface::GridSurfaceQuery;

use crate::locomotion::{CameraMotionError, cast_camera_source_step, contact_travel};

/// Changes of the requested arm elevation, in radians and in order of
/// preference: the requested view, over an obstacle, then under one.
const ARM_LIFTS: [f64; 5] = [0.0, 0.35, 0.7, 1.05, -0.25];
/// A raised arm stays short of the zenith, where the view would turn over.
const MAX_RAISED_ELEVATION: f64 = 1.4;
/// Of the six sight lines to the vehicle, how many must pass an obstacle that
/// the arm reaches past.
const CLEAR_SIGHT_LINES: usize = 3;
/// The same, to leave an arm elevation that is already in use.
const CLEAR_SIGHT_LINES_TO_RETURN: usize = 4;

/// What one camera's arm did in its last admitted pose.
#[derive(Clone)]
pub(crate) struct ArmState {
    pub target: Entity,
    /// Index into the arm elevations.
    pub lift: usize,
    /// Obstacles the arm reaches past. Each stays passed until the arm is clear
    /// of it or it hides the vehicle, so a receding obstacle does not pull the
    /// camera in.
    pub passed: EntityHashSet,
}

impl ArmState {
    pub(crate) fn new(target: Entity) -> Self {
        Self {
            target,
            lift: 0,
            passed: EntityHashSet::default(),
        }
    }
}

#[derive(Default)]
pub(crate) struct ArmStates(pub EntityHashMap<ArmState>);

/// An arm in the physics frame.
pub(crate) struct CameraArm {
    pub focus: DVec3,
    pub boom: DVec3,
    /// The camera has room at the end of the boom and sees the vehicle. When it
    /// has not, the boom is just long enough to leave the vehicle.
    pub free: bool,
    pub passed: EntityHashSet,
}

/// Raise `rotation`'s arm by the elevation at `lift`, about the camera's own
/// right axis.
pub(crate) fn raised(rotation: Quat, up: DVec3, lift: usize) -> Quat {
    let lift = ARM_LIFTS[lift];
    if lift == 0.0 {
        return rotation;
    }
    let rotation = rotation.as_dquat();
    let elevation = (rotation * DVec3::Z).dot(up).clamp(-1.0, 1.0).asin();
    let lift = lift.min((MAX_RAISED_ELEVATION - elevation).max(0.0));
    (rotation * DQuat::from_rotation_x(-lift))
        .normalize()
        .as_quat()
}

/// Shortest arm from a focus `offset` metres from the vehicle's origin that is
/// outside the vehicle's bounding sphere of `clearance` metres.
fn arm_clearance(offset: DVec3, direction: DVec3, clearance: f64) -> f64 {
    let along = offset.dot(direction);
    let crossing = along * along - offset.length_squared() + clearance * clearance;
    if crossing <= 0.0 {
        return clearance;
    }
    (crossing.sqrt() - along).max(clearance)
}

/// Measures arms of one camera and vehicle. Its inputs are in the camera's grid.
pub(crate) struct ArmProbe<'a, 'nw, 'ns, 'tw, 'ts> {
    pub native: &'a GridSpatialQuery<'nw, 'ns>,
    pub terrain: &'a GridSurfaceQuery<'tw, 'ts>,
    pub terrain_budget: usize,
    pub settings: &'a AvatarCollisionSettings,
    pub filter: &'a SpatialQueryFilter,
    pub shape: &'a Collider,
    pub camera_radius_m: f64,
    pub to_physics: GridFrameTransform,
    pub subject: DVec3,
    pub subject_radius_m: f64,
    pub focus_offset: DVec3,
    pub distance: f64,
}

impl ArmProbe<'_, '_, '_, '_, '_> {
    /// The arm along `rotation`, given the obstacles it already reaches past.
    pub(crate) fn measure(
        &self,
        rotation: Quat,
        passed: &EntityHashSet,
    ) -> Result<CameraArm, CameraMotionError> {
        self.measure_with(rotation, passed, false)
    }

    /// The preferred arm elevation that is free for the settled view
    /// `rotation`. `current` stays when none is, and an elevation before it
    /// needs a wider margin, so contact at a limit does not alternate two views.
    pub(crate) fn choose_lift(
        &self,
        rotation: Quat,
        up: DVec3,
        passed: &EntityHashSet,
        current: usize,
    ) -> Result<usize, CameraMotionError> {
        for lift in 0..ARM_LIFTS.len() {
            let arm = self.measure_with(raised(rotation, up, lift), passed, lift < current)?;
            if arm.free {
                return Ok(lift);
            }
        }
        Ok(current)
    }

    fn measure_with(
        &self,
        rotation: Quat,
        passed: &EntityHashSet,
        margin: bool,
    ) -> Result<CameraArm, CameraMotionError> {
        // Keeping the focus height above a low obstacle holds the view steady.
        // When that hides the vehicle, the focus stays below the obstacle.
        let arm = self.extend(rotation, passed, true, margin)?;
        if arm.free {
            return Ok(arm);
        }
        self.extend(rotation, &EntityHashSet::default(), false, margin)
    }

    fn extend(
        &self,
        rotation: Quat,
        remembered: &EntityHashSet,
        focus_passes: bool,
        margin: bool,
    ) -> Result<CameraArm, CameraMotionError> {
        let subject = self.to_physics.transform_position(self.subject);
        let axis = |axis: Vec3| {
            self.to_physics
                .transform_vector((rotation * axis).as_dvec3())
                .normalize()
        };
        let direction = axis(Vec3::Z);
        let clearance = self.subject_radius_m + self.camera_radius_m;
        let mut filter = self.filter.clone();
        let mut passed = EntityHashSet::default();
        // A vehicle's origin can lie on the ground, where the camera sphere starts
        // inside the terrain and may leave it only along the terrain's own up axis.
        // The surface's up axis leans away from that one with the distance from the
        // terrain's origin, so the focus goes up first and aside after that.
        let offset = self.to_physics.transform_vector(self.focus_offset);
        let rise = self
            .terrain
            .sample(GridPos(subject))
            .and_then(|(terrain, _)| self.terrain.terrain_up(terrain))
            .map_or(DVec3::ZERO, |up| up * offset.dot(up).max(0.0));
        let mut focus = subject;
        for step in [rise, offset - rise] {
            focus = self.reach(
                focus,
                step,
                if focus_passes { clearance } else { 0.0 },
                remembered,
                &mut filter,
                &mut passed,
            )?;
        }
        let shortest = arm_clearance(focus - subject, direction, clearance).min(self.distance);
        let (required, sight_lines) = if margin {
            (
                (shortest + self.camera_radius_m).min(self.distance),
                CLEAR_SIGHT_LINES_TO_RETURN,
            )
        } else {
            (shortest, CLEAR_SIGHT_LINES)
        };
        let end = self.reach(
            focus,
            direction * self.distance,
            required,
            remembered,
            &mut filter,
            &mut passed,
        )?;
        let length = end.distance(focus);
        let free = length + self.settings.sweep_tolerance_m >= required
            && (passed.is_empty()
                || self.clear_sight_lines(end, subject, axis(Vec3::X), axis(Vec3::Y), &passed)
                    >= sight_lines);
        Ok(CameraArm {
            focus,
            boom: direction * if free { length } else { shortest },
            free,
            passed,
        })
    }

    /// Move the camera sphere along `delta`, past each obstacle that is in
    /// `remembered` or leaves no more than `required` metres, and stop at the
    /// next one or at terrain.
    fn reach(
        &self,
        start: DVec3,
        delta: DVec3,
        required: f64,
        remembered: &EntityHashSet,
        filter: &mut SpatialQueryFilter,
        passed: &mut EntityHashSet,
    ) -> Result<DVec3, CameraMotionError> {
        let length = delta.length();
        if length <= self.settings.sweep_tolerance_m {
            return Ok(start);
        }
        let ray = delta / length;
        let direction = Dir3::new(ray.as_vec3()).map_err(|_| "camera arm direction is invalid")?;
        while let Some(hit) = self.native.cast_shape_grid(
            self.shape,
            GridPos(start),
            Quat::IDENTITY,
            direction,
            length + self.settings.skin_m,
            0.0,
            filter,
            &|entity| !self.terrain.is_native_terrain_collider(entity),
        )? {
            let normal = hit.normal1.as_dvec3().normalize_or_zero();
            let travel =
                contact_travel(f64::from(hit.distance), normal, ray, length, self.settings);
            if travel > required && !remembered.contains(&hit.entity) {
                break;
            }
            // The filter no longer returns this entity, so the loop ends.
            if !filter.excluded_entities.insert(hit.entity) {
                break;
            }
            passed.insert(hit.entity);
        }
        cast_camera_source_step(
            start,
            delta,
            self.camera_radius_m,
            self.settings,
            self.terrain,
            self.terrain_budget,
            self.native,
            filter,
        )
        .map(|step| step.position)
    }

    /// How many of six lines from `eye` to the vehicle, over its width at its
    /// origin and at half its height above, no `passed` obstacle blocks.
    fn clear_sight_lines(
        &self,
        eye: DVec3,
        subject: DVec3,
        right: DVec3,
        up: DVec3,
        passed: &EntityHashSet,
    ) -> usize {
        let half = self.subject_radius_m * 0.5;
        [-half, 0.0, half]
            .into_iter()
            .flat_map(|x| [0.0, half].map(|y| subject + right * x + up * y))
            .filter(|point| {
                let line = *point - eye;
                Dir3::new(line.as_vec3()).is_ok_and(|direction| {
                    self.native
                        .cast_ray_grid(GridPos(eye), direction, line.length(), true, self.filter)
                        .is_none_or(|hit| !passed.contains(&hit.entity))
                })
            })
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locomotion::{add_contact_plane, slide_along};
    use avian3d::collider_tree::{
        ColliderTreeProxy, ColliderTreeProxyFlags, ColliderTreeType, ColliderTrees,
    };
    use avian3d::prelude::{CollisionLayers, Position, Rotation, SimpleCollider};
    use bevy::ecs::system::SystemState;
    use big_space::prelude::Grid;

    const VEHICLE_RADIUS_M: f64 = 2.0;
    const CAMERA_RADIUS_M: f64 = 0.1;
    const DISTANCE_M: f64 = 15.0;

    /// A World with one static box per `(center, size)`.
    fn boxes(boxes: &[(DVec3, DVec3)]) -> (World, Vec<Entity>) {
        let mut world = World::new();
        world.init_resource::<ColliderTrees>();
        let frame = world.spawn(Grid::new(2_000.0, 0.0)).id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        let mut entities = Vec::new();
        for (center, size) in boxes {
            let collider = Collider::cuboid(size.x as f32, size.y as f32, size.z as f32);
            let rotation = Rotation::default();
            let aabb = collider.aabb(*center, rotation, 0.0);
            let entity = world.spawn((collider, Position(*center), rotation)).id();
            world
                .resource_mut::<ColliderTrees>()
                .tree_for_type_mut(ColliderTreeType::Static)
                .add_proxy(
                    aabb.into(),
                    ColliderTreeProxy {
                        collider: entity,
                        body: None,
                        layers: CollisionLayers::default(),
                        flags: ColliderTreeProxyFlags::default(),
                    },
                );
            entities.push(entity);
        }
        world
            .resource_mut::<ColliderTrees>()
            .tree_for_type_mut(ColliderTreeType::Static)
            .rebuild_full();
        (world, entities)
    }

    /// Run `read` with a probe for a vehicle at the origin, seen from +Z.
    fn probe<R>(world: &mut World, read: impl FnOnce(&ArmProbe) -> R) -> R {
        let mut state = SystemState::<(GridSpatialQuery, GridSurfaceQuery)>::new(world);
        let (native, terrain) = state.get(world).expect("read-only queries");
        read(&ArmProbe {
            native: &native,
            terrain: &terrain,
            terrain_budget: 0,
            settings: &AvatarCollisionSettings::default(),
            filter: &SpatialQueryFilter::default(),
            shape: &Collider::sphere(CAMERA_RADIUS_M as f32),
            camera_radius_m: CAMERA_RADIUS_M,
            to_physics: GridFrameTransform::IDENTITY,
            subject: DVec3::ZERO,
            subject_radius_m: VEHICLE_RADIUS_M,
            focus_offset: DVec3::Y * 2.0,
            distance: DISTANCE_M,
        })
    }

    fn view() -> Quat {
        Quat::from_rotation_x(-0.25)
    }

    #[test]
    fn the_shortest_arm_leaves_the_vehicle_bounds() {
        assert_eq!(arm_clearance(DVec3::ZERO, DVec3::Z, 2.0), 2.0);
        assert_eq!(arm_clearance(DVec3::Y * 2.0, DVec3::Z, 2.0), 2.0);
        // An arm that crosses the vehicle has to reach its far side.
        assert_eq!(arm_clearance(DVec3::Y * 1.0, DVec3::NEG_Y, 2.0), 3.0);
        assert_eq!(arm_clearance(DVec3::Y * 9.0, DVec3::Y, 2.0), 2.0);
        // An arm that passes beside the vehicle does not cross it.
        assert_eq!(
            arm_clearance(DVec3::new(9.0, 0.0, 9.0), DVec3::NEG_Z, 2.0),
            2.0
        );
    }

    #[test]
    fn a_raised_arm_stays_short_of_the_zenith() {
        for pitch in [-0.25, -1.0, -1.5] {
            for lift in 1..4 {
                let requested = Quat::from_rotation_x(pitch);
                let arm = raised(requested, DVec3::Y, lift) * Vec3::Z;
                assert!(arm.y >= (requested * Vec3::Z).y - 1.0e-4);
                assert!(arm.z > 0.0, "pitch {pitch}, lift {lift}: {arm}");
            }
        }
    }

    #[test]
    fn a_low_gate_over_the_vehicle_leaves_the_arm_whole_and_stays_passed() {
        let beam = DVec3::new(7.0, 0.3, 0.6);
        let (mut world, gate) = boxes(&[(DVec3::new(0.0, 1.55, 0.0), beam)]);
        let arm = probe(&mut world, |probe| {
            probe.measure(view(), &EntityHashSet::default())
        })
        .unwrap();
        assert!(arm.free && arm.passed.contains(&gate[0]));
        assert!((arm.boom.length() - DISTANCE_M).abs() < 0.01);

        // The same kind of beam met out on the arm shortens it, unless the arm
        // was already reaching past it.
        let (mut world, gate) = boxes(&[(DVec3::new(0.0, 3.5, 6.0), beam)]);
        let (met, remembered) = probe(&mut world, |probe| {
            (
                probe.measure(view(), &EntityHashSet::default()).unwrap(),
                probe
                    .measure(view(), &EntityHashSet::from_iter([gate[0]]))
                    .unwrap(),
            )
        });
        assert!(met.free && met.passed.is_empty());
        assert!(met.boom.length() > 2.1 && met.boom.length() < 7.0);
        assert!((remembered.boom.length() - DISTANCE_M).abs() < 0.01);
    }

    #[test]
    fn a_wall_against_the_vehicle_raises_the_arm() {
        let (mut world, _) = boxes(&[(DVec3::new(0.0, 5.0, 1.75), DVec3::new(40.0, 30.0, 0.5))]);
        probe(&mut world, |probe| {
            let none = EntityHashSet::default();
            let level = probe.measure(view(), &none).unwrap();
            assert!(!level.free, "the wall hides the vehicle");
            assert!(level.boom.length() < 3.0);

            let lift = probe.choose_lift(view(), DVec3::Y, &none, 0).unwrap();
            assert!(lift > 0);
            let arm = probe
                .measure(raised(view(), DVec3::Y, lift), &none)
                .unwrap();
            let eye = arm.focus + arm.boom;
            assert!(arm.free && arm.passed.is_empty());
            assert!(eye.length() >= VEHICLE_RADIUS_M);
            assert!(eye.z < 1.5, "the camera stays on the vehicle's side: {eye}");
        });
    }

    #[test]
    fn an_obstacle_the_camera_would_end_inside_is_not_passed() {
        let (mut world, _) = boxes(&[(DVec3::new(0.0, 0.0, 15.0), DVec3::new(9.0, 30.0, 28.0))]);
        let arm = probe(&mut world, |probe| {
            probe.measure(view(), &EntityHashSet::default())
        })
        .unwrap();
        assert!(!arm.free);
    }

    /// A view that turns towards a wall against the vehicle keeps moving: the
    /// camera slides along the wall and never reports that it is inside it.
    #[test]
    fn a_camera_turning_into_a_wall_slides_along_it() {
        let (mut world, _) = boxes(&[
            (DVec3::new(-1.15, 9.0, 0.0), DVec3::new(0.5, 30.0, 40.0)),
            (DVec3::new(9.0, 3.0, 0.0), DVec3::splat(6.0)),
        ]);
        let mut faults = Vec::new();
        for radius in [0.025, 0.1, 0.15, 0.25, 1.2] {
            let shape = Collider::sphere(radius as f32);
            for alpha in [0.02, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0] {
                probe(&mut world, |base| {
                    let probe = ArmProbe {
                        shape: &shape,
                        camera_radius_m: radius,
                        subject_radius_m: 1.732,
                        ..*base
                    };
                    let mut state = ArmState::new(Entity::PLACEHOLDER);
                    let wanted = Quat::from_euler(
                        EulerRot::YXZ,
                        std::f32::consts::FRAC_PI_2 * 3.0,
                        -0.25,
                        0.0,
                    );
                    let mut rotation = view();
                    let start = probe.measure(rotation, &state.passed).unwrap();
                    let mut eye = start.focus + start.boom;
                    for step in 0..200 {
                        rotation = rotation
                            .slerp(raised(wanted, DVec3::Y, state.lift), alpha)
                            .normalize();
                        let turn = (|| {
                            let arm = probe.measure(rotation, &state.passed)?;
                            if !arm.free || state.lift != 0 {
                                state.lift = probe.choose_lift(
                                    wanted,
                                    DVec3::Y,
                                    &state.passed,
                                    state.lift,
                                )?;
                            }
                            state.passed = arm.passed;
                            let mut rest = arm.focus + arm.boom - eye;
                            let mut planes = Vec::new();
                            for _ in 0..probe.settings.max_slides {
                                let moved = cast_camera_source_step(
                                    eye,
                                    rest,
                                    probe.camera_radius_m,
                                    probe.settings,
                                    probe.terrain,
                                    probe.terrain_budget,
                                    probe.native,
                                    probe.filter,
                                )?;
                                rest -= moved.position - eye;
                                eye = moved.position;
                                let Some(normal) = moved.contact_normal else {
                                    break;
                                };
                                add_contact_plane(
                                    &mut planes,
                                    Dir3::new(normal.as_vec3()).unwrap(),
                                );
                                rest = slide_along(rest, &planes);
                            }
                            eye = eye.as_vec3().as_dvec3();
                            Ok::<_, CameraMotionError>(())
                        })();
                        if let Err(error) = turn {
                            faults.push(format!("radius {radius} alpha {alpha} step {step} eye {eye} lift {}: {error:?}", state.lift));
                            break;
                        }
                    }
                    if !(eye.x > -0.9 && eye.z < 2.0) {
                        faults.push(format!("radius {radius} alpha {alpha} ends at {eye}"));
                    }
                });
            }
        }
        assert!(faults.is_empty(), "{}", faults.join("\n"));
    }

    /// A camera whose sphere overlaps a wall can leave it and slide along it, and
    /// never goes deeper.
    #[test]
    fn a_camera_that_overlaps_a_wall_can_still_move() {
        let (mut world, _) = boxes(&[(DVec3::new(-1.15, 0.0, 0.0), DVec3::new(0.5, 30.0, 40.0))]);
        probe(&mut world, |probe| {
            // The wall's face is 0.9 m from the lens and the sphere is larger.
            let step = |delta| {
                cast_camera_source_step(
                    DVec3::ZERO,
                    delta,
                    1.2,
                    probe.settings,
                    probe.terrain,
                    probe.terrain_budget,
                    probe.native,
                    probe.filter,
                )
                .unwrap()
            };
            let out = step(DVec3::X);
            assert!(out.position.distance(DVec3::X) < 1.0e-9 && out.contact_normal.is_none());
            assert!(step(DVec3::Z).position.distance(DVec3::Z) < 1.0e-9);
            let deeper = step(DVec3::NEG_X + DVec3::Z);
            assert!(deeper.position.length() < 1.0e-9);
            assert!(deeper.contact_normal.unwrap().distance(DVec3::X) < 1.0e-3);

            // However little of a step leads into the wall, the rest of it slides.
            for along in [1.0, 0.1, 0.01, 0.001] {
                for inward in [0.5, 0.1, 0.004, 1.0e-4, 1.0e-6, 1.0e-8] {
                    let asked = DVec3::new(-inward, 0.0, 1.0) * along;
                    let blocked = step(asked);
                    assert!(blocked.position.length() < 1.0e-9);
                    let mut planes = Vec::new();
                    add_contact_plane(
                        &mut planes,
                        Dir3::new(blocked.contact_normal.unwrap().as_vec3()).unwrap(),
                    );
                    let slid = step(slide_along(asked, &planes));
                    assert!(
                        slid.contact_normal.is_none()
                            && slid.position.x >= 0.0
                            && slid.position.distance(DVec3::Z * along) < 1.0e-3 * along,
                        "{along} m along, {inward} of it inward: {}",
                        slid.position
                    );
                }
            }
        });
    }

    /// Contacts with one surface at slightly different normals are one plane, and
    /// two surfaces that meet still hold the camera in their corner.
    #[test]
    fn a_slide_follows_one_surface_and_stops_in_a_corner() {
        let mut planes = Vec::new();
        add_contact_plane(&mut planes, Dir3::X);
        add_contact_plane(
            &mut planes,
            Dir3::new(Vec3::new(1.0, 0.0, -1.0e-3)).unwrap(),
        );
        assert_eq!(planes.len(), 1);
        let slid = slide_along(DVec3::new(-0.01, 0.0, 0.1), &planes);
        assert!(slid.z > 0.099, "{slid}");

        add_contact_plane(&mut planes, Dir3::NEG_Z);
        assert_eq!(planes.len(), 2);
        let held = slide_along(DVec3::new(-0.01, 0.0, 0.1), &planes);
        assert!(held.length() < 1.0e-5, "{held}");
    }

    /// A vehicle whose origin lies on the ground, far from the terrain's origin:
    /// the surface's up axis leans, and the camera sphere starts in the ground.
    #[test]
    fn an_arm_leaves_the_ground_where_the_up_axis_leans() {
        use lunco_terrain_surface::oracle::SurfaceOracle;
        use lunco_terrain_surface::{DemHeightField, HeightGrid, TerrainPoseInPhysicsFrame};
        let (mut world, _) = boxes(&[]);
        let frame = world.resource::<lunco_spatial::ActivePhysicsFrame>().0;
        let res = 64;
        let ground = SurfaceOracle::bare(std::sync::Arc::new(HeightGrid {
            res,
            half_extent: 100.0,
            heights: vec![0.0; res * res],
        }));
        world.spawn((
            DemHeightField(std::sync::Arc::new(ground)),
            TerrainPoseInPhysicsFrame {
                frame,
                position: DVec3::ZERO,
                rotation: DQuat::IDENTITY,
            },
        ));
        for lean in [0.0, 0.002, 0.1] {
            let up = DQuat::from_rotation_z(lean) * DVec3::Y;
            let arm = probe(&mut world, |probe| {
                ArmProbe {
                    terrain_budget: 1_000_000,
                    focus_offset: up * 2.0,
                    ..*probe
                }
                .measure(view(), &EntityHashSet::default())
            })
            .unwrap();
            assert!(arm.focus.distance(up * 2.0) < 1.0e-6, "lean {lean}");
            assert!(arm.free && (arm.boom.length() - DISTANCE_M).abs() < 0.01);
        }
    }
}
