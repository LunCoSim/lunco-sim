//! `UsdLuxDomeLight` with a texture → image-based lighting + skybox.
//!
//! # Why `DomeLight` and not a `lunco:` prim
//!
//! HDRI environment lighting already has a USD schema, and this is it. Every
//! DCC (Houdini, Maya, Blender, omniverse) writes a `DomeLight` when you set an
//! environment image, so a scene authored anywhere lights correctly here with
//! no import step. The attributes below are stock `UsdLuxDomeLight` /
//! `UsdLuxLightAPI` — we invent nothing:
//!
//! ```usda
//! def DomeLight "Sky" (prepend apiSchemas = ["ShapingAPI"]) {
//!     asset  inputs:texture:file   = @../hdri/lunar_horizon_2k.hdr@
//!     token  inputs:texture:format = "latlong"
//!     float  inputs:intensity      = 1.0
//!     float  inputs:exposure       = 0.0
//!     color3f inputs:color         = (1, 1, 1)
//!     float3 xformOp:rotateXYZ     = (0, 90, 0)   # spin the environment
//!     uniform token[] xformOpOrder = ["xformOp:rotateXYZ"]
//! }
//! ```
//!
//! The scene-owned visibility choice has no UsdLux equivalent and is declared
//! by `LunCoDomeAPI`: `lunco:dome:skybox` (draw it, or light-only — a lunar
//! scene wants a black sky but may still want bounce light). Cubemap resolution
//! is renderer quality and therefore comes only from Graphics settings.
//!
//! # The one hard part: latlong is not a cubemap
//!
//! Bevy's [`Skybox`] and [`GeneratedEnvironmentMapLight`] both demand a **cubemap**
//! (6 array layers, `TextureViewDimension::Cube`, power-of-two). Every HDRI you
//! can actually download — and everything USD calls `latlong` — is a 2:1
//! *equirectangular* 2D image. So [`equirect_to_cubemap`] projects one into the
//! other on the CPU, on the async pool, once per texture.
//!
//! What we deliberately do NOT do is bake diffuse-irradiance and
//! specular-radiance maps offline (the classic IBL pipeline, and what a bare
//! [`EnvironmentMapLight`] would require). [`GeneratedEnvironmentMapLight`] takes
//! a single source cubemap and does that prefiltering on the GPU at runtime, so
//! an author drops a `.hdr` next to their `.usda` and it lights — no tooling
//! step, no `.ktx2` conversion, nothing to check in.
//!
//! # Computed air
//!
//! A dome that applies `LunCoAtmosphereAPI` has no image: its cubemap is computed
//! from the body's air, the height of the camera and the scene's Sun. See
//! [`crate::air_dome`]. From the cubemap on, both kinds go the same way.
//!
//! # Ambient interplay
//!
//! A textureless `DomeLight` keeps its historical meaning: a scalar
//! `GlobalAmbientLight` contribution (`UsdDomeAmbient`, see `light.rs`). A
//! *textured* or computed dome contributes **no** flat ambient — the IBL it provides is a
//! strictly better version of the same thing, and summing both would
//! double-count the sky.

use crate::air_dome::{AirPicture, SkyProjection};
use bevy::asset::{AssetPath, RenderAssetUsages};
use bevy::image::Image;
use bevy::light::{EnvironmentMapLight, GeneratedEnvironmentMapLight, Skybox};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use lunco_core::AppSceneExt;
use lunco_render::camera::CameraFeedCamera;
use lunco_render::{RenderQualityProfile, RenderingQualitySettings, SceneCamera};
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneChangeBatch};
use lunco_usd_bevy_stage::canonical::CanonicalStages;
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset};
use openusd::sdf::Path as SdfPath;
use openusd_schemas::lux::tokens as ltok;
use wgpu_types::{
    Extent3d, TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension,
};

/// `inputs:texture:format` — how to interpret the dome's image.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DomeFormat {
    /// Equirectangular (2:1 lat/long). USD's `latlong`, and what `automatic`
    /// resolves to for any non-cube image. The only format HDRI libraries ship.
    #[default]
    LatLong,
    /// The source asset is already a cubemap (a `.ktx2` with 6 array layers).
    /// USD has no token for this — it is what `automatic` means when the image
    /// turns out to have 6 layers. Used as-is, no projection.
    Cube,
}

/// Where the picture of a dome comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum DomePicture {
    /// `inputs:texture:file`: the authored HDRI.
    Image {
        texture: AssetPath<'static>,
        format: DomeFormat,
    },
    /// `LunCoAtmosphereAPI`: the sky of a body with air.
    Air(AirPicture),
}

impl DomePicture {
    fn texture(&self) -> Option<&AssetPath<'static>> {
        match self {
            Self::Image { texture, .. } => Some(texture),
            Self::Air(_) => None,
        }
    }
}

/// A `DomeLight` that has a picture: the render-free *intent*, stamped on the
/// dome prim's entity by `light.rs`. It names an image and does not load it: only
/// a host with [`DomePresentationPlugin`] can decode one or compute a sky, and
/// makes the [`DomeCubemap`] there.
#[derive(Component, Clone)]
pub struct UsdDomeEnvironment {
    pub picture: DomePicture,
    /// `inputs:intensity` × 2^`inputs:exposure`.
    pub intensity: f32,
    /// `inputs:color` (× the blackbody colour when
    /// `inputs:enableColorTemperature` is on), multiplied into the image.
    pub tint: LinearRgba,
    /// The active Graphics cubemap face-size setting.
    pub face_size: u32,
    /// `lunco:dome:skybox` — false = light the scene but leave the sky black.
    pub skybox: bool,
}

fn read_dome_format(
    reader: &impl lunco_usd_bevy_stage::UsdRead,
    path: &openusd::sdf::Path,
) -> Result<(), crate::light::LightReadError> {
    match reader.text(path, ltok::INPUTS_TEXTURE_FORMAT).as_deref() {
        Some("latlong") | Some("automatic") => Ok(()),
        Some(format) => {
            warn!(
                "[usd-bevy] {} DomeLight inputs:texture:format `{format}` is unsupported; \
                 the textured dome was not instantiated",
                path.as_str()
            );
            Err(crate::light::LightReadError)
        }
        None if !reader.has_authored_attribute(path, ltok::INPUTS_TEXTURE_FORMAT) => Ok(()),
        None => {
            error!(
                "[usd-bevy] {} has authored DomeLight inputs:texture:format with an unsupported type",
                path.as_str()
            );
            Err(crate::light::LightReadError)
        }
    }
}

/// The loading or loaded HDRI of a dome, and the path it came from. It is CPU
/// input to the cubemap projection.
#[derive(Component)]
struct DomeSource {
    path: AssetPath<'static>,
    image: Handle<Image>,
}

