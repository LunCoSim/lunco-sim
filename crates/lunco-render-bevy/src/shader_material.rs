//! General **`ShaderMaterial`** — one material, any WESL, chosen per-instance.
//!
//! This is the `AsBindGroup` half of the custom-shader boundary, and the reason
//! this crate exists: it is what forces `bevy_pbr` → `bevy_render` → wgpu + naga.
//! The *intent* half — [`ShaderLook`](lunco_materials::ShaderLook), the reflected
//! [`ParamSchema`], the shader catalog, the vertex attribute — stays render-free in
//! `lunco-materials`, so a domain crate can describe a shader look without linking
//! a GPU stack. See `docs/architecture/render-decoupling.md`.
//!
//! This is the *one* Rust material you ever need for custom shaders. After it
//! exists, new shaders are pure `.wesl` files (+ optional USD properties) — no
//! Rust. It is engine-agnostic: nothing here is USD-specific. USD is just *one*
//! way to author it (the USD→material binding lives in `lunco-usd-sim`'s
//! `apply_usd_shader_materials`, deterministically ordered so it can never race
//! a downstream consumer); the live `SetObjectProperty` command is another.
//!
//! ## Why one material can drive many shaders
//! Bevy resolves `fragment_shader()` per material *type*, not per instance. To let
//! each object pick its own `.wesl`, we:
//! 1. Store the per-object `Handle<Shader>` in the material (loaded from an
//!    **asset path**, so editing the `.wesl` on disk hot-reloads).
//! 2. Carry that handle into the pipeline key via `bind_group_data`
//!    (`Handle<Shader>` is `Clone + Eq + Hash` — all a plain `Material` key needs;
//!    `ExtendedMaterial` would additionally require `Copy`, which a handle isn't,
//!    so we deliberately use a *plain* `Material`).
//! 3. Override [`Material::specialize`] to overwrite `descriptor.fragment.shader`
//!    with the per-instance handle.
//!
//! ## Uniform contract — each `.wesl` declares its OWN params (`@binding(0)`)
//! Every shader declares a `Material` struct with real field names; the engine
//! reflects the layout (field names → std140 offsets) and the `//!@` annotation
//! comments (UI ranges, defaults, engine-filled fields) straight out of the
//! source (see [`lunco_materials::dyn_params`]). Values are stored by name and packed into
//! the opaque [`raw`](ShaderMaterial::raw) block at the reflected offsets.
//! When a look supplies a separate vertex shader, both linked stages read this
//! same block and therefore MUST declare the same `Material` field order and
//! types. The fragment schema is the one reflected and packed; a separate vertex
//! layout would reinterpret unrelated values.
//! ```wgsl
//! //!@ui      albedo  color "Albedo"
//! //!@default albedo  0.5,0.5,0.5
//! struct Material { albedo: vec3<f32>, opacity: f32 }
//! @group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;
//! ```
//! Terrain shaders additionally declare the heightfield (non-filterable,
//! fetched with `textureLoad`):
//! ```wgsl
//! @group(constants::MATERIAL_BIND_GROUP) @binding(1) var height_map: texture_2d<f32>;
//! ```
//! and optionally the horizon shadow cache (filterable `R8Unorm`,
//! sampled with `textureSampleLevel` using the shadow sampler):
//! ```wgsl
//! @group(constants::MATERIAL_BIND_GROUP) @binding(10) var shadow_cache: texture_2d<f32>;
//! @group(constants::MATERIAL_BIND_GROUP) @binding(11) var shadow_sampler: sampler;
//! ```
//! Raster, detail, globe and shadow samplers use bindings 3, 18, 5 and 11.
//! The renderer owns these four profiles independently of image assets.
//! A plain `Material` is unlit by default; the `.wesl` returns its own colour
//! (it may shade using `VertexOutput.world_normal` if it wants form).

use bevy::ecs::system::{SystemParamItem, lifetimeless::SRes};
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{LodMorph, Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::{
    render_asset::RenderAssets,
    render_resource::{
        AsBindGroup, AsBindGroupError, BindGroupBuilder, BindGroupLayout, BindGroupLayoutEntry,
        BindingType, BufferBindingType, BufferInitDescriptor, BufferUsages,
        RenderPipelineDescriptor, Sampler, SamplerBindingType, ShaderStages, ShaderType,
        SpecializedMeshPipelineError, TextureSampleType, TextureViewDimension,
        UnpreparedBindingResource,
    },
    renderer::RenderDevice,
    texture::{FallbackImage, GpuImage},
};
use bevy::shader::{Shader, ShaderDefVal, ShaderRef, Source as ShaderSource};
use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};

use crate::volume_grid::GRID_BINDING;
use lunco_materials::dyn_params::{self, ParamSchema, ParamValue, shader_capabilities};
use lunco_materials::{
    ATTRIBUTE_GLOBE_DIRECTION, ATTRIBUTE_MORPH_EDGE, ATTRIBUTE_MORPH_NORMAL,
    ATTRIBUTE_MORPH_TARGET, ShaderCatalog, to_snake_case,
};

