//! The sky of a site with air.
//!
//! The scene's site names a body, the body registry gives its air, and the site may
//! state what is different there (`lunco_celestial::air::SiteAir`). A flat scene, which
//! lies on no body, names the one whose air it has. A scene with air
//! has this sky without any light or volume of its own. The projection keeps one
//! entity for it, whose cubemap comes from [`lunco_environment::air`] for the height
//! of the active camera and the elevation of the scene's Sun, and goes the same way
//! as the cubemap of an image dome: background, filtered light and the environment
//! that the path tracer samples. Both renderers therefore show and use one picture.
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
//! Height and elevation enter in steps: a tenth of a degree in the dip of the
//! horizon, a twentieth in the Sun's elevation. A new picture is made only when a
//! step or an authored value changes, on the async pool, and the cameras keep the
//! last one until the next is filtered. The steps are functions of the present
//! state alone, so the same moment gives the same picture in a window and in a
//! recording; the recorder waits for [`SkyProjection::is_settled`].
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
use bevy::ecs::{lifecycle::HookContext, system::SystemParam, world::DeferredWorld};
use bevy::image::Image;
use bevy::light::{EnvironmentMapLight, GeneratedEnvironmentMapLight, Skybox};
use bevy::math::{DMat3, DQuat, DVec3};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use lunco_celestial::air::{Air, AirError, SiteAir};
use lunco_celestial::{BodyDescriptor, CelestialBodyRegistry, Geodetic, GeodeticAnchor};
use lunco_core::{RuntimeDiagnostic, RuntimeDiagnostics, SceneOwned, SunAngularDiameter};
use lunco_environment::air::{AirTables, SkyView, SunlitAir, sky_direction};
use lunco_environment::sky::{SkyProblem, SkyReading, SkyState};
use lunco_environment::{SunRenderState, solar::MountedDirectionalLights};
use lunco_render::{EnvironmentFiltered, RenderingQualitySettings, SceneCamera};
use lunco_usd_bevy_scene::UsdPrimPath;
use std::sync::Arc;

/// Largest cubemap face. The air has no finer detail than a tenth of a degree,
/// and a picture is uploaded each time the Sun or the height moves a step.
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

const DIP_STEP_DEG: f64 = 0.1;
const ELEVATION_STEP_DEG: f64 = 0.05;
/// The light of the Sun is one table lookup, so it follows in finer steps.
const SUN_LIGHT_REFINEMENT: f64 = 10.0;
/// The illuminance follows the distance to the Sun; its steps are 0.5 %.
const ILLUMINANCE_STEP: f64 = 0.005;
/// Eye height of the lowest step, metres.
const GROUND_EYE_HEIGHT_M: f64 = 2.0;
/// Step of the components of the star axes: a tenth of a degree.
const STAR_AXIS_STEP: f64 = 0.1 * core::f64::consts::PI / 180.0;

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

/// The X and Y axes of the picture in the frame of the stars, in steps.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StarAxes {
    x: [i32; 3],
    y: [i32; 3],
    /// Brightness of the stars per channel, relative to the photometric one.
    gain: DVec3,
}

impl StarAxes {
    fn new(x: DVec3, y: DVec3, gain: DVec3) -> Self {
        // Components of unit vectors: at most 573 steps.
        let steps = |v: DVec3| (v / STAR_AXIS_STEP).round().to_array().map(|c| c as i32);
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
    wanted: Option<SkyInputs>,
    held: Option<SkyInputs>,
    /// Cubemap that the light of `held` is filtered from.
    light: Option<AssetId<Image>>,
    /// The filtered light exists on the card.
    filtered: bool,
    reading: Option<SkyReading>,
    tables: Option<Arc<AirTables>>,
    task: Option<(SkyInputs, Task<Result<SkyBake, AirError>>)>,
    /// Inputs that describe no sky.
    refused: Option<(SkyInputs, AirError)>,
    rotation: Quat,
    judged: bool,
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
        self.judged && self.wanted == self.held && (self.held.is_none() || self.filtered)
    }