/// The projected cubemap, ready to hand to a camera.
#[derive(Component)]
pub struct DomeCubemap(pub Handle<Image>);

/// In-flight `equirect → cubemap` projection. Held on the dome entity; the
/// `Without<DomeProjection>` guard on [`project_dome_textures`] is what makes
/// the work fire exactly once.
#[derive(Component)]
pub struct DomeProjection {
    task: Task<Option<Image>>,
    texture: AssetPath<'static>,
    face_size: u32,
    tint: LinearRgba,
}

/// The dome's authored image/tint/size changed and its [`DomeCubemap`] is now
/// stale. Set by [`refresh_dome_entity`] on a live edit.
///
/// The old cubemap is deliberately left in place until the new one is ready —
/// dropping it immediately would leave the scene with no dome for the frames the
/// projection takes, and the sky would flash black on every edit.
#[derive(Component)]
pub struct DomeDirty;

/// Stamped on a camera that carries a dome's [`Skybox`] /
/// [`EnvironmentMapLight`], so [`bind_dome_to_cameras`] can tell a
/// camera it must strip (dome gone) from one it never touched.
#[derive(Component)]
pub struct DomeBoundCamera;

/// Keeps the authored state of every dome up to date, in every host.
pub struct DomePlugin;

/// Presentation-host capability: loads the image of a dome or computes its sky,
/// projects it and lights the cameras with it. A host without image loaders omits it and keeps
/// the authored intent.
pub struct DomePresentationPlugin;

impl Plugin for DomePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<UsdSceneChangeBatch>();
        app.init_resource::<RenderingQualitySettings>();
        app.add_systems(
            Update,
            (
                refresh_domes_from_scene_info,
                apply_graphics_dome_quality.run_if(resource_changed::<RenderingQualitySettings>),
            )
                .chain(),
        );
    }
}

/// The system that keeps a computed sky up to date, in `PostUpdate`. After it,
/// [`SkyProjection::is_settled`] holds for the frame.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SkyPresentationSet;

impl Plugin for DomePresentationPlugin {
    fn build(&self, app: &mut App) {
        app.init_scene_resource::<lunco_environment::sky::SkyState>()
            .add_systems(
                PostUpdate,
                crate::air_dome::project_air_domes
                    .in_set(SkyPresentationSet)
                    .after(lunco_environment::finalize_sun_render_state),
            );
        app.add_systems(
            Update,
            (
                load_dome_textures,
                project_dome_textures,
                bind_dome_to_cameras,
            )
                .chain()
                .after(apply_graphics_dome_quality),
        );
    }
}

/// Consume info paths from the generic live-stage batch and apply authored dome
/// changes through the light-owned reader and entity state.
fn refresh_domes_from_scene_info(
    mut changes: MessageReader<UsdSceneChangeBatch>,
    mut commands: Commands,
) {
    for change in changes.read() {
        let stage_id = change.stage_id;
        let paths = change.info_prim_paths.clone();
        commands.queue(move |world: &mut World| refresh_domes_live(world, stage_id, &paths));
    }
}

/// Re-read every changed `DomeLight` prim and push its authored state back onto
/// the live entity. The HDRI, its tint/intensity, and the skybox toggle are
/// plain attributes, so the light owner handles them without a generic subtree
/// rebuild.
fn refresh_domes_live(world: &mut World, id: AssetId<UsdStageAsset>, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let Some(asset_server) = world.get_resource::<AssetServer>().cloned() else {
        return;
    };
    let Some(settings) = world.get_resource::<RenderingQualitySettings>() else {
        warn!("cannot refresh USD domes without graphics settings");
        return;
    };
    let quality = match settings.validated_profile() {
        Ok(quality) => quality,
        Err(reason) => {
            warn!("cannot refresh USD domes while Graphics settings are invalid: {reason}");
            return;
        }
    };

    let domes: Vec<(String, Option<UsdDomeEnvironment>, Option<f32>)> = {
        let Some(stages) = world.get_non_send::<CanonicalStages>() else {
            return;
        };
        let Some(cs) = stages.get(id) else { return };
        let view = cs.view();
        paths
            .iter()
            .filter_map(|p| {
                let sp = SdfPath::new(p).ok()?;
                if view.type_name(&sp).as_deref() != Some(ltok::DOME_LIGHT) {
                    return None;
                }
                let env = match read_dome_environment(&view, &sp, &asset_server, id, quality, world.get_resource::<lunco_assets_core::TwinRoots>()) {
                    Ok(env) => env,
                    Err(_) => {
                        bevy::log::error!(
                            "[usd-live] {} has malformed authored dome photometry; keeping the previous live state",
                            sp.as_str()
                        );
                        return None;
                    }
                };
                let ambient = if env.is_none() {
                    match crate::light::read_intensity_with_exposure(&view, &sp) {
                        Ok(intensity) => Some(intensity),
                        Err(_) => {
                            bevy::log::error!(
                                "[usd-live] {} has malformed authored dome photometry; keeping the previous live state",
                                sp.as_str()
                            );
                            return None;
                        }
                    }
                } else {
                    None
                };
                Some((p.clone(), env, ambient))
            })
            .collect()
    };

    for (path, env, ambient) in domes {
        let Some(entity) = ({
            let mut query = world.query::<(Entity, &UsdPrimPath)>();
            query
                .iter(world)
                .find(|(_, prim)| prim.stage_handle.id() == id && prim.path == path)
                .map(|(entity, _)| entity)
        }) else {
            continue;
        };
        refresh_dome_entity(world, entity, env, ambient);
    }
}

/// Apply live Graphics changes to dome state that was not authored by USD.
///
/// Photometry remains owned by USD. Face size is baked into the cubemap, so
/// changing it marks the dome dirty and lets the
/// existing async projection path replace the image. Invalid settings remain
/// unapplied; they are never converted into a lower preset or a guessed value.
fn apply_graphics_dome_quality(
    settings: Res<RenderingQualitySettings>,
    mut environments: Query<(Entity, &mut UsdDomeEnvironment)>,
    mut commands: Commands,
) {
    // The profile arrives with the rendering-quality policy; that change runs
    // this system again.
    if !settings.is_profile_initialized() {
        return;
    }
    let profile = match settings.validated_profile() {
        Ok(profile) => profile,
        Err(reason) => {
            warn!("invalid Graphics dome settings; preserving current dome state: {reason}");
            return;
        }
    };

    for (entity, mut dome) in &mut environments {
        if dome.face_size != profile.dome_cubemap_face_size {
            dome.face_size = profile.dome_cubemap_face_size;
            if dome.picture.texture().is_some() {
                commands.entity(entity).try_insert(DomeDirty);
            }
        }
    }
}