/// A general custom-shader material whose parameters are **dynamic**: each
/// `.wesl` declares its own `Material` uniform struct (real field names), the
/// engine reflects that layout from the shader source ([`ParamSchema`]),
/// values are stored by name in [`values`](Self::values), and packed into a
/// fixed 512-byte opaque block ([`raw`](Self::raw)) at the reflected offsets.
/// No parameter names/ranges/defaults are hardcoded in Rust. A fresh material
/// has an empty schema (packs all-zero) until the reflect system derives one
/// from its shader source.
#[derive(Asset, TypePath, Debug, Clone)]
pub struct ShaderMaterial {
    /// Opaque uniform block (512 bytes). Its field layout is the *shader's* —
    /// each `.wesl` reinterprets these bytes through its own `Material`
    /// struct. Built from [`values`](Self::values) via
    /// [`schema`](Self::schema); never edit directly, use `set*`.
    pub raw: [Vec4; dyn_params::BLOCK_VEC4S],
    /// Terrain heightfield (R32Float world heights) for ray-marched sun
    /// shadows, written by `lunco-environment`'s horizon system. Sampled
    /// with `textureLoad` — R32Float is non-filterable in core WebGPU.
    /// `None` binds Bevy's neutral image binding; shaders that don't declare the
    /// binding are unaffected.
    pub height_map: Option<Handle<Image>>,
    /// **Layer maps** (terrain layered pipeline, `terrain_layered.wesl`). All
    /// `Option` + filterable float; `None` binds Bevy's neutral image binding, and a
    /// shader that doesn't declare the binding is unaffected (same contract as
    /// `height_map`). Sampled by planar UV (`in.uv`), `has_*`-guarded so a
    /// missing map falls back to the procedural look rather than erroring.
    ///
    /// Albedo/colour layer — a real raster (e.g. the NASA lunar colour mosaic
    /// downloaded via `Assets.toml`) blended over the procedural regolith.
    pub albedo_map: Option<Handle<Image>>,
    /// Mineral/classification layer — a class-id or composition raster tinted
    /// through a palette LUT in the shader (also serves science-zone overlays).
    pub mineral_map: Option<Handle<Image>>,
    /// Packed scalar data layers in one RGBA to stay under WebGPU binding
    /// limits: **R=roughness G=ambient-occlusion B=rock-density A=hazard**.
    /// Channel routing lives in the layer stack (`ChannelMap`).
    pub surface_map: Option<Handle<Image>>,
    /// Object-local normal layer — perturbs the procedural bump normal after
    /// the consuming shader transforms it through the mesh instance. Typically
    /// DEM-local ENU and DEM-derived (Sobel). This slot does not imply a tangent
    /// basis or a global/render-world coordinate frame.
    pub normal_map: Option<Handle<Image>>,
    /// **Horizon shadow cache** (terrain shaders, `lunco-environment`'s horizon
    /// system). A filterable `R8Unorm` texture whose texels carry the
    /// sun-visibility (0..1) from the SAME ray-march as
    /// `heightfield_sun.wesl::sun_visibility`, drawn once per sun-direction
    /// change by `horizon_cache` instead of per pixel. The terrain fragment shader does a single
    /// `textureSampleLevel` of this (guarded by the `shadow_cache_on` uniform)
    /// instead of the configured march loop. `None` binds Bevy's neutral image binding;
    /// shaders that don't declare the binding are unaffected (same contract as
    /// `height_map` / the layer maps). Sampled by planar UV (`in.uv`).
    pub shadow_cache: Option<Handle<Image>>,
    /// Site-local continuation albedo. The lunar-surface continuation shader
    /// uses this alongside the independent body-wide `albedo_map`.
    pub continuation_albedo_map: Option<Handle<Image>>,
    /// Site-local packed roughness/AO data, independent of the body's ordinary
    /// `surface_map`.
    pub continuation_surface_map: Option<Handle<Image>>,
    /// Sparse surface annotation records; no filtering or sampler.
    pub surface_annotations: Option<Handle<Image>>,
    /// Optional repeatable surface detail, separate from georeferenced maps.
    pub detail_albedo_map: Option<Handle<Image>>,
    /// Tangent-space normal detail at the authored material scale.
    pub detail_normal_map: Option<Handle<Image>>,
    /// Detail scalars: R=roughness, G=ambient occlusion.
    pub detail_surface_map: Option<Handle<Image>>,
    /// Authored displacement raster. Linear scalar values retain native precision.
    pub displacement_map: Option<Handle<Image>>,
    /// Regional reflectance with coverage-premultiplied RGB and alpha mask.
    pub regional_albedo_map: Option<Handle<Image>>,
    /// World-aligned local terrain normal page.
    pub terrain_relief_map: Option<Handle<Image>>,
    /// Per-instance fragment shader. **Not** a bind-group resource — it drives
    /// pipeline specialization (see [`ShaderMaterial::specialize`]) and is kept
    /// as a strong handle so the asset stays loaded.
    pub shader: Handle<Shader>,
    /// The fragment stage made from [`shader`](Self::shader) when it is a volume
    /// shader (`volume_stage`). It drives the pipeline; the schema and the
    /// parameters stay those of `shader`.
    pub volume_stage: Option<Handle<Shader>>,
    /// The texture that holds the grid of a volume shader that declares one. The
    /// renderer gives and fills it (`volume_grid`).
    pub volume_grid: Option<Handle<Image>>,
    /// Optional per-instance **vertex** shader (e.g. the CDLOD geomorph). Like
    /// [`shader`](Self::shader) it drives pipeline specialization, not the bind
    /// group. When `Some`, [`specialize`](Self::specialize) swaps
    /// `descriptor.vertex.shader` and extends the vertex layout with
    /// the custom geometry semantics required by that stage. `None` (the common
    /// case) = Bevy's default mesh vertex shader, so the fragment-only path is
    /// unchanged. A supplied vertex shader must declare the exact same
    /// `Material` uniform ABI as the fragment shader; the fragment schema owns
    /// packing for both stages. The vertex source must support both native
    /// forward and `PREPASS_PIPELINE` output interfaces.
    pub vertex_shader: Option<Handle<Shader>>,
    /// The vertex shader declares [`LOD_MORPH`]. The reflection of the shader's
    /// source keeps this current. Not a bind-group resource.
    pub(crate) vertex_lod_morph: bool,
    /// Reflected parameter layout for [`shader`](Self::shader). Starts with the
    /// built-in layout and is replaced when the shader source is available.
    /// Cheap shared `Arc`. Not a bind-group resource.
    pub schema: Arc<ParamSchema>,
    /// Authored/live parameter values by name; packed into `raw` on change.
    /// Not a bind-group resource.
    pub values: BTreeMap<String, ParamValue>,
    /// Blend mode, surfaced through [`Material::alpha_mode`]. Not a bind-group
    /// resource — it selects the render pipeline.
    ///
    /// `Opaque` by default, which is right for every solid procedural surface
    /// (terrain, panels, struts). An emissive VOLUME needs `Blend`: an exhaust
    /// plume that cannot be seen through is a solid cone.
    pub alpha_mode: AlphaMode,
    /// Render both faces (authored `doubleSided` on the gprim). Not a bind-group
    /// resource — it drives pipeline specialization (`cull_mode: None`) through
    /// [`ShaderKey`]. It applies only to authored gprims; procedural camera
    /// backgrounds use the fullscreen pass and have no mesh faces to cull.
    pub double_sided: bool,
    /// The normals of the mesh are also its globe directions (see
    /// `ShaderLook::radial_normals`). Not a bind-group resource: it selects the
    /// vertex layout through [`ShaderKey`].
    pub radial_normals: bool,
    /// Size of the image a marched volume is drawn into. Not a bind-group
    /// resource: [`ShaderKey`] carries it to the pipeline of a see-through volume
    /// (see `volume_resolution`).
    pub volume_resolution: lunco_render::VolumeResolution,
    /// Part of this material in drawing ground (`ground_pass`). It drives the
    /// pipeline.
    pub(crate) ground: GroundPass,
}

