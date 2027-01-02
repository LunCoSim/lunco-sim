//! Camera **intent** — "this is the scene camera, and this is how it should look",
//! stated without naming a render pipeline.
//!
//! # Why
//!
//! `Camera3d`, `Tonemapping` and `Bloom` all live in `bevy_core_pipeline`, which
//! pulls `bevy_render` → wgpu + naga. And `Camera3d` is not just *spawned* — it is
//! used as the **query filter that identifies a scene camera** across
//! `camera_switch`, `camera_mount`, `camera_track` and their tests. So even a
//! perfect material decoupling leaves those crates linking wgpu, purely because
//! they ask "which entity is the 3D camera?".
//!
//! [`SceneCamera`] is that question, asked in a render-free way. `Camera` itself,
//! `Projection`, `Exposure` and `Visibility` are all `bevy_camera` and already free —
//! it is only the *pipeline* components that cost. So:
//!
//! - domain crates spawn [`SceneCamera`] plus projection/pose data and filter
//!   on `With<SceneCamera>`;
//! - `lunco-render-bevy` observes `SceneCamera` and attaches the complete
//!   `Camera3d` pipeline, including Bevy's `CameraRenderGraph`, tonemapper,
//!   MSAA and bloom.
//!
//! Headless keeps the camera intent entity — pose, projection, tracking, mounts,
//! the lot — without requiring a render graph. A windowed render binding adds
//! the complete Bevy camera atomically, so a bare `Camera` never exists in a
//! render-enabled world.
//!
//! # This also fixes two long-standing render bugs (review `R4`)
//!
//! 1. **MSAA was never configured anywhere in the workspace** — grep found zero
//!    `Msaa`. So Bevy's default `Sample4` was on *everywhere*, including WebGL2,
//!    where a 4× multisampled colour+depth target for a full-screen terrain is the
//!    single most expensive default in the build. The balanced Graphics profile
//!    requests `X2` explicitly; the binder draws one sample per pixel in a page.
//! 2. **Bloom was configured on non-HDR cameras** in four crates. Bloom is now an
//!    explicit Graphics setting or an authored environment override. The camera
//!    intent makes HDR a consequence of an enabled bloom look, and the binder
//!    refuses the broken non-HDR combination rather than wasting post-process work.

use bevy::camera::Exposure;
use bevy::ecs::{lifecycle::HookContext, world::DeferredWorld};
use bevy::prelude::*;

/// Projection used by the interactive camera when no authored USD camera
/// supplies a film back. These are the `UsdGeomCamera` specification defaults,
/// expressed as Bevy's vertical perspective FOV; the render pipeline never
/// owns or replaces this component, so Inspector edits remain authoritative.
pub fn usd_default_perspective_projection() -> Projection {
    const FOCAL_LENGTH_MM: f32 = 50.0;
    const VERTICAL_APERTURE_MM: f32 = 15.2908;
    let fov = 2.0 * (VERTICAL_APERTURE_MM / (2.0 * FOCAL_LENGTH_MM)).atan();
    Projection::Perspective(PerspectiveProjection {
        fov,
        near: 0.1,
        far: 1.0e6,
        ..default()
    })
}

/// A world-space text label — stated as data, so a domain crate can say "this thing
/// is labelled X" without linking a text/sprite render pipeline.
///
/// `Text2d` lives in `bevy_sprite`, whose `bevy_sprite_render` feature pulls
/// `bevy_render` → wgpu + naga. A spacecraft's *name* is simulation data; the
/// glyphs are not. So the name stays here and `lunco-render-bevy` builds the
/// `Text2d` + `TextFont` + `TextColor` in render builds.
///
/// This was the LAST edge dragging wgpu into the `--no-ui` server: one billboard
/// label on a spacecraft.
#[derive(Component, Clone, Debug, PartialEq, Reflect)]
#[reflect(Component)]
pub struct WorldLabel {
    pub text: String,
    /// Font size in pixels.
    pub size_px: f32,
    pub color: LinearRgba,
}

impl WorldLabel {
    pub fn new(text: impl Into<String>, size_px: f32) -> Self {
        Self {
            text: text.into(),
            size_px,
            color: LinearRgba::WHITE,
        }
    }
}

/// Tonemapping curve, named without depending on `bevy_core_pipeline`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Reflect, serde::Serialize, serde::Deserialize,
)]
pub enum ToneMap {
    /// No tone curve; preserve grading, dither and non-negative output.
    Linear,
    /// Bevy's default.
    TonyMcMapface,
    /// Filmic; default for LunCoSim (high contrast solar/lunar lighting).
    #[default]
    AgX,
    AcesFitted,
    Reinhard,
}

