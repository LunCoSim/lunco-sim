//! The sky of a site with air.
//!
//! The scene's site names a body, the body registry gives its air, and the site may
//! state what is different there (`lunco_celestial::air::SiteAir`). A flat scene, which
//! lies on no body, names the one whose air it has. A scene with air
//! has this sky without any light or volume of its own. The projection keeps one
//! entity for it. [`lunco_environment::air`] gives what the height of the active
//! camera and the elevation of the scene's Sun see, and the renderer draws cubemaps of
//! it ([`SkyDrawings`]). They go the same way as the cubemap of an image dome:
//! background, filtered light and the environment that the path tracer samples. Both
//! renderers therefore show and use one picture.
//!
//! A `DomeLight` with a texture takes the place of the picture. The air stays: it
//! dims the Sun and lies between the camera and what it sees.
//!
//! # Axes
//!
//! The picture has X toward the Sun's azimuth and Y along the local vertical, so
//! it depends on the height and the Sun's elevation only. The rotation that
//! binds it to a camera carries the exact vertical and azimuth in every frame.
//!
//! # Updates
//!
//! Height and elevation enter in steps. Those of the background are too small to be
//! seen: a fiftieth of a degree in the dip of the horizon and a hundredth in the Sun's
//! elevation. The light of the sky is filtered from a small picture of its own with
//! steps five times as large, which change the light by about 1 %. A new picture is
//! made only when a step or an authored value changes: its table on the async pool and
//! its texels on the card. The cameras keep the last one until the next exists. The
//! steps are functions of the present state alone, so the same moment gives the same
//! picture in a window and in a recording; the recorder waits for
//! [`SkyProjection::is_settled`].
//!
//! # Haze
//!
//! The sky's entity carries the [`SunlitAir`] of the present picture. A
//! renderer that draws the air in front of distant objects reads it, so its haze
//! and the sky have one light.
//!
//! # Units
//!
//! The Sun's `DistantLight` states the illuminance outside the air. The sky
//! gives luminance in cd/m² from it, and the light of the Sun itself is dimmed
//! and reddened by the same air. The drawn disc of the Sun is limited to
//! [`SUN_DISC_LUMINANCE`]: the `DistantLight` is the light of the disc.

use crate::dome::{DomeBoundCamera, DomeCubemap, DomeLightCubemap, UsdDomeEnvironment};
use bevy::asset::RenderAssetUsages;
use bevy::ecs::{lifecycle::HookContext, system::SystemParam, world::DeferredWorld};
use bevy::image::Image;
use bevy::light::{EnvironmentMapLight, GeneratedEnvironmentMapLight, Skybox};
use bevy::math::{DMat3, DQuat, DVec3};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use lunco_celestial::air::{Air, AirError, SiteAir};
use lunco_celestial::{BodyDescriptor, CelestialBodyRegistry, Geodetic, GeodeticAnchor};
use lunco_core::{RuntimeDiagnostic, RuntimeDiagnostics, SceneOwned, SunAngularDiameter};
use lunco_environment::air::{AirTables, SkyView, SunThroughAir, SunlitAir, sky_direction};
use lunco_environment::sky::{SkyProblem, SkyReading, SkyState};
use lunco_environment::sky_picture::{PictureOf, SkyDrawing, SkyDrawings, SkyPicture};
use lunco_environment::{SunRenderState, solar::MountedDirectionalLights};
use lunco_render::{EnvironmentFiltered, RenderingQualitySettings, SceneCamera};
use lunco_usd_bevy_scene::UsdPrimPath;
use std::sync::Arc;
use wgpu_types::{
    Extent3d, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor,
    TextureViewDimension,
};

/// Largest cubemap face. The air has no finer detail than a tenth of a degree.
const MAX_FACE_SIZE: u32 = 1024;
/// Largest face of the cubemap that the light of the sky is filtered from. A texel
/// is a third of a degree, which a perfect mirror shows and other surfaces do not. The
/// card filters it each time the sky changes, in a time that grows with the texels.
const MAX_LIGHT_FACE_SIZE: u32 = 256;
/// Luminance in cd/m² of a texel with the value 1. It keeps the glow around the
/// Sun inside the range of a half float.
pub(crate) const TEXEL_LUMINANCE: f32 = 8.0;
/// Largest luminance of the drawn Sun, cd/m². It is white at a daylight exposure
/// and adds about 4 lux to the light of the scene.
pub const SUN_DISC_LUMINANCE: f64 = 60_000.0;

