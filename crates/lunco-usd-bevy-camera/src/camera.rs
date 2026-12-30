//! `UsdGeomCamera` (`def Camera`) → render-free camera intent.
//!
//! Scene files author cameras as **standard** USD `def Camera` prims; this
//! translator projects each to a Bevy `Camera` that keeps the prim's `Name`
//! and gets a `Projection` derived from the USD film-back attributes. The
//! render *pipeline* half (`Camera3d`, its render graph, tonemapping, MSAA, bloom) is attached by
//! `lunco-render-bevy` when it observes [`SceneCamera`] — so a headless world
//! still holds a fully-formed camera and this crate links no wgpu. A
//! "switchable scene camera" is a [`SceneCamera`] whose `RenderTarget` is a
//! window. Which one renders is Bevy's own `Camera::is_active`; the switch
//! mechanism (`camera_switch`) toggles it while the persistent world origin
//! tracker follows the selected camera's authoritative f64 pose.
//!
//! Cameras therefore spawn **inactive** — exactly one window camera renders at
//! a time, and an authored camera request or cutscene selection must explicitly
//! activate the presentation camera.
//!
//! ## Attribute mapping (UsdGeomCamera)
//! - `focalLength`, `verticalAperture` (mm) → perspective **vertical** FOV:
//!   `2·atan(verticalAperture / (2·focalLength))` (Bevy's `fov` is vertical).
//! - `horizontalAperture` (mm) → authored aspect, conformed per USD's default
//!   `aspectRatioConformPolicy = "expandAperture"`: on a window narrower than
//!   the authored aspect the vertical FOV expands so the authored horizontal
//!   FOV stays visible (Bevy already expands horizontally on wider windows).
//! - orthographic apertures are **tenths of scene units** →
//!   `aperture / 10 × metersPerUnit` world units; mapped to
//!   `ScalingMode::AutoMin` so neither authored aperture is ever cropped.
//! - `clippingRange` (float2, in stage units) → near / far in canonical metres.
//! - `projection` token (`perspective` | `orthographic`) → `Projection` variant.
//!
//! The prim's authored transform + visibility come from the shared path in
//! `instantiate_usd_prim`. An explicitly authored `cameraPose = "mounted"`
//! camera is then realised by `camera_mount` as a grid-direct presentation
//! follower, and `cameraPose = "aimed"` by `camera_aim` as one that also turns
//! to its target; ordinary cameras retain their authored USD hierarchy.

use bevy::prelude::*;
use lunco_camera_core::{AdaptiveNearPlane, CameraPoseMode};
use lunco_usd_bevy_stage::read::read_vec3_f64;
use openusd::sdf::{Path as SdfPath, Value};
use openusd_schemas::geom::{self, tokens};

use lunco_usd_bevy_scene::UsdSceneProjectionFailed;
use lunco_usd_data::units::{ConventionTransform, StageMetrics};

/// `UsdGeomCamera` spec defaults (Pixar), so an unauthored attribute matches a
/// standard ~50 mm full-frame camera rather than Bevy's 45° default FOV.
const DEFAULT_FOCAL_LENGTH_MM: f32 = 50.0;
const DEFAULT_VERTICAL_APERTURE_MM: f32 = 15.2908;
const DEFAULT_HORIZONTAL_APERTURE_MM: f32 = 20.955;
/// USD's schema defaults. Keep these aligned with `UsdGeomCamera` rather than
/// introducing an importer-only camera profile.
const DEFAULT_NEAR: f32 = 1.0;
const DEFAULT_FAR: f32 = 1.0e6;
/// The largest near distance, in metres, that an avatar camera has when its
/// `clippingRange` is not authored. The camera's collision envelope follows its
/// near plane, so USD's fallback of one unit would keep a camera that the user
/// moves a metre away from every wall.
const AVATAR_DEFAULT_NEAR_M: f64 = 0.1;

/// An instrument camera. Like other scene cameras it can be explicitly
/// selected for the main viewport or observed through an independent feed.
#[derive(Component, Default, Debug, Clone, Copy)]
pub struct UsdSensorCamera;

/// Outcome of projecting a standard USD camera prim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraProjectionOutcome {
    /// The prim is not a `UsdGeomCamera`.
    NotCamera,
    /// The camera passed the authored contract and its render-free intent was inserted.
    Projected,
    /// The camera was authored but invalid, and a terminal failure marker was inserted.
    Rejected,
}

fn reject_camera(
    commands: &mut Commands,
    entity: Entity,
    sdf_path: &SdfPath,
    reason: impl Into<String>,
) -> CameraProjectionOutcome {
    let message = format!("{}: {}", sdf_path.as_str(), reason.into());
    error!("[usd-camera] {message}");
    commands
        .entity(entity)
        .try_insert((UsdSceneProjectionFailed(message), Visibility::Hidden));
    CameraProjectionOutcome::Rejected
}

/// Convert standard `UsdGeomCamera` photographic exposure into Bevy EV100.
///
/// This is deliberately shared by every imported viewport camera: a camera's
/// ISO, shutter time and f-stop have one USD spelling and therefore one
/// conversion. `exposure` is a post-photographic compensation in
/// USD, so positive compensation opens the effective exposure (lowers EV).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraExposureError {
    /// An authored exposure field is not a finite value of the required sign,
    /// has an unsupported type, or produces a non-finite EV.
    InvalidAuthoredValue,
}

pub fn read_camera_exposure_ev100(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
) -> Result<Option<f32>, CameraExposureError> {
    let authored = [
        tokens::EXPOSURE_ISO,
        tokens::EXPOSURE_TIME,
        tokens::EXPOSURE_F_STOP,
        tokens::EXPOSURE_RESPONSIVITY,
        tokens::EXPOSURE,
    ]
    .iter()
    .any(|name| reader.has_authored_attribute(path, name));
    if !authored {
        // The standard USD schema's fallback values are not a photographic
        // override. The renderer calibrates omitted exposure against the active
        // physical sun instead.
        return Ok(None);
    }

    let iso = read_camera_exposure_real(reader, path, tokens::EXPOSURE_ISO, 100.0, true)?;
    let time = read_camera_exposure_real(reader, path, tokens::EXPOSURE_TIME, 1.0, true)?;
    let f_stop = read_camera_exposure_real(reader, path, tokens::EXPOSURE_F_STOP, 1.0, true)?;
    let responsivity =
        read_camera_exposure_real(reader, path, tokens::EXPOSURE_RESPONSIVITY, 1.0, true)?;
    let compensation = read_camera_exposure_real(reader, path, tokens::EXPOSURE, 0.0, false)?;
    let ev100 = (f_stop * f_stop / time * (100.0 / iso) / responsivity).log2() - compensation;
    if !ev100.is_finite() {
        error!("[usd-bevy] {path} has an authored camera exposure that produces a non-finite EV");
        return Err(CameraExposureError::InvalidAuthoredValue);
    }
    Ok(Some(ev100))
}