/// What a material does for ground that is shaded once per pixel (`ground_pass`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum GroundPass {
    #[default]
    None,
    /// A tile that only records its place for each pixel, with this fragment stage.
    Record(Handle<Shader>),
    /// Shades what the tiles recorded. This vertex stage covers the view.
    Shade(Handle<Shader>),
}

/// The shared empty schema (created once). A fresh material carries this until
/// the reflect system derives a real schema from its shader source.
fn empty_schema_arc() -> Arc<ParamSchema> {
    static EMPTY: OnceLock<Arc<ParamSchema>> = OnceLock::new();
    EMPTY
        .get_or_init(|| Arc::new(ParamSchema::default()))
        .clone()
}

impl Default for ShaderMaterial {
    fn default() -> Self {
        // Empty schema + no values: packs all-zero until the reflect system
        // derives the real layout from the shader. The material doesn't render
        // before its shader loads (the pipeline can't build), so there's no
        // black flash; authored/engine values are stored by name and applied
        // the moment the schema lands.
        Self {
            raw: [Vec4::ZERO; dyn_params::BLOCK_VEC4S],
            height_map: None,
            albedo_map: None,
            mineral_map: None,
            surface_map: None,
            normal_map: None,
            shadow_cache: None,
            continuation_albedo_map: None,
            continuation_surface_map: None,
            surface_annotations: None,
            detail_albedo_map: None,
            detail_normal_map: None,
            detail_surface_map: None,
            displacement_map: None,
            regional_albedo_map: None,
            terrain_relief_map: None,
            shader: Handle::default(),
            volume_stage: None,
            volume_grid: None,
            vertex_shader: None,
            vertex_lod_morph: false,
            schema: empty_schema_arc(),
            values: BTreeMap::new(),
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            volume_resolution: lunco_render::VolumeResolution::Full,
            radial_normals: false,
            ground: GroundPass::None,
        }
    }
}

impl ShaderMaterial {
    /// Rebuilds the GPU uniform block from `values` (+ schema defaults).
    pub fn repack(&mut self) {
        self.raw = self.schema.pack(&self.values);
    }
    /// Assigns a reflected schema (from the shader source) and repacks.
    pub fn set_schema(&mut self, schema: Arc<ParamSchema>) {
        self.schema = schema;
        self.repack();
    }
    /// Inserts/updates a value WITHOUT repacking. Reuses the existing slot when
    /// the key is already present, so the hot re-write path doesn't allocate a
    /// `String` every call (MAT-2). Caller must `repack()` afterwards.
    fn set_value(&mut self, name: &str, v: ParamValue) {
        if let Some(slot) = self.values.get_mut(name) {
            *slot = v;
        } else {
            self.values.insert(name.to_string(), v);
        }
    }
    /// Sets a parameter by name and repacks.
    pub fn set(&mut self, name: &str, v: ParamValue) {
        self.set_value(name, v);
        self.repack();
    }
    /// Applies several named writes and repacks ONCE at the end, rather than a
    /// full 512-byte `repack()` per `set` (MAT-1). Use on multi-param write
    /// paths such as the per-frame engine-field update in the horizon system.
    pub fn set_many<I, S>(&mut self, entries: I)
    where
        I: IntoIterator<Item = (S, ParamValue)>,
        S: AsRef<str>,
    {
        let mut wrote = false;
        for (name, v) in entries {
            self.set_value(name.as_ref(), v);
            wrote = true;
        }
        if wrote {
            self.repack();
        }
    }
    /// Current value for `name` (or its schema default).
    pub fn get(&self, name: &str) -> Option<ParamValue> {
        self.values
            .get(name)
            .copied()
            .or_else(|| self.schema.field(name).and_then(|f| f.default))
    }
    pub fn set_scalar(&mut self, name: &str, v: f32) {
        self.set(name, ParamValue::F32(v));
    }
    pub fn get_scalar(&self, name: &str) -> Option<f32> {
        match self.get(name)? {
            ParamValue::F32(v) => Some(v),
            ParamValue::I32(v) => Some(v as f32),
            ParamValue::U32(v) => Some(v as f32),
            _ => None,
        }
    }
    pub fn set_color(&mut self, name: &str, rgb: [f32; 3]) {
        self.set(name, ParamValue::Vec4([rgb[0], rgb[1], rgb[2], 1.0]));
    }
    pub fn get_color(&self, name: &str) -> Option<[f32; 3]> {
        match self.get(name)? {
            ParamValue::Vec4(v) => Some([v[0], v[1], v[2]]),
            ParamValue::Vec3(v) => Some(v),
            _ => None,
        }
    }
    pub fn set_vec4(&mut self, name: &str, v: Vec4) {
        self.set(name, ParamValue::Vec4(v.to_array()));
    }
    pub fn get_vec4(&self, name: &str) -> Option<Vec4> {
        match self.get(name)? {
            ParamValue::Vec4(v) => Some(Vec4::from_array(v)),
            _ => None,
        }
    }
    pub fn get_vec3(&self, name: &str) -> Option<Vec3> {
        match self.get(name)? {
            ParamValue::Vec3(v) => Some(Vec3::from_array(v)),
            _ => None,
        }
    }
}

