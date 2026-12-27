//! LunCoSim shader appearance — **render-free**.
//!
//! This crate is the *intent* half of the custom-shader boundary. It names no
//! material, no render pipeline, and no `bevy_pbr` type, so a domain crate can
//! depend on it without linking `bevy_render` → wgpu/naga. The concrete
//! `ShaderMaterial` (the `AsBindGroup`) it describes lives in `lunco-render-bevy`,
//! the one crate allowed to name `bevy_pbr`.
//!
//! ## What lives here
//! - [`dyn_params`] — the **WESL-reflected parameter schema**. Each `.wesl`
//!   declares its own `struct Material` (real field names) plus `//!@` annotation
//!   comments (UI ranges, defaults, engine-filled fields); [`ParamSchema`] parses
//!   that source into name → std140 offset, and [`ParamValue`]s pack into the
//!   opaque 512-byte uniform block at those offsets. **No parameter names, ranges
//!   or defaults are hardcoded in Rust** — adding a parameter is editing a shader.
//! - [`look`] — [`ShaderLook`], the appearance **intent**: a shader *path*, an open
//!   `BTreeMap` of named params, and named [`TextureLayer`]s. Insert it next to
//!   `Mesh3d`; `lunco-render-bevy` binds it.
//! - [`vertex`] — custom render-free geometry semantics: CDLOD morph targets and
//!   [`ATTRIBUTE_GLOBE_DIRECTION`]. A `MeshVertexAttribute` is `bevy_mesh`, hence
//!   render-free, so the contract lives here between mesh authors and shaders.
//! - [`catalog`] — the pickable-[`ShaderCatalog`] and the WESL starting templates
//!   (`CreateShader`). Plain strings + schema reflection.
//! - [`naming`] — [`to_snake_case`], the camelCase-USD → snake_case-WESL bridge
//!   both authoring paths share.
//!
//! See `docs/architecture/render-decoupling.md`.

pub mod catalog;
pub mod dyn_params;
pub mod engine_params;
/// Native asset-worker shader raster preparation and typed texture sources.
pub mod image_loader;
pub mod image_mips;
pub mod look;
pub mod medium;
pub mod naming;
pub mod regolith_detail;
pub mod shader_stage;
pub mod surface;
pub mod vertex;

pub use catalog::{
    ShaderCatalog, ShaderEntry, is_prop_pickable_source, shader_template, shader_template_kinds,
};
pub use dyn_params::{ParamField, ParamSchema, ParamType, ParamValue, UiKind};
pub use engine_params::{AttrRead, EngineParam, EngineParams, EngineSource, engine_params};
pub use image_loader::{
    ColorMip, LinearMip, LuncoImagePlugin, NormalMip, PreparedShaderImage, ShaderTexture,
};
pub use image_mips::{Rgba8MipMode, rgba8_mip_chain, rgba16_mip_chain};
pub use look::{
    ShaderLook, ShaderLookApplySet, ShaderLookBound, ShaderLookKey, ShaderLookReady,
    ShaderLookSourceInterface, TextureLayer,
};
pub use medium::{FIELD_MEDIUM_CAPABILITY, MediumBound, UNIFORM_MEDIUM_CAPABILITY};
pub use naming::to_snake_case;
pub use regolith_detail::RegolithDetail;
/// Producer of the runtime findings about shaders that cannot be drawn.
pub const SHADER_DIAGNOSTIC_PRODUCER: &str = "shader-render";

pub use shader_stage::{
    ShaderStage, ShaderStageError, VOLUME_FUNCTION, declares_volume, source_line,
    validate_shader_stage, validate_shader_syntax,
};
pub use surface::SURFACE_FUNCTION_CAPABILITY;
pub use vertex::{
    ATTRIBUTE_GLOBE_DIRECTION, ATTRIBUTE_MORPH_EDGE, ATTRIBUTE_MORPH_NORMAL, ATTRIBUTE_MORPH_TARGET,
};