fn read_camera_exposure_real(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
    name: &str,
    schema_default: f32,
    must_be_positive: bool,
) -> Result<f32, CameraExposureError> {
    let value = match reader.real_f32(path, name) {
        Some(value) => value,
        None if reader.has_authored_attribute(path, name) => {
            error!(
                "[usd-bevy] {path} has an authored camera exposure {name} with an unsupported value type"
            );
            return Err(CameraExposureError::InvalidAuthoredValue);
        }
        None => schema_default,
    };
    if !(value.is_finite() && (!must_be_positive || value > 0.0)) {
        error!(
            "[usd-bevy] {path} has invalid camera exposure {name} = {value}; expected a finite {} value",
            if must_be_positive { "positive" } else { "real" }
        );
        return Err(CameraExposureError::InvalidAuthoredValue);
    }
    Ok(value)
}

/// Read the standard `UsdGeomCamera` lens.
///
/// `fStop = 0`, the schema's fallback, turns depth of field off: `Ok(None)`.
/// With an opening the lens needs a focus: an authored `focusDistance`, or
/// `focus_follows_target` for an aimed camera whose focus is solved with its
/// aim. Film-back values are tenths of a stage unit and `focusDistance` is in
/// stage units, as the schema says; the result is in metres.
pub fn read_camera_lens(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
    focus_follows_target: bool,
) -> Result<Option<lunco_render::CameraLens>, String> {
    let real = |name: &str| match reader.real_f32(path, name) {
        Some(value) if value.is_finite() && value >= 0.0 => Ok(value),
        Some(value) => Err(format!(
            "{name} = {value}; expected a finite value of 0 or more"
        )),
        None if reader.has_authored_attribute(path, name) => {
            Err(format!("authored {name} has an unsupported value type"))
        }
        None => Ok(0.0),
    };
    let f_stop = real(tokens::F_STOP)?;
    if f_stop == 0.0 {
        return Ok(None);
    }
    let focus_distance = real(tokens::FOCUS_DISTANCE)?;
    if focus_distance == 0.0 && !focus_follows_target {
        return Err(format!(
            "{} = {f_stop} opens the lens, which then needs a {} above 0",
            tokens::F_STOP,
            tokens::FOCUS_DISTANCE
        ));
    }
    let meters_per_unit = StageMetrics::from_reader(reader)
        .map_err(|error| format!("stage metrics: {error:?}"))?
        .meters_per_unit as f32;
    let film_back = |name: &str, fallback: f32| {
        read_positive_camera_real(reader, path, name, fallback)
            .map(|tenths| tenths / 10.0 * meters_per_unit)
            .ok_or_else(|| format!("invalid {name}"))
    };
    Ok(Some(lunco_render::CameraLens {
        f_stop,
        focal_length: film_back(tokens::FOCAL_LENGTH, DEFAULT_FOCAL_LENGTH_MM)?,
        sensor_height: film_back(tokens::VERTICAL_APERTURE, DEFAULT_VERTICAL_APERTURE_MM)?,
        focus_distance: focus_distance * meters_per_unit,
    }))
}