/// Declared by a vertex shader that moves a vertex by the distance between the
/// camera and its place in the mesh, from `morph_start` to `morph_end`, and reads
/// nothing else for its position but `morph_floor`, `stitch_edges`, the mesh and
/// the transform.
pub(crate) const LOD_MORPH: &str = "lunco.vertex.lod-morph.v1";

/// Pipeline key carrying the per-instance shader handles into `specialize`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ShaderKey {
    /// The stage that the pipeline runs: a volume's own, or the authored shader.
    fragment: Handle<Shader>,
    /// `Some` → swap the vertex stage too + bind the morph-target attribute.
    vertex_shader: Option<Handle<Shader>>,
    /// `true` → `cull_mode: None` (authored `doubleSided`).
    double_sided: bool,
    volume: bool,
    /// The volume is drawn into a small image, one texel for a block of pixels
    /// with this side.
    volume_block: Option<u32>,
    /// `true` → the normals are also the globe directions.
    radial_normals: bool,
    ground: GroundPass,
}

impl From<&ShaderMaterial> for ShaderKey {
    fn from(m: &ShaderMaterial) -> Self {
        // Only the sorted transparent phase has a place for the small image. It has
        // no depth to test, which a page needs (see `WEBGL`).
        let reducible = !WEBGL
            && m.volume_stage.is_some()
            && matches!(
                m.alpha_mode,
                AlphaMode::Blend | AlphaMode::Premultiplied | AlphaMode::Add
            );
        Self {
            fragment: m.volume_stage.as_ref().unwrap_or(&m.shader).clone(),
            vertex_shader: m.vertex_shader.clone(),
            double_sided: m.double_sided,
            volume: m.volume_stage.is_some(),
            volume_block: m.volume_resolution.block().filter(|_| reducible),
            radial_normals: m.radial_normals,
            ground: m.ground.clone(),
        }
    }
}

fn image_for_binding<'a>(
    handle: Option<&Handle<Image>>,
    images: &'a RenderAssets<GpuImage>,
    fallback: &'a GpuImage,
) -> Result<&'a GpuImage, AsBindGroupError> {
    match handle {
        Some(handle) => images.get(handle).ok_or(AsBindGroupError::RetryNextUpdate),
        None => Ok(fallback),
    }
}

fn validate_filterable_image(
    image: &GpuImage,
    binding: u32,
    render_device: &RenderDevice,
) -> Result<(), AsBindGroupError> {
    let Some(sample_type) = image
        .texture_descriptor
        .format
        .sample_type(None, Some(render_device.features()))
    else {
        return Err(AsBindGroupError::InvalidSamplerType(
            binding,
            "None".to_string(),
            "[Float { filterable: true }]".to_string(),
        ));
    };
    if !matches!(sample_type, TextureSampleType::Float { filterable: true }) {
        return Err(AsBindGroupError::InvalidSamplerType(
            binding,
            format!("{sample_type:?}"),
            "[Float { filterable: true }]".to_string(),
        ));
    }
    Ok(())
}

/// A page draws with WebGL, and Bevy defines `WEBGL2` for its shaders. One draw
/// gets sixteen textures there, of which Bevy's view uses up to six, so a page
/// leaves out the maps marked `true` in the last column of [`material_textures`]
/// and `WEBGL2` removes the layers that read them. A shader cannot load the
/// scene's depth either, so there the near side of a volume draws it and the depth
/// test decides: a solid part inside does not cut it, and a camera inside sees none.
pub(crate) const WEBGL: bool = cfg!(target_arch = "wasm32");

// One table supplies both the layout and the texture resources.
// Binding, material field, filterable, left out with WebGL.
macro_rules! material_textures {
    ($visit:ident) => {
        $visit! {
            (1, height_map, false, false),
            (2, albedo_map, true, false),
            (4, mineral_map, true, true),
            (6, surface_map, true, false),
            (8, normal_map, true, false),
            (10, shadow_cache, true, false),
            (12, continuation_albedo_map, true, true),
            (14, continuation_surface_map, true, true),
            (16, surface_annotations, false, false),
            (17, detail_albedo_map, true, false),
            (19, detail_normal_map, true, false),
            (21, detail_surface_map, true, false),
            (23, displacement_map, true, false),
            (25, regional_albedo_map, true, true),
            (27, terrain_relief_map, true, true),
        }
    };
}

// Binding, U repeat, V repeat, use configured raster anisotropy.
const SAMPLER_PROFILES: [(u32, bool, bool, bool); 4] = [
    (3, false, false, true),
    (18, true, true, true),
    (5, true, false, true),
    (11, false, false, false),
];

#[derive(Resource, Clone, Copy)]
pub struct ShaderSamplerQuality(u16);

fn extract_sampler_quality(
    mut commands: Commands,
    settings: bevy::render::Extract<Res<lunco_render::RenderingQualitySettings>>,
) {
    if settings.is_changed() {
        commands.insert_resource(ShaderSamplerQuality(
            settings.terrain_derived_texture_anisotropy,
        ));
    }
}

fn invalidate_sampler_quality(
    settings: Res<lunco_render::RenderingQualitySettings>,
    mut last: Local<Option<u16>>,
    mut materials: ResMut<Assets<ShaderMaterial>>,
) {
    let current = settings.terrain_derived_texture_anisotropy;
    if last
        .replace(current)
        .is_some_and(|previous| previous != current)
    {
        // Iterating mutably queues Modified events for all materials.
        materials.iter_mut().for_each(|_| {});
    }
}

impl AsBindGroup for ShaderMaterial {
    type Data = ShaderKey;
    type Param = (
        SRes<RenderAssets<GpuImage>>,
        SRes<FallbackImage>,
        SRes<ShaderSamplerQuality>,
        Local<'static, BTreeMap<u16, [Sampler; 4]>>,
    );