/// Steps of the light of the sky.
const DIP_STEP_DEG: f64 = 0.1;
const ELEVATION_STEP_DEG: f64 = 0.05;
/// The background follows in finer steps: a quarter of a texel.
const BACKGROUND_REFINEMENT: f64 = 5.0;
/// The light of the Sun is one table lookup, so it follows in finer steps.
const SUN_LIGHT_REFINEMENT: f64 = 10.0;
/// The illuminance follows the distance to the Sun; its steps are 0.5 %.
const ILLUMINANCE_STEP: f64 = 0.005;
/// Eye height of the lowest step, metres.
const GROUND_EYE_HEIGHT_M: f64 = 2.0;
/// Step of the components of the star axes: a tenth of a degree.
const STAR_AXIS_STEP: f64 = 0.1 * core::f64::consts::PI / 180.0;

/// The two pictures of a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SkyRequest {
    background: SkyInputs,
    light: SkyInputs,
}

/// Everything that a picture of the sky depends on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SkyInputs {
    air: Air,
    body: i32,
    ground_radius_m: f64,
    sun_angular_radius_rad: f64,
    height_m: f64,
    sun_elevation_rad: f64,
    /// Illuminance of the Sun outside the air.
    illuminance: DVec3,
    face_size: u32,
    stars: Option<StarAxes>,
}

impl SkyInputs {
    fn fits(&self, tables: &AirTables) -> bool {
        *tables.air() == self.air
            && tables.ground_radius_m() == self.ground_radius_m
            && tables.sun_angular_radius_rad() == self.sun_angular_radius_rad
    }

    fn tables(&self) -> Result<AirTables, AirError> {
        AirTables::new(self.air, self.ground_radius_m, self.sun_angular_radius_rad)
    }
}

/// The X and Y axes of the picture in the frame of the stars, in equal steps.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StarAxes {
    x: [i32; 3],
    y: [i32; 3],
    /// Brightness of the stars per channel, relative to the photometric one.
    gain: DVec3,
}

impl StarAxes {
    /// `step` is that of the components.
    fn new(x: DVec3, y: DVec3, gain: DVec3, step: f64) -> Self {
        let steps = |v: DVec3| (v / step).round().to_array().map(|c| c as i32);
        Self {
            x: steps(x),
            y: steps(y),
            gain,
        }
    }

    /// Rotation from the frame of the stars to the axes of the picture.
    fn to_sky(self) -> DMat3 {
        let axis = |steps: [i32; 3]| DVec3::from_array(steps.map(f64::from));
        let x = axis(self.x).normalize();
        let y = axis(self.y).reject_from_normalized(x).normalize();
        DMat3::from_cols(x, y, x.cross(y)).transpose()
    }
}

/// Height above the datum of the step that a camera is in. The steps are equal in
/// the dip of the horizon, which is what a change of height shows first.
fn stepped_height(height_m: f64, ground_radius_m: f64, step_deg: f64) -> f64 {
    let dip = (ground_radius_m / (ground_radius_m + height_m.max(0.0)))
        .acos()
        .to_degrees();
    let last = (90.0 / step_deg).ceil() - 1.0;
    let step = (dip / step_deg).round().min(last);
    if step == 0.0 {
        GROUND_EYE_HEIGHT_M
    } else {
        ground_radius_m * (1.0 / (step * step_deg).to_radians().cos() - 1.0)
    }
}

fn stepped(value: f64, step: f64) -> f64 {
    (value / step).round() * step
}

/// The sky of the scene's site: the one that the cameras show and the one that is
/// being made. Its [`SunlitAir`] goes with it.
#[derive(Component, Default)]
#[component(on_remove = retire_sunlit_air)]
pub struct SkyProjection {
    wanted: Option<SkyRequest>,
    held: Option<SkyRequest>,
    /// The pictures of `held` that the renderer draws at present.
    drawing: Option<NextPictures>,
    backgrounds: Targets,
    lights: Targets,
    /// Cubemap that the light of the sky is filtered from.
    light: Option<AssetId<Image>>,
    /// The filtered light exists on the card.
    filtered: bool,
    reading: Option<SkyReading>,
    tables: Option<Arc<AirTables>>,
    task: Option<(SkyRequest, Task<Result<SkyBake, AirError>>)>,
    /// A request that describes no sky.
    refused: Option<(SkyRequest, AirError)>,
    rotation: Quat,
    judged: bool,
}

/// Cubemaps that take the place of the present ones when they are drawn.
struct NextPictures {
    drawings: SkyDrawings,
    background: Handle<Image>,
    light: Option<Handle<Image>>,
}

