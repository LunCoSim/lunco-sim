//! The frame a following camera rides in beside a spacecraft on its orbit.
//!
//! A planet's grid stores a position as a cell and an f32 offset of up to half
//! a cell, so a spacecraft and a camera two metres away are each rounded by
//! about 0.06 mm. A spacecraft that moves through its cells rounds differently
//! every frame, and the view trembles at every thin edge and shadow.
//!
//! The camera therefore rides in a grid of its own that sits exactly on the
//! spacecraft, with the axes of the planet's grid. Its stored offset is then
//! the arm itself, and the spacecraft's rounding is common to both.

use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_camera_core::{CameraPoseLock, SpringArmCamera};
use lunco_celestial::kepler::KeplerOrbit;
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use lunco_spatial::attach::{migrate_to_grid, migrate_to_grid_local_pose};

/// A grid that carries one following camera.
///
/// It stays where the camera last followed, so a camera that flies free from
/// there, or returns there, still has its frame.
#[derive(Component, Debug)]
pub(crate) struct CameraRide {
    camera: Entity,
}

/// Put every camera that follows an orbiting spacecraft into its ride, and the
/// ride on the spacecraft. Runs before the spring arm poses the camera.
pub(crate) fn ride_with_spacecraft(
    mut commands: Commands,
    cameras: Query<
        (Entity, &SpringArmCamera),
        (
            With<Embodiment>,
            With<LocalEmbodiment>,
            Without<CameraPoseLock>,
        ),
    >,
    living: Query<(), With<Embodiment>>,
    orbits: Query<(), With<KeplerOrbit>>,
    mut rides: Query<(Entity, &CameraRide, &mut CellCoord, &mut Transform)>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform), Without<CameraRide>>,
) {
    for (ride, owner, ..) in &rides {
        if !living.contains(owner.camera) {
            commands.entity(ride).try_despawn();
        }
    }
    for (camera, arm) in &cameras {
        let Some(craft) = std::iter::once(arm.target)
            .chain(q_parents.iter_ancestors(arm.target))
            .find(|entity| orbits.contains(*entity))
        else {
            continue;
        };
        let Ok(planet) = q_parents.get(craft).map(ChildOf::parent) else {
            continue;
        };
        // Until its orbit places it, a spacecraft is not on a planet's grid.
        let (Ok(grid), Ok((Some(cell), placed))) = (q_grids.get(planet), q_spatial.get(craft))
        else {
            continue;
        };
        let pose = Transform::from_translation(placed.translation);

        let ride = rides
            .iter_mut()
            .find(|(_, ride, ..)| ride.camera == camera)
            .map(|(ride, _, mut ride_cell, mut ride_pose)| {
                if q_parents.get(ride).map(ChildOf::parent) == Ok(planet) {
                    ride_cell.set_if_neq(*cell);
                    ride_pose.set_if_neq(pose);
                } else {
                    migrate_to_grid(&mut commands, ride, planet, *cell, pose);
                }
                ride
            });
        if ride.is_some_and(|ride| q_parents.get(camera).map(ChildOf::parent) == Ok(ride)) {
            continue;
        }
        // The camera boards with the view it has. It has already joined the
        // spacecraft's planet; a camera elsewhere joins that grid first.
        if q_parents.get(camera).map(ChildOf::parent) != Ok(planet) {
            continue;
        }
        let Ok((Some(camera_cell), camera_pose)) = q_spatial.get(camera) else {
            continue;
        };
        let ride = ride.unwrap_or_else(|| {
            commands
                .spawn((
                    Name::new("CameraRide"),
                    CameraRide { camera },
                    grid.clone(),
                    *cell,
                    pose,
                    GlobalTransform::default(),
                    Visibility::default(),
                    ChildOf(planet),
                ))
                .id()
        });
        migrate_to_grid_local_pose(
            &mut commands,
            camera,
            ride,
            grid,
            grid.grid_position_double(camera_cell, camera_pose)
                - grid.grid_position_double(cell, placed),
            camera_pose.rotation.as_dquat(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::{DQuat, DVec3};
    use lunco_camera_core::FollowAttitude;
    use lunco_celestial::kepler::KeplerianElements;

    /// The camera boards a ride on the spacecraft without a jump of its view,
    /// and from then on keeps its arm to a micrometre while the spacecraft
    /// crosses cells at orbital speed.
    #[test]
    fn a_camera_rides_beside_an_orbiting_spacecraft_without_rounding() {
        const ARM: DVec3 = DVec3::new(1.234_567, -0.765_432, 1.876_543);
        const STEP: DVec3 = DVec3::new(-93.713, 85.317, 11.931);
        let start = DVec3::new(6_928_137.311, 1_234.567, -987_654.321);
        let mut app = App::new();
        app.add_systems(Update, ride_with_spacecraft);
        let grid = Grid::new(2_000.0, 100.0);
        let planet = app
            .world_mut()
            .spawn((grid.clone(), CellCoord::ZERO, Transform::default()))
            .id();
        let stored = |position: DVec3| {
            let (cell, translation) = grid.translation_to_grid(position);
            (cell, Transform::from_translation(translation))
        };
        let craft = app
            .world_mut()
            .spawn((
                stored(start),
                KeplerOrbit {
                    body: 399,
                    elements: KeplerianElements::default(),
                },
                ChildOf(planet),
            ))
            .id();
        let camera = app
            .world_mut()
            .spawn((
                stored(start + ARM),
                Embodiment,
                LocalEmbodiment,
                SpringArmCamera {
                    target: craft,
                    distance: ARM.length(),
                    yaw: 0.0,
                    pitch: 0.0,
                    damping: None,
                    vertical_offset: 0.0,
                    track_heading: false,
                    attitude: FollowAttitude::Heading,
                    zoom_range_m: [1.0, 10.0],
                },
                ChildOf(planet),
            ))
            .id();
        let arm = |app: &mut App| {
            app.world_mut()
                .run_system_cached_with(
                    |In((camera, craft)): In<(Entity, Entity)>,
                     parents: Query<&ChildOf>,
                     grids: Query<&Grid>,
                     spatial: Query<(Option<&CellCoord>, &Transform)>| {
                        let (_, camera, turn, craft, _) = lunco_spatial::coords::common_grid_poses(
                            camera, craft, &parents, &grids, &spatial,
                        )
                        .unwrap();
                        assert!(turn.angle_between(DQuat::IDENTITY) < 1.0e-6);
                        camera - craft
                    },
                    (camera, craft),
                )
                .unwrap()
        };

        let before = arm(&mut app);
        app.update();
        let ride = app.world().get::<ChildOf>(camera).unwrap().parent();
        assert!(app.world().get::<CameraRide>(ride).is_some());
        assert!((arm(&mut app) - before).length() < 1.0e-6, "the view jumps");

        // The arm as the follow camera writes it.
        app.world_mut()
            .get_mut::<Transform>(camera)
            .unwrap()
            .translation = ARM.as_vec3();
        for step in 1..=200 {
            let next = stored(start + STEP * f64::from(step));
            app.world_mut().entity_mut(craft).insert(next);
            app.update();
            let error = (arm(&mut app) - ARM).length();
            assert!(error < 1.0e-6, "step {step}: {error} m off the arm");
        }
        assert_eq!(app.world().get::<ChildOf>(camera).unwrap().parent(), ride);

        app.world_mut().entity_mut(camera).despawn();
        app.update();
        assert!(
            app.world().get_entity(ride).is_err(),
            "the ride is left over"
        );
    }
}