    fn label() -> &'static str {
        "ShaderMaterial"
    }

    fn build_bind_group(
        &self,
        _layout: &BindGroupLayout,
        render_device: &RenderDevice,
        (images, fallback, quality, samplers): &mut SystemParamItem<'_, '_, Self::Param>,
        _force_no_bindless: bool,
        output: &mut BindGroupBuilder,
    ) -> Result<(), AsBindGroupError> {
        macro_rules! bind_textures {
            ($(($binding:literal, $field:ident, $filterable:literal, $optional:literal),)*) => {
                $(
                    if !(WEBGL && $optional) {
                        let image = image_for_binding(self.$field.as_ref(), images, &fallback.d2)?;
                        if $filterable {
                            validate_filterable_image(image, $binding, render_device)?;
                        }
                        output.binding_resources.push((
                            $binding,
                            UnpreparedBindingResource::TextureView(
                                TextureViewDimension::D2,
                                image.texture_view.clone(),
                            ),
                        ));
                    }
                )*
            };
        }
        material_textures!(bind_textures);
        if !WEBGL {
            let grid = image_for_binding(self.volume_grid.as_ref(), images, &fallback.d3)?;
            output.binding_resources.push((
                GRID_BINDING,
                UnpreparedBindingResource::TextureView(
                    TextureViewDimension::D3,
                    grid.texture_view.clone(),
                ),
            ));
        }
        let profiles = samplers.entry(quality.0).or_insert_with(|| {
            SAMPLER_PROFILES.map(|(_, repeat_u, repeat_v, anisotropic)| {
                use bevy::image::{ImageAddressMode, ImageSamplerDescriptor};
                let mut descriptor = ImageSamplerDescriptor::linear();
                if repeat_u {
                    descriptor.address_mode_u = ImageAddressMode::Repeat;
                }
                if repeat_v {
                    descriptor.address_mode_v = ImageAddressMode::Repeat;
                }
                if anisotropic {
                    descriptor.set_anisotropic_filter(quality.0);
                }
                render_device.create_sampler(&descriptor.as_wgpu())
            })
        });
        for ((binding, ..), sampler) in SAMPLER_PROFILES.iter().zip(profiles.iter()) {
            output.binding_resources.push((
                *binding,
                UnpreparedBindingResource::Sampler(SamplerBindingType::Filtering, sampler.clone()),
            ));
        }
        let mut uniform = bevy::render::render_resource::encase::UniformBuffer::new(Vec::new());
        uniform.write(&self.raw).unwrap();
        output.binding_resources.push((
            0,
            UnpreparedBindingResource::Buffer(render_device.create_buffer_with_data(
                &BufferInitDescriptor {
                    label: None,
                    usage: BufferUsages::UNIFORM,
                    contents: uniform.as_ref(),
                },
            )),
        ));
        Ok(())
    }

    fn bind_group_data(&self) -> Self::Data {
        ShaderKey::from(self)
    }

    fn bind_group_layout_entries(
        _render_device: &RenderDevice,
        _force_no_bindless: bool,
    ) -> Vec<BindGroupLayoutEntry> {
        let mut entries = vec![BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT | ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: Some(<[Vec4; dyn_params::BLOCK_VEC4S] as ShaderType>::min_size()),
            },
            count: None,
        }];
        macro_rules! texture_layout {
            ($(($binding:literal, $field:ident, $filterable:literal, $optional:literal),)*) => {
                $(
                    if !(WEBGL && $optional) {
                        entries.push(BindGroupLayoutEntry {
                            binding: $binding,
                            visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                            ty: BindingType::Texture {
                                sample_type: TextureSampleType::Float { filterable: $filterable },
                                view_dimension: TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        });
                    }
                )*
            };
        }
        material_textures!(texture_layout);
        if !WEBGL {
            entries.push(BindGroupLayoutEntry {
                binding: GRID_BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            });
        }
        entries.extend(
            SAMPLER_PROFILES
                .iter()
                .map(|(binding, ..)| BindGroupLayoutEntry {
                    binding: *binding,
                    visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                }),
        );
        entries
    }
}

impl Material for ShaderMaterial {
    /// Bevy folds this into the material's pipeline properties, so a `Blend`
    /// material sorts back-to-front and stops writing depth without anything here
    /// touching the descriptor.
    fn alpha_mode(&self) -> AlphaMode {
        self.alpha_mode
    }

    fn opaque_render_method(&self) -> bevy::material::OpaqueRendererMethod {
        match self.ground {
            GroundPass::Record(_) => bevy::material::OpaqueRendererMethod::Deferred,
            _ => bevy::material::OpaqueRendererMethod::Forward,
        }
    }

    /// Custom vertex stages may read the shared material uniform in a depth-only
    /// pass. Register Bevy's native prepass program so its material-binding and
    /// draw selection retain that group before per-instance specialization.
    fn prepass_vertex_shader() -> ShaderRef {
        "embedded://bevy_pbr/prepass/prepass.wesl".into()
    }

    /// Only an authored vertex stage can read the parameters, the camera or the
    /// time in a depth pass. Without one, depth comes from the mesh alone.
    fn uses_prepass_vertex_shader(&self) -> bool {
        self.vertex_shader.is_some()
    }