/// Two cubemaps in turn: the cameras show one while the renderer draws the other,
/// and what reads them sees a new one each time.
#[derive(Default)]
struct Targets {
    images: [Option<(u32, Handle<Image>)>; 2],
    next: usize,
}

impl Targets {
    fn take(&mut self, face_size: u32, images: &mut Assets<Image>) -> Handle<Image> {
        let slot = &mut self.images[self.next];
        self.next = 1 - self.next;
        match slot {
            Some((size, image)) if *size == face_size => image.clone(),
            _ => {
                let image = images.add(target_cubemap(face_size));
                *slot = Some((face_size, image.clone()));
                image
            }
        }
    }
}

/// A cubemap for the renderer to draw into.
fn target_cubemap(face_size: u32) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: face_size,
            height: face_size,
            depth_or_array_layers: 6,
        },
        TextureDimension::D2,
        TextureFormat::Rgba16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::Cube),
        ..default()
    });
    image
}

fn retire_sunlit_air(mut world: DeferredWorld, context: HookContext) {
    world
        .commands()
        .entity(context.entity)
        .try_remove::<SunlitAir>();
}

impl SkyProjection {
    /// The cameras show the sky of the present moment, or the scene has none.
    pub fn is_settled(&self) -> bool {
        self.judged
            && self.wanted == self.held
            && (self.held.is_none() || (self.drawing.is_none() && self.filtered))
    }

    /// The air of the picture that the cameras show, around the camera of now.
    fn sunlit_air(&self, seen: &Observation) -> Option<SunlitAir> {
        let held = self.held?.background;
        let tables = self.tables.as_ref().filter(|tables| held.fits(tables))?;
        let zenith_angle = core::f64::consts::FRAC_PI_2 - held.sun_elevation_rad;
        Some(SunlitAir {
            tables: tables.clone(),
            solar_illuminance: held.illuminance,
            eye: seen.eye,
            eye_height_m: seen.eye_height_m,
            up: self.rotation * Vec3::Y,
            toward_sun: self.rotation * sky_direction(zenith_angle, 0.0).as_vec3(),
        })
    }

    /// Rotation from the axes of the picture to the render world.
    pub(crate) fn rotation(&self) -> Quat {
        self.rotation
    }
}

struct SkyBake {
    background: SkyPicture,
    /// `None` when the light stays as it is.
    light: Option<SkyPicture>,
    tables: Arc<AirTables>,
    reading: SkyReading,
}

/// What the pictures of a request show. `lit` is what the present light is for.
async fn bake(
    request: SkyRequest,
    tables: Option<Arc<AirTables>>,
    lit: Option<SkyInputs>,
) -> Result<SkyBake, AirError> {
    let inputs = request.background;
    let tables = match tables {
        Some(tables) if inputs.fits(&tables) => tables,
        _ => Arc::new(inputs.tables()?),
    };
    let light = (lit != Some(request.light)).then(|| {
        let tables = tables.clone();
        AsyncComputeTaskPool::get().spawn(async move { picture(&request.light, &tables).0 })
    });
    let (background, view) = picture(&inputs, &tables);
    let (height, sun) = (inputs.height_m, inputs.sun_elevation_rad);
    let reading = SkyReading {
        body: inputs.body,
        height_m: height,
        sun_elevation_deg: sun.to_degrees(),
        sun_fraction: tables.sunlight(height, sun),
        zenith: view.radiance(DVec3::Y) * inputs.illuminance,
        horizon: view.radiance(sky_direction(
            view.horizon_rad() - 1f64.to_radians(),
            core::f64::consts::FRAC_PI_2,
        )) * inputs.illuminance,
        sky_illuminance: tables.sky_illuminance(height, sun) * inputs.illuminance,
        stars: inputs.stars.is_some(),
    };
    Ok(SkyBake {
        background,
        light: match light {
            Some(light) => Some(light.await),
            None => None,
        },
        tables,
        reading,
    })
}

fn picture(inputs: &SkyInputs, tables: &AirTables) -> (SkyPicture, SkyView) {
    let view = SkyView::new(tables, inputs.height_m, inputs.sun_elevation_rad);
    let of = PictureOf {
        face_size: inputs.face_size,
        height_m: inputs.height_m,
        sun_elevation_rad: inputs.sun_elevation_rad,
        illuminance: inputs.illuminance,
        texel_luminance: f64::from(TEXEL_LUMINANCE),
        sun_disc_luminance: SUN_DISC_LUMINANCE,
    };
    let stars = stars_above(inputs, tables, view.horizon_rad());
    (SkyPicture::new(of, tables, &view, stars), view)
}