/// If `prim_type` is `Camera`, attach the camera intent to `entity` and return
/// [`CameraProjectionOutcome::Projected`]. The render binding later adds an **inactive** Bevy `Camera3d` with a
/// complete render graph. Called from `instantiate_usd_prim`; the prim's
/// transform and visibility are applied by the shared path there.
pub fn instantiate_camera_prim(
    reader: &impl lunco_usd_bevy_stage::UsdRead,
    sdf_path: &SdfPath,
    prim_type: Option<&str>,
    commands: &mut Commands,
    entity: Entity,
    quality: lunco_render::RenderQualityProfile,
) -> CameraProjectionOutcome {
    if prim_type != Some(tokens::CAMERA) {
        return CameraProjectionOutcome::NotCamera;
    }

    let is_avatar = if reader.has_api_schema(sdf_path, "LunCoAvatarAPI") {
        match read_camera_bool(reader, sdf_path, "lunco:avatar", false) {
            Some(value) => value,
            None => {
                reject_camera(
                    commands,
                    entity,
                    sdf_path,
                    "authored lunco:avatar has an unsupported value",
                );
                return CameraProjectionOutcome::Rejected;
            }
        }
    } else {
        false
    };
    let Some((projection, h_fov, source_clipping)) = read_projection(reader, sdf_path, is_avatar)
    else {
        // The prim remains a USD camera identity, but it must not enter a
        // render role with an invalid Bevy projection. The failed marker makes
        // the terminal state visible to scene/UI diagnostics; no heuristic
        // projection can hide a broken authored contract.
        reject_camera(
            commands,
            entity,
            sdf_path,
            "invalid USD projection or camera film-back attributes",
        );
        return CameraProjectionOutcome::Rejected;
    };
    // `cameraLookAt` is optional, but an authored value must be a finite USD
    // vec3. Do not create a partially projected camera that quietly keeps an
    // unrelated authored rotation when the aim contract is malformed.
    if read_camera_look_at(reader, sdf_path).is_err() {
        reject_camera(
            commands,
            entity,
            sdf_path,
            "authored lunco:cameraLookAt is not a finite USD vec3",
        );
        return CameraProjectionOutcome::Rejected;
    }
    let kind = match &projection {
        Projection::Orthographic(_) => "orthographic",
        _ => "perspective",
    };

    // Spawn INACTIVE: exactly one window scene camera renders at a time, and the
    // switch mechanism (lunco-avatar) chooses it by toggling `is_active`.
    //
    // `SceneCamera::agx()` (AgX tonemapping) + the authoritative Graphics
    // profile's `Exposure` mirror the avatar camera's filmic look so a switch
    // doesn't jump the grade. Spawning at Bevy's `Exposure::default()` (EV 9.7) instead
    // left a load-time window in which the celestial system had already raised
    // the sun to 131 klux but the camera still sat ~5 stops too open, blowing
    // out the terrain until the late UI environment/celestial EV write
    // caught up (and on stage re-composition that window re-opened).
    //
    // Only an explicitly mounted camera is reparented to its grid. Authored,
    // path-driven, and avatar cameras keep their normal USD hierarchy.
    // Camera purpose and pose are authored semantics, never hierarchy guesses.
    // An avatar is a viewport camera with an interactive pose. Every other
    // participating camera must apply LunCoCameraAPI and state both roles.
    let has_camera_api = reader.has_api_schema(sdf_path, "LunCoCameraAPI");
    if is_avatar && !has_camera_api {
        error!(
            "[usd-bevy] {} has LunCoAvatarAPI without LunCoCameraAPI; refusing incomplete avatar camera contract",
            sdf_path.as_str()
        );
        reject_camera(
            commands,
            entity,
            sdf_path,
            "LunCoAvatarAPI requires LunCoCameraAPI",
        );
        return CameraProjectionOutcome::Rejected;
    }
    let (is_viewport, is_sensor, pose) = if is_avatar {
        match read_camera_token(
            reader,
            sdf_path,
            "lunco:cameraRole",
            "viewport",
            &["viewport", "sensor"],
        ) {
            Some(value) if value == "viewport" => (true, false, CameraPoseMode::Interactive),
            Some(value) if value == "sensor" => {
                error!(
                    "[usd-bevy] {} is marked lunco:avatar but has cameraRole=sensor; refusing contradictory camera roles",
                    sdf_path.as_str()
                );
                reject_camera(
                    commands,
                    entity,
                    sdf_path,
                    "lunco:avatar cameras must have lunco:cameraRole=viewport",
                );
                return CameraProjectionOutcome::Rejected;
            }
            None => {
                reject_camera(
                    commands,
                    entity,
                    sdf_path,
                    "missing or invalid lunco:cameraRole",
                );
                return CameraProjectionOutcome::Rejected;
            }
            Some(_) => unreachable!("camera token helper validates its allowed values"),
        }
    } else if !has_camera_api {
        warn!(
            "[usd-bevy] {} Camera has no LunCoCameraAPI; it is not a viewport or sensor camera",
            sdf_path.as_str()
        );
        (false, false, CameraPoseMode::Authored)
    } else {
        let pose = match read_camera_token(
            reader,
            sdf_path,
            "lunco:cameraPose",
            "authored",
            &["authored", "mounted", "aimed"],
        ) {
            Some(value) if value == "authored" => CameraPoseMode::Authored,
            Some(value) if value == "mounted" => CameraPoseMode::Mounted,
            Some(value) if value == "aimed" => CameraPoseMode::Aimed,
            None => {
                reject_camera(
                    commands,
                    entity,
                    sdf_path,
                    "missing or invalid lunco:cameraPose",
                );
                return CameraProjectionOutcome::Rejected;
            }
            Some(_) => unreachable!("camera token helper validates its allowed values"),
        };
        // A mounted follower has a fixed camera-local offset, and an aimed
        // camera a fixed place in its parent. Time samples on that same prim
        // would create two pose authors, so reject the invalid combination at
        // projection rather than silently letting a later system overwrite
        // animation every frame.
        let follower = match pose {
            CameraPoseMode::Mounted => Some("mounted"),
            CameraPoseMode::Aimed => Some("aimed"),
            _ => None,
        };
        let invalid_mounted_animation = follower.is_some()
            && reader
                .attr_names(sdf_path)
                .iter()
                .any(|name| name.starts_with("xformOp:") && name.ends_with(".timeSamples"));
        if invalid_mounted_animation {
            error!(
                "[usd-bevy] {} declares lunco:cameraPose={} and camera xform timeSamples; such a camera requires a static local offset",
                sdf_path.as_str(),
                follower.unwrap_or_default()
            );
            // Reject this camera from runtime roles. Reclassifying it as an
            // authored viewport would hide an invalid two-writer declaration.
            reject_camera(
                commands,
                entity,
                sdf_path,
                "mounted and aimed cameras cannot also author xform timeSamples",
            );
            return CameraProjectionOutcome::Rejected;
        } else {
            match read_camera_token(
                reader,
                sdf_path,
                "lunco:cameraRole",
                "viewport",
                &["viewport", "sensor"],
            ) {
                Some(value) if value == "viewport" => (true, false, pose),
                Some(value) if value == "sensor" => (false, true, pose),
                None => {
                    reject_camera(
                        commands,
                        entity,
                        sdf_path,
                        "missing or invalid lunco:cameraRole",
                    );
                    return CameraProjectionOutcome::Rejected;
                }
                Some(_) => unreachable!("camera token helper validates its allowed values"),
            }
        }
    };

    let camera_exposure = if is_viewport || is_sensor {
        match read_camera_exposure_ev100(reader, sdf_path) {
            Ok(exposure) => exposure,
            Err(_) => {
                reject_camera(
                    commands,
                    entity,
                    sdf_path,
                    "authored camera exposure is invalid",
                );
                return CameraProjectionOutcome::Rejected;
            }
        }
    } else {
        None
    };

    // A scene camera is an intent until the render binding runs.  Do not add a
    // bare `Camera` here: Bevy 0.19 validates `Camera` at insertion time and
    // emits a missing-render-graph warning before `lunco-render-bevy` can add
    // `Camera3d`.  The render binder inserts `Camera3d` (and its required
    // `Camera`, `CameraRenderGraph`, and target) as one complete pipeline.
    // Keeping only the projection here also preserves the render-free USD
    // bridge and makes headless camera projection data available immediately.
    // The aim of an aimed camera is part of its pose contract: a camera whose
    // aim cannot be read has no pose, so it takes no render role.
    let aim = if pose == CameraPoseMode::Aimed {
        let read = lunco_usd_bevy_stage::units::stage_convention(reader)
            .map_err(|error| format!("stage metrics: {error:?}"))
            .and_then(|convention| {
                crate::camera_aim::read_camera_aim(reader, sdf_path, &convention)
            });
        match read {
            Ok(aim) => Some(aim),
            Err(reason) => {
                reject_camera(commands, entity, sdf_path, reason);
                return CameraProjectionOutcome::Rejected;
            }
        }
    } else {
        None
    };

    let focus_follows_target = aim.as_ref().is_some_and(|aim| aim.focus);
    let lens = match read_camera_lens(reader, sdf_path, focus_follows_target) {
        Ok(lens) => lens,
        Err(reason) => {
            reject_camera(commands, entity, sdf_path, reason);
            return CameraProjectionOutcome::Rejected;
        }
    };

    let mut camera = commands.entity(entity);
    camera.try_insert((projection, pose));
    match lens {
        Some(lens) => {
            camera.try_insert(lens);
        }
        None => {
            camera.try_remove::<lunco_render::CameraLens>();
        }
    }
    match aim {
        Some(aim) => {
            camera.try_insert(aim);
        }
        None => {
            camera.try_remove::<(
                crate::camera_aim::CameraAim,
                crate::camera_aim::AimedCameraRig,
            )>();
        }
    }
    if let Some(source_clipping) = source_clipping.filter(|_| is_avatar) {
        camera.try_insert(source_clipping);
    } else {
        camera.try_remove::<AdaptiveNearPlane>();
    }
    if is_viewport || is_sensor {
        camera.try_insert((
            lunco_render::scene_camera_look_with_profile(camera_exposure, quality),
            lunco_render::GraphicsCameraDefaults,
        ));
    }
    if is_sensor {
        camera.try_insert(UsdSensorCamera);
    }

    // Conform the authored horizontal aperture against the real window aspect
    // (USD's default `aspectRatioConformPolicy = "expandAperture"`). Bevy takes
    // aspect from the window and expands *horizontally* on wide windows for
    // free; the missing half is a window NARROWER than the authored aspect,
    // where the vertical FOV must expand so the authored horizontal FOV stays
    // visible. Deferred to a queued command because the window isn't reachable
    // from the projection path (and headless there is none — skip).
    if let Some(h_fov) = h_fov {
        commands.queue(move |world: &mut World| {
            let mut windows =
                world.query_filtered::<&bevy::window::Window, With<bevy::window::PrimaryWindow>>();
            let aspect = windows
                .single(world)
                .ok()
                .map(|w| w.resolution.width() / w.resolution.height());
            let Some(aspect) = aspect else { return };
            if let Some(mut projection) = world.get_mut::<Projection>(entity) {
                if let Projection::Perspective(p) = &mut *projection {
                    p.fov = conform_vertical_fov(h_fov, p.fov, aspect);
                }
            }
        });
    }

    let role = if is_viewport {
        "viewport"
    } else if is_sensor {
        "sensor"
    } else {
        "unassigned"
    };
    info!("[usd-bevy] {} Camera → {role} ({kind})", sdf_path.as_str());
    CameraProjectionOutcome::Projected
}