/// Load the HDRI of every dome that names another image than the one it holds.
///
/// Deliberately a **plain** `load` with no `with_settings`. A `.hdr` is decoded
/// by `HdrTextureLoader`, whose settings type is `()`, while `.png`/`.ktx2` go
/// through `ImageLoader` with `ImageLoaderSettings` — so pinning either settings
/// type here makes the asset server reject it for the other formats
/// ("Configured settings type … does not match AssetLoader settings type") and
/// silently fall back to defaults. The defaults are what we want anyway:
/// `RenderAssetUsages::default()` keeps the pixels in the main world, which is
/// exactly the CPU access [`Equirect::flatten`] needs.
fn load_dome_textures(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    domes: Query<(Entity, &UsdDomeEnvironment, Option<&DomeSource>), Changed<UsdDomeEnvironment>>,
) {
    for (entity, dome, source) in &domes {
        let Some(texture) = dome.picture.texture() else {
            continue;
        };
        if source.is_some_and(|source| source.path == *texture) {
            continue;
        }
        commands.entity(entity).try_insert(DomeSource {
            path: texture.clone(),
            image: asset_server.load::<Image>(texture.clone()),
        });
    }
}

/// Read a `DomeLight` prim's picture: its HDRI or its air. `Ok(None)` when the
/// prim has neither — that dome is a plain scalar ambient (`light.rs`).
/// `Err` means an authored value was malformed and the existing live state must
/// remain untouched.
///
/// The single definition of how a dome's attributes are read, shared by the
/// load path (`instantiate_light_prim`) and the live-edit path in the USD
/// command runtime. Two copies would drift, and the symptom would
/// be a dome that loads one way from disk and another way after an edit.
pub fn read_dome_environment(
    reader: &impl lunco_usd_bevy_stage::UsdRead,
    sdf_path: &openusd::sdf::Path,
    asset_server: &AssetServer,
    stage_id: bevy::asset::AssetId<lunco_usd_bevy_stage::UsdStageAsset>,
    quality: RenderQualityProfile,
    twin_roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<Option<UsdDomeEnvironment>, crate::light::LightReadError> {
    let texture_authored = reader.has_authored_attribute(sdf_path, ltok::INPUTS_TEXTURE_FILE)
        || !reader
            .connections(sdf_path, ltok::INPUTS_TEXTURE_FILE)
            .is_empty();
    let texture_value = reader
        .asset_identifier(sdf_path, ltok::INPUTS_TEXTURE_FILE)
        .map_err(|error| {
            error!(
                "[usd-bevy] {} dome texture rejected: {error}",
                sdf_path.as_str()
            );
            crate::light::LightReadError
        })?;
    if texture_authored && texture_value.is_none() {
        error!(
            "[usd-bevy] {} has authored DomeLight inputs:texture:file with an unsupported type",
            sdf_path.as_str()
        );
        return Err(crate::light::LightReadError);
    }
    let texture_path = texture_value
        .filter(|p| !p.is_empty())
        .map(|p| {
            lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
                asset_server,
                stage_id,
                &p,
                twin_roots,
                reader.native_asset_paths(),
            )
        })
        .transpose()
        .map_err(|error| {
            error!(
                "[usd-bevy] {} dome texture rejected: {error}",
                sdf_path.as_str()
            );
            crate::light::LightReadError
        })?;
    let air = crate::air_dome::read_air_picture(reader, sdf_path)?;
    let picture = match (texture_path, air) {
        (Some(_), Some(_)) => {
            error!(
                "[usd-bevy] {} has both inputs:texture:file and {}; a sky is an image or \
                 computed air",
                sdf_path.as_str(),
                crate::air_dome::ATMOSPHERE_API
            );
            return Err(crate::light::LightReadError);
        }
        (Some(texture), None) => DomePicture::Image {
            texture,
            format: DomeFormat::LatLong,
        },
        (None, Some(air)) => DomePicture::Air(air),
        (None, None) => return Ok(None),
    };

    // `automatic` (USD's default) means "infer from the file". We infer from the
    // *decoded* image in `project_dome_textures` rather than the extension, so
    // this starts as LatLong and is corrected there if the image turns out to
    // carry 6 layers. An authored value with the wrong type is not omission.
    read_dome_format(reader, sdf_path)?;

    let intensity = crate::light::read_intensity_with_exposure(reader, sdf_path)?;
    Ok(Some(UsdDomeEnvironment {
        picture,
        intensity,
        tint: {
            let c = crate::light::read_light_color(reader, sdf_path)?;
            LinearRgba::rgb(c.x, c.y, c.z)
        },
        face_size: quality.dome_cubemap_face_size,
        skybox: crate::light::read_authored_bool(reader, sdf_path, "lunco:dome:skybox")?
            .unwrap_or(true),
    }))
}

impl UsdDomeEnvironment {
    /// Whether swapping to `next` invalidates the projected cubemap. A computed
    /// sky judges its own inputs.
    ///
    /// The tint and face size are **baked into** the cubemap, so changing either
    /// means re-projecting. Intensity and the skybox flag are applied per-frame
    /// at the camera, so they are free — and that distinction is what keeps a
    /// brightness slider from re-running a 300 ms projection on every drag.
    pub fn needs_reprojection(&self, next: &Self) -> bool {
        self.picture.texture() != next.picture.texture()
            || self.face_size != next.face_size
            || self.tint != next.tint
    }
}