fn zenith_angle(direction: DVec3) -> f64 {
    direction.y.clamp(-1.0, 1.0).acos()
}

// ── Stars ────────────────────────────────────────────────────────────────────

/// Faintest star of the field: the limit of the naked eye.
const FAINTEST_MAGNITUDE: f64 = 6.0;
/// Illuminance of a star of magnitude 0 outside the air, lux.
const MAGNITUDE_ZERO_LUX: f64 = 2.54e-6;

/// Magnitude of the `rank`-th brightest star, from 1. The whole sky has about
/// `4.9 * 10^(m / 2)` stars down to magnitude `m`: 49 to 2, 490 to 4, 4900 to 6
/// (star counts of Allen's Astrophysical Quantities).
fn star_magnitude(rank: u32) -> f64 {
    2.0 * (f64::from(rank) / 4.9).log10()
}

/// Direction of a star in the frame of the stars. The field has the brightness
/// distribution of the real sky and no constellations.
fn star_direction(rank: u32) -> DVec3 {
    // SplitMix64: a fixed sequence, equal on every machine.
    let unit = |stream: u64| {
        let mut z = (u64::from(rank) * 2 + stream).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    };
    let y = 2.0 * unit(0) - 1.0;
    let across = (1.0 - y * y).sqrt();
    let (sine, cosine) = (core::f64::consts::TAU * unit(1)).sin_cos();
    DVec3::new(across * cosine, y, across * sine)
}

fn star_lux(rank: u32) -> f64 {
    MAGNITUDE_ZERO_LUX * 10f64.powf(-0.4 * star_magnitude(rank))
}

/// Luminance of the brightest star when its light fills one texel.
fn brightest_star_luminance(face_size: u32) -> f64 {
    star_lux(1) / (2.0 / f64::from(face_size)).powi(2)
}

/// Directions in the axes of the picture and illuminances at the camera, in lux.
fn stars_above(inputs: &SkyInputs, tables: &AirTables, horizon_rad: f64) -> Vec<(DVec3, DVec3)> {
    let Some(axes) = inputs.stars else {
        return Vec::new();
    };
    let to_sky = axes.to_sky();
    (1..)
        .take_while(|rank| star_magnitude(*rank) <= FAINTEST_MAGNITUDE)
        .map(|rank| (rank, to_sky * star_direction(rank)))
        .filter(|(_, direction)| zenith_angle(*direction) < horizon_rad)
        .map(|(rank, direction)| {
            let passed = tables.transmittance(inputs.height_m, direction.y);
            (direction, star_lux(rank) * axes.gain * passed)
        })
        .collect()
}

// ── The scene ────────────────────────────────────────────────────────────────

/// Facts of the scene that decide its sky.
#[derive(SystemParam)]
pub struct SkyScene<'w, 's> {
    sites: Query<
        'w,
        's,
        (
            &'static SiteAir,
            Option<&'static GeodeticAnchor>,
            &'static GlobalTransform,
            Option<&'static UsdPrimPath>,
        ),
    >,
    bodies: Option<Res<'w, CelestialBodyRegistry>>,
    cameras: Query<
        'w,
        's,
        (Entity, &'static Camera, &'static GlobalTransform),
        (With<Camera3d>, With<SceneCamera>),
    >,
    lights: MountedDirectionalLights<'w, 's>,
    sun: Option<Res<'w, SunRenderState>>,
    time: Option<Res<'w, lunco_time::CelestialTime>>,
    quality: Option<Res<'w, RenderingQualitySettings>>,
}

/// The place of the scene on a body with air.
struct Site<'a> {
    /// `None` for a flat scene, whose origin is at the datum with Y up.
    geodetic: Option<&'a Geodetic>,
    frame: &'a GlobalTransform,
    body: &'a BodyDescriptor,
    air: Air,
    star_gain: f64,
}