    /// The air of the picture that the cameras show, around the camera of now.
    fn sunlit_air(&self, seen: &Observation) -> Option<SunlitAir> {
        let held = self.held?;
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

/// The colour of a Sun whose light passes through the scene's air.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct SunThroughAir {
    /// Colour outside the air.
    authored: LinearRgba,
    applied: Color,
}

struct SkyBake {
    image: Image,
    light: Image,
    tables: Arc<AirTables>,
    reading: SkyReading,
}

/// What a picture is made from, shared by the tasks of its six faces.
struct SkyPicture {
    inputs: SkyInputs,
    tables: Arc<AirTables>,
    view: SkyView,
    /// Star light per face: texel and luminance.
    stars: [Vec<(usize, DVec3)>; 6],
}

async fn bake(inputs: SkyInputs, tables: Option<Arc<AirTables>>) -> Result<SkyBake, AirError> {
    let tables = match tables {
        Some(tables) if inputs.fits(&tables) => tables,
        _ => Arc::new(inputs.tables()?),
    };
    let (height, sun) = (inputs.height_m, inputs.sun_elevation_rad);
    let view = SkyView::new(&tables, height, sun);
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
    let stars = star_texels(&inputs, &tables, view.horizon_rad());
    let picture = Arc::new(SkyPicture {
        inputs,
        tables: tables.clone(),
        view,
        stars,
    });
    let faces: Vec<_> = (0..6)
        .map(|face| {
            let picture = picture.clone();
            AsyncComputeTaskPool::get().spawn(async move { picture.face(face) })
        })
        .collect();
    let size = inputs.face_size as usize;
    let light_size = inputs.face_size.min(MAX_LIGHT_FACE_SIZE);
    let mut data = Vec::with_capacity(size * size * 6 * 8);
    let mut light = Vec::with_capacity((light_size * light_size) as usize * 6 * 8);
    for face in faces {
        let (texels, light_texels) = face.await;
        data.extend(texels);
        light.extend(light_texels);
    }
    Ok(SkyBake {
        image: crate::dome::cubemap_image(data, inputs.face_size),
        light: crate::dome::cubemap_image(light, light_size),
        tables,
        reading,
    })
}

/// Direction in the axes of the picture that a camera sees at a texel. Cameras
/// look a cubemap up with the third axis reversed.
fn texel_direction(face: usize, px: u32, py: u32, size: u32, dx: f32, dy: f32) -> DVec3 {
    let d = crate::dome::face_dir_at(face, px, py, size, dx, dy);
    DVec3::new(f64::from(d.x), f64::from(d.y), -f64::from(d.z))
}

fn zenith_angle(direction: DVec3) -> f64 {
    direction.y.clamp(-1.0, 1.0).acos()
}

/// Face and face coordinates in `-1..=1` of a direction in the axes of the
/// picture: the inverse of [`texel_direction`].
fn face_of(direction: DVec3) -> (usize, f64, f64) {
    let d = DVec3::new(direction.x, direction.y, -direction.z);
    let a = d.abs();
    if a.x >= a.y && a.x >= a.z {
        if d.x > 0.0 {
            (0, -d.z / a.x, -d.y / a.x)
        } else {
            (1, d.z / a.x, -d.y / a.x)
        }
    } else if a.y >= a.z {
        if d.y > 0.0 {
            (2, d.x / a.y, d.z / a.y)
        } else {
            (3, d.x / a.y, -d.z / a.y)
        }
    } else if d.z > 0.0 {
        (4, d.x / a.z, -d.y / a.z)
    } else {
        (5, -d.x / a.z, -d.y / a.z)
    }
}

/// Texels of the cubemap for luminances in cd/m².
fn texels(luminance: impl ExactSizeIterator<Item = DVec3>) -> Vec<u8> {
    let mut data = Vec::with_capacity(luminance.len() * 8);
    for light in luminance {
        // The half float of the card is the narrowing boundary.
        let value = light / f64::from(TEXEL_LUMINANCE);
        let limit = f64::from(half::f16::MAX) / value.max_element().max(f64::MIN_POSITIVE);
        let value = value * limit.min(1.0);
        for channel in [value.x, value.y, value.z, 1.0] {
            data.extend_from_slice(&half::f16::from_f64(channel).to_le_bytes());
        }
    }
    data
}

/// A face of `size` texels to a side in blocks of `block` to a side, each with its mean.
fn reduced(luminance: &[DVec3], size: usize, block: usize) -> Vec<DVec3> {
    let side = size / block;
    let mut mean = vec![DVec3::ZERO; side * side];
    for (row, texels) in luminance.chunks_exact(size).enumerate() {
        for (column, light) in texels.iter().enumerate() {
            mean[row / block * side + column / block] += *light;
        }
    }
    let texels = (block * block) as f64;
    mean.iter_mut().for_each(|light| *light /= texels);
    mean
}

impl SkyPicture {
    /// The texels of a face, for the background and for the light.
    fn face(&self, face: usize) -> (Vec<u8>, Vec<u8>) {
        let size = self.inputs.face_size;
        // The widest texel, in the middle of a face.
        let texel = 2.0 / f64::from(size);
        let radius = self.inputs.sun_angular_radius_rad;
        let sun = sky_direction(
            core::f64::consts::FRAC_PI_2 - self.inputs.sun_elevation_rad,
            0.0,
        );
        let near_sun = (radius + texel).min(core::f64::consts::PI).cos();
        let mut luminance = Vec::with_capacity((size * size) as usize);
        for py in 0..size {
            for px in 0..size {
                let direction = texel_direction(face, px, py, size, 0.0, 0.0);
                let from_horizon = zenith_angle(direction) - self.view.horizon_rad();
                let mut light = if from_horizon.abs() < texel {
                    mean_over_texel(4, |dx, dy| {
                        self.view
                            .radiance(texel_direction(face, px, py, size, dx, dy))
                    })
                } else {
                    self.view.radiance(direction)
                } * self.inputs.illuminance;
                if radius > 0.0 && direction.dot(sun) > near_sun {
                    light += mean_over_texel(8, |dx, dy| {
                        self.sun_disc(texel_direction(face, px, py, size, dx, dy), sun)
                    });
                }
                luminance.push(light);
            }
        }
        for &(texel, light) in &self.stars[face] {
            luminance[texel] += light;
        }
        let block = size.div_ceil(MAX_LIGHT_FACE_SIZE);
        let light = reduced(&luminance, size as usize, block as usize);
        (texels(luminance.into_iter()), texels(light.into_iter()))
    }