/// Apply the optional generic camera aim to a projected standard camera.
///
/// `lunco:cameraLookAt` is owned by `LunCoCameraAPI` and is expressed in the
/// camera parent's USD frame. The visual projector supplies the already
/// validated stage convention and retains ownership of the complete Bevy
/// transform; this adapter only supplies the camera-specific orientation.
pub fn apply_camera_look_at(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    sdf_path: &SdfPath,
    prim_type: Option<&str>,
    convention: &ConventionTransform,
    transform: &mut Transform,
) {
    if prim_type != Some(tokens::CAMERA) {
        return;
    }
    let look_at = match read_camera_look_at(reader, sdf_path) {
        Ok(look_at) => look_at,
        Err(()) => {
            error!(
                "[usd-bevy] {} has an authored cameraLookAt with an invalid vec3 value",
                sdf_path.as_str()
            );
            return;
        }
    };
    let Some([tx, ty, tz]) = look_at else {
        return;
    };

    // Both the eye and target are parent-local. Convert the target through the
    // same USD stage convention as the rest of the camera transform.
    let target = convention.point(Vec3::new(tx as f32, ty as f32, tz as f32));
    if (target - transform.translation).length_squared() > 1e-6 {
        transform.rotation = Transform::from_translation(transform.translation)
            .looking_at(target, Vec3::Y)
            .rotation;
    }
}

/// Read the optional camera aim while preserving the distinction between an
/// omitted USD opinion and malformed authored data.
fn read_camera_look_at(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
) -> Result<Option<[f64; 3]>, ()> {
    let value = read_vec3_f64(reader, path, "lunco:cameraLookAt");
    if let Some(value) = value {
        return value
            .iter()
            .all(|component| component.is_finite())
            .then_some(Some(value))
            .ok_or(());
    }
    if reader.has_authored_attribute(path, "lunco:cameraLookAt") {
        Err(())
    } else {
        Ok(None)
    }
}