impl SkyScene<'_, '_> {
    /// `Ok(None)` when the scene has no air.
    fn site(&self) -> Result<Option<Site<'_>>, SkyProblem> {
        let mut sites = self.sites.iter();
        let Some((stated, anchor, frame, _)) = sites.next() else {
            return Ok(None);
        };
        let others = sites.count();
        if others > 0 {
            return Err(SkyProblem::SeveralSites(others + 1));
        }
        if !stated.enabled {
            return Ok(None);
        }
        let id = match (anchor.map(|anchor| anchor.body), stated.body) {
            (Some(id), None) | (None, Some(id)) => id,
            (Some(site), Some(stated)) => return Err(SkyProblem::TwoBodies { site, stated }),
            (None, None) => return Err(SkyProblem::NoBody),
        };
        let body = self
            .bodies
            .as_deref()
            .and_then(|bodies| bodies.get(id))
            .ok_or(SkyProblem::UnknownBody(id))?;
        Ok(stated
            .air_of(body.air.as_ref())
            .map_err(SkyProblem::InvalidAir)?
            .map(|air| Site {
                geodetic: anchor.map(|anchor| &anchor.geodetic),
                frame,
                body,
                air,
                star_gain: stated.star_gain,
            }))
    }

    /// The prim that a problem of the sky is about.
    fn subject(&self) -> String {
        self.sites
            .iter()
            .find_map(|(.., prim)| prim.map(|prim| prim.path.clone()))
            .unwrap_or_default()
    }
}

/// The Sun's light as its `DistantLight` states it.
#[derive(Clone, Copy)]
struct SunLight {
    entity: Entity,
    colour: LinearRgba,
    illuminance_lux: f32,
    angular_radius_rad: f64,
}

type SunQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut DirectionalLight,
        Option<&'static SunAngularDiameter>,
        Option<&'static SunThroughAir>,
    ),
>;

struct Observation {
    request: SkyRequest,
    rotation: Quat,
    /// The camera in the render world, and its height above the datum.
    eye: Vec3,
    eye_height_m: f64,
    sun: SunLight,
    /// Height and Sun elevation in the finer steps of the direct light.
    sun_light_height_m: f64,
    sun_light_elevation_rad: f64,
}

/// Judge the scene. `Ok(None)` means that no camera shows it yet, or that the
/// Graphics settings are not known yet.
fn observe(
    scene: &SkyScene,
    suns: &SunQuery,
    site: &Site,
    tables: Option<&AirTables>,
) -> Result<Option<Observation>, SkyProblem> {
    let Site {
        geodetic,
        frame,
        body,
        ..
    } = *site;
    let sun_entity = scene.lights.sun().map_err(SkyProblem::NoSun)?;
    let (_, light, diameter, through) = suns
        .get(sun_entity)
        .map_err(|_| SkyProblem::NoSun("its light is not projected"))?;
    let diameter_deg = lunco_environment::horizon::authored_angular_diameter_deg(diameter)
        .ok_or(SkyProblem::NoSun("its angular diameter is not valid"))?;
    let sun = SunLight {
        entity: sun_entity,
        colour: through
            .filter(|through| through.applied == light.color)
            .map_or_else(|| light.color.to_linear(), |through| through.outside),
        illuminance_lux: light.illuminance,
        angular_radius_rad: f64::from(diameter_deg).to_radians() / 2.0,
    };
    let toward_sun = scene
        .sun
        .as_deref()
        .and_then(|sun| sun.direction_to_sun_world)
        .ok_or(SkyProblem::NoSun("its direction is not resolved"))?;

    // The camera that draws first is the one of the main view.
    let Some((_, _, camera)) = scene
        .cameras
        .iter()
        .filter(|(_, camera, _)| camera.is_active)
        .min_by_key(|(entity, camera, _)| (camera.order, *entity))
    else {
        return Ok(None);
    };
    let Some(quality) = scene
        .quality
        .as_deref()
        .filter(|settings| settings.is_profile_initialized())
        .and_then(|settings| settings.validated_profile().ok())
    else {
        return Ok(None);
    };

    // Render transforms are relative to the camera's cell, so their `f32` error
    // is far below a step of the sky. The body's radius enters in `f64`.
    let to_site = frame.rotation().as_dquat().normalize().inverse();
    let from_origin = to_site * (camera.translation() - frame.translation()).as_dvec3();
    let from_centre =
        from_origin + DVec3::Y * (body.radius_m + geodetic.map_or(0.0, |site| site.height_m));
    let height = from_centre.length() - body.radius_m;
    let up = from_centre.normalize();
    let sun_direction = (to_site * toward_sun.as_dvec3()).normalize();
    let elevation = up.dot(sun_direction).clamp(-1.0, 1.0).asin().to_degrees();
    let x = sun_direction
        .reject_from_normalized(up)
        .try_normalize()
        .unwrap_or_else(|| up.any_orthonormal_vector());

    let sun_illuminance = f64::from(sun.illuminance_lux);
    let illuminance = if sun_illuminance > 0.0 {
        stepped(sun_illuminance.ln(), ILLUMINANCE_STEP).exp()
    } else {
        0.0
    };
    let colour = DVec3::from_array(sun.colour.to_f32_array_no_alpha().map(f64::from));
    let face_size = quality.dome_cubemap_face_size.min(MAX_FACE_SIZE);
    let inputs = |refinement: f64, face_size: u32| SkyInputs {
        air: site.air,
        body: body.ephemeris_id,
        ground_radius_m: body.radius_m,
        sun_angular_radius_rad: sun.angular_radius_rad,
        height_m: stepped_height(height, body.radius_m, DIP_STEP_DEG / refinement),
        sun_elevation_rad: stepped(elevation, ELEVATION_STEP_DEG / refinement).to_radians(),
        illuminance: illuminance * colour,
        face_size,
        stars: None,
    };
    let mut request = SkyRequest {
        background: inputs(BACKGROUND_REFINEMENT, face_size),
        light: inputs(1.0, face_size.min(MAX_LIGHT_FACE_SIZE)),
    };
    // A sky a hundred times brighter than the brightest star hides all of them.
    let dark = tables.is_some_and(|tables| {
        let zenith = (tables
            .zenith_radiance(request.light.height_m, request.light.sun_elevation_rad)
            * request.light.illuminance)
            .max_element();
        zenith < 100.0 * site.star_gain * brightest_star_luminance(face_size)
    });
    if let Some(time) = scene.time.as_deref().filter(|_| dark) {
        // The stars of a flat scene stand still over it.
        let to_stars = geodetic.map_or(DQuat::IDENTITY, |site| {
            lunco_celestial::geo::body_rotation(body, time.epoch_jd)
                * lunco_celestial::geo::LocalTangentFrame::body_fixed(site, body.radius_m)
                    .scene_to_frame_rotation()
        });
        let axes = |refinement: f64| {
            StarAxes::new(
                to_stars * x,
                to_stars * up,
                DVec3::splat(site.star_gain),
                STAR_AXIS_STEP / refinement,
            )
        };
        request.background.stars = Some(axes(BACKGROUND_REFINEMENT));
        request.light.stars = Some(axes(1.0));
    }
    let to_world = frame.rotation().as_dquat().normalize();
    let axes = DMat3::from_cols(to_world * x, to_world * up, to_world * x.cross(up));
    Ok(Some(Observation {
        request,
        rotation: bevy::math::DQuat::from_mat3(&axes).normalize().as_quat(),
        eye: camera.translation(),
        eye_height_m: height,
        sun,
        sun_light_height_m: stepped_height(
            height,
            body.radius_m,
            DIP_STEP_DEG / SUN_LIGHT_REFINEMENT,
        ),
        sun_light_elevation_rad: stepped(elevation, ELEVATION_STEP_DEG / SUN_LIGHT_REFINEMENT)
            .to_radians(),
    }))
}