/// Kick off (and reap) the projection for every dome whose texture has landed.
fn project_dome_textures(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    pending: Query<
        (Entity, &UsdDomeEnvironment, &DomeSource),
        (
            Without<DomeProjection>,
            Or<(Without<DomeCubemap>, With<DomeDirty>)>,
        ),
    >,
    mut running: Query<(Entity, &UsdDomeEnvironment, &mut DomeProjection)>,
) {
    for (entity, dome, held) in &pending {
        // `Assets::get` is `Some` only once the loader has run. A failed load
        // never becomes `Some`, so this simply stays pending — the asset
        // server has already logged the error, and a scene whose HDRI is
        // missing renders exactly as it would with no dome at all.
        let Some(source) = images.get(&held.image) else {
            continue;
        };

        // An already-cube source (a `.ktx2` env map) needs no projection: hand
        // it straight to the camera. Note this consults the *decoded* image
        // rather than trusting `inputs:texture:format`, which is how USD's
        // `automatic` is supposed to behave.
        if source.texture_descriptor.size.depth_or_array_layers == 6 {
            commands
                .entity(entity)
                .try_insert(DomeCubemap(held.image.clone()))
                .remove::<DomeDirty>();
            continue;
        }
        let DomePicture::Image { texture, format } = &dome.picture else {
            continue;
        };
        if *format == DomeFormat::Cube {
            warn!(
                "[usd-bevy] dome texture declares a cubemap format but decoded to \
                 {} layer(s) — projecting it as equirectangular instead",
                source.texture_descriptor.size.depth_or_array_layers,
            );
        }

        // Flatten to linear RGBA once. `get_color_at` dispatches on the texture
        // format every call, and the projection below samples each source texel
        // many times over — paying that dispatch 25M times instead of 2M is the
        // difference between a snappy load and a stall.
        let Some(equirect) = Equirect::flatten(source) else {
            warn!(
                "[usd-bevy] dome texture has an unreadable format ({:?}) — skipping",
                source.texture_descriptor.format,
            );
            commands
                .entity(entity)
                .try_insert(DomeCubemap(Handle::default()))
                .remove::<DomeDirty>();
            continue;
        };

        let face_size = dome.face_size;
        let tint = dome.tint;
        let task = AsyncComputeTaskPool::get()
            .spawn(async move { equirect_to_cubemap(&equirect, face_size, tint) });
        commands
            .entity(entity)
            .try_insert(DomeProjection {
                task,
                texture: texture.clone(),
                face_size,
                tint,
            })
            .remove::<DomeDirty>();
    }

    for (entity, dome, mut proj) in &mut running {
        let Some(cube) = block_on(future::poll_once(&mut proj.task)) else {
            continue;
        };
        let stale = dome.picture.texture() != Some(&proj.texture)
            || proj.face_size != dome.face_size
            || proj.tint != dome.tint;
        if stale {
            commands
                .entity(entity)
                .remove::<DomeProjection>()
                .try_insert(DomeDirty);
            continue;
        }
        let Some(cube) = cube else {
            warn!(
                "[usd-bevy] dome projection rejected face size {}; keeping the previous environment",
                dome.face_size
            );
            commands
                .entity(entity)
                .remove::<DomeProjection>()
                .remove::<DomeDirty>();
            continue;
        };
        info!(
            "[usd-bevy] dome cubemap ready ({}² × 6, skybox={})",
            dome.face_size, dome.skybox,
        );
        commands
            .entity(entity)
            .remove::<DomeProjection>()
            .try_insert(DomeCubemap(images.add(cube)));
    }
}

/// Re-apply a `DomeLight` prim's authored state to its live entity after an
/// attribute-only edit (a `SetDomeLight`, or a hand edit to the `.usda`).
///
/// Called by the USD command runtime's live-change sink — that sink is the only
/// that knows an attribute moved. `next` is the re-read intent (`None` = the
/// author removed `inputs:texture:file`, so the dome reverts to the scalar
/// ambient it means without one), and `ambient` is that fallback's
/// `inputs:intensity` × 2^`inputs:exposure`.
pub fn refresh_dome_entity(
    world: &mut World,
    entity: Entity,
    next: Option<UsdDomeEnvironment>,
    ambient: Option<f32>,
) {
    use crate::light::{UsdAuthoredLight, UsdDomeAmbient};

    let Ok(mut e) = world.get_entity_mut(entity) else {
        return;
    };
    match next {
        Some(next) => {
            // Only re-project when the *baked* inputs moved. An intensity or
            // skybox toggle is applied at the camera each frame, so it must not
            // pay for a re-projection.
            let stale = e
                .get::<UsdDomeEnvironment>()
                .is_none_or(|cur| cur.needs_reprojection(&next));
            let is_air = matches!(next.picture, DomePicture::Air(_));
            let stale = stale
                && !(is_air
                    && e.get::<UsdDomeEnvironment>()
                        .is_some_and(|cur| matches!(cur.picture, DomePicture::Air(_))));
            e.insert(next);
            e.remove::<UsdDomeAmbient>();
            match (is_air, stale) {
                (true, _) => {
                    e.remove::<(DomeSource, DomeProjection, DomeDirty)>();
                    if stale {
                        e.remove::<DomeCubemap>();
                        e.insert(SkyProjection::default());
                    }
                }
                (false, true) => {
                    e.remove::<SkyProjection>();
                    e.insert(DomeDirty);
                }
                (false, false) => {}
            }
        }
        None => {
            let Some(ambient) = ambient else {
                return;
            };
            e.remove::<UsdDomeEnvironment>();
            e.remove::<DomeSource>();
            e.remove::<DomeCubemap>();
            e.remove::<DomeProjection>();
            e.remove::<DomeDirty>();
            e.remove::<SkyProjection>();
            e.insert(UsdDomeAmbient { value: ambient });
        }
    }
    // `on_usd_light_added` recomputes `GlobalAmbientLight` from the authored
    // domes, and it observes `Add`. Re-stamping the marker is what re-runs that
    // sum — without it, a dome that just gained (or lost) its texture would
    // leave the old flat ambient standing and double-light the scene.
    e.remove::<UsdAuthoredLight>();
    e.insert(UsdAuthoredLight);
}