    /// The renderer keeps a shadow map with ground in it for as long as the shape
    /// of the ground does not follow the camera.
    fn lod_morph(&self) -> Option<LodMorph> {
        if !self.vertex_lod_morph {
            return None;
        }
        let [start, end, floor] = ["morph_start", "morph_end", "morph_floor"]
            .map(|name| self.get_scalar(name).unwrap_or_default());
        let stitch = match self.get("stitch_edges") {
            Some(ParamValue::Vec4(edges)) => edges,
            _ => [0.0; 4],
        };
        let mut revision = bevy::platform::hash::FixedHasher.build_hasher();
        for value in stitch.into_iter().chain([floor]) {
            value.to_bits().hash(&mut revision);
        }
        // Without a band the shader ignores the distance.
        let banded = end > start;
        banded.hash(&mut revision);
        Some(LodMorph {
            start: if banded { start } else { f32::INFINITY },
            end,
            revision: revision.finish(),
        })
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Bevy marks the actual pass in the vertex definitions. View-level
        // prepass key bits also occur on main pipelines and cannot distinguish it.
        let is_prepass = descriptor.vertex.shader_defs.iter().any(|definition| {
            matches!(definition, ShaderDefVal::Bool(name, true) if name == "PREPASS_PIPELINE")
        });
        // Authored `doubleSided` — every pass, including the shadow/prepass ones:
        // a single-sided shadow of a double-sided surface peels away from it.
        if key.bind_group_data.double_sided {
            descriptor.primitive.cull_mode = None;
        }
        if !is_prepass {
            if key.bind_group_data.volume && WEBGL {
                if let Some(depth) = descriptor.depth_stencil.as_mut() {
                    depth.depth_write_enabled = Some(false);
                }
            } else if key.bind_group_data.volume {
                // The far side of the geometry draws the volume, once for each
                // pixel, also with the camera inside. It can lie behind a solid
                // part that the volume is in front of, so the ray ends at the
                // scene's depth and the depth test does not decide.
                descriptor.primitive.cull_mode = Some(bevy::render::render_resource::Face::Front);
                if let Some(depth) = descriptor.depth_stencil.as_mut() {
                    depth.depth_compare =
                        Some(bevy::render::render_resource::CompareFunction::Always);
                    depth.depth_write_enabled = Some(false);
                }
            }
            if let Some(fragment) = descriptor.fragment.as_mut() {
                fragment.shader = key.bind_group_data.fragment.clone();
                if let Some(block) = key.bind_group_data.volume_block {
                    fragment.shader_defs.push(ShaderDefVal::UInt(
                        crate::volume_resolution::VOLUME_BLOCK.into(),
                        block,
                    ));
                    for target in fragment.targets.iter_mut().flatten() {
                        target.format = crate::volume_resolution::VOLUME_FORMAT;
                    }
                }
            }
            if key.bind_group_data.volume_block.is_some() {
                // The small image has one sample and no depth attachment.
                descriptor.depth_stencil = None;
                descriptor.multisample.count = 1;
            }
        }
        match &key.bind_group_data.ground {
            GroundPass::Record(shader) if is_prepass => {
                if let Some(fragment) = descriptor.fragment.as_mut() {
                    fragment.shader = shader.clone();
                }
            }
            GroundPass::Shade(shader) if !is_prepass => {
                descriptor.vertex.shader = shader.clone();
                if descriptor.multisample.count == 4 {
                    descriptor
                        .vertex
                        .shader_defs
                        .push("GROUND_SAMPLES_4".into());
                }
                if let Some(fragment) = descriptor.fragment.as_mut() {
                    fragment.shader_defs.push("GROUND_RESOLVE".into());
                    if descriptor.multisample.count == 4 {
                        fragment.shader_defs.push("GROUND_SAMPLES_4".into());
                    }
                }
                descriptor.primitive.cull_mode = None;
                if let Some(depth) = descriptor.depth_stencil.as_mut() {
                    depth.depth_compare =
                        Some(bevy::render::render_resource::CompareFunction::Always);
                    depth.depth_write_enabled = Some(false);
                }
            }
            _ => {}
        }
        // Authored vertex deformation applies to color, depth, normal, and shadow
        // passes. The source selects Bevy's matching output ABI with PREPASS_PIPELINE.
        if let Some(vertex) = &key.bind_group_data.vertex_shader {
            descriptor.vertex.shader = vertex.clone();
            // Only the CDLOD tiles carry the morph attributes; a plain mesh
            // with a custom vertex stage keeps the default P/N/UV layout —
            // asking `get_layout` for attributes the mesh doesn't have is an
            // error, not a fallback.
            if layout.0.contains(ATTRIBUTE_MORPH_TARGET) {
                let vertex_layout = layout.0.get_layout(&[
                    Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
                    Mesh::ATTRIBUTE_NORMAL.at_shader_location(1),
                    Mesh::ATTRIBUTE_UV_0.at_shader_location(2),
                    ATTRIBUTE_MORPH_TARGET.at_shader_location(8),
                    ATTRIBUTE_MORPH_NORMAL.at_shader_location(9),
                    ATTRIBUTE_MORPH_EDGE.at_shader_location(10),
                ])?;
                descriptor.vertex.buffers = vec![vertex_layout];
            } else if layout.0.contains(ATTRIBUTE_GLOBE_DIRECTION)
                || key.bind_group_data.radial_normals
            {
                let globe_direction = if layout.0.contains(ATTRIBUTE_GLOBE_DIRECTION) {
                    ATTRIBUTE_GLOBE_DIRECTION
                } else {
                    Mesh::ATTRIBUTE_NORMAL
                };
                let mut attributes = vec![
                    Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
                    Mesh::ATTRIBUTE_NORMAL.at_shader_location(1),
                ];
                if layout.0.contains(Mesh::ATTRIBUTE_UV_0) {
                    attributes.push(Mesh::ATTRIBUTE_UV_0.at_shader_location(2));
                    descriptor.vertex.shader_defs.push("VERTEX_UVS_A".into());
                    if let Some(fragment) = descriptor.fragment.as_mut() {
                        fragment.shader_defs.push("VERTEX_UVS_A".into());
                    }
                }
                attributes.push(globe_direction.at_shader_location(11));
                let vertex_layout = layout.0.get_layout(&attributes)?;
                descriptor.vertex.buffers = vec![vertex_layout];

                // The globe material owns a dedicated body-direction
                // inter-stage field. Define the same interface variant for
                // both linked stages; the mesh input is the explicit
                // location-11 semantic above.
                descriptor
                    .vertex
                    .shader_defs
                    .push("LUNCO_GLOBE_DIRECTION".into());
                if let Some(fragment) = descriptor.fragment.as_mut() {
                    fragment.shader_defs.push("LUNCO_GLOBE_DIRECTION".into());
                }
            }
        }
        Ok(())
    }
}

/// Plugin: registers the [`ShaderMaterial`] render pipeline.
///
/// **No `load_internal_asset!`** — shaders load from `assets/shaders/*` by path,
/// so they hot-reload when edited (with asset watching enabled).
///
/// This plugin is intentionally *only* the engine-agnostic material. Authoring
/// from USD is a separate, deterministically-ordered system in `lunco-usd-sim`
/// (`apply_usd_shader_materials`) so material application can never race a
/// downstream consumer (e.g. the wheel physics/visual split).
pub struct ShaderMaterialPlugin;

