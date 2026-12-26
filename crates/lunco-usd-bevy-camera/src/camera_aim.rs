//! Cameras that aim themselves: `lunco:cameraPose = "aimed"`.
//!
//! A camera that keeps a moving prim in the picture is a function of two poses,
//! and that function belongs to the scene, not to a script that repeats the
//! vector and quaternion algebra every frame.
//!
//! ```usda
//! def Camera "Tracker" (prepend apiSchemas = ["LunCoCameraAPI"]) {
//!     uniform token lunco:cameraRole = "viewport"
//!     uniform token lunco:cameraPose = "aimed"
//!     rel lunco:cameraAim:target = </Scene/Ship>       # what it looks at
//!     float2 lunco:cameraAim:framing = (0, 0.3)        # where the target sits in the picture
//!     uniform token lunco:cameraAim:up = "scene"       # "scene" | "vertical" | "target" | "anchor"
//!
//!     # Optional: keep a place relative to a prim instead of the authored place.
//!     rel lunco:cameraAim:anchor = </Scene/Ship>
//!     double3 lunco:cameraAim:offset = (60, 10, 0)     # stage units, from the anchor's origin
//!     uniform token lunco:cameraAim:offsetAxes = "scene"   # "scene" | "vertical" | "anchor"
//!
//!     # Needed by "vertical": the body whose centre is down.
//!     rel lunco:cameraAim:body = </Scene/Earth>
//! }
//! ```
//!
//! **Which prims.** The target, the anchor and the body are prims with a place
//! in the scene. A celestial body declaration (`LunCoCelestialBodyAPI`) stands
//! for the body its owner placed from the ephemeris: the camera looks at, or
//! keeps its place from, the body itself.
//!
//! **Where the eye is.** Without an anchor the camera keeps its authored place
//! in its authored parent: under a static prim it stands still, under a moving
//! one it rides it (an onboard camera that looks at something else). With an
//! anchor the eye is the anchor's origin plus the offset. `offsetAxes = "scene"`
//! measures that offset along the axes of the scene's frame, so the camera
//! keeps its place beside a tumbling vehicle without turning with it;
//! `"anchor"` measures it along the anchor's own axes. `"vertical"` measures it
//! along the local vertical frame at the anchor: `+X` east, `+Y` away from the
//! body's centre, `-Z` north, so a camera keeps its height and its bearing
//! from a vehicle on its way round a planet.
//!
//! **Where it looks.** At the target's origin, turned so that the origin lands
//! at `framing` in the picture: fractions of half the picture's width and
//! height from its centre, `+x` right and `+y` up, so `(0, 0)` is the centre and
//! `(0, 0.3)` puts the target above it. The horizon stays level with respect to
//! the chosen up: the scene frame's `+Y`, the local vertical at the eye (away
//! from the centre of `lunco:cameraAim:body`), the target's own `+Y`, or the
//! anchor's.
//!
//! **One writer, one step.** `aimed` is a pose authority like `mounted` and a
//! camera path: [`aim_cameras`] is the only writer of the camera's `Transform`
//! and runs with the mount follower, after the frame's poses are written and
//! before transform propagation. The picture of a frame therefore shows the
//! target where that same frame has it; nothing needs a further frame to
//! settle. Like a mounted camera, an aimed camera is a grid-direct follower, so
//! it keeps its precision far from the scene origin.

use std::collections::HashMap;

use bevy::math::{DMat3, DQuat, DVec3};
use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_camera_core::CameraPoseMode;
use lunco_render::SceneCamera;
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_data::units::ConventionTransform;
use openusd::sdf::{Path as SdfPath, Value};

/// The prim an aimed camera looks at.
pub const AIM_TARGET: &str = "lunco:cameraAim:target";
/// Where the target sits in the picture.
pub const AIM_FRAMING: &str = "lunco:cameraAim:framing";
/// Which way is up in the picture.
pub const AIM_UP: &str = "lunco:cameraAim:up";
/// The prim the eye keeps its place from.
pub const AIM_ANCHOR: &str = "lunco:cameraAim:anchor";
/// The eye's place from the anchor's origin, in stage units.
pub const AIM_OFFSET: &str = "lunco:cameraAim:offset";
/// The axes the offset is measured along.
pub const AIM_OFFSET_AXES: &str = "lunco:cameraAim:offsetAxes";
/// Whether the lens focuses on the target.
pub const AIM_FOCUS: &str = "lunco:cameraAim:focus";
/// The body whose centre is down for the local vertical.
pub const AIM_BODY: &str = "lunco:cameraAim:body";

/// Which way is up in an aimed camera's picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Reflect)]
pub enum AimUp {
    /// `+Y` of the frame the camera lives in: the local vertical of a scene
    /// that stands on the ground.
    #[default]
    Scene,
    /// Away from the centre of the aim's body, at the eye: the local vertical
    /// wherever the camera is around that body.
    Vertical,
    /// The target's own `+Y`.
    Target,
    /// The `+Y` of the anchor, or of the authored parent when there is none.
    Anchor,
}

/// The axes an anchor offset is measured along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Reflect)]
pub enum AimAxes {
    /// The frame the anchor lives in: the camera does not turn with the anchor.
    #[default]
    Scene,
    /// The local vertical frame of the aim's body at the anchor: `+X` east,
    /// `+Y` away from the body's centre, `-Z` north.
    Vertical,
    /// The anchor's own axes: the camera is rigid with the anchor.
    Anchor,
}

