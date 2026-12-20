//! Shared render-look configuration for LunCoSim.
//!
//! This crate is the single, render-capable home that sits below every 3D crate
//! (`lunco-celestial`, `lunco-usd-bevy`, `lunco-environment`, the binaries) so
//! they can agree on "what the scene's look is" by construction instead of by
//! copy-paste. Its image/light component contracts stay render-free and never drag the `bevy_pbr`
//! render pipeline into the slim web/Modelica binaries. Typed data texture
//! updates carry completed CPU products to the renderer without owning wgpu.
//!
//! It owns [`sun::LunarSunShadow`] (the canonical sun-shadow spec) and the
//! persisted [`quality::RenderingQualitySettings`] budget consumed by the
//! render-capable crates. The remaining render-look roadmap includes deeper
//! exposure/earthshine controls, additional authored sky/Earth looks, and
//! further Graphics UI refinements.

use bevy::ecs::reflect::ReflectComponent;

pub mod annotation;
pub mod appearance;
pub mod backend;
pub mod camera;
pub mod camera_image;
pub mod data_texture;
pub mod quality;
mod quality_policy;
pub mod sun;

pub use annotation::{FrameAxesLook, OrbitPathLook};
pub use appearance::{
    FailedPbrLook, PbrLook, PbrLookKey, PbrTextures, PbrViewColor, PendingPbrLook,
    ProceduralSkybox, ScreenConstantMarker, ScreenConstantMarkerVisibility, SurfaceAlpha,
    ViewColorChannel,
};
pub use backend::{
    OfflineImageSampling, RendererSettings, RendererStatus, RenderingBackend, TwinRendererOverride,
};
pub use camera::{
    BloomLook, CameraRetiring, EditorPreviewCamera, GraphicsCameraDefaults, MsaaLevel, SceneCamera,
    ToneMap, WorldLabel, scene_camera_look_with_profile, usd_default_perspective_projection,
};
pub use quality::{
    EditorPreviewLight, LightRangeAuthorship, RENDER_DEFAULT_QUALITY_PROFILE_HOOK,
    RENDER_QUALITY_PROFILE_HOOK, RenderQualityProfile, RenderingQuality, RenderingQualityProfiles,
    RenderingQualitySettings, ShadowFilteringQuality, ShadowRangeAuthorship,
    estimate_directional_shadow_bytes, estimate_shadow_allocation_bytes,
};
pub use quality_policy::{RenderQualityPolicyPlugin, RenderQualityPolicySet};
pub use sun::LunarSunShadow;

/// Persisted presentation preference for runtime communication-link beams.
///
/// The link topology and its authored up/down appearance remain scene facts;
/// this setting owns only whether that presentation is enabled for the local
/// viewer. The default is deliberately off so a scenario never gains extra
/// visual clutter merely by declaring a communication graph.
#[derive(
    bevy::prelude::Resource,
    serde::Serialize,
    serde::Deserialize,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Debug,
    Default,
)]
pub struct CommunicationLineSettings {
    /// Show runtime-generated communication lines.
    #[serde(default)]
    pub show: bool,
}

/// Scene-authored bloom override, if the composed USD environment provides one.
/// `None` means the Graphics bloom setting remains authoritative; `Some(0.0)`
/// is an explicit authored request to disable bloom.
#[derive(bevy::prelude::Resource, Clone, Copy, PartialEq, Debug, Default)]
pub struct SceneBloomOverride {
    pub intensity: Option<f32>,
}

/// Concrete render-camera binding precedes consumers of the shared target key.
/// Render hosts use this boundary before synchronizing overlay cameras.
#[derive(bevy::ecs::schedule::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RenderCameraBindingSet;

/// This entity's mesh asset is immutable and may be shared by other entities.
/// Entity-specific mesh writers must attach a private asset and remove this
/// marker before changing geometry or vertex attributes.
#[derive(bevy::prelude::Component, bevy::prelude::Reflect, Clone, Copy, Debug)]
#[reflect(Component)]
pub struct SharedMeshAsset;

impl lunco_settings::SettingsSection for CommunicationLineSettings {
    const KEY: &'static str = "communication_lines";
}

/// The systems that BIND a look intent (`PbrLook`, …) onto an entity as a
/// concrete render component — everything in `lunco-render-bevy` that queues
/// `insert(MeshMaterial3d(..))` for a changed look.
///
/// This set exists to make the binders *nameable*, not to carry an ordering
/// contract. The ordering problem it was briefly used for is solved structurally
/// instead: the USD projector — which despawns and rebuilds the subtree of any
/// edited prim — runs in **`PreUpdate`**, a frame earlier than every binder here.
/// So a binder cannot queue an insert against an entity the projector is about to
/// despawn, and no binder has to remember to opt into an ordering rule (7 crates
/// bind looks; a rule each of them must remember is a rule that gets forgotten).
#[derive(bevy::ecs::schedule::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LookRebind;