/// Build a Bevy `Projection` from a `UsdGeomCamera`'s film-back + clip attrs.
///
/// Returns the projection, the perspective **horizontal** FOV, and source clip floors.
/// The FOV is derived from `horizontalAperture` — the window aspect isn't known here, so
/// the caller conforms the vertical FOV against it (expandAperture).
///
/// `None` means an authored camera attribute is malformed or outside the USD
/// camera contract. Schema defaults are still accepted when an attribute is
/// genuinely unauthored; an invalid authored opinion is never converted into a
/// guessed projection.
fn read_projection(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
    is_avatar: bool,
) -> Option<(Projection, Option<f32>, Option<AdaptiveNearPlane>)> {
    // `clippingRange` is a `float2` (accept `double2` authoring too).
    let meters_per_unit = StageMetrics::from_reader(reader).ok()?.meters_per_unit;
    let clipping_value = reader.attr_value(path, tokens::CLIPPING_RANGE);
    let resolved_clipping = clipping_value
        .clone()
        .and_then(|value| value.get::<[f64; 2]>())
        .or_else(|| {
            clipping_value.and_then(|value| {
                value
                    .get::<[f32; 2]>()
                    .map(|[n, f]| [f64::from(n), f64::from(f)])
            })
        });
    let clipping = match resolved_clipping {
        Some(range) => Some(range),
        None if reader.has_authored_attribute(path, tokens::CLIPPING_RANGE) => {
            error!(
                "[usd-bevy] {} has an authored clippingRange with an unsupported value type",
                path.as_str()
            );
            return None;
        }
        None => None,
    };
    // USD stores this range in world units. Bevy's projection consumes the
    // canonical metre frame, so the resolved USD range (including a schema
    // fallback) is scaled from the stage's declared units.
    // `attr_value` answers with that fallback too, so ask for the opinion itself.
    let authored = reader.has_authored_attribute(path, tokens::CLIPPING_RANGE);
    let [mut near, far] = clipping
        .unwrap_or([f64::from(DEFAULT_NEAR), f64::from(DEFAULT_FAR)])
        .map(|value| value * meters_per_unit);
    if !authored && is_avatar {
        near = near.min(AVATAR_DEFAULT_NEAR_M);
    }
    if !(near.is_finite() && far.is_finite() && near > 0.0 && far > near) {
        error!(
            "[usd-bevy] {} has invalid camera clippingRange ({near}, {far}); expected finite 0 < near < far",
            path.as_str()
        );
        return None;
    }

    let source_clipping = AdaptiveNearPlane::new(near, far)?;
    // USD values and unit conversion above remain native f64. This is the
    // explicit rendering boundary, rounded upward to retain both source floors.
    let (near, far) = lunco_camera_core::math::projection_clip_range(near, far)?;

    let projection = read_usd_camera_projection(reader, path)?;
    let is_ortho = projection == geom::Projection::Orthographic;

    if is_ortho {
        // Orthographic apertures are **tenths of scene units** (USD's aperture
        // convention: aperture / 10 × metersPerUnit = world units). `AutoMin`
        // keeps at least the authored width AND height visible and expands the
        // other axis for the window aspect — Bevy's native expandAperture.
        let h_aperture = read_positive_camera_real(
            reader,
            path,
            tokens::HORIZONTAL_APERTURE,
            DEFAULT_HORIZONTAL_APERTURE_MM,
        )?;
        let v_aperture = read_positive_camera_real(
            reader,
            path,
            tokens::VERTICAL_APERTURE,
            DEFAULT_VERTICAL_APERTURE_MM,
        )?;
        Some((
            Projection::Orthographic(OrthographicProjection {
                near,
                far,
                scaling_mode: ortho_scaling_mode(h_aperture, v_aperture, {
                    let render_units = meters_per_unit as f32;
                    if !render_units.is_finite() || render_units <= 0.0 {
                        return None;
                    }
                    render_units
                }),
                ..OrthographicProjection::default_3d()
            }),
            None,
            None,
        ))
    } else {
        let focal =
            read_positive_camera_real(reader, path, tokens::FOCAL_LENGTH, DEFAULT_FOCAL_LENGTH_MM)?;
        let v_aperture = read_positive_camera_real(
            reader,
            path,
            tokens::VERTICAL_APERTURE,
            DEFAULT_VERTICAL_APERTURE_MM,
        )?;
        let h_aperture = read_positive_camera_real(
            reader,
            path,
            tokens::HORIZONTAL_APERTURE,
            DEFAULT_HORIZONTAL_APERTURE_MM,
        )?;
        // Bevy's `PerspectiveProjection::fov` is the **vertical** field of view.
        let fov = 2.0 * (v_aperture / (2.0 * focal)).atan();
        let h_fov = Some(2.0 * (h_aperture / (2.0 * focal)).atan());
        Some((
            Projection::Perspective(PerspectiveProjection {
                fov,
                near,
                far,
                ..default()
            }),
            h_fov,
            Some(source_clipping),
        ))
    }
}

/// Read the standard USD camera projection token through OpenUSD's enum.
///
/// OpenUSD owns the token spelling and legal values; the Bevy adapter only
/// maps the resulting schema value to Bevy's projection component.
fn read_usd_camera_projection(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
) -> Option<geom::Projection> {
    match reader.attr_value(path, tokens::PROJECTION) {
        Some(Value::Token(value)) => match geom::Projection::from_token(value) {
            Some(projection) => Some(projection),
            None => {
                error!(
                    "[usd-bevy] {} has unsupported {} token",
                    path.as_str(),
                    tokens::PROJECTION
                );
                None
            }
        },
        Some(_) => {
            error!(
                "[usd-bevy] {} has an authored {} with an unsupported value type",
                path.as_str(),
                tokens::PROJECTION
            );
            None
        }
        None if reader.has_authored_attribute(path, tokens::PROJECTION) => {
            error!(
                "[usd-bevy] {} has an authored {} with an unsupported value type",
                path.as_str(),
                tokens::PROJECTION
            );
            None
        }
        None => Some(geom::Projection::default()),
    }
}

/// Read a positive USD camera scalar without mistaking an invalid authored
/// opinion for an omitted schema default.
fn read_positive_camera_real(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
    name: &str,
    schema_default: f32,
) -> Option<f32> {
    match reader.real_f32(path, name) {
        Some(value) if value.is_finite() && value > 0.0 => Some(value),
        Some(value) => {
            error!(
                "[usd-bevy] {} has invalid camera {} = {value}; expected a finite positive value",
                path.as_str(),
                name
            );
            None
        }
        None if reader.has_authored_attribute(path, name) => {
            error!(
                "[usd-bevy] {} has an authored camera {} with an unsupported value type",
                path.as_str(),
                name
            );
            None
        }
        None => Some(schema_default),
    }
}

/// Read a schema token while preserving the distinction between an omitted
/// attribute (which may use its documented USD default) and malformed authored
/// data. Custom camera-role tokens are control-plane data, so falling through to
/// another role would create a second pose/viewport owner by accident.
fn read_camera_token(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &SdfPath,
    name: &str,
    schema_default: &str,
    allowed: &[&str],
) -> Option<String> {
    match reader.attr_value(path, name) {
        Some(Value::Token(value)) => {
            let value = value.to_string();
            if allowed.contains(&value.as_str()) {
                Some(value)
            } else {
                error!(
                    "[usd-bevy] {} has unsupported {} token `{}`",
                    path.as_str(),
                    name,
                    value
                );
                None
            }
        }
        Some(_) => {
            error!(
                "[usd-bevy] {} has authored {} with an unsupported value type",
                path.as_str(),
                name
            );
            None
        }
        None if reader.has_authored_attribute(path, name) => {
            error!(
                "[usd-bevy] {} has authored {} with an unsupported value type",
                path.as_str(),
                name
            );
            None
        }
        None => Some(schema_default.to_string()),
    }
}

