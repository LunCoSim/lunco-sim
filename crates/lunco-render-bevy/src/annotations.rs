//! Draws [`OrbitPathLook`] and [`FrameAxesLook`]: the orbit a body is on and a
//! part's local axes.
//!
//! Both are lines of constant screen width, so they read the same from a metre
//! and from a planet's radius away. They are drawn after transform propagation
//! from this frame's final poses.

use bevy::gizmos::config::{GizmoConfig, GizmoConfigGroup};
use bevy::gizmos::{AppGizmoBuilder, GizmoPlugin};
use bevy::prelude::*;
use lunco_celestial::CelestialBodyRegistry;
use lunco_celestial::geo::equatorial_frame;
use lunco_celestial::kepler::KeplerOrbit;
use lunco_render::{FrameAxesLook, OrbitPathLook, SceneCamera};
use lunco_time::CelestialTime;

/// Segments of one drawn revolution.
const PATH_SEGMENTS: u32 = 720;
/// Opacity of the path on the far side of the orbit; it is 1 ahead of the body.
const PATH_FAR_ALPHA: f32 = 0.35;
/// Opacity of the path just behind the body.
const PATH_FLOWN_ALPHA: f32 = 0.6;
/// How much of the authored colour turns white where the body is going.
const PATH_AHEAD_TINT: f32 = 0.55;
/// Shortest piece of the path beside the body, metres.
const NEAREST_PIECE_M: f32 = 2.0;
/// Radius of the mark on a body too far away to see, as a share of its
/// distance from the camera, and the distance it starts at.
const MARK_SCALE: f32 = 0.004;
const MARK_FROM_M: f32 = 10_000.0;
/// Letter height, as a share of the axis length.
const LETTER_SCALE: f32 = 0.09;

/// Orbit paths: hidden by whatever stands in front of them.
#[derive(Default, Reflect, GizmoConfigGroup)]
struct OrbitPathGizmos;

/// Frame axes: drawn over the part they belong to.
#[derive(Default, Reflect, GizmoConfigGroup)]
struct FrameAxesGizmos;

pub(crate) fn build(app: &mut App) {
    // A host without line rendering has no gizmo storage to draw into.
    if !app.is_plugin_added::<GizmoPlugin>() {
        return;
    }
    let config = |width, depth_bias| {
        let mut config = GizmoConfig {
            depth_bias,
            ..default()
        };
        config.line.width = width;
        config
    };
    app.insert_gizmo_config(OrbitPathGizmos, config(2.5, 0.0))
        .insert_gizmo_config(FrameAxesGizmos, config(3.0, -1.0))
        .add_systems(
            PostUpdate,
            (
                draw_orbit_paths.run_if(
                    resource_exists::<CelestialBodyRegistry>
                        .and_then(resource_exists::<CelestialTime>),
                ),
                draw_frame_axes,
            )
                .after(TransformSystems::Propagate),
        );
}

/// Offsets from the body to points of its orbit, in the axes of its parent grid.
///
/// The grid turns with the central body, so inertial offsets are taken through
/// the rotation the grid has now, the one the body itself was placed with.
fn path_offsets(
    orbit: &KeplerOrbit,
    registry: &CelestialBodyRegistry,
    epoch_jd: f64,
    grid_rotation: Quat,
) -> Option<Vec<Vec3>> {
    let desc = registry.get(orbit.body)?;
    let central = desc.central_gravity();
    let to_grid = grid_rotation.as_dquat().inverse() * equatorial_frame(desc, epoch_jd);
    let body = orbit.elements.position_bevy_m(&central, epoch_jd);
    Some(
        orbit
            .elements
            .revolution_bevy_m(&central, epoch_jd, PATH_SEGMENTS)
            .map(|point| (to_grid * (point - body)).as_vec3())
            .collect(),
    )
}

/// Cut the straight pieces on both sides of the body ever shorter towards it.
///
/// One piece is tens of kilometres long and a close camera stands metres from
/// it. The renderer clips it at the camera in f32, which needs a piece no
/// longer than its distance from the camera is large.
fn refine_beside_body(offsets: Vec<Vec3>) -> Vec<Vec3> {
    let [_, ahead, .., behind, last] = offsets[..] else {
        return offsets;
    };
    let pieces = |end: Vec3| {
        std::iter::successors(Some(0.25_f32), |share| Some(share * 0.25))
            .take_while(move |share| share * end.length() >= NEAREST_PIECE_M)
            .map(move |share| end * share)
            .collect::<Vec<_>>()
    };
    let mut refined = vec![offsets[0]];
    refined.extend(pieces(ahead).into_iter().rev());
    refined.extend(&offsets[1..offsets.len() - 1]);
    refined.extend(pieces(behind));
    refined.push(last);
    refined
}

/// Colour of the path at `share` of a revolution after the body.
///
/// The half ahead is where the body is going: lighter and solid next to the
/// body. The half behind is where it was: the authored colour, fainter.
fn path_color(color: LinearRgba, share: f32) -> LinearRgba {
    let far = 1.0 - (share * 2.0 - 1.0).abs();
    if share < 0.5 {
        color
            .mix(&LinearRgba::WHITE, PATH_AHEAD_TINT)
            .with_alpha(1.0.lerp(PATH_FAR_ALPHA, far))
    } else {
        color.with_alpha(PATH_FLOWN_ALPHA.lerp(PATH_FAR_ALPHA, far))
    }
}