type Skies<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut SkyProjection,
        Option<&'static EnvironmentFiltered>,
        Option<&'static SunlitAir>,
    ),
>;

/// Keep the sky of the scene's site up to date: judge the scene, make the picture
/// that it needs, turn the cameras' sky and light the scene with the Sun that the
/// air lets through.
pub(crate) fn project_site_sky(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    scene: SkyScene,
    mut suns: SunQuery,
    mut skies: Skies,
    pictures: Query<(), With<UsdDomeEnvironment>>,
    mut views: Query<
        (Option<&mut Skybox>, Option<&mut EnvironmentMapLight>),
        With<DomeBoundCamera>,
    >,
    mut state: ResMut<SkyState>,
    mut diagnostics: Option<ResMut<RuntimeDiagnostics>>,
) {
    let site = scene.site();
    let mut next = SkyState {
        air: !matches!(site, Ok(None)),
        settled: matches!(site, Ok(None)),
        ..default()
    };
    let mut lit = None;
    // Without air there is no sky; a scene with air gets the entity for it.
    if !next.air {
        for (entity, ..) in &skies {
            commands.entity(entity).try_despawn();
        }
    } else if skies.is_empty() {
        commands.spawn((
            Name::new("Sky of the site"),
            SkyProjection::default(),
            SceneOwned,
        ));
    }
    // The cameras show the picture of a dome instead, and it needs no light of its own.
    let shown = pictures.is_empty();
    let has_air = next.air;
    for (entity, mut sky, filtered, sunlit) in skies.iter_mut().filter(|_| has_air) {
        let seen = match &site {
            Ok(Some(site)) => observe(&scene, &suns, site, sky.tables.as_deref()),
            Ok(None) => Ok(None),
            Err(problem) => Err(problem.clone()),
        }
        .and_then(|seen| match (seen, sky.refused) {
            (Some(seen), Some((inputs, error))) if seen.request == inputs => {
                Err(SkyProblem::InvalidAir(error))
            }
            (seen, _) => Ok(seen),
        });
        let seen = match seen {
            Ok(Some(seen)) => seen,
            Ok(None) => {
                next.settled = sky.is_settled();
                continue;
            }
            Err(problem) => {
                if sky.held.is_some() || sky.task.is_some() || sky.drawing.is_some() {
                    *sky = SkyProjection {
                        refused: sky.refused,
                        ..default()
                    };
                    withdraw(&mut commands, entity);
                }
                sky.judged = true;
                sky.wanted = None;
                next.settled = true;
                next.problem = Some(problem);
                continue;
            }
        };
        sky.judged = true;
        sky.wanted = Some(seen.request);
        sky.rotation = seen.rotation;

        let finished = sky
            .task
            .as_mut()
            .and_then(|(_, task)| block_on(future::poll_once(task)));
        if let Some(bake) = finished
            && let Some((request, _)) = sky.task.take()
        {
            match bake {
                Ok(bake) => {
                    let background = sky.backgrounds.take(bake.background.face_size, &mut images);
                    let mut drawings = vec![SkyDrawing::new(background.clone(), bake.background)];
                    let light = bake.light.map(|picture| {
                        let target = sky.lights.take(picture.face_size, &mut images);
                        drawings.push(SkyDrawing::new(target.clone(), picture));
                        target
                    });
                    let drawings = SkyDrawings(drawings);
                    commands.entity(entity).try_insert(drawings.clone());
                    sky.held = Some(request);
                    sky.reading = Some(bake.reading);
                    sky.tables = Some(bake.tables);
                    sky.drawing = Some(NextPictures {
                        drawings,
                        background,
                        light,
                    });
                }
                Err(error) => sky.refused = Some((request, error)),
            }
        }
        if let Some(next) = sky
            .drawing
            .take_if(|next| next.drawings.0.iter().all(SkyDrawing::is_drawn))
        {
            commands
                .entity(entity)
                .try_insert(DomeCubemap(next.background))
                .try_remove::<SkyDrawings>();
            if let Some(light) = next.light {
                sky.light = Some(light.id());
                commands.entity(entity).try_insert(DomeLightCubemap(light));
            }
        }
        sky.filtered = sky.light.is_some() && (!shown || filtered.map(|done| done.0) == sky.light);
        // The next picture waits for the present one and its light, so a Sun that
        // moves all the time still gets complete pictures.
        if sky.task.is_none()
            && sky.drawing.is_none()
            && sky.wanted != sky.held
            && (sky.light.is_none() || sky.filtered)
        {
            let lit = sky.held.map(|held| held.light);
            sky.task = Some((
                seen.request,
                AsyncComputeTaskPool::get().spawn(bake(seen.request, sky.tables.clone(), lit)),
            ));
        }
        let next_sunlit = sky.sunlit_air(&seen);
        if next_sunlit.as_ref() != sunlit {
            match next_sunlit {
                Some(air) => commands.entity(entity).try_insert(air),
                None => commands.entity(entity).try_remove::<SunlitAir>(),
            };
        }
        for (skybox, light) in views.iter_mut().filter(|_| shown) {
            if let Some(mut skybox) = skybox
                && skybox.rotation != sky.rotation
            {
                skybox.rotation = sky.rotation;
            }
            if let Some(mut light) = light
                && light.rotation != sky.rotation
            {
                light.rotation = sky.rotation;
            }
        }
        if let Some(tables) = sky
            .tables
            .as_deref()
            .filter(|t| seen.request.background.fits(t))
        {
            let passed = tables.sunlight(seen.sun_light_height_m, seen.sun_light_elevation_rad);
            lit = Some((seen.sun, passed.as_vec3()));
        } else if let Some((_, light, _, Some(_))) = suns.get(seen.sun.entity).ok() {
            // New tables are on their way; the Sun keeps the light that it has.
            let kept = light.color.to_linear();
            let ratio = |now: f32, outside: f32| if outside > 0.0 { now / outside } else { 0.0 };
            lit = Some((
                seen.sun,
                Vec3::new(
                    ratio(kept.red, seen.sun.colour.red),
                    ratio(kept.green, seen.sun.colour.green),
                    ratio(kept.blue, seen.sun.colour.blue),
                ),
            ));
        }
        next.settled = sky.is_settled();
        next.reading = sky.reading;
    }
    light_suns(&mut commands, &mut suns, lit);

    if state.problem != next.problem
        && let Some(diagnostics) = diagnostics.as_deref_mut()
    {
        const PRODUCER: &str = "sky";
        diagnostics.replace_producer(
            PRODUCER,
            next.problem.as_ref().map(|problem| RuntimeDiagnostic {
                code: problem.code().to_owned(),
                severity: problem.severity(),
                producer: PRODUCER.to_owned(),
                subject: scene.subject(),
                message: problem.to_string(),
            }),
        );
    }
    state.set_if_neq(next);
}