/// Read the standard USD bool without turning an authored type mismatch into
/// `false`. The schema fallback remains available only when the attribute is
/// genuinely omitted.
fn read_camera_bool(
    reader: &impl lunco_usd_bevy_stage::UsdRead,
    path: &SdfPath,
    name: &str,
    schema_default: bool,
) -> Option<bool> {
    match reader.attr_value(path, name) {
        Some(Value::Bool(value)) => Some(value),
        Some(_) => {
            error!(
                "[usd-bevy] {} has authored {} with an unsupported value type",
                path.as_str(),
                name
            );
            None
        }
        None if reader.has_authored_attribute(path, name) => {
            error!(
                "[usd-bevy] {} has authored {} with an unsupported value type",
                path.as_str(),
                name
            );
            None
        }
        None => Some(schema_default),
    }
}

/// USD orthographic aperture (tenths of scene units) → Bevy `ScalingMode`.
fn ortho_scaling_mode(
    h_aperture: f32,
    v_aperture: f32,
    meters_per_unit: f32,
) -> bevy::camera::ScalingMode {
    bevy::camera::ScalingMode::AutoMin {
        min_width: h_aperture / 10.0 * meters_per_unit,
        min_height: v_aperture / 10.0 * meters_per_unit,
    }
}

/// USD's default `aspectRatioConformPolicy = "expandAperture"` for a Bevy
/// perspective camera: Bevy already expands **horizontally** when the window is
/// wider than the authored aspect (fov is vertical, aspect from the window), so
/// only the narrow case needs help — expand the vertical FOV until the authored
/// horizontal FOV fits. Neither authored aperture is ever cropped.
fn conform_vertical_fov(h_fov: f32, v_fov: f32, window_aspect: f32) -> f32 {
    let half_h = (h_fov * 0.5).tan();
    let half_v = (v_fov * 0.5).tan();
    if !(window_aspect.is_finite() && window_aspect > 0.0 && half_h > 0.0 && half_v > 0.0) {
        return v_fov;
    }
    let authored_aspect = half_h / half_v;
    if window_aspect >= authored_aspect {
        v_fov
    } else {
        2.0 * (half_h / window_aspect).atan()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource)]
    struct CameraEntity(Entity);

    fn project_invalid_camera(
        stage: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStage>,
        entity: Res<CameraEntity>,
        mut commands: Commands,
    ) {
        let path = SdfPath::new("/Camera").expect("valid test path");
        assert_eq!(
            instantiate_camera_prim(
                &stage.view(),
                &path,
                Some(tokens::CAMERA),
                &mut commands,
                entity.0,
                lunco_render::RenderQualityProfile::default(),
            ),
            CameraProjectionOutcome::Rejected
        );
    }

    #[test]
    fn ortho_aperture_is_tenths_of_scene_units_times_meters_per_unit() {
        // Spec defaults: 20.955 / 15.2908 tenths → 2.0955 × 1.52908 world units.
        let bevy::camera::ScalingMode::AutoMin {
            min_width,
            min_height,
        } = ortho_scaling_mode(
            DEFAULT_HORIZONTAL_APERTURE_MM,
            DEFAULT_VERTICAL_APERTURE_MM,
            1.0,
        )
        else {
            panic!("ortho aperture must map to AutoMin");
        };
        assert!((min_width - 2.0955).abs() < 1e-4);
        assert!((min_height - 1.52908).abs() < 1e-4);

        // A centimetre stage (metersPerUnit = 0.01) scales the viewport too.
        let bevy::camera::ScalingMode::AutoMin { min_height, .. } =
            ortho_scaling_mode(200.0, 100.0, 0.01)
        else {
            panic!("ortho aperture must map to AutoMin");
        };
        assert!((min_height - 0.1).abs() < 1e-6);
    }

    #[test]
    fn authored_clipping_range_converts_from_stage_units_to_metres() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\n(\n    metersPerUnit = 0.01\n)\ndef Camera \"Camera\"\n{\n    float2 clippingRange = (10, 1000)\n}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let path = SdfPath::new("/Camera").unwrap();
        let (projection, _, _) =
            read_projection(&stage.view(), &path, false).expect("valid camera");
        let Projection::Perspective(perspective) = projection else {
            panic!("camera defaults to perspective");
        };
        assert!((perspective.near - 0.1).abs() < 1e-6);
        assert!((perspective.far - 10.0).abs() < 1e-5);
    }

    #[test]
    fn omitted_clipping_range_uses_usd_defaults_in_stage_units() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\n(\n    metersPerUnit = 0.01\n)\ndef Camera \"Camera\"\n{}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let path = SdfPath::new("/Camera").unwrap();
        let (projection, _, _) =
            read_projection(&stage.view(), &path, false).expect("valid camera");
        let Projection::Perspective(perspective) = projection else {
            panic!("camera defaults to perspective");
        };
        assert!((perspective.near - 0.01).abs() < 1e-6);
        assert!((perspective.far - 10_000.0).abs() < 1e-3);
    }

    #[test]
    fn an_avatar_without_a_clipping_range_can_stand_beside_a_wall() {
        for (attribute, avatar_near, camera_near) in [
            ("", 0.1, 1.0),
            ("float2 clippingRange = None", 0.1, 1.0),
            ("float2 clippingRange = (1, 1000)", 1.0, 1.0),
        ] {
            let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
                "camera.usda",
                &format!(
                    "#usda 1.0\n(metersPerUnit = 1)\ndef Camera \"Camera\"\n{{\n    {attribute}\n}}\n"
                ),
            );
            let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
                .expect("build camera");
            let path = SdfPath::new("/Camera").unwrap();
            for (is_avatar, expected) in [(true, avatar_near), (false, camera_near)] {
                let (projection, _, _) =
                    read_projection(&stage.view(), &path, is_avatar).expect("valid camera");
                let Projection::Perspective(perspective) = projection else {
                    panic!("camera defaults to perspective");
                };
                assert!(
                    (perspective.near - expected).abs() < 1e-6,
                    "avatar {is_avatar}, authored {attribute:?}: near {}",
                    perspective.near
                );
            }
        }
    }

    fn project_valid_camera(
        stage: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStage>,
        entity: Res<CameraEntity>,
        mut commands: Commands,
    ) {
        let path = SdfPath::new("/Camera").unwrap();
        assert_eq!(
            instantiate_camera_prim(
                &stage.view(),
                &path,
                Some(tokens::CAMERA),
                &mut commands,
                entity.0,
                lunco_render::RenderQualityProfile::default()
            ),
            CameraProjectionOutcome::Projected
        );
    }

    #[test]
    fn clipping_source_reprojection_retains_f64_and_retires_orthographic_adaptation() {
        let mut app = App::new();
        let entity = app.world_mut().spawn_empty().id();
        app.insert_resource(CameraEntity(entity))
            .add_systems(Update, project_valid_camera);
        for near in [0.010000000123_f64, 0.002000000321_f64] {
            let text = format!(
                "#usda 1.0\n(metersPerUnit = 1)\ndef Camera \"Camera\" (prepend apiSchemas = [\"LunCoCameraAPI\", \"LunCoAvatarAPI\"])\n{{\n    bool lunco:avatar = true\n    token lunco:cameraRole = \"viewport\"\n    double2 clippingRange = ({near:.15}, 1000000.000123)\n}}\n"
            );
            let recipe = lunco_usd_compose::recipe::StageRecipe::from_source("camera.usda", &text);
            let stage =
                lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe).unwrap();
            app.insert_non_send(stage);
            app.update();
            let source = app.world().get::<AdaptiveNearPlane>(entity).unwrap();
            assert_eq!(source.source_near_m, near);
            assert_eq!(source.source_far_m, 1_000_000.000123);
            let Projection::Perspective(projection) =
                app.world().get::<Projection>(entity).unwrap()
            else {
                panic!("perspective expected")
            };
            assert!(
                f64::from(projection.near) >= near
                    && f64::from(projection.far) >= source.source_far_m
            );
        }
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\n(metersPerUnit = 1)\ndef Camera \"Camera\" (prepend apiSchemas = [\"LunCoCameraAPI\", \"LunCoAvatarAPI\"])\n{\n    bool lunco:avatar = true\n    token lunco:cameraRole = \"viewport\"\n    token projection = \"orthographic\"\n}\n",
        );
        app.insert_non_send(
            lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe).unwrap(),
        );
        app.update();
        assert!(app.world().get::<AdaptiveNearPlane>(entity).is_none());
        assert!(matches!(
            app.world().get::<Projection>(entity),
            Some(Projection::Orthographic(_))
        ));
    }

    #[test]
    fn fixed_and_mounted_sensor_cameras_keep_source_clipping_without_adaptation() {
        let mut app = App::new();
        let entity = app.world_mut().spawn_empty().id();
        app.insert_resource(CameraEntity(entity))
            .add_systems(Update, project_valid_camera);
        for (role, pose) in [("viewport", "authored"), ("sensor", "mounted")] {
            let text = format!(
                "#usda 1.0\n(metersPerUnit = 1)\ndef Camera \"Camera\" (prepend apiSchemas = [\"LunCoCameraAPI\"])\n{{\n    token lunco:cameraRole = \"{role}\"\n    token lunco:cameraPose = \"{pose}\"\n    float2 clippingRange = (0.02, 200)\n}}\n"
            );
            let recipe = lunco_usd_compose::recipe::StageRecipe::from_source("camera.usda", &text);
            app.insert_non_send(
                lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe).unwrap(),
            );
            // Reprojection retires an adaptive marker from an earlier avatar role.
            app.world_mut()
                .entity_mut(entity)
                .insert(AdaptiveNearPlane::new(0.1, 1_000.0).unwrap());
            app.update();
            assert!(app.world().get::<AdaptiveNearPlane>(entity).is_none());
            let Projection::Perspective(projection) =
                app.world().get::<Projection>(entity).unwrap()
            else {
                panic!("perspective expected")
            };
            assert_eq!((projection.near, projection.far), (0.02_f32, 200.0));
        }
    }

    #[test]
    fn invalid_authored_clipping_range_is_rejected() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\ndef Camera \"Camera\"\n{\n    float2 clippingRange = (0, 100)\n}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let path = SdfPath::new("/Camera").unwrap();
        assert!(read_projection(&stage.view(), &path, false).is_none());
    }

    #[test]
    fn invalid_authored_focal_length_is_rejected_instead_of_using_a_heuristic_fov() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\ndef Camera \"Camera\"\n{\n    float focalLength = 0\n}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let path = SdfPath::new("/Camera").unwrap();
        assert!(read_projection(&stage.view(), &path, false).is_none());
    }

    #[test]
    fn invalid_authored_camera_look_at_is_not_treated_as_omitted() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\ndef Camera \"Camera\"\n{\n    string lunco:cameraLookAt = \"not-a-vec3\"\n}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let path = SdfPath::new("/Camera").unwrap();
        assert!(read_camera_look_at(&stage.view(), &path).is_err());
    }

    fn lens_of(
        stage_metadata: &str,
        body: &str,
        focus_follows_target: bool,
    ) -> Result<Option<lunco_render::CameraLens>, String> {
        let source =
            format!("#usda 1.0\n({stage_metadata})\ndef Camera \"Camera\"\n{{\n{body}\n}}\n");
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source("camera.usda", &source);
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        read_camera_lens(
            &stage.view(),
            &SdfPath::new("/Camera").unwrap(),
            focus_follows_target,
        )
    }

    #[test]
    fn the_usd_lens_is_read_in_metres_and_an_fstop_of_zero_is_a_pinhole() {
        // The schema's fallback fStop is 0: depth of field is off.
        assert_eq!(lens_of("metersPerUnit = 1", "", false), Ok(None));
        assert_eq!(
            lens_of(
                "metersPerUnit = 1",
                "    float fStop = 0\n    float focusDistance = 5",
                false
            ),
            Ok(None)
        );

        // Film-back values are tenths of a stage unit, focusDistance stage units.
        let lens = lens_of(
            "metersPerUnit = 1",
            "    float fStop = 11\n    float focusDistance = 300\n    float focalLength = 22",
            false,
        )
        .unwrap()
        .expect("a lens with an opening");
        assert!((lens.focal_length - 2.2).abs() < 1e-6);
        assert!((lens.sensor_height - 1.52908).abs() < 1e-6);
        assert!((lens.aperture_radius() - 0.1).abs() < 1e-6);
        assert_eq!(lens.focus_distance, 300.0);
        assert!(lens.has_depth_of_field());

        // In a centimetre stage the same numbers are millimetres and centimetres.
        let lens = lens_of(
            "metersPerUnit = 0.01",
            "    float fStop = 2\n    float focusDistance = 300\n    float focalLength = 50",
            false,
        )
        .unwrap()
        .expect("a lens with an opening");
        assert!((lens.focal_length - 0.05).abs() < 1e-7);
        assert!((lens.aperture_radius() - 0.0125).abs() < 1e-7);
        assert!((lens.focus_distance - 3.0).abs() < 1e-6);
    }

    #[test]
    fn an_open_lens_needs_a_focus_and_a_valid_fstop() {
        let error = lens_of("metersPerUnit = 1", "    float fStop = 4", false).unwrap_err();
        assert!(error.contains("focusDistance"), "{error}");
        // An aimed camera that focuses on its target is solved later.
        let lens = lens_of("metersPerUnit = 1", "    float fStop = 4", true)
            .unwrap()
            .expect("a lens with an opening");
        assert_eq!(lens.focus_distance, 0.0);
        assert!(
            !lens.has_depth_of_field(),
            "a pinhole until the focus is solved"
        );

        let error = lens_of("metersPerUnit = 1", "    float fStop = -2", false).unwrap_err();
        assert!(error.contains("fStop"), "{error}");
        let error = lens_of("metersPerUnit = 1", "    string fStop = \"wide\"", false).unwrap_err();
        assert!(error.contains("fStop"), "{error}");
    }

    #[test]
    fn invalid_authored_camera_is_terminal_projection_failure() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\ndef Camera \"Camera\"\n{\n    float focalLength = 0\n}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let entity = app.world_mut().spawn(Visibility::Visible).id();
        app.insert_non_send(stage);
        app.insert_resource(CameraEntity(entity));
        app.add_systems(Update, project_invalid_camera);

        app.update();

        let failure = app
            .world()
            .get::<UsdSceneProjectionFailed>(entity)
            .expect("invalid authored camera must be visible to scene diagnostics");
        assert!(failure.0.contains("invalid USD projection"));
        assert_eq!(
            app.world().get::<Visibility>(entity),
            Some(&Visibility::Hidden)
        );
        assert!(
            app.world()
                .get::<lunco_render::SceneCamera>(entity)
                .is_none()
        );
    }

    #[test]
    fn authored_camera_projection_wrong_type_or_token_is_rejected() {
        for projection in [
            "string projection = \"orthographic\"",
            "uniform token projection = \"fisheye\"",
        ] {
            let source = format!("#usda 1.0\ndef Camera \"Camera\"\n{{\n    {projection}\n}}\n");
            let recipe =
                lunco_usd_compose::recipe::StageRecipe::from_source("camera.usda", &source);
            let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
                .expect("build camera");
            let path = SdfPath::new("/Camera").unwrap();
            assert!(read_projection(&stage.view(), &path, false).is_none());
        }
    }

    #[test]
    fn omitted_camera_exposure_uses_scene_calibration() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\ndef Camera \"Camera\"\n{\n}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let path = SdfPath::new("/Camera").unwrap();
        assert_eq!(read_camera_exposure_ev100(&stage.view(), &path), Ok(None));
    }

    #[test]
    fn authored_camera_exposure_converts_once_from_usd_fields() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\ndef Camera \"Camera\"\n{\n    float exposure:iso = 200\n    float exposure = 1\n}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let path = SdfPath::new("/Camera").unwrap();
        let ev100 = read_camera_exposure_ev100(&stage.view(), &path)
            .expect("valid exposure")
            .expect("authored exposure");
        assert!((ev100 + 2.0).abs() < 1e-6);
    }

    #[test]
    fn invalid_authored_camera_exposure_is_rejected() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\ndef Camera \"Camera\"\n{\n    float exposure:iso = 0\n}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let path = SdfPath::new("/Camera").unwrap();
        assert_eq!(
            read_camera_exposure_ev100(&stage.view(), &path),
            Err(CameraExposureError::InvalidAuthoredValue)
        );
    }

    #[test]
    fn authored_camera_exposure_with_wrong_type_is_rejected() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "camera.usda",
            "#usda 1.0\ndef Camera \"Camera\"\n{\n    string exposure:iso = \"film\"\n}\n",
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build camera");
        let path = SdfPath::new("/Camera").unwrap();
        assert_eq!(
            read_camera_exposure_ev100(&stage.view(), &path),
            Err(CameraExposureError::InvalidAuthoredValue)
        );
    }

    #[test]
    fn conform_keeps_vertical_fov_on_wide_windows() {
        let h_fov = 0.9_f32;
        let v_fov = 0.7_f32;
        // Wider than authored: Bevy expands horizontally by itself.
        assert_eq!(conform_vertical_fov(h_fov, v_fov, 4.0), v_fov);
        // Exactly the authored aspect: unchanged.
        let authored = (h_fov * 0.5).tan() / (v_fov * 0.5).tan();
        assert!((conform_vertical_fov(h_fov, v_fov, authored) - v_fov).abs() < 1e-6);
    }

    #[test]
    fn conform_expands_vertical_fov_on_narrow_windows() {
        let h_fov = 0.9_f32;
        let v_fov = 0.7_f32;
        let narrow = 0.5_f32;
        let expanded = conform_vertical_fov(h_fov, v_fov, narrow);
        assert!(expanded > v_fov);
        // The authored horizontal FOV is exactly preserved at this aspect:
        // 2·atan(tan(v'/2) · aspect) == h_fov.
        let effective_h = 2.0 * ((expanded * 0.5).tan() * narrow).atan();
        assert!((effective_h - h_fov).abs() < 1e-5);
    }

    #[test]
    fn conform_ignores_degenerate_aspect() {
        assert_eq!(conform_vertical_fov(0.9, 0.7, 0.0), 0.7);
        assert_eq!(conform_vertical_fov(0.9, 0.7, f32::NAN), 0.7);
        assert_eq!(conform_vertical_fov(0.9, 0.7, -1.0), 0.7);
    }
}