/// The authored aim of a `cameraPose = "aimed"` camera, read once at projection.
#[derive(Component, Debug, Clone, PartialEq, Reflect)]
#[reflect(Component)]
pub struct CameraAim {
    /// Prim path of the target. Paths, not entities: composition may replace
    /// the entity of a prim, its path stays.
    pub target: String,
    /// The target's place in the picture, in fractions of half its width and
    /// height from the centre.
    pub framing: Vec2,
    pub up: AimUp,
    /// Prim path of the anchor, when one is authored.
    pub anchor: Option<String>,
    /// Offset from the anchor's origin in canonical metres.
    pub offset: DVec3,
    pub offset_axes: AimAxes,
    /// The lens focuses on the target: its distance along the optical axis
    /// replaces the authored `focusDistance` every frame.
    pub focus: bool,
    /// Prim path of the body whose centre is down, when one is authored.
    pub body: Option<String>,
}

/// An aimed camera realised as a grid-direct follower.
///
/// `rides` is the authored parent and the camera's authored place in it, kept
/// when no anchor is authored and the parent is not itself the Grid.
#[derive(Component, Debug, Clone, Copy)]
pub struct AimedCameraRig {
    pub rides: Option<(Entity, DVec3)>,
}

/// Read the authored aim of one camera prim.
///
/// An error is a broken authored contract and names it; the caller rejects the
/// camera instead of drawing from a pose nobody asked for.
pub fn read_camera_aim(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
    convention: &ConventionTransform,
) -> Result<CameraAim, String> {
    let target = reader
        .rel_target(path, AIM_TARGET)
        .filter(|target| !target.is_empty())
        .ok_or_else(|| format!("cameraPose=aimed needs a {AIM_TARGET} relationship"))?;

    let framing = match reader.attr_value(path, AIM_FRAMING) {
        Some(Value::Vec2f(v)) => Vec2::new(v.x, v.y),
        Some(Value::Vec2d(v)) => Vec2::new(v.x as f32, v.y as f32),
        None if !reader.has_authored_attribute(path, AIM_FRAMING) => Vec2::ZERO,
        _ => return Err(format!("authored {AIM_FRAMING} is not a float2")),
    };
    if !framing.is_finite() || framing.abs().max_element() >= 1.0 {
        return Err(format!(
            "{AIM_FRAMING} must lie inside the picture: each part between -1 and 1"
        ));
    }

    let up = match token(
        reader,
        path,
        AIM_UP,
        "scene",
        &["scene", "vertical", "target", "anchor"],
    )?
    .as_str()
    {
        "vertical" => AimUp::Vertical,
        "target" => AimUp::Target,
        "anchor" => AimUp::Anchor,
        _ => AimUp::Scene,
    };
    let offset_axes = match token(
        reader,
        path,
        AIM_OFFSET_AXES,
        "scene",
        &["scene", "vertical", "anchor"],
    )?
    .as_str()
    {
        "vertical" => AimAxes::Vertical,
        "anchor" => AimAxes::Anchor,
        _ => AimAxes::Scene,
    };

    let body = reader
        .rel_target(path, AIM_BODY)
        .filter(|body| !body.is_empty());
    if body.is_none() && (up == AimUp::Vertical || offset_axes == AimAxes::Vertical) {
        return Err(format!(
            "the local vertical needs a {AIM_BODY} relationship: the body whose centre is down"
        ));
    }

    let anchor = reader
        .rel_target(path, AIM_ANCHOR)
        .filter(|anchor| !anchor.is_empty());
    let authored_offset = lunco_usd_bevy_stage::read::read_vec3_f64(reader, path, AIM_OFFSET);
    if authored_offset.is_none() && reader.has_authored_attribute(path, AIM_OFFSET) {
        return Err(format!("authored {AIM_OFFSET} is not a double3"));
    }
    let offset = match (&anchor, authored_offset) {
        (Some(_), Some(offset)) => {
            let offset = DVec3::from_array(offset);
            if !offset.is_finite() || offset.length_squared() == 0.0 {
                return Err(format!(
                    "{AIM_OFFSET} must be a finite offset away from the anchor's origin"
                ));
            }
            convention.point_d(offset)
        }
        // The eye would sit in the anchor's origin, or at a place that depends
        // on when the scene finished loading. Neither is an authored shot.
        (Some(_), None) => return Err(format!("{AIM_ANCHOR} needs {AIM_OFFSET}")),
        (None, Some(_)) => return Err(format!("{AIM_OFFSET} needs {AIM_ANCHOR}")),
        (None, None) => DVec3::ZERO,
    };

    let focus = match reader.attr_value(path, AIM_FOCUS) {
        Some(Value::Bool(value)) => value,
        None if !reader.has_authored_attribute(path, AIM_FOCUS) => false,
        _ => return Err(format!("authored {AIM_FOCUS} is not a bool")),
    };

    Ok(CameraAim {
        target,
        framing,
        up,
        anchor,
        offset,
        offset_axes,
        focus,
        body,
    })
}

fn token(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
    name: &str,
    schema_default: &str,
    allowed: &[&str],
) -> Result<String, String> {
    match reader.attr_value(path, name) {
        Some(Value::Token(value)) => {
            let value = value.to_string();
            if allowed.contains(&value.as_str()) {
                Ok(value)
            } else {
                Err(format!(
                    "{name} is `{value}`; allowed: {}",
                    allowed.join(", ")
                ))
            }
        }
        None if !reader.has_authored_attribute(path, name) => Ok(schema_default.to_string()),
        _ => Err(format!("authored {name} is not a token")),
    }
}