/// The camera the window shows.
fn active_camera<'a>(
    cameras: &'a Query<(&Camera, &GlobalTransform), With<SceneCamera>>,
) -> Option<&'a GlobalTransform> {
    cameras
        .iter()
        .find(|(camera, _)| camera.is_active)
        .map(|(_, transform)| transform)
}

fn draw_orbit_paths(
    mut gizmos: Gizmos<OrbitPathGizmos>,
    time: Res<CelestialTime>,
    registry: Res<CelestialBodyRegistry>,
    orbits: Query<(
        &OrbitPathLook,
        &KeplerOrbit,
        &ChildOf,
        &GlobalTransform,
        &InheritedVisibility,
    )>,
    grids: Query<(&Transform, &GlobalTransform), With<big_space::prelude::Grid>>,
    cameras: Query<(&Camera, &GlobalTransform), With<SceneCamera>>,
) {
    for (look, orbit, parent, body, visible) in &orbits {
        if !visible.get() {
            continue;
        }
        let Ok((grid, grid_render)) = grids.get(parent.parent()) else {
            continue;
        };
        let Some(offsets) = path_offsets(orbit, &registry, time.epoch_jd, grid.rotation) else {
            continue;
        };
        let (origin, rotation) = (body.translation(), grid_render.rotation());
        let offsets = refine_beside_body(offsets);
        let last = (offsets.len() - 1).max(1) as f32;
        gizmos.linestrip_gradient(offsets.into_iter().enumerate().map(|(index, offset)| {
            let color = path_color(look.color, index as f32 / last);
            (origin + rotation * offset, color)
        }));
        if let Some(camera) = active_camera(&cameras) {
            let distance = camera.translation().distance(origin);
            if distance > MARK_FROM_M {
                let at = Isometry3d::new(origin, camera.rotation());
                gizmos.circle(at, distance * MARK_SCALE, look.color);
                gizmos.circle(at, distance * MARK_SCALE * 0.4, LinearRgba::WHITE);
            }
        }
    }
}

fn draw_frame_axes(
    mut gizmos: Gizmos<FrameAxesGizmos>,
    frames: Query<(&FrameAxesLook, &GlobalTransform, &InheritedVisibility)>,
    cameras: Query<(&Camera, &GlobalTransform), With<SceneCamera>>,
) {
    if frames.is_empty() {
        return;
    }
    let facing = active_camera(&cameras).map(GlobalTransform::rotation);
    for (look, frame, visible) in &frames {
        if !visible.get() {
            continue;
        }
        let (origin, rotation) = (frame.translation(), frame.rotation());
        for (axis, letter, color) in [
            (Vec3::X, "X", LinearRgba::rgb(1.0, 0.12, 0.1)),
            (Vec3::Y, "Y", LinearRgba::rgb(0.15, 0.9, 0.2)),
            (Vec3::Z, "Z", LinearRgba::rgb(0.15, 0.4, 1.0)),
        ] {
            let direction = rotation * axis;
            let tip = origin + direction * look.length_m;
            gizmos
                .arrow(origin, tip, color)
                .with_tip_length(look.length_m * 0.06);
            if let Some(facing) = facing {
                let size = look.length_m * LETTER_SCALE;
                let at = tip + direction * size;
                gizmos.text(Isometry3d::new(at, facing), letter, size, Vec2::ZERO, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_celestial::kepler::KeplerianElements;

    #[test]
    fn the_path_passes_through_the_body_and_goes_round_the_planet() {
        let registry = CelestialBodyRegistry::default_system();
        let earth = lunco_celestial::ephemeris_id::EARTH;
        let orbit = KeplerOrbit {
            body: earth,
            elements: KeplerianElements {
                semi_major_axis_m: 6_926.0e3,
                inclination_deg: 97.6,
                ..default()
            },
        };
        let jd = orbit.elements.epoch_jd + 0.2;
        let spin = Quat::from_rotation_y(1.1);
        let offsets = path_offsets(&orbit, &registry, jd, spin).unwrap();
        assert!(offsets[0].length() < 0.01);
        assert!(offsets.last().unwrap().length() < 0.01);
        // A camera metres away sees pieces no longer than its own distance.
        let refined = refine_beside_body(offsets.clone());
        assert!(refined.len() > offsets.len());
        for pair in [&refined[..2], &refined[refined.len() - 2..]] {
            assert!(pair[0].distance(pair[1]) < 4.1 * NEAREST_PIECE_M);
        }
        // Half a revolution away is the far side of the planet.
        let far = offsets[offsets.len() / 2].length();
        assert!((far - 2.0 * 6_926.0e3).abs() < 10.0, "far side {far}");
        assert_eq!(
            path_offsets(
                &KeplerOrbit {
                    body: -9999,
                    ..orbit
                },
                &registry,
                jd,
                spin
            ),
            None
        );
    }
}