/// Light every 3D camera from the scene's dome, and strip it from cameras when
/// the dome goes away.
///
/// `Skybox` and `EnvironmentMapLight` are *view* components in Bevy — they live
/// on the camera, not on the light entity — so a dome prim can't simply carry
/// them. Cameras also spawn late and often here (viewport switches, rover
/// mounts, authored or explicitly host-created avatar cameras), which is why
/// this reconciles every frame from current world state instead of firing once
/// on `Add`.
///
/// The filtered environment is made once, on the dome: the dome carries the
/// [`GeneratedEnvironmentMapLight`], Bevy derives the filtered maps beside it,
/// and each camera gets an [`EnvironmentMapLight`] that refers to those maps.
/// Bevy filters a generated environment again in every frame; a dome's cubemap
/// does not change, so the dome withdraws the request once the renderer
/// reports the maps complete ([`lunco_render::EnvironmentFiltered`]) and keeps
/// them. A new cubemap asks again.
/// A generated environment on every camera would be filtered and stored once
/// per camera, about 0.5 GB of card memory each at 2048² faces, so a scene with
/// fifteen authored cameras would not fit an 8 GB card.
fn bind_dome_to_cameras(
    mut commands: Commands,
    domes: Query<(
        Entity,
        &UsdDomeEnvironment,
        &DomeCubemap,
        Option<&GlobalTransform>,
        Option<&SkyProjection>,
        Option<&GeneratedEnvironmentMapLight>,
        Option<&EnvironmentMapLight>,
        Option<&lunco_render::EnvironmentFiltered>,
    )>,
    cameras: Query<
        (Entity, Option<&Skybox>, Option<&EnvironmentMapLight>),
        (
            With<Camera3d>,
            Or<(With<SceneCamera>, With<CameraFeedCamera>)>,
        ),
    >,
    // Include a camera whose intent was removed so stale view components are
    // cleaned up during role transitions; only `cameras` is an authoring owner.
    bound: Query<Entity, (With<DomeBoundCamera>, With<Camera3d>)>,
) {
    let unbind = |commands: &mut Commands| {
        for camera in &bound {
            commands.entity(camera).remove::<(
                Skybox,
                EnvironmentMapLight,
                GeneratedEnvironmentMapLight,
                DomeBoundCamera,
            )>();
        }
    };
    // One sky. A second textured dome is a scene-authoring error, not a feature
    // to blend. Bevy exposes one environment-map view per camera, so choosing
    // one by ECS iteration order would make the result depend on spawn order.
    let mut dome_iter = domes.iter();
    let Some((dome_entity, dome, cube, xform, sky, source, filtered, done)) = dome_iter.next()
    else {
        unbind(&mut commands);
        return;
    };
    if dome_iter.next().is_some() {
        warn_once!(
            "[usd-bevy] scene authors more than one DomeLight with a picture; refusing ambiguous environment binding"
        );
        unbind(&mut commands);
        return;
    }
    if cube.0 == Handle::default() {
        return;
    }

    // The dome's `xformOp:rotate*` lands in its `Transform` via the shared
    // instantiation path, which is exactly how a USD author spins an
    // environment. Feed it to both components so the lighting and the visible
    // sky rotate together.
    // The vertical and the Sun orient a computed sky.
    let (rotation, intensity) = match sky {
        Some(sky) => (
            sky.rotation(),
            dome.intensity * crate::air_dome::TEXEL_LUMINANCE,
        ),
        None => (
            xform.map(|t| t.rotation()).unwrap_or(Quat::IDENTITY),
            dome.intensity,
        ),
    };

    // A new cubemap may have another face size, and Bevy sizes the filtered
    // maps when it derives them: drop them so they are derived again. Cameras
    // keep the maps they have until the new ones exist, so the sky does not
    // flash black.
    let complete = filtered.is_some() && done.is_some_and(|done| done.0 == cube.0.id());
    let new_source = !complete && source.is_none_or(|source| source.environment_map != cube.0);
    if complete {
        if source.is_some() {
            commands
                .entity(dome_entity)
                .remove::<GeneratedEnvironmentMapLight>();
        }
    } else if new_source
        || source.is_some_and(|source| source.intensity != intensity || source.rotation != rotation)
    {
        let mut owner = commands.entity(dome_entity);
        if new_source {
            owner.remove::<(EnvironmentMapLight, lunco_render::EnvironmentFiltered)>();
        }
        owner.try_insert(GeneratedEnvironmentMapLight {
            environment_map: cube.0.clone(),
            intensity,
            rotation,
            ..default()
        });
    }
    let light = filtered
        .filter(|_| !new_source)
        .map(|filtered| EnvironmentMapLight {
            intensity,
            rotation,
            ..filtered.clone()
        });
    let sky = dome.skybox.then(|| Skybox {
        image: Some(cube.0.clone()),
        brightness: intensity,
        rotation,
    });

    for (camera, has_sky, has_light) in &cameras {
        let mut view = commands.entity(camera);
        if let Some(light) = &light
            && !has_light.is_some_and(|has| same_environment(has, light))
        {
            view.try_insert((light.clone(), DomeBoundCamera));
        }
        match (&sky, has_sky) {
            (Some(sky), has) if !has.is_some_and(|has| same_sky(has, sky)) => {
                view.try_insert((sky.clone(), DomeBoundCamera));
            }
            (None, Some(_)) => {
                view.remove::<Skybox>();
            }
            _ => {}
        }
    }
}

fn same_environment(left: &EnvironmentMapLight, right: &EnvironmentMapLight) -> bool {
    left.diffuse_map == right.diffuse_map
        && left.specular_map == right.specular_map
        && left.intensity == right.intensity
        && left.rotation == right.rotation
        && left.affects_lightmapped_mesh_diffuse == right.affects_lightmapped_mesh_diffuse
}

fn same_sky(left: &Skybox, right: &Skybox) -> bool {
    left.image == right.image
        && left.brightness == right.brightness
        && left.rotation == right.rotation
}

/// A source equirect flattened to linear RGBA — the projection's input.
pub struct Equirect {
    width: u32,
    height: u32,
    texels: Vec<[f32; 4]>,
}

impl Equirect {
    /// Decode every texel to linear RGBA once. `None` if the format has no
    /// CPU-side reader (e.g. a compressed BCn texture).
    fn flatten(image: &Image) -> Option<Self> {
        let width = image.texture_descriptor.size.width;
        let height = image.texture_descriptor.size.height;
        let mut texels = Vec::with_capacity((width as usize) * (height as usize));
        for y in 0..height {
            for x in 0..width {
                let c: LinearRgba = image.get_color_at(x, y).ok()?.into();
                texels.push(c.to_f32_array());
            }
        }
        Some(Self {
            width,
            height,
            texels,
        })
    }

    /// Construct directly from linear texels (tests, and any future
    /// procedurally-generated sky).
    pub fn from_texels(width: u32, height: u32, texels: Vec<[f32; 4]>) -> Self {
        assert_eq!(texels.len(), (width as usize) * (height as usize));
        Self {
            width,
            height,
            texels,
        }
    }

    /// Bilinear sample. Wraps in longitude (the seam is continuous — a sky is a
    /// cylinder in `u`) and clamps in latitude (the poles are not).
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let fx = u * self.width as f32 - 0.5;
        let fy = v * self.height as f32 - 0.5;
        let x0 = fx.floor();
        let y0 = fy.floor();
        let tx = fx - x0;
        let ty = fy - y0;

        let wrap_x = |x: i64| x.rem_euclid(self.width as i64) as u32;
        let clamp_y = |y: i64| y.clamp(0, self.height as i64 - 1) as u32;

        let x0i = wrap_x(x0 as i64);
        let x1i = wrap_x(x0 as i64 + 1);
        let y0i = clamp_y(y0 as i64);
        let y1i = clamp_y(y0 as i64 + 1);

        let at = |x: u32, y: u32| self.texels[(y as usize) * (self.width as usize) + x as usize];
        let (a, b, c, d) = (at(x0i, y0i), at(x1i, y0i), at(x0i, y1i), at(x1i, y1i));