/// The rotation of a camera at `eye` that puts `target` at `framing` in the
/// picture with a level horizon about `up`.
///
/// `half_extent` is `(tan(horizontal_fov / 2), tan(vertical_fov / 2))`: the
/// picture's half width and height at unit distance. `None` when the eye is in
/// the target.
///
/// A level camera is a yaw about `up` after a pitch about its own right axis.
/// With `q` the direction of `framing` in camera axes, the pitch is the one
/// that gives `q` the target's elevation, and the yaw then turns it onto the
/// target's bearing. A turn straight from the optical axis to `q` would do in
/// one step, and would tilt the horizon by about half the product of the two
/// framing angles.
pub fn aim_rotation(
    eye: DVec3,
    target: DVec3,
    up: DVec3,
    framing: Vec2,
    half_extent: Vec2,
    previous_up: DVec3,
) -> Option<DQuat> {
    let to_target = target - eye;
    if !to_target.is_finite() || to_target.length_squared() < 1e-12 {
        return None;
    }
    let forward = to_target.normalize();
    let q = DVec3::new(
        f64::from(framing.x * half_extent.x),
        f64::from(framing.y * half_extent.y),
        -1.0,
    )
    .normalize();

    let up = up.try_normalize().unwrap_or(DVec3::Y);
    let level = forward - forward.dot(up) * up;
    if level.length_squared() < 1e-10 {
        // Looking straight along `up`: there is no bearing to level against.
        // Keep the picture's previous up so the camera does not spin.
        let mut right = forward.cross(previous_up);
        if right.length_squared() < 1e-10 {
            right = forward.any_orthonormal_vector();
        }
        let right = right.normalize();
        let base = DQuat::from_mat3(&DMat3::from_cols(right, right.cross(forward), -forward));
        return Some((base * DQuat::from_rotation_arc(DVec3::NEG_Z, q).inverse()).normalize());
    }

    // Axes for the solve: `ahead` is the target's bearing, `side` its right.
    let ahead = level.normalize();
    let side = ahead.cross(up);
    let basis = DQuat::from_mat3(&DMat3::from_cols(side, up, -ahead));
    let elevation_sine = forward.dot(up);
    // Pitch `theta` about +X gives `q` the height `q.y cos(theta) - q.z sin(theta)`.
    let reach = q.y.hypot(q.z);
    let theta = (elevation_sine / reach).clamp(-1.0, 1.0).asin() - q.y.atan2(-q.z);
    let depth = q.y * theta.sin() + q.z * theta.cos();
    let psi = q.x.atan2(-depth);
    Some((basis * DQuat::from_rotation_y(psi) * DQuat::from_rotation_x(theta)).normalize())
}

/// The picture's half width and height at unit distance, or zero for a
/// projection without a field of view (framing then has no angle to turn by).
fn half_extent(projection: Option<&Projection>) -> Vec2 {
    match projection {
        Some(Projection::Perspective(perspective)) => {
            let vertical = (perspective.fov * 0.5).tan();
            Vec2::new(vertical * perspective.aspect_ratio, vertical)
        }
        _ => Vec2::ZERO,
    }
}

/// Realise each `aimed` camera as a grid-direct follower, once.
///
/// Retries next frame while the camera's Grid is not spawned yet. The authored
/// local place is captured before the camera leaves its parent, because it is
/// the eye of a camera without an anchor.
pub fn resolve_aimed_cameras(
    q_new: Query<
        (Entity, &ChildOf, &Transform, &CameraPoseMode),
        (With<SceneCamera>, With<CameraAim>, Without<AimedCameraRig>),
    >,
    q_grids: Query<&Grid>,
    q_parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    for (camera, child_of, transform, pose) in &q_new {
        if *pose != CameraPoseMode::Aimed {
            continue;
        }
        let parent = child_of.parent();
        if q_grids.contains(parent) {
            commands
                .entity(camera)
                .try_insert((AimedCameraRig { rides: None }, lunco_spatial::GridAnchor));
            continue;
        }
        let Some((grid, _)) = lunco_spatial::coords::ancestor_grid(parent, &q_parents, &q_grids)
        else {
            continue;
        };
        commands.entity(camera).try_insert((
            AimedCameraRig {
                rides: Some((parent, transform.translation.as_dvec3())),
            },
            lunco_spatial::GridAnchor,
        ));
        // `aim_cameras` writes the real pose in this same frame: commands of
        // `Update` are applied before `PostUpdate`.
        lunco_spatial::attach::migrate_to_grid(
            &mut commands,
            camera,
            grid,
            CellCoord::default(),
            *transform,
        );
        info!("[camera] {camera:?} aimed camera → grid-direct follower");
    }
}

/// The live entity of a prim path.
///
/// A path with one entity names it. Where a grid-anchored entity and a
/// data-side one share a path the anchored one is the spatial twin. Anything
/// else is ambiguous and names nothing.
fn live_prim(
    path: &str,
    cache: &mut HashMap<String, Entity>,
    q_prims: &Query<(Entity, &UsdPrimPath, Has<CellCoord>), With<Transform>>,
) -> Option<Entity> {
    if let Some(&entity) = cache.get(path) {
        if q_prims
            .get(entity)
            .is_ok_and(|(_, prim, _)| prim.path == path)
        {
            return Some(entity);
        }
        cache.remove(path);
    }
    let (mut anchored, mut plain) = ((None, 0_u32), (None, 0_u32));
    for (entity, prim, has_cell) in q_prims {
        if prim.path == path {
            let slot = if has_cell { &mut anchored } else { &mut plain };
            *slot = (Some(entity), slot.1 + 1);
        }
    }
    let found = match (anchored.1, plain.1) {
        (1, _) => anchored.0,
        (0, 1) => plain.0,
        _ => None,
    }?;
    cache.insert(path.to_owned(), found);
    Some(found)
}