impl Plugin for ShaderMaterialPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<lunco_render::RenderingQualitySettings>();
        app.add_plugins(MaterialPlugin::<ShaderMaterial>::default());
        app.add_systems(
            PostUpdate,
            invalidate_sampler_quality
                .before(bevy::asset::AssetEventSystems)
                .run_if(resource_changed::<lunco_render::RenderingQualitySettings>),
        );
        if let Some(render_app) = app.get_sub_app_mut(bevy::render::RenderApp) {
            render_app.add_systems(bevy::render::ExtractSchedule, extract_sampler_quality);
        }
        app.init_resource::<ShaderSchemas>();
        app.init_resource::<crate::shader_look::ShaderSourceCache>();
        app.init_resource::<ShaderCatalog>();
        // Reflect each shader's `Material` struct → per-material `ParamSchema`.
        app.add_systems(Update, reflect_shader_schemas);
    }
}

/// Builds a [`ShaderMaterial`] from a shader handle + a template (preserves
/// the template's named `values`/`schema` so swapping the `.wesl` keeps tuned
/// params). The reflect system re-derives the schema from the new shader.
pub fn build_shader_material(
    shader: Handle<Shader>,
    mut material: ShaderMaterial,
) -> ShaderMaterial {
    material.shader = shader;
    material
}

/// Sets one named property from a string (the USD-authoring + `SetObjectProperty`
/// text vocabulary). Resolves the field's type from the material's reflected
/// schema, parses, and stores by name. Returns `true` if the value parsed.
///
/// The authored name is normalized to snake_case ([`to_snake_case`]) so
/// USD-conventional camelCase params (`colorA`) land on the snake_case WESL field
/// (`color_a`). The conversion is idempotent for names that are already
/// snake_case, so the inspector / scripting paths (which use the schema's own
/// field names) are unaffected.
pub fn apply_param(m: &mut ShaderMaterial, key: &str, value: &str) -> bool {
    let key = to_snake_case(key);
    let key = key.as_ref();
    let Some(field) = m.schema.field(key) else {
        return false;
    };
    if m.schema.is_engine(key) {
        return false;
    }
    let Some(v) = ParamValue::parse_authoring(field.ty, value) else {
        return false;
    };
    m.set(key, v);
    true
}

/// Reads the current scalar value for `key` (or its schema default), or
/// `None` if `key` isn't a scalar param.
pub fn get_scalar(m: &ShaderMaterial, key: &str) -> Option<f32> {
    m.get_scalar(key)
}

/// Writes a scalar value by `key`. Returns `false` if `key` isn't in the schema.
pub fn set_scalar_value(m: &mut ShaderMaterial, key: &str, v: f32) -> bool {
    if m.schema.field(key).is_some() {
        m.set_scalar(key, v);
        true
    } else {
        false
    }
}

/// Reads the current colour value for `key` as linear RGB.
pub fn get_color(m: &ShaderMaterial, key: &str) -> Option<[f32; 3]> {
    m.get_color(key)
}