        let mut out = [0.0f32; 4];
        for i in 0..4 {
            let top = a[i] * (1.0 - tx) + b[i] * tx;
            let bot = c[i] * (1.0 - tx) + d[i] * tx;
            out[i] = top * (1.0 - ty) + bot * ty;
        }
        out
    }

    /// Sample along a world-space direction.
    ///
    /// USD orients a `DomeLight`'s latlong texture with its **centre at -Z** and
    /// **+Y up**, which is what this mapping reproduces: `u = 0.5` looks down
    /// -Z, `v = 0` is the +Y pole. An author who wants a different heading
    /// spins the prim (`xformOp:rotateY`) rather than editing the image.
    fn sample_dir(&self, d: Vec3) -> [f32; 4] {
        let u = 0.5 + d.x.atan2(-d.z) / core::f32::consts::TAU;
        let v = d.y.clamp(-1.0, 1.0).acos() / core::f32::consts::PI;
        self.sample(u, v)
    }
}

/// Direction through texel (`px`+`dx`, `py`+`dy`) on cubemap face `face`, using
/// wgpu's layer order: +X, -X, +Y, -Y, +Z, -Z. The sub-texel offsets are what
/// the supersampler perturbs.
pub(crate) fn face_dir_at(face: usize, px: u32, py: u32, size: u32, dx: f32, dy: f32) -> Vec3 {
    let a = 2.0 * (px as f32 + 0.5 + dx) / size as f32 - 1.0;
    let b = 2.0 * (py as f32 + 0.5 + dy) / size as f32 - 1.0;
    match face {
        0 => Vec3::new(1.0, -b, -a),
        1 => Vec3::new(-1.0, -b, a),
        2 => Vec3::new(a, 1.0, b),
        3 => Vec3::new(a, -1.0, -b),
        4 => Vec3::new(a, -b, 1.0),
        _ => Vec3::new(-a, -b, -1.0),
    }
    .normalize()
}

/// Direction through the centre of texel (`px`,`py`) on face `face`.
#[cfg(test)]
fn face_dir(face: usize, px: u32, py: u32, size: u32) -> Vec3 {
    face_dir_at(face, px, py, size, 0.0, 0.0)
}

/// Project an equirectangular image onto a cubemap.
///
/// 2×2 supersampled: a cube face magnifies the equator and *minifies* the poles
/// hard, and point-sampling that produces exactly the shimmering pole artefacts
/// HDRI skies are notorious for.
///
/// Output is `Rgba16Float` — the widest float format wgpu guarantees is
/// filterable, and IBL needs values well above 1.0 (a sun disc in an HDRI is
/// hundreds of nits; clamping it to LDR is what makes image-based lighting look
/// flat and grey).
pub fn equirect_to_cubemap(src: &Equirect, face_size: u32, tint: LinearRgba) -> Option<Image> {
    if face_size == 0 || !face_size.is_power_of_two() {
        return None;
    }
    let size = face_size;
    let tint = tint.to_f32_array();
    let mut data: Vec<u8> = Vec::with_capacity((size as usize).pow(2) * 6 * 4 * 2);

    const SS: [f32; 2] = [-0.25, 0.25];
    for face in 0..6 {
        for py in 0..size {
            for px in 0..size {
                let mut acc = [0.0f32; 4];
                for dy in SS {
                    for dx in SS {
                        // Nudge in texel space, then re-derive the direction —
                        // supersampling the *sphere*, not the flat image.
                        let s = src.sample_dir(face_dir_at(face, px, py, size, dx, dy));
                        for i in 0..4 {
                            acc[i] += s[i];
                        }
                    }
                }
                for i in 0..4 {
                    let v = acc[i] / 4.0 * tint[i];
                    data.extend_from_slice(&half::f16::from_f32(v).to_le_bytes());
                }
            }
        }
    }

    Some(cubemap_image(data, size))
}