/// Take the sky away from the renderers.
fn withdraw(commands: &mut Commands, sky: Entity) {
    commands.entity(sky).try_remove::<(
        DomeCubemap,
        DomeLightCubemap,
        SkyDrawings,
        GeneratedEnvironmentMapLight,
        EnvironmentMapLight,
        EnvironmentFiltered,
        SunlitAir,
    )>();
}

/// Give the lit Sun the colour that the air leaves, and every other light that
/// was behind air its own colour.
fn light_suns(commands: &mut Commands, suns: &mut SunQuery, lit: Option<(SunLight, Vec3)>) {
    for (entity, mut light, _, through) in suns {
        match lit {
            Some((sun, passed)) if sun.entity == entity => {
                let applied = Color::LinearRgba(LinearRgba::rgb(
                    sun.colour.red * passed.x,
                    sun.colour.green * passed.y,
                    sun.colour.blue * passed.z,
                ));
                let next = SunThroughAir {
                    outside: sun.colour,
                    applied,
                };
                if light.color != applied {
                    light.color = applied;
                }
                if through != Some(&next) {
                    commands.entity(entity).try_insert(next);
                }
            }
            _ => {
                if let Some(through) = through {
                    if light.color == through.applied {
                        light.color = Color::LinearRgba(through.outside);
                    }
                    commands.entity(entity).try_remove::<SunThroughAir>();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EARTH_RADIUS_M: f64 = 6.371e6;

    #[test]
    fn height_steps_follow_the_dip_of_the_horizon() {
        let at = |height| stepped_height(height, EARTH_RADIUS_M, DIP_STEP_DEG);
        assert_eq!(at(-400.0), GROUND_EYE_HEIGHT_M);
        assert_eq!(at(1.7), GROUND_EYE_HEIGHT_M);
        for height in [50.0, 1_000.0, 100_000.0, 400_000.0, 3.6e7, 3.8e8] {
            let dip = |h: f64| (EARTH_RADIUS_M / (EARTH_RADIUS_M + h)).acos().to_degrees();
            assert!((dip(at(height)) - dip(height)).abs() <= 0.5 * DIP_STEP_DEG + 1e-6);
            // A step holds its own height, so the picture does not alternate.
            assert!((at(at(height)) / at(height) - 1.0).abs() < 1e-6);
        }
        assert!(at(1e15).is_finite());
    }

    #[test]
    fn a_target_is_not_the_one_that_is_shown() {
        let mut images = Assets::<Image>::default();
        let mut targets = Targets::default();
        let first = targets.take(64, &mut images);
        let second = targets.take(64, &mut images);
        assert_ne!(first, second);
        assert_eq!(targets.take(64, &mut images), first);
        assert_ne!(targets.take(128, &mut images), second);
    }

    #[test]
    fn the_star_field_has_the_counts_and_the_isotropy_of_the_sky() {
        assert!((star_magnitude(1) + 1.38).abs() < 0.01);
        assert!((star_magnitude(490) - 4.0).abs() < 0.01);
        let mean = (1..=4_900).map(star_direction).sum::<DVec3>() / 4_900.0;
        assert!(mean.length() < 0.04, "{mean}");
        assert!((star_direction(7).length() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn star_axes_are_a_rotation_near_the_exact_one() {
        let exact = DMat3::from_rotation_y(0.7) * DMat3::from_rotation_x(-1.1);
        let axes = StarAxes::new(exact.x_axis, exact.y_axis, DVec3::ONE, STAR_AXIS_STEP).to_sky();
        assert!((axes.determinant() - 1.0).abs() < 1e-12);
        let turned = axes * exact;
        assert!((turned.x_axis - DVec3::X).length() < 2.0 * STAR_AXIS_STEP);
        assert!((turned.z_axis - DVec3::Z).length() < 2.0 * STAR_AXIS_STEP);
    }
}