/// Multisample level.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Reflect, serde::Serialize, serde::Deserialize,
)]
pub enum MsaaLevel {
    #[default]
    Off,
    X2,
    X4,
}

/// Bloom, which is only meaningful on an HDR camera.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct BloomLook {
    pub intensity: f32,
    pub low_frequency_boost: f32,
}

impl BloomLook {
    /// Construct a bloom look from the explicit graphics settings that own it.
    pub const fn new(intensity: f32, low_frequency_boost: f32) -> Self {
        Self {
            intensity,
            low_frequency_boost,
        }
    }
}

/// The lens of a camera that has an opening: what `UsdGeomCamera` authors as
/// `fStop`, `focusDistance`, `focalLength` and `verticalAperture`, in metres.
///
/// A camera without this component is a pinhole: every distance is sharp. With
/// it, only the plane at [`focus_distance`](Self::focus_distance) is; a point
/// at distance `d` spreads over a disk of angular diameter
/// `2 · aperture_radius · |1/d − 1/focus_distance|`. The path tracer sends its
/// camera rays through the opening, the raster renderer blurs by depth; both
/// read this one component.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component)]
pub struct CameraLens {
    /// The f-number: focal length over the diameter of the opening.
    pub f_stop: f32,
    /// Focal length in metres.
    pub focal_length: f32,
    /// Height of the film back in metres.
    pub sensor_height: f32,
    /// Distance of the focus plane along the optical axis, in metres. Zero
    /// while a focus that follows a target has not been solved yet: the camera
    /// is a pinhole until it is.
    pub focus_distance: f32,
}

impl CameraLens {
    /// Radius of the lens opening in metres.
    pub fn aperture_radius(&self) -> f32 {
        self.focal_length / (2.0 * self.f_stop)
    }

    /// Whether the lens blurs anything: it has an opening and a focus.
    pub fn has_depth_of_field(&self) -> bool {
        self.focus_distance > 0.0
            && self.aperture_radius() > 0.0
            && self.aperture_radius().is_finite()
    }
}

/// **The scene camera marker.** Filter on `With<SceneCamera>`, not `With<Camera3d>`.
///
/// Spawn it next to a `Camera` (and `Transform`/`Projection`, all render-free).
/// `lunco-render-bevy` attaches `Camera3d` + tonemapping + MSAA + bloom in render
/// builds; headless leaves the entity as pure scene data.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component)]
pub struct SceneCamera {
    pub tone_map: ToneMap,
    /// Multisampling. The suggested balanced profile uses 2×; Graphics settings
    /// can explicitly choose another supported request.
    pub msaa: MsaaLevel,
    /// HDR render target. Required for [`bloom`](Self::bloom) to do anything.
    pub hdr: bool,
    /// Bloom. **Ignored (with a warning) unless `hdr` is true** — bloom on an LDR
    /// target is a no-op that still pays for the downsample/upsample chain.
    pub bloom: Option<BloomLook>,
}

/// Offscreen observation camera. It shares the renderer's look contract but
/// never participates in interactive viewport camera selection.
#[derive(Component, Clone, Copy, Debug)]
pub struct CameraFeedCamera(pub SceneCamera);

/// Consumer of one concrete writing render camera. Authored cameras acquire
/// demand only when a presentation owner consumes their image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneViewOutput {
    MainViewport,
    /// The camera that the main viewport shows next. It draws nothing; geometry
    /// that is made for each view, such as terrain, is made for it beforehand.
    Standby,
    Observation {
        id: u64,
    },
    Preview {
        id: u64,
    },
    Capture {
        id: u64,
    },
}

/// Presentation lease on the actual render camera. The camera entity's
/// generation, source entity and output identity form its lease. Projection,
/// physical target size and layers are read from that same camera.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneViewDemand {
    pub source: Entity,
    pub output: SceneViewOutput,
}

/// Active output's private geometry channel and its ordinary scene mask.
/// Layer 0 is the live scene, 1..=31 are USD preview sessions, and 64..320
/// are reserved for these transient output leases. Construct private masks
/// with `RenderLayers::none().with(layer)`; the const constructor is limited.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct SceneViewLayers {
    pub layer: usize,
    pub base: bevy::camera::visibility::RenderLayers,
}

/// Geometry prepared for exactly one consumed output camera. The renderer
/// projects this ownership into that camera's native shadow views as well as
/// its ordinary draw mask.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneViewGeometry {
    pub camera: Entity,
}

/// Publish admitted outputs after camera selection and physical target updates.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SceneViewDemandSet {
    Publish,
}