/// A cubemap from `Rgba16Float` texels, face by face in wgpu's layer order.
pub(crate) fn cubemap_image(data: Vec<u8>, size: u32) -> Image {
    Image {
        texture_view_descriptor: Some(TextureViewDescriptor {
            dimension: Some(TextureViewDimension::Cube),
            ..default()
        }),
        ..Image::new(
            Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 6,
            },
            TextureDimension::D2,
            data,
            TextureFormat::Rgba16Float,
            RenderAssetUsages::RENDER_WORLD,
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // Valid input fixture for dome projection; shipped profile data stays in
    // the application Rhai policy.
    pub(crate) fn test_quality_settings() -> RenderingQualitySettings {
        let profile = RenderQualityProfile {
            directional_shadow_map_size: 1024,
            point_shadow_map_size: 512,
            directional_cascades: 2,
            shadow_filtering_quality: lunco_render::ShadowFilteringQuality::Hardware2x2,
            max_directional_shadow_casters: 1,
            max_point_shadow_casters: 1,
            max_spot_shadow_casters: 1,
            shadow_budget_bytes: 64 * 1024 * 1024,
            horizon_shadow_cache_sun_threshold_deg: 0.2,
            horizon_march_steps: 24,
            horizon_cache_samples_per_axis: 1,
            shadow_minimum_distance: 0.1,
            shadow_first_cascade_far_bound: 20.0,
            shadow_maximum_distance: 600.0,
            shadow_cascade_overlap: 0.1,
            shadow_depth_bias: 0.1,
            shadow_normal_bias: 4.0,
            camera_exposure_ev100: 16.0,
            render_failure_quiet_period_secs: 0.5,
            render_failure_give_up_after_secs: 5.0,
            editor_preview_illuminance: 128_000.0,
            local_light_default_range: 30.0,
            local_shadow_map_near_z: 0.2,
            dome_cubemap_face_size: 512,
            primitive_sphere_longitudes: 24,
            primitive_sphere_latitudes: 16,
            primitive_radial_segments: 32,
            primitive_capsule_longitudes: 16,
            primitive_capsule_latitudes: 8,
            terrain_mesh_cache_bytes: 256 * 1024 * 1024,
            terrain_derived_map_resolution: 512,
            terrain_derived_ao_directions: 4,
            terrain_derived_ao_steps: 4,
            terrain_derived_ao_radius_fraction: 0.1,
            terrain_derived_roughness_base: 0.6,
            terrain_derived_roughness_saturation_radians: 0.6,
            terrain_derived_texture_anisotropy: 1,
            terrain_regolith_detail_resolution: 256,
            terrain_rock_max_instances: 2_000,
            terrain_rock_mesh_buckets: 3,
            terrain_rock_mesh_cube_count: 2,
            terrain_rock_lod_start_distance: 1_500.0,
            terrain_rock_lod_fade_distance: 300.0,
            terrain_lod_tile_resolution: 33,
            terrain_lod_cinematic_resolution: 1025,
            terrain_lod_pixel_error: 4.0,
            terrain_lod_max_depth: 6,
            terrain_lod_probe_resolution: 5,
            terrain_lod_bakes_per_frame: 8,
            terrain_lod_max_inflight_bakes: 16,
            terrain_lod_tile_budget: 256,
            terrain_lod_cover_edits_per_frame: 16,
            terrain_lod_hysteresis_ratio: 1.2,
            terrain_lod_morph_start_ratio: 0.45,
            nurbs_surface_samples_per_control_span: 3,
            nurbs_surface_minimum_subdivisions: 6,
            nurbs_surface_maximum_subdivisions: 64,
            nurbs_trim_curve_samples: 12,
            nurbs_trim_minimum_subdivisions: 8,
            nurbs_trim_maximum_subdivisions: 48,
            curve_samples_per_segment: 4,
            curve_radial_segments: 6,
            ..Default::default()
        };
        let mut settings = RenderingQualitySettings::default();
        settings.apply_profile(profile);
        settings
    }

    #[test]
    fn malformed_textured_dome_format_is_not_treated_as_automatic() {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source(
            "dome.usda",
            r#"#usda 1.0
def DomeLight "Dome"
{
    float inputs:texture:format = 1.0
}
"#,
        );
        let stage = lunco_usd_bevy_stage::canonical::CanonicalStage::from_recipe(&recipe)
            .expect("build dome");
        let path = openusd::sdf::Path::new("/Dome").unwrap();
        assert!(read_dome_format(&stage.view(), &path).is_err());
    }

    /// An equirect that encodes its own direction: red = +X-ness, green =
    /// +Y-ness, blue = +Z-ness, each remapped to 0..1. Projecting it and
    /// reading a face back tells us whether the two direction conventions
    /// (`face_dir` and `sample_dir`) actually agree — the bug that silently
    /// mirrors or rolls a sky.
    fn direction_probe(width: u32, height: u32) -> Equirect {
        let mut texels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let u = (x as f32 + 0.5) / width as f32;
                let v = (y as f32 + 0.5) / height as f32;
                // Inverse of `sample_dir`.
                let phi = (u - 0.5) * core::f32::consts::TAU;
                let theta = v * core::f32::consts::PI;
                let d = Vec3::new(
                    theta.sin() * phi.sin(),
                    theta.cos(),
                    -theta.sin() * phi.cos(),
                );
                texels.push([d.x * 0.5 + 0.5, d.y * 0.5 + 0.5, d.z * 0.5 + 0.5, 1.0]);
            }
        }
        Equirect::from_texels(width, height, texels)
    }

    /// Round-trip: the colour a face texel receives must decode back to that
    /// texel's own direction. This is the whole correctness argument for the
    /// projection — orientation, handedness, and pole placement in one assert.
    #[test]
    fn projection_preserves_direction() {
        let src = direction_probe(256, 128);
        let size = 16u32;
        let img = equirect_to_cubemap(&src, size, LinearRgba::WHITE).expect("valid face size");

        assert_eq!(img.texture_descriptor.size.depth_or_array_layers, 6);
        assert_eq!(img.texture_descriptor.size.width, size);

        let data = img.data.as_ref().expect("cubemap has CPU data");
        let read = |face: usize, px: u32, py: u32, ch: usize| -> f32 {
            let texel =
                (face * (size * size) as usize) + (py as usize) * (size as usize) + px as usize;
            let off = (texel * 4 + ch) * 2;
            half::f16::from_le_bytes([data[off], data[off + 1]]).to_f32()
        };

        for face in 0..6 {
            for py in [0u32, size / 2, size - 1] {
                for px in [0u32, size / 2, size - 1] {
                    let expect = face_dir(face, px, py, size);
                    let got = Vec3::new(
                        read(face, px, py, 0) * 2.0 - 1.0,
                        read(face, px, py, 1) * 2.0 - 1.0,
                        read(face, px, py, 2) * 2.0 - 1.0,
                    );
                    // Supersampling averages 4 nearby directions, so the
                    // recovered vector is slightly shortened, not rotated —
                    // compare angle, and keep the tolerance loose enough to
                    // survive f16 quantisation at a 16² face.
                    let cos = got.normalize().dot(expect);
                    assert!(
                        cos > 0.99,
                        "face {face} texel ({px},{py}): expected {expect:?}, got {got:?} (cos {cos})",
                    );
                }
            }
        }
    }

    /// HDRI values above 1.0 are the entire point — they must survive to the
    /// cubemap, not get clamped to LDR on the way through.
    #[test]
    fn preserves_hdr_range() {
        let src = Equirect::from_texels(4, 2, vec![[50.0, 25.0, 10.0, 1.0]; 8]);
        let img = equirect_to_cubemap(&src, 4, LinearRgba::WHITE).expect("valid face size");
        let data = img.data.as_ref().unwrap();
        let r = half::f16::from_le_bytes([data[0], data[1]]).to_f32();
        assert!((r - 50.0).abs() < 0.1, "expected ~50.0, got {r}");
    }

    /// `inputs:color` is a multiplier on the image.
    #[test]
    fn tint_multiplies_image() {
        let src = Equirect::from_texels(4, 2, vec![[1.0, 1.0, 1.0, 1.0]; 8]);
        let img =
            equirect_to_cubemap(&src, 4, LinearRgba::rgb(0.5, 0.25, 0.0)).expect("valid face size");
        let data = img.data.as_ref().unwrap();
        let px = |ch: usize| half::f16::from_le_bytes([data[ch * 2], data[ch * 2 + 1]]).to_f32();
        assert!((px(0) - 0.5).abs() < 0.01);
        assert!((px(1) - 0.25).abs() < 0.01);
        assert!(px(2).abs() < 0.01);
    }

    /// The projection API rejects invalid sizes too, so callers cannot bypass
    /// the USD reader and silently request a different allocation.
    #[test]
    fn projection_rejects_invalid_face_sizes() {
        let src = Equirect::from_texels(4, 2, vec![[1.0; 4]; 8]);
        assert!(equirect_to_cubemap(&src, 0, LinearRgba::WHITE).is_none());
        assert!(equirect_to_cubemap(&src, 100, LinearRgba::WHITE).is_none());
    }

    #[test]
    fn multiple_textured_domes_are_not_selected_by_iteration_order() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>();
        let cube = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let dome = || UsdDomeEnvironment {
            picture: DomePicture::Image {
                texture: "textures/sky.exr".into(),
                format: DomeFormat::LatLong,
            },
            intensity: 1.0,
            tint: LinearRgba::WHITE,
            face_size: 1,
            skybox: true,
        };
        app.world_mut().spawn((dome(), DomeCubemap(cube.clone())));
        app.world_mut().spawn((dome(), DomeCubemap(cube)));
        let camera = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                SceneCamera::default(),
                DomeBoundCamera,
                Skybox::default(),
                GeneratedEnvironmentMapLight::default(),
            ))
            .id();
        app.add_systems(Update, bind_dome_to_cameras);
        app.update();

        let world = app.world();
        assert!(world.get::<Skybox>(camera).is_none());
        assert!(world.get::<GeneratedEnvironmentMapLight>(camera).is_none());
        assert!(world.get::<DomeBoundCamera>(camera).is_none());
    }

    #[test]
    fn every_camera_refers_to_one_filtered_environment() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>();
        let mut image = || {
            app.world_mut()
                .resource_mut::<Assets<Image>>()
                .add(Image::default())
        };
        let (cube, diffuse, specular) = (image(), image(), image());
        let dome = app
            .world_mut()
            .spawn((
                UsdDomeEnvironment {
                    picture: DomePicture::Image {
                        texture: "textures/sky.exr".into(),
                        format: DomeFormat::LatLong,
                    },
                    intensity: 3.0,
                    tint: LinearRgba::WHITE,
                    face_size: 1,
                    skybox: true,
                },
                DomeCubemap(cube.clone()),
            ))
            .id();
        let mut cameras: Vec<Entity> = (0..2)
            .map(|_| {
                app.world_mut()
                    .spawn((Camera3d::default(), SceneCamera::default()))
                    .id()
            })
            .collect();
        // A picture in the picture or another view of a take
        cameras.push(
            app.world_mut()
                .spawn((
                    Camera3d::default(),
                    CameraFeedCamera(SceneCamera::default()),
                ))
                .id(),
        );
        app.add_systems(Update, bind_dome_to_cameras);
        app.update();

        // The dome asks for the filtering; no camera does, because each request
        // is filtered and stored on its own.
        let world = app.world();
        let source = world
            .get::<GeneratedEnvironmentMapLight>(dome)
            .expect("the dome owns the generated environment");
        assert_eq!(source.environment_map, cube);
        for &camera in &cameras {
            assert!(world.get::<GeneratedEnvironmentMapLight>(camera).is_none());
            assert!(world.get::<EnvironmentMapLight>(camera).is_none());
            assert_eq!(
                world.get::<Skybox>(camera).unwrap().image,
                Some(cube.clone())
            );
        }

        // Bevy derives the filtered maps beside the request; stand in for it.
        app.world_mut()
            .entity_mut(dome)
            .insert(EnvironmentMapLight {
                diffuse_map: diffuse.clone(),
                specular_map: specular.clone(),
                ..default()
            });
        app.update();
        let world = app.world();
        for &camera in &cameras {
            let light = world
                .get::<EnvironmentMapLight>(camera)
                .expect("the camera is lit by the dome");
            assert_eq!(light.diffuse_map, diffuse);
            assert_eq!(light.specular_map, specular);
            assert_eq!(light.intensity, 3.0);
            assert!(world.get::<GeneratedEnvironmentMapLight>(camera).is_none());
        }

        // The renderer reports the maps complete: the dome stops asking for
        // them and the cameras keep them.
        app.world_mut()
            .entity_mut(dome)
            .insert(lunco_render::EnvironmentFiltered(cube.id()));
        app.update();
        app.update();
        let world = app.world();
        assert!(world.get::<GeneratedEnvironmentMapLight>(dome).is_none());
        assert_eq!(
            world.get::<EnvironmentMapLight>(dome).unwrap().specular_map,
            specular
        );
        assert_eq!(
            world
                .get::<EnvironmentMapLight>(cameras[0])
                .unwrap()
                .specular_map,
            specular
        );

        // A new cubemap has the filtered maps derived again; the cameras keep
        // the ones they have until then.
        let next = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        app.world_mut()
            .entity_mut(dome)
            .insert(DomeCubemap(next.clone()));
        app.update();
        let world = app.world();
        assert!(world.get::<EnvironmentMapLight>(dome).is_none());
        assert_eq!(
            world
                .get::<GeneratedEnvironmentMapLight>(dome)
                .unwrap()
                .environment_map,
            next
        );
        assert_eq!(
            world
                .get::<EnvironmentMapLight>(cameras[0])
                .unwrap()
                .specular_map,
            specular
        );
        assert_eq!(world.get::<Skybox>(cameras[0]).unwrap().image, Some(next));
    }

    #[test]
    fn graphics_quality_updates_dome_resolution_without_rewriting_photometry() {
        let mut app = App::new();
        app.insert_resource(test_quality_settings());
        app.insert_resource(bevy::light::GlobalAmbientLight {
            brightness: 2_000.0,
            ..default()
        });
        app.add_systems(Update, apply_graphics_dome_quality);

        let default_dome = app
            .world_mut()
            .spawn(UsdDomeEnvironment {
                picture: DomePicture::Image {
                    texture: "textures/sky.exr".into(),
                    format: DomeFormat::LatLong,
                },
                intensity: 2_000.0,
                tint: LinearRgba::WHITE,
                face_size: 1024,
                skybox: true,
            })
            .id();
        let authored_dome = app
            .world_mut()
            .spawn(UsdDomeEnvironment {
                picture: DomePicture::Image {
                    texture: "textures/sky.exr".into(),
                    format: DomeFormat::LatLong,
                },
                intensity: 23.0,
                tint: LinearRgba::WHITE,
                face_size: 1024,
                skybox: true,
            })
            .id();
        let ambient_dome = app
            .world_mut()
            .spawn(crate::light::UsdDomeAmbient { value: 2_000.0 })
            .id();

        app.update();
        app.world_mut()
            .resource_mut::<RenderingQualitySettings>()
            .dome_cubemap_face_size = 2048;
        app.update();

        let default_dome_state = app.world().get::<UsdDomeEnvironment>(default_dome).unwrap();
        assert_eq!(default_dome_state.intensity, 2_000.0);
        assert_eq!(default_dome_state.face_size, 2048);
        assert!(app.world().get::<DomeDirty>(default_dome).is_some());
        let authored_dome_state = app
            .world()
            .get::<UsdDomeEnvironment>(authored_dome)
            .unwrap();
        assert_eq!(authored_dome_state.intensity, 23.0);
        assert_eq!(authored_dome_state.face_size, 2048);
        assert_eq!(
            app.world()
                .get::<crate::light::UsdDomeAmbient>(ambient_dome)
                .unwrap()
                .value,
            2_000.0
        );
        assert_eq!(
            app.world()
                .resource::<bevy::light::GlobalAmbientLight>()
                .brightness,
            2_000.0
        );
    }
}