    fn sun_disc(&self, direction: DVec3, sun: DVec3) -> DVec3 {
        let radius = self.inputs.sun_angular_radius_rad;
        if zenith_angle(direction) > self.view.horizon_rad() || direction.dot(sun) < radius.cos() {
            return DVec3::ZERO;
        }
        let solid_angle = core::f64::consts::TAU * (1.0 - radius.cos());
        let light = self.tables.transmittance(self.inputs.height_m, direction.y)
            * self.inputs.illuminance
            / solid_angle;
        light * (SUN_DISC_LUMINANCE / light.max_element().max(f64::MIN_POSITIVE)).min(1.0)
    }
}

fn mean_over_texel(side: u32, sample: impl Fn(f32, f32) -> DVec3) -> DVec3 {
    let at = |i: u32| (i as f32 + 0.5) / side as f32 - 0.5;
    let mut sum = DVec3::ZERO;
    for y in 0..side {
        for x in 0..side {
            sum += sample(at(x), at(y));
        }
    }
    sum / f64::from(side * side)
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

fn star_texels(
    inputs: &SkyInputs,
    tables: &AirTables,
    horizon_rad: f64,
) -> [Vec<(usize, DVec3)>; 6] {
    let mut faces: [Vec<(usize, DVec3)>; 6] = Default::default();
    let Some(axes) = inputs.stars else {
        return faces;
    };
    let to_sky = axes.to_sky();
    let size = f64::from(inputs.face_size);
    for rank in (1..).take_while(|rank| star_magnitude(*rank) <= FAINTEST_MAGNITUDE) {
        let direction = to_sky * star_direction(rank);
        if zenith_angle(direction) >= horizon_rad {
            continue;
        }
        let light = star_lux(rank) * axes.gain * tables.transmittance(inputs.height_m, direction.y);
        let (face, a, b) = face_of(direction);
        let texel = (2.0 / size).powi(2) / (1.0 + a * a + b * b).powf(1.5);
        let (x, y) = ((a + 1.0) * 0.5 * size - 0.5, (b + 1.0) * 0.5 * size - 0.5);
        // The star spreads over the four texels around it, so it moves smoothly.
        let (left, top) = (x.floor(), y.floor());
        for (i, along_x) in [(left, left + 1.0 - x), (left + 1.0, x - left)] {
            for (j, along_y) in [(top, top + 1.0 - y), (top + 1.0, y - top)] {
                let column = i.clamp(0.0, size - 1.0) as usize;
                let row = j.clamp(0.0, size - 1.0) as usize;
                faces[face].push((
                    row * inputs.face_size as usize + column,
                    light * along_x * along_y / texel,
                ));
            }
        }
    }
    faces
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
    inputs: SkyInputs,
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
            .map_or_else(|| light.color.to_linear(), |through| through.authored),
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
    let mut inputs = SkyInputs {
        air: site.air,
        body: body.ephemeris_id,
        ground_radius_m: body.radius_m,
        sun_angular_radius_rad: sun.angular_radius_rad,
        height_m: stepped_height(height, body.radius_m, DIP_STEP_DEG),
        sun_elevation_rad: stepped(elevation, ELEVATION_STEP_DEG).to_radians(),
        illuminance: illuminance * colour,
        face_size: quality.dome_cubemap_face_size.min(MAX_FACE_SIZE),
        stars: None,
    };
    // A sky a hundred times brighter than the brightest star hides all of them.
    let dark = tables.is_some_and(|tables| {
        let zenith = (tables.zenith_radiance(inputs.height_m, inputs.sun_elevation_rad)
            * inputs.illuminance)
            .max_element();
        zenith < 100.0 * site.star_gain * brightest_star_luminance(inputs.face_size)
    });
    if let Some(time) = scene.time.as_deref().filter(|_| dark) {
        // The stars of a flat scene stand still over it.
        let to_stars = geodetic.map_or(DQuat::IDENTITY, |site| {
            lunco_celestial::geo::body_rotation(body, time.epoch_jd)
                * lunco_celestial::geo::LocalTangentFrame::body_fixed(site, body.radius_m)
                    .scene_to_frame_rotation()
        });
        inputs.stars = Some(StarAxes::new(
            to_stars * x,
            to_stars * up,
            DVec3::splat(site.star_gain),
        ));
    }
    let to_world = frame.rotation().as_dquat().normalize();
    let axes = DMat3::from_cols(to_world * x, to_world * up, to_world * x.cross(up));
    Ok(Some(Observation {
        inputs,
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
            (Some(seen), Some((inputs, error))) if seen.inputs == inputs => {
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
                if sky.held.is_some() || sky.task.is_some() {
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
        sky.wanted = Some(seen.inputs);
        sky.rotation = seen.rotation;

        let finished = sky
            .task
            .as_mut()
            .and_then(|(_, task)| block_on(future::poll_once(task)));
        if let Some(bake) = finished
            && let Some((inputs, _)) = sky.task.take()
        {
            match bake {
                Ok(bake) => {
                    let cube = images.add(bake.image);
                    let light = images.add(bake.light);
                    sky.light = Some(light.id());
                    sky.held = Some(inputs);
                    sky.reading = Some(bake.reading);
                    sky.tables = Some(bake.tables);
                    commands
                        .entity(entity)
                        .try_insert((DomeCubemap(cube), DomeLightCubemap(light)));
                }
                Err(error) => sky.refused = Some((inputs, error)),
            }
        }
        sky.filtered = sky.light.is_some() && (!shown || filtered.map(|done| done.0) == sky.light);
        // The next picture waits for the light of the present one, so a Sun that
        // moves all the time still gets complete pictures.
        if sky.task.is_none() && sky.wanted != sky.held && (sky.light.is_none() || sky.filtered) {
            sky.task = Some((
                seen.inputs,
                AsyncComputeTaskPool::get().spawn(bake(seen.inputs, sky.tables.clone())),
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
        if let Some(tables) = sky.tables.as_deref().filter(|t| seen.inputs.fits(t)) {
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
                    authored: sun.colour,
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
                        light.color = Color::LinearRgba(through.authored);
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
    fn a_direction_finds_its_texel_again() {
        let size = 16;
        for face in 0..6 {
            for (px, py) in [(0, 0), (3, 12), (15, 7)] {
                let (found, a, b) = face_of(texel_direction(face, px, py, size, 0.0, 0.0));
                assert_eq!(found, face);
                assert!(((a + 1.0) * 8.0 - 0.5 - f64::from(px)).abs() < 1e-5);
                assert!(((b + 1.0) * 8.0 - 0.5 - f64::from(py)).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn the_light_has_the_mean_of_the_background() {
        let face: Vec<DVec3> = (0..64).map(|i| DVec3::splat(f64::from(i))).collect();
        let light = reduced(&face, 8, 4);
        assert_eq!(light.len(), 4);
        // Rows 0 to 3 and columns 0 to 3
        assert_eq!(light[0], DVec3::splat(13.5));
        assert_eq!(light.iter().sum::<DVec3>() / 4.0, DVec3::splat(31.5));
        assert_eq!(reduced(&face, 8, 1), face);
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
        let axes = StarAxes::new(exact.x_axis, exact.y_axis, DVec3::ONE).to_sky();
        assert!((axes.determinant() - 1.0).abs() < 1e-12);
        let turned = axes * exact;
        assert!((turned.x_axis - DVec3::X).length() < 2.0 * STAR_AXIS_STEP);
        assert!((turned.z_axis - DVec3::Z).length() < 2.0 * STAR_AXIS_STEP);
    }
}