/// The entity whose pose stands for a prim path: the prim's live entity, or
/// the physical entity a declaration prim is linked to (a celestial body
/// declaration and the body placed from the ephemeris).
fn posed_prim(
    path: &str,
    cache: &mut HashMap<String, Entity>,
    q_prims: &Query<(Entity, &UsdPrimPath, Has<CellCoord>), With<Transform>>,
    q_presence: &Query<&lunco_environment::PhysicalPresence>,
) -> Option<Entity> {
    let entity = live_prim(path, cache, q_prims)?;
    Some(q_presence.get(entity).map_or(entity, |link| link.0))
}

/// East, north and up of the local vertical frame at `position` of `grid`:
/// the tangent frame of `body` there, in the grid's axes.
fn vertical_axes(
    body: Option<Entity>,
    grid: Entity,
    position: DVec3,
    q_parents: &Query<&ChildOf>,
    q_grids: &Query<&Grid>,
    q_spatial: &Query<(Option<&CellCoord>, &Transform), Without<AimedCameraRig>>,
) -> Option<(DVec3, DVec3, DVec3)> {
    let (east, north, up) = lunco_celestial_spatial_core::surface_axes_for_grid_position(
        grid, position, body?, q_parents, q_grids, q_spatial,
    )?;
    Some((east.as_dvec3(), north.as_dvec3(), up.as_dvec3()))
}