/// Marks a concrete camera whose presentation ownership has ended.
///
/// Retirement is a transition state, not a replacement camera contract. The
/// viewport reconciler excludes this entity before it considers any authored
/// or operator request, so a stale camera can never win while a replacement
/// camera is still being projected. The marker remains on the entity because
/// the render components may have to survive until the render world releases
/// them.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
#[component(on_insert = retire_camera)]
#[reflect(Component)]
pub struct CameraRetiring;

fn retire_camera(mut world: DeferredWorld, context: HookContext) {
    if let Some(mut camera) = world.get_mut::<Camera>(context.entity) {
        camera.is_active = false;
    }
    world
        .commands()
        .entity(context.entity)
        .remove::<(SceneViewDemand, bevy::camera::ShadowLodOrigin)>();
}

/// Opts an engine-owned camera into live persisted Graphics look settings.
///
/// A bare [`SceneCamera`] remains explicit intent and is never silently rewritten
/// by a global settings resource. Canonical USD, celestial, and avatar camera
/// factories add this marker because their renderer-owned fields are profile
/// defaults rather than per-entity authored opinions.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Component)]
pub struct GraphicsCameraDefaults;

/// An Editor inspection camera; uses the authored Editor post-processing policy.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Component)]
pub struct EditorPreviewCamera;

/// Application exposure override for the interactive scene viewport, in EV100.
#[derive(
    Resource, Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize,
)]
pub struct ViewportExposureSettings {
    pub ev100: Option<f64>,
}

impl lunco_settings::SettingsSection for ViewportExposureSettings {
    const KEY: &'static str = "viewport_exposure";

    fn validate_section(&self) -> Result<(), String> {
        exposure_multiplier(self.ev100)
            .map(|_| ())
            .map_err(str::to_owned)
    }
}

/// Convert an operator EV100 override to Bevy's native f32 exposure multiplier.
pub fn exposure_multiplier(ev100: Option<f64>) -> Result<Option<f32>, &'static str> {
    let Some(ev100) = ev100 else {
        return Ok(None);
    };
    let native_ev100 = ev100 as f32;
    let exposure = Exposure {
        ev100: native_ev100,
    }
    .exposure();
    if native_ev100.is_finite() && exposure.is_finite() && exposure >= f32::MIN_POSITIVE {
        Ok(Some(exposure))
    } else {
        Err("EV100 must produce a finite, positive exposure within the renderer's range")
    }
}

impl Default for SceneCamera {
    fn default() -> Self {
        Self {
            tone_map: ToneMap::default(),
            // R4: MSAA was never set, so Bevy silently ran 4×. The balanced
            // renderer request is explicit and platform-independent.
            msaa: MsaaLevel::X2,
            hdr: false,
            bloom: None,
        }
    }
}

impl SceneCamera {
    /// A camera with AgX tonemapping — what the USD scene cameras author.
    pub fn agx() -> Self {
        Self {
            tone_map: ToneMap::AgX,
            ..Default::default()
        }
    }

    /// Enable HDR **and** bloom together. They are one decision, not two: bloom
    /// without HDR is the exact bug this API exists to make unrepresentable.
    pub fn with_bloom(mut self, bloom: BloomLook) -> Self {
        self.hdr = true;
        self.bloom = Some(bloom);
        self
    }
}

/// **The one photometric setup every scene camera gets** — grade + exposure, as a
/// single pair no spawn path may split.
///
/// Exposure is a Graphics setting when USD does not author a camera opinion. A
/// camera that picks an unrelated renderer default is wrong by a measurable
/// number of stops; the profile supplies the shared unauthored-camera policy.
///
/// Build the canonical camera look from the authoritative Graphics settings.
///
/// USD owns camera exposure and environment bloom when those values are
/// authored. Tone mapping, MSAA, and the unauthored bloom suggestion are
/// renderer settings and therefore do not get invented in a projector.
pub fn scene_camera_look_with_profile(
    authored_ev100: Option<f32>,
    profile: crate::RenderQualityProfile,
) -> (SceneCamera, Exposure) {
    let camera = SceneCamera {
        tone_map: profile.camera_tone_map,
        msaa: profile.camera_msaa,
        ..Default::default()
    };
    let camera = if profile.camera_bloom_intensity > 0.0 {
        camera.with_bloom(BloomLook::new(
            profile.camera_bloom_intensity,
            profile.camera_bloom_low_frequency_boost,
        ))
    } else {
        camera
    };
    (
        camera,
        Exposure {
            ev100: authored_ev100.unwrap_or(profile.camera_exposure_ev100),
        },
    )
}