/// Writes a colour value by `key` (linear RGB). Returns `false` if unknown.
pub fn set_color_value(m: &mut ShaderMaterial, key: &str, rgb: [f32; 3]) -> bool {
    if m.schema.field(key).is_some() {
        m.set_color(key, rgb);
        true
    } else {
        false
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Shader reflection — derive each material's parameter schema from its
// shader source (no parameter metadata hardcoded in Rust).
// ─────────────────────────────────────────────────────────────────────────

/// Cache of reflected schemas keyed by shader asset, so each `.wesl` is parsed
/// once and shared across all materials using it.
#[derive(Resource, Default)]
pub struct ShaderSchemas {
    map: std::collections::HashMap<AssetId<Shader>, Arc<ParamSchema>>,
    /// The vertex shaders that declare [`LOD_MORPH`].
    lod_morph: std::collections::HashSet<AssetId<Shader>>,
}

impl ShaderSchemas {
    /// Return the cached layout for a loaded shader. The shader-look binder
    /// uses this identity to publish a tile only after the material has the
    /// exact layout used by the shader; it must not re-parse WESL once per
    /// waiting tile.
    pub(crate) fn get(&self, shader: AssetId<Shader>) -> Option<&Arc<ParamSchema>> {
        self.map.get(&shader)
    }

    /// Whether a material's vertex shader declares [`LOD_MORPH`].
    pub(crate) fn morphs_by_distance(&self, vertex: Option<&Handle<Shader>>) -> bool {
        vertex.is_some_and(|vertex| self.lod_morph.contains(&vertex.id()))
    }
}

/// The WESL source of a loaded shader, if it is WESL.
pub(crate) fn wesl_source(shader: &Shader) -> Option<&str> {
    match &shader.source {
        ShaderSource::Wesl(c) => Some(c.as_ref()),
        _ => None,
    }
}

/// Reflects each (re)loaded shader's `Material` struct into a [`ParamSchema`]
/// and assigns it to materials using that shader. Shaders without a `Material`
/// struct reflect to nothing (the material keeps its empty default schema).
pub(crate) fn reflect_shader_schemas(
    mut ev: MessageReader<AssetEvent<Shader>>,
    mut mat_ev: MessageReader<AssetEvent<ShaderMaterial>>,
    shaders: Option<Res<Assets<Shader>>>,
    mut cache: ResMut<ShaderSchemas>,
    mut source_cache: ResMut<crate::shader_look::ShaderSourceCache>,
    mats: Option<ResMut<Assets<ShaderMaterial>>>,
) {
    let (Some(shaders), Some(mut mats)) = (shaders, mats) else {
        return;
    };
    let mut cache_changed = false;
    for e in ev.read() {
        if let AssetEvent::Removed { id } | AssetEvent::Unused { id } = e {
            cache_changed |= cache.map.remove(id).is_some();
            cache_changed |= cache.lod_morph.remove(id);
            continue;
        }
        if let AssetEvent::Added { id } | AssetEvent::Modified { id } = e {
            if let Some(src) = shaders.get(*id).and_then(wesl_source) {
                if shader_capabilities(src).contains(LOD_MORPH) {
                    cache.lod_morph.insert(*id);
                } else {
                    cache.lod_morph.remove(id);
                }
                // Only a shader that draws a surface or a volume has the
                // parameters of a material. A vertex-only companion is a valid
                // Shader asset without them.
                if !source_cache.draws(*id, src) {
                    cache.map.remove(id);
                    cache_changed = true;
                    continue;
                }
                match source_cache.schema(*id, src) {
                    Some(s) => {
                        // Every `//!@engine` field must name a registered
                        // provider AND agree with its type — otherwise the fill
                        // writes bytes the shader reinterprets as something
                        // else. Checked once per (re)load, where the reflected
                        // types are known, and warned rather than packed.
                        lunco_materials::engine_params().validate_schema(&s, &format!("{id:?}"));
                        cache.map.insert(*id, s);
                    }
                    None => {
                        cache.map.remove(id);
                    }
                }
                cache_changed = true;
            }
        }
    }

    // The material sweep below is only meaningful when something changed the
    // (material ↔ schema) relationship this frame: a shader event updated the
    // cache, OR a material was added/modified and may now need a schema. With
    // neither, skip the per-frame `mats.iter()` scan entirely (MAT-6). (A
    // freshly added material whose shader is still loading is re-checked when
    // that shader's `Added` event arrives.)
    let mat_changed = mat_ev
        .read()
        .any(|e| matches!(e, AssetEvent::Added { .. } | AssetEvent::Modified { .. }));
    if !cache_changed && !mat_changed {
        return;
    }

    let todo: Vec<AssetId<ShaderMaterial>> = mats
        .iter()
        .filter(|(_, m)| m.vertex_lod_morph != cache.morphs_by_distance(m.vertex_shader.as_ref()))
        .map(|(id, _)| id)
        .collect();
    for id in todo {
        if let Some(mut m) = mats.get_mut(id) {
            m.vertex_lod_morph = !m.vertex_lod_morph;
        }
    }

    // Assign reflected schemas to materials that don't yet carry them. Find
    // candidates via immutable `iter` (doesn't flag assets dirty), then
    // `get_mut` only the ones that need it (one re-upload each).
    let todo: Vec<(AssetId<ShaderMaterial>, Arc<ParamSchema>)> = mats
        .iter()
        .filter_map(|(id, m)| {
            cache
                .map
                .get(&m.shader.id())
                .filter(|s| !Arc::ptr_eq(s, &m.schema))
                .map(|s| (id, s.clone()))
        })
        .collect();
    for (id, schema) in todo {
        if let Some(mut m) = mats.get_mut(id) {
            m.set_schema(schema);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_materials::ParamSchema;
    use std::sync::Arc;

    fn material_with_schema() -> ShaderMaterial {
        let wgsl = "struct Material {\n\
                    base_color: vec3<f32>,\n\
                    color_a: vec3<f32>,\n\
                    morph_start: f32,\n\
                    }";
        let schema = ParamSchema::parse(wgsl).expect("schema parses");
        let mut m = ShaderMaterial::default();
        m.set_schema(Arc::new(schema));
        m
    }

    #[test]
    fn camelcase_authored_params_land_on_snake_fields() {
        let mut m = material_with_schema();
        // USD-conventional camelCase authoring resolves to the snake_case field.
        assert!(apply_param(&mut m, "colorA", "0.1,0.2,0.3"));
        assert!(apply_param(&mut m, "baseColor", "0.4,0.5,0.6"));
        assert!(apply_param(&mut m, "morphStart", "2.0"));

        assert_eq!(m.get_color("color_a"), Some([0.1, 0.2, 0.3]));
        assert_eq!(m.get_color("base_color"), Some([0.4, 0.5, 0.6]));
        assert_eq!(m.get_scalar("morph_start"), Some(2.0));
        // stored under the canonical snake_case key, not the camelCase input
        assert!(m.values.contains_key("color_a"));
        assert!(!m.values.contains_key("colorA"));
    }

    #[test]
    fn snake_case_authoring_still_works() {
        let mut m = material_with_schema();
        assert!(apply_param(&mut m, "color_a", "0.7,0.8,0.9"));
        assert_eq!(m.get_color("color_a"), Some([0.7, 0.8, 0.9]));
    }

    #[test]
    fn unknown_and_malformed_params_are_rejected_without_a_heuristic_type() {
        let mut m = material_with_schema();
        assert!(!apply_param(&mut m, "not_a_shader_field", "1,2,3"));
        assert!(!apply_param(&mut m, "color_a", "1,not-a-number,3"));
        assert!(!apply_param(&mut m, "color_a", "1,2,3,4"));
        assert!(!m.values.contains_key("not_a_shader_field"));
        assert!(!m.values.contains_key("color_a"));
    }

    /// A fresh `ShaderMaterial` carries an empty schema and packs all-zero; once
    /// its shader's `Material` struct is reflected, named values pack into the
    /// opaque block at the reflected std140 offsets. (Moved here with the material
    /// itself — `lunco-materials` is render-free and no longer names it.)
    #[test]
    fn shader_material_dynamic_packing() {
        let m = ShaderMaterial::default();
        assert_eq!(m.raw[0].x, 0.0, "empty default packs all-zero");
        assert_eq!(m.raw[5].x, 0.0);

        // Reflect a schema from a shader's `Material` struct and apply params by name.
        let schema = ParamSchema::parse(
            "//!@ui albedo color \"Albedo\"\n\
             struct Material { albedo: vec3<f32>, opacity: f32 }\n\
             @group(2) @binding(0) var<uniform> mat: Material;",
        )
        .expect("Material struct reflects");
        let mut m = ShaderMaterial::default();
        m.set_schema(Arc::new(schema));
        m.set("albedo", ParamValue::Vec3([0.4, 0.5, 0.6]));
        m.set_scalar("opacity", 1.0);
        // albedo vec3 @ byte 0 → lane 0 .xyz; opacity f32 @ byte 12 → lane 0 .w.
        assert_eq!(m.raw[0].x, 0.4);
        assert_eq!(m.raw[0].y, 0.5);
        assert_eq!(m.raw[0].z, 0.6);
        assert_eq!(m.raw[0].w, 1.0);
    }
}