/// Place and turn every aimed camera for this frame.
///
/// The eye follows its anchor even while the target is missing; the rotation is
/// then held, so a target that streams in late does not leave the camera behind.
/// A local vertical whose body is missing holds what depends on it: the pose
/// when the offset is measured along it, the rotation when only up is.
pub fn aim_cameras(
    mut q_cameras: Query<
        (
            Entity,
            &CameraAim,
            &AimedCameraRig,
            &CameraPoseMode,
            &mut CellCoord,
            &mut Transform,
            &ChildOf,
            Option<&Projection>,
            Option<&mut lunco_render::CameraLens>,
        ),
        With<SceneCamera>,
    >,
    q_prims: Query<(Entity, &UsdPrimPath, Has<CellCoord>), With<Transform>>,
    q_presence: Query<&lunco_environment::PhysicalPresence>,
    q_spatial: Query<(Option<&CellCoord>, &Transform), Without<AimedCameraRig>>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    mut cache: Local<HashMap<String, Entity>>,
    mut commands: Commands,
) {
    for (camera, aim, rig, pose, mut cell, mut transform, child_of, projection, lens) in
        &mut q_cameras
    {
        if *pose != CameraPoseMode::Aimed {
            continue;
        }

        // The prim the eye is taken from, its offset and that offset's axes.
        let anchor = match (&aim.anchor, rig.rides) {
            (Some(path), _) => match posed_prim(path, &mut cache, &q_prims, &q_presence) {
                Some(entity) => Some((entity, aim.offset, aim.offset_axes)),
                None => {
                    warn_once!(
                        "[camera] aimed camera {camera:?}: anchor {path} has no live spatial entity; pose held"
                    );
                    continue;
                }
            },
            (None, Some((parent, place))) => Some((parent, place, AimAxes::Anchor)),
            (None, None) => None,
        };

        // The body whose centre is down, for an aim that uses the local vertical.
        let body = if aim.up == AimUp::Vertical || matches!(anchor, Some((_, _, AimAxes::Vertical)))
        {
            let body = aim
                .body
                .as_deref()
                .and_then(|path| posed_prim(path, &mut cache, &q_prims, &q_presence));
            if body.is_none() {
                warn_once!(
                    "[camera] aimed camera {camera:?}: body {:?} has no live spatial entity; the local vertical is unknown",
                    aim.body
                );
            }
            body
        } else {
            None
        };

        let grid_entity = match anchor {
            Some((entity, ..)) => {
                match lunco_spatial::coords::ancestor_grid(entity, &q_parents, &q_grids) {
                    Some((grid, _)) => grid,
                    None => continue,
                }
            }
            None => child_of.parent(),
        };
        let Ok(grid) = q_grids.get(grid_entity) else {
            continue;
        };

        let (eye, anchor_rotation) = match anchor {
            Some((entity, offset, axes)) => {
                let Some((position, rotation)) = lunco_spatial::coords::grid_relative_pose(
                    entity,
                    grid_entity,
                    &q_parents,
                    &q_grids,
                    &q_spatial,
                ) else {
                    continue;
                };
                let offset = match axes {
                    AimAxes::Anchor => rotation * offset,
                    AimAxes::Scene => offset,
                    AimAxes::Vertical => {
                        let Some((east, north, up)) = vertical_axes(
                            body,
                            grid_entity,
                            position,
                            &q_parents,
                            &q_grids,
                            &q_spatial,
                        ) else {
                            continue;
                        };
                        east * offset.x + up * offset.y - north * offset.z
                    }
                };
                (position + offset, Some(rotation))
            }
            None => (grid.grid_position_double(&cell, &transform), None),
        };
        if !eye.is_finite() {
            continue;
        }

        let target =
            posed_prim(&aim.target, &mut cache, &q_prims, &q_presence).and_then(|entity| {
                lunco_spatial::coords::pose_in_grid(
                    entity,
                    grid_entity,
                    &q_parents,
                    &q_grids,
                    &q_spatial,
                )
            });
        let rotation = match target {
            Some((target_position, target_rotation)) => {
                // An unknown vertical holds the rotation, as a missing target does.
                let up = match aim.up {
                    AimUp::Scene => Some(DVec3::Y),
                    AimUp::Vertical => {
                        vertical_axes(body, grid_entity, eye, &q_parents, &q_grids, &q_spatial)
                            .map(|(_, _, up)| up)
                    }
                    AimUp::Target => Some(target_rotation * DVec3::Y),
                    AimUp::Anchor => Some(anchor_rotation.map_or(DVec3::Y, |r| r * DVec3::Y)),
                };
                up.and_then(|up| {
                    aim_rotation(
                        eye,
                        target_position,
                        up,
                        aim.framing,
                        half_extent(projection),
                        transform.rotation.as_dquat() * DVec3::Y,
                    )
                })
            }
            None => {
                warn_once!(
                    "[camera] aimed camera {camera:?}: target {} has no live spatial entity; rotation held",
                    aim.target
                );
                None
            }
        }
        .map_or(transform.rotation, |rotation| rotation.as_quat());

        // The focus plane passes through the target: its distance is measured
        // along the optical axis, which the framing may have turned away from it.
        if let (true, Some(mut lens), Some((target_position, _))) = (aim.focus, lens, target) {
            let along_axis = (target_position - eye).dot(rotation.as_dquat() * DVec3::NEG_Z);
            if along_axis.is_finite() && along_axis > 0.0 {
                let focus_distance = along_axis as f32;
                if lens.focus_distance != focus_distance {
                    lens.focus_distance = focus_distance;
                }
            }
        }

        let (new_cell, translation) = grid.translation_to_grid(eye);
        let new_transform = Transform::from_translation(translation).with_rotation(rotation);
        if child_of.parent() != grid_entity {
            // The anchor changed Grid: follow it as one BigSpace operation.
            lunco_spatial::attach::migrate_to_grid(
                &mut commands,
                camera,
                grid_entity,
                new_cell,
                new_transform,
            );
        } else {
            // An unchanged solve must not dirty transform propagation, or a
            // path-traced picture of a still scene would never finish.
            cell.set_if_neq(new_cell);
            transform.set_if_neq(new_transform);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where `target` lands in the picture of a camera at `eye` with `rotation`.
    fn picture_place(eye: DVec3, rotation: DQuat, target: DVec3, half: Vec2) -> Vec2 {
        let local = rotation.inverse() * (target - eye);
        assert!(local.z < 0.0, "the target is in front of the camera");
        Vec2::new(
            (local.x / -local.z) as f32 / half.x,
            (local.y / -local.z) as f32 / half.y,
        )
    }

    #[test]
    fn target_lands_at_the_framing_with_a_level_horizon() {
        let half = Vec2::new(0.6, 0.34);
        let eye = DVec3::new(120.0, 8.0, -40.0);
        for (target, framing) in [
            (DVec3::new(0.0, 70.0, 0.0), Vec2::ZERO),
            (DVec3::new(0.0, 70.0, 0.0), Vec2::new(0.0, 0.3)),
            (DVec3::new(-300.0, 900.0, 250.0), Vec2::new(-0.5, 0.4)),
            (DVec3::new(500.0, -200.0, 10.0), Vec2::new(0.7, -0.6)),
        ] {
            let rotation =
                aim_rotation(eye, target, DVec3::Y, framing, half, DVec3::Y).expect("aimed");
            let place = picture_place(eye, rotation, target, half);
            assert!(
                place.abs_diff_eq(framing, 1e-5),
                "target at {place:?}, authored {framing:?}"
            );
            let right = rotation * DVec3::X;
            assert!(
                right.y.abs() < 1e-9,
                "the horizon is level: camera right is {right:?}"
            );
            assert!((rotation * DVec3::Y).y > 0.0, "the picture is upright");
        }
    }

    #[test]
    fn up_may_be_any_axis() {
        let half = Vec2::new(0.5, 0.3);
        let up = DVec3::new(0.3, 0.2, -0.9).normalize();
        let eye = DVec3::new(4.0, 5.0, 6.0);
        let target = DVec3::new(-70.0, 12.0, 30.0);
        let framing = Vec2::new(0.25, -0.2);
        let rotation = aim_rotation(eye, target, up, framing, half, DVec3::Y).expect("aimed");
        assert!(picture_place(eye, rotation, target, half).abs_diff_eq(framing, 1e-5));
        assert!((rotation * DVec3::X).dot(up).abs() < 1e-9);
    }

    #[test]
    fn straight_up_keeps_the_previous_up_and_the_eye_in_the_target_has_no_aim() {
        let half = Vec2::new(0.5, 0.3);
        let previous_up = DVec3::new(1.0, 0.0, 0.0);
        let rotation = aim_rotation(
            DVec3::ZERO,
            DVec3::new(0.0, 100.0, 0.0),
            DVec3::Y,
            Vec2::ZERO,
            half,
            previous_up,
        )
        .expect("aimed");
        assert!((rotation * DVec3::NEG_Z).abs_diff_eq(DVec3::Y, 1e-9));
        assert!((rotation * DVec3::Y).abs_diff_eq(previous_up, 1e-9));
        assert!(
            aim_rotation(DVec3::ONE, DVec3::ONE, DVec3::Y, Vec2::ZERO, half, DVec3::Y).is_none()
        );
    }

    fn authored(body: &str) -> Result<CameraAim, String> {
        let source = format!(
            "#usda 1.0\n(metersPerUnit = 1\n upAxis = \"Y\")\ndef Camera \"Camera\" (prepend apiSchemas = [\"LunCoCameraAPI\"])\n{{\n{body}\n}}\n"
        );
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source("camera.usda", &source);
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        read_camera_aim(
            &stage.view(),
            &SdfPath::new("/Camera").unwrap(),
            &ConventionTransform::IDENTITY,
        )
    }

    #[test]
    fn an_authored_aim_is_read_with_its_schema_defaults() {
        let aim = authored("    rel lunco:cameraAim:target = </Scene/Ship>").expect("aim");
        assert_eq!(aim, aim_at("/Scene/Ship"));

        let aim = authored(
            "    rel lunco:cameraAim:target = </Scene/Ship>\n    float2 lunco:cameraAim:framing = (0.25, -0.5)\n    uniform token lunco:cameraAim:up = \"target\"\n    rel lunco:cameraAim:anchor = </Scene/Tower>\n    double3 lunco:cameraAim:offset = (60, 10, 0)\n    uniform token lunco:cameraAim:offsetAxes = \"anchor\"",
        )
        .expect("aim");
        assert_eq!(aim.framing, Vec2::new(0.25, -0.5));
        assert_eq!(aim.up, AimUp::Target);
        assert_eq!(aim.anchor.as_deref(), Some("/Scene/Tower"));
        assert_eq!(aim.offset, DVec3::new(60.0, 10.0, 0.0));
        assert_eq!(aim.offset_axes, AimAxes::Anchor);
        assert_eq!(aim.body, None);

        let aim = authored(
            "    rel lunco:cameraAim:target = </Scene/Ship>\n    uniform token lunco:cameraAim:up = \"vertical\"\n    rel lunco:cameraAim:anchor = </Scene/Ship>\n    double3 lunco:cameraAim:offset = (0, 40, 90)\n    uniform token lunco:cameraAim:offsetAxes = \"vertical\"\n    rel lunco:cameraAim:body = </Scene/Earth>",
        )
        .expect("aim");
        assert_eq!(aim.up, AimUp::Vertical);
        assert_eq!(aim.offset_axes, AimAxes::Vertical);
        assert_eq!(aim.body.as_deref(), Some("/Scene/Earth"));
    }

    #[test]
    fn a_broken_aim_is_an_error_that_names_the_attribute() {
        for (body, names) in [
            ("", AIM_TARGET),
            (
                "    rel lunco:cameraAim:target = </A>\n    float2 lunco:cameraAim:framing = (1.5, 0)",
                AIM_FRAMING,
            ),
            (
                "    rel lunco:cameraAim:target = </A>\n    string lunco:cameraAim:framing = \"left\"",
                AIM_FRAMING,
            ),
            (
                "    rel lunco:cameraAim:target = </A>\n    uniform token lunco:cameraAim:up = \"sideways\"",
                AIM_UP,
            ),
            (
                "    rel lunco:cameraAim:target = </A>\n    rel lunco:cameraAim:anchor = </A>",
                AIM_OFFSET,
            ),
            (
                "    rel lunco:cameraAim:target = </A>\n    double3 lunco:cameraAim:offset = (1, 2, 3)",
                AIM_ANCHOR,
            ),
            (
                "    rel lunco:cameraAim:target = </A>\n    rel lunco:cameraAim:anchor = </A>\n    double3 lunco:cameraAim:offset = (0, 0, 0)",
                AIM_OFFSET,
            ),
            (
                "    rel lunco:cameraAim:target = </A>\n    uniform token lunco:cameraAim:up = \"vertical\"",
                AIM_BODY,
            ),
            (
                "    rel lunco:cameraAim:target = </A>\n    rel lunco:cameraAim:anchor = </A>\n    double3 lunco:cameraAim:offset = (1, 2, 3)\n    uniform token lunco:cameraAim:offsetAxes = \"vertical\"",
                AIM_BODY,
            ),
        ] {
            let error = authored(body).expect_err("a broken aim is refused");
            assert!(error.contains(names), "`{error}` names {names}");
        }
    }

    fn aimed_camera(app: &mut App, parent: Entity, place: Vec3, aim: CameraAim) -> Entity {
        app.world_mut()
            .spawn((
                SceneCamera::default(),
                CameraPoseMode::Aimed,
                aim,
                Projection::Perspective(PerspectiveProjection {
                    fov: 0.6,
                    aspect_ratio: 16.0 / 9.0,
                    ..default()
                }),
                Transform::from_translation(place),
                ChildOf(parent),
            ))
            .id()
    }

    fn prim(app: &mut App, parent: Entity, path: &str, transform: Transform) -> Entity {
        app.world_mut()
            .spawn((
                UsdPrimPath {
                    stage_handle: Handle::default(),
                    path: path.to_owned(),
                },
                CellCoord::default(),
                transform,
                ChildOf(parent),
            ))
            .id()
    }

    fn aim_at(target: &str) -> CameraAim {
        CameraAim {
            target: target.to_owned(),
            framing: Vec2::ZERO,
            up: AimUp::Scene,
            anchor: None,
            offset: DVec3::ZERO,
            offset_axes: AimAxes::Scene,
            focus: false,
            body: None,
        }
    }

    fn app() -> (App, Entity) {
        let mut app = App::new();
        app.add_systems(Update, (resolve_aimed_cameras, aim_cameras).chain());
        let grid = app.world_mut().spawn(Grid::new(2_000.0, 100.0)).id();
        (app, grid)
    }

    fn forward(app: &App, camera: Entity) -> Vec3 {
        app.world().get::<Transform>(camera).unwrap().rotation * Vec3::NEG_Z
    }

    #[test]
    fn a_standing_camera_turns_with_its_target_in_the_same_update() {
        let (mut app, grid) = app();
        let ship = prim(
            &mut app,
            grid,
            "/Scene/Ship",
            Transform::from_xyz(0.0, 0.0, -100.0),
        );
        let camera = aimed_camera(&mut app, grid, Vec3::ZERO, aim_at("/Scene/Ship"));
        // Resolved by commands in the first update, aimed from the second on.
        app.update();
        app.update();
        assert!(forward(&app, camera).abs_diff_eq(Vec3::NEG_Z, 1e-6));

        app.world_mut()
            .get_mut::<Transform>(ship)
            .unwrap()
            .translation = Vec3::new(100.0, 0.0, 0.0);
        app.update();
        assert!(
            forward(&app, camera).abs_diff_eq(Vec3::X, 1e-6),
            "the camera faces where the target is in this update"
        );
        assert_eq!(
            app.world().get::<Transform>(camera).unwrap().translation,
            Vec3::ZERO,
            "a camera without an anchor stays where it is authored"
        );
    }

    #[test]
    fn a_scene_axes_anchor_keeps_the_place_without_turning_with_the_anchor() {
        let (mut app, grid) = app();
        let ship = prim(
            &mut app,
            grid,
            "/Scene/Ship",
            Transform::from_xyz(10.0, 500.0, 0.0),
        );
        let mut aim = aim_at("/Scene/Ship");
        aim.anchor = Some("/Scene/Ship".to_owned());
        aim.offset = DVec3::new(60.0, 0.0, 0.0);
        let camera = aimed_camera(&mut app, grid, Vec3::ZERO, aim);
        app.update();
        app.update();

        // The ship pitches over and climbs: the eye stays 60 m east of it.
        {
            let mut ship_transform = app.world_mut().get_mut::<Transform>(ship).unwrap();
            ship_transform.translation = Vec3::new(10.0, 900.0, 0.0);
            ship_transform.rotation = Quat::from_rotation_z(1.2);
        }
        app.update();
        let transform = *app.world().get::<Transform>(camera).unwrap();
        assert!(
            transform
                .translation
                .abs_diff_eq(Vec3::new(70.0, 900.0, 0.0), 1e-3)
        );
        assert!(forward(&app, camera).abs_diff_eq(Vec3::NEG_X, 1e-6));
        assert!((transform.rotation * Vec3::Y).abs_diff_eq(Vec3::Y, 1e-6));
    }

    #[test]
    fn the_lens_focuses_on_the_target_when_the_aim_says_so() {
        let (mut app, grid) = app();
        let ship = prim(
            &mut app,
            grid,
            "/Scene/Ship",
            Transform::from_xyz(0.0, 0.0, -100.0),
        );
        let mut aim = aim_at("/Scene/Ship");
        aim.focus = true;
        let lens = lunco_render::CameraLens {
            f_stop: 4.0,
            focal_length: 2.0,
            sensor_height: 1.5,
            focus_distance: 0.0,
        };
        let focused = aimed_camera(&mut app, grid, Vec3::ZERO, aim);
        let fixed = aimed_camera(&mut app, grid, Vec3::ZERO, aim_at("/Scene/Ship"));
        app.world_mut().entity_mut(focused).insert(lens);
        app.world_mut().entity_mut(fixed).insert(lens);
        app.update();
        app.update();
        let focus = |app: &App, camera| {
            app.world()
                .get::<lunco_render::CameraLens>(camera)
                .unwrap()
                .focus_distance
        };
        assert!((focus(&app, focused) - 100.0).abs() < 1e-3);
        assert_eq!(focus(&app, fixed), 0.0, "an authored focus is left alone");

        app.world_mut()
            .get_mut::<Transform>(ship)
            .unwrap()
            .translation = Vec3::new(30.0, 0.0, -40.0);
        app.update();
        assert!((focus(&app, focused) - 50.0).abs() < 1e-3);
    }

    #[test]
    fn a_camera_under_a_moving_prim_rides_it_and_looks_elsewhere() {
        let (mut app, grid) = app();
        let ship = prim(
            &mut app,
            grid,
            "/Scene/Ship",
            Transform::from_xyz(0.0, 100.0, 0.0),
        );
        prim(
            &mut app,
            grid,
            "/Scene/Tower",
            Transform::from_xyz(0.0, 100.0, -50.0),
        );
        let camera = aimed_camera(
            &mut app,
            ship,
            Vec3::new(0.0, 5.0, 0.0),
            aim_at("/Scene/Tower"),
        );
        app.update();
        app.update();
        assert_eq!(app.world().get::<ChildOf>(camera).unwrap().parent(), grid);

        // The ship rolls onto its side: the camera's place in the ship swings
        // with it, and the camera still faces the tower.
        app.world_mut().get_mut::<Transform>(ship).unwrap().rotation =
            Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2);
        app.update();
        let transform = *app.world().get::<Transform>(camera).unwrap();
        assert!(
            transform
                .translation
                .abs_diff_eq(Vec3::new(5.0, 100.0, 0.0), 1e-3)
        );
        let to_tower = (Vec3::new(0.0, 100.0, -50.0) - transform.translation).normalize();
        assert!(forward(&app, camera).abs_diff_eq(to_tower, 1e-6));
    }

    #[test]
    fn a_still_scene_writes_nothing_and_a_missing_target_holds_the_rotation() {
        let (mut app, grid) = app();
        prim(
            &mut app,
            grid,
            "/Scene/Ship",
            Transform::from_xyz(0.0, 0.0, -100.0),
        );
        let camera = aimed_camera(&mut app, grid, Vec3::ZERO, aim_at("/Scene/Ship"));
        let lost = aimed_camera(&mut app, grid, Vec3::ZERO, aim_at("/Scene/Nothing"));
        app.update();
        app.update();
        let tick = app.world().read_change_tick();
        app.update();
        let world = app.world();
        let changed = world
            .entity(camera)
            .get_ref::<Transform>()
            .unwrap()
            .last_changed()
            .is_newer_than(tick, world.read_change_tick());
        assert!(!changed, "an equal solve is no change");
        assert_eq!(
            world.get::<Transform>(lost).unwrap().rotation,
            Quat::IDENTITY
        );
    }

    #[test]
    fn the_local_vertical_is_away_from_the_body_and_carries_the_offset() {
        let (mut app, grid) = app();
        // The body's centre is 500 m along -X: up at the scene's origin is +X.
        prim(
            &mut app,
            grid,
            "/Scene/Planet",
            Transform::from_xyz(-500.0, 0.0, 0.0),
        );
        let ship = prim(
            &mut app,
            grid,
            "/Scene/Ship",
            Transform::from_xyz(0.0, 0.0, -100.0),
        );
        let mut aim = aim_at("/Scene/Ship");
        aim.up = AimUp::Vertical;
        aim.body = Some("/Scene/Planet".to_owned());
        let standing = aimed_camera(&mut app, grid, Vec3::ZERO, aim.clone());
        aim.anchor = Some("/Scene/Ship".to_owned());
        aim.offset = DVec3::new(0.0, 50.0, 20.0);
        aim.offset_axes = AimAxes::Vertical;
        let above = aimed_camera(&mut app, grid, Vec3::ZERO, aim);
        app.update();
        app.update();

        let standing_rotation = app.world().get::<Transform>(standing).unwrap().rotation;
        assert!(forward(&app, standing).abs_diff_eq(Vec3::NEG_Z, 1e-6));
        assert!(
            (standing_rotation * Vec3::Y).abs_diff_eq(Vec3::X, 1e-5),
            "up in the picture is away from the body"
        );

        // The ship is on the body's equator, so north is the body's +Y: the
        // eye is 50 m further from the body's centre and 20 m south.
        for ship_place in [DVec3::new(0.0, 0.0, -100.0), DVec3::new(0.0, 0.0, 400.0)] {
            app.world_mut()
                .get_mut::<Transform>(ship)
                .unwrap()
                .translation = ship_place.as_vec3();
            app.update();
            let up = (ship_place - DVec3::new(-500.0, 0.0, 0.0)).normalize();
            let eye = ship_place + up * 50.0 - DVec3::Y * 20.0;
            let transform = *app.world().get::<Transform>(above).unwrap();
            assert!(
                transform.translation.as_dvec3().abs_diff_eq(eye, 1e-2),
                "eye at {:?}, expected {eye:?}",
                transform.translation
            );
            assert!(
                forward(&app, above)
                    .as_dvec3()
                    .abs_diff_eq((ship_place - eye).normalize(), 1e-5)
            );
        }
    }

    #[test]
    fn a_missing_body_holds_what_the_local_vertical_decides() {
        let (mut app, grid) = app();
        prim(
            &mut app,
            grid,
            "/Scene/Ship",
            Transform::from_xyz(0.0, 0.0, -100.0),
        );
        let mut aim = aim_at("/Scene/Ship");
        aim.up = AimUp::Vertical;
        aim.body = Some("/Scene/Nothing".to_owned());
        let turned = Quat::from_rotation_y(1.0);
        let standing = aimed_camera(&mut app, grid, Vec3::ZERO, aim.clone());
        app.world_mut()
            .get_mut::<Transform>(standing)
            .unwrap()
            .rotation = turned;
        aim.anchor = Some("/Scene/Ship".to_owned());
        aim.offset = DVec3::new(0.0, 50.0, 20.0);
        aim.offset_axes = AimAxes::Vertical;
        let anchored = aimed_camera(&mut app, grid, Vec3::new(7.0, 8.0, 9.0), aim);
        app.update();
        app.update();
        let world = app.world();
        assert_eq!(world.get::<Transform>(standing).unwrap().rotation, turned);
        assert_eq!(
            world.get::<Transform>(anchored).unwrap().translation,
            Vec3::new(7.0, 8.0, 9.0)
        );
    }

    #[test]
    fn a_declared_body_is_aimed_at_where_its_physical_entity_is() {
        let mut app = App::new();
        app.add_systems(Update, (resolve_aimed_cameras, aim_cameras).chain());
        let root = app.world_mut().spawn(Grid::new(2_000.0, 100.0)).id();
        // The scene's grid and the body's grid are branches of the root, each
        // with its own place and attitude.
        let site_place = Vec3::new(100.0, -50.0, 30.0);
        let site_rotation = Quat::from_rotation_y(1.1) * Quat::from_rotation_x(0.4);
        let site = app
            .world_mut()
            .spawn((
                Grid::new(2_000.0, 100.0),
                CellCoord::default(),
                Transform::from_translation(site_place).with_rotation(site_rotation),
                ChildOf(root),
            ))
            .id();
        let body_grid_place = Vec3::new(-400.0, 300.0, 0.0);
        let body_grid_rotation = Quat::from_rotation_x(0.7);
        let body_grid = app
            .world_mut()
            .spawn((
                Grid::new(2_000.0, 100.0),
                CellCoord::default(),
                Transform::from_translation(body_grid_place).with_rotation(body_grid_rotation),
                ChildOf(root),
            ))
            .id();
        let body_place = Vec3::new(0.0, 0.0, -600.0);
        let body = app
            .world_mut()
            .spawn((
                CellCoord::default(),
                Transform::from_translation(body_place),
                ChildOf(body_grid),
            ))
            .id();
        // The declaration prim has a place of its own in the scene, which is
        // not where the body is.
        let declaration = prim(
            &mut app,
            site,
            "/Scene/Moon",
            Transform::from_xyz(0.0, 0.0, -10.0),
        );
        app.world_mut()
            .entity_mut(declaration)
            .insert(lunco_environment::PhysicalPresence(body));
        let camera = aimed_camera(&mut app, site, Vec3::ZERO, aim_at("/Scene/Moon"));
        app.update();
        app.update();

        let body_in_root =
            body_grid_place.as_dvec3() + body_grid_rotation.as_dquat() * body_place.as_dvec3();
        let to_body = (site_rotation.as_dquat().inverse() * (body_in_root - site_place.as_dvec3()))
            .normalize();
        assert!(
            forward(&app, camera).as_dvec3().abs_diff_eq(to_body, 1e-5),
            "the camera faces {:?}, the body is along {to_body:?}",
            forward(&app, camera)
        );
    }
}
