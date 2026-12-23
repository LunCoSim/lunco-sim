//! The shadow a planet or moon casts on what the camera is close to.
//!
//! The Sun is one light for the whole scene, so a spacecraft in Earth's shadow
//! cannot be darkened by dimming it: Earth's day side and the Moon would go dark
//! too. The planet itself is far outside the range of the Sun's shadow map. This
//! module puts the planet's shadow into that map instead, as a sheet between the
//! camera and the Sun. Its edge lies on the planet's shadow edge, straight at
//! this scale, so every object near the camera darkens as it crosses the edge,
//! and nothing beyond the shadow range changes.
//!
//! The sheet faces the Sun and has one side, so the shadow pass draws it and the
//! camera, always behind it, never does. The same [`CelestialOccluder`] also
//! covers the Sun for environment probes, so a model's power and the picture
//! change together.

use bevy::camera::visibility::{NoFrustumCulling, VisibilitySystems};
use bevy::light::{NotShadowReceiver, SimulationLightSystems};
use bevy::math::DVec3;
use bevy::pbr::MeshMaterial3d;
use bevy::prelude::*;
use lunco_celestial::{CelestialBody, ephemeris_id::SUN};
use lunco_environment::CelestialOccluder;
use lunco_environment::horizon::{SunQuery, pick_sun};
use lunco_render::SceneCamera;

/// The one sheet, resized and placed for the active camera.
#[derive(Component)]
struct PlanetShadowSheet;

pub(crate) fn build(app: &mut App) {
    app.add_systems(
        PostUpdate,
        place_planet_shadow
            .run_if(
                resource_exists::<Assets<Mesh>>
                    .and_then(resource_exists::<Assets<StandardMaterial>>),
            )
            .after(TransformSystems::Propagate)
            .before(SimulationLightSystems::UpdateDirectionalLightCascades)
            .before(VisibilitySystems::VisibilityPropagate),
    );
}

/// Where the planet's shadow edge passes the camera.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ShadowEdge {
    /// Unit direction across the sunlight, from the shadow's axis outwards.
    outward: DVec3,
    /// Distance from the camera outwards to the edge; negative in sunlight.
    depth_m: f64,
}

/// The shadow edge of `occluder` for a camera `from_body` away from its centre,
/// or `None` on the sunlit side.
fn shadow_edge(
    occluder: &CelestialOccluder,
    from_body: DVec3,
    to_sun: DVec3,
) -> Option<ShadowEdge> {
    let along = from_body.dot(to_sun);
    if along >= 0.0 {
        return None;
    }
    let across = from_body - to_sun * along;
    let radius = occluder.radius_from(from_body.length())?;
    Some(ShadowEdge {
        outward: across
            .try_normalize()
            .unwrap_or(to_sun.any_orthonormal_vector()),
        depth_m: radius - across.length(),
    })
}

/// Pose of a unit sheet (one metre square, facing +Z) that shades everything
/// inside `edge` within `range_m` of the camera, or `None` when the edge is
/// farther than that into the dark.
fn sheet_pose(edge: ShadowEdge, camera: Vec3, to_sun: DVec3, range_m: f64) -> Option<Transform> {
    let half = 2.0 * range_m;
    if edge.depth_m <= -half {
        return None;
    }
    // Deep in the shadow the sheet is centred on the camera.
    let shift = (edge.depth_m - half).min(0.0);
    let centre = (to_sun * range_m + edge.outward * shift).as_vec3();
    let rotation = Quat::from_mat3(&Mat3::from_cols(
        edge.outward.as_vec3(),
        to_sun.cross(edge.outward).as_vec3(),
        to_sun.as_vec3(),
    ));
    Some(Transform {
        translation: camera + centre,
        rotation,
        scale: Vec3::new(2.0 * half as f32, 2.0 * half as f32, 1.0),
    })
}

fn place_planet_shadow(
    suns: SunQuery,
    lights: Query<&GlobalTransform, (With<DirectionalLight>, Without<PlanetShadowSheet>)>,
    occluders: Query<
        (&CelestialOccluder, &GlobalTransform, Option<&CelestialBody>),
        Without<PlanetShadowSheet>,
    >,
    cameras: Query<(&Camera, &GlobalTransform), (With<SceneCamera>, Without<PlanetShadowSheet>)>,
    mut sheets: Query<
        (&mut Transform, &mut GlobalTransform, &mut Visibility),
        With<PlanetShadowSheet>,
    >,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut commands: Commands,
) {
    let pose = || {
        if occluders.is_empty() {
            return None;
        }
        let (sun, _, range_m) = pick_sun(&suns)?;
        if range_m <= 0.0 {
            return None;
        }
        let to_sun = lights.get(sun).ok()?.back().as_dvec3().try_normalize()?;
        let camera = cameras
            .iter()
            .find(|(camera, _)| camera.is_active)?
            .1
            .translation();
        let edge = occluders
            .iter()
            // Seen from the Sun's centre, everything is behind the Sun.
            .filter(|(.., body)| body.is_none_or(|body| body.ephemeris_id != SUN))
            .filter_map(|(occluder, body, _)| {
                let from_body = camera.as_dvec3() - body.translation().as_dvec3();
                shadow_edge(occluder, from_body, to_sun)
            })
            .max_by(|a, b| a.depth_m.total_cmp(&b.depth_m))?;
        sheet_pose(edge, camera, to_sun, f64::from(range_m))
    };
    let pose = pose();
    let Ok((mut transform, mut global, mut visibility)) = sheets.single_mut() else {
        if let Some(pose) = pose {
            commands.spawn((
                Name::new("PlanetShadow"),
                PlanetShadowSheet,
                Mesh3d(meshes.add(Rectangle::new(1.0, 1.0))),
                MeshMaterial3d(materials.add(StandardMaterial::default())),
                pose,
                GlobalTransform::from(pose),
                NoFrustumCulling,
                NotShadowReceiver,
                lunco_core::NoSelectionBounds,
                lunco_core::SystemManaged,
            ));
        }
        return;
    };
    let shown = if pose.is_some() {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };
    visibility.set_if_neq(shown);
    if let Some(pose) = pose {
        // Render-space pose: the sheet belongs to the camera, not to the world.
        *transform = pose;
        *global = GlobalTransform::from(pose);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EARTH: CelestialOccluder = CelestialOccluder {
        radius_m: 6_371_000.0,
        surface_depth_m: 14_000.0,
    };
    const RANGE: f64 = 100.0;

    /// Whether the sheet stands between the Sun and a point near the camera.
    fn shaded(camera_across: f64, point: Vec3) -> bool {
        let to_sun = DVec3::Z;
        let from_body = DVec3::new(camera_across, 0.0, -2_500_000.0);
        let Some(pose) = shadow_edge(&EARTH, from_body, to_sun)
            .and_then(|edge| sheet_pose(edge, Vec3::ZERO, to_sun, RANGE))
        else {
            return false;
        };
        let local = pose.to_matrix().inverse().transform_point3(point);
        local.x.abs() <= 0.5 && local.y.abs() <= 0.5 && local.z < 0.0
    }

    #[test]
    fn the_edge_passes_each_object_where_the_planets_shadow_does() {
        let limb = EARTH.radius_m;
        // Deep inside and well outside, everything near the camera agrees.
        for point in [
            Vec3::ZERO,
            Vec3::new(90.0, 0.0, 0.0),
            Vec3::new(-90.0, 0.0, 50.0),
        ] {
            assert!(shaded(limb - 5_000.0, point));
            assert!(!shaded(limb + 5_000.0, point));
        }
        // On the edge, one side is dark and the other is lit.
        assert!(shaded(limb, Vec3::new(-1.0, 0.0, 0.0)));
        assert!(!shaded(limb, Vec3::new(1.0, 0.0, 0.0)));
        assert!(shaded(limb - 10.0, Vec3::new(9.0, 0.0, 0.0)));
        assert!(!shaded(limb - 10.0, Vec3::new(11.0, 0.0, 0.0)));
    }

    #[test]
    fn the_sunlit_side_has_no_shadow() {
        assert_eq!(
            shadow_edge(&EARTH, DVec3::new(0.0, 0.0, 7.0e6), DVec3::Z),
            None
        );
    }

    #[test]
    fn the_sheet_turns_its_back_to_the_camera() {
        let edge = shadow_edge(&EARTH, DVec3::new(3.0e6, 0.0, -6.5e6), DVec3::Z).unwrap();
        let pose = sheet_pose(edge, Vec3::ZERO, DVec3::Z, RANGE).unwrap();
        assert!((pose.rotation * Vec3::Z).dot(Vec3::Z) > 0.999);
        assert!(pose.translation.z > 0.0);
    }
}
