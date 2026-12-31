//! The `ShaderLook` → `ShaderMaterial` binder — the custom-shader half of the
//! render boundary.
//!
//! [`lunco_render::PbrLook`] covers a plain PBR surface; a *custom shader* look is
//! open-ended (the parameter set belongs to the `.wesl`, not to Rust), so domain
//! crates state it as [`lunco_materials::ShaderLook`] — a shader **path**, a
//! `BTreeMap` of named [`ParamValue`](lunco_materials::ParamValue)s, and named
//! [`TextureLayer`]s. Neither the path nor `ShaderTexture` touches `bevy_pbr`, so
//! the crate that authors the look (the terrain streamer, notably) links no GPU
//! stack. This module is where it becomes a real `ShaderMaterial`.
//!
//! # The cache is load-bearing
//!
//! [`ShaderLookCache`] maps [`ShaderLookKey`] → one `Handle<ShaderMaterial>`. The
//! terrain LOD path depends on it: the ~150–500 resident tiles collapse onto a
//! handful of distinct looks (mode x morph-band bucket), and they
//! MUST resolve to the same material — one bind group, one batch, keyed by the
//! look's content.
//!
//! Shared cached materials stay structurally immutable after they are built: a
//! tile that changes (an overlay re-tune, a late-bound derived map) edits its
//! `ShaderLook`, and the binder swaps the *handle* to another cached material.
//! Only the explicitly `unshared` hot path and live parameter updates mutate an
//! asset in place; structural shared-material changes do not cause a per-tile
//! repack or an `AssetEvent` storm.
//!
//! The schema (parameter name → std140 offset, reflected out of the WESL) is
//! reflected by [`reflect_shader_schemas`](crate::reflect_shader_schemas) once
//! the shader source loads. New materials use that cached layout before binding;
//! pending sources retain named values until reflection and readiness complete.
//! Stage validation, schemas, and source interfaces share asset-scoped facts;
//! tile replacement
//! never re-parses an unchanged shader.

use crate::backend::Subjects;
use crate::look_cache::{CachedLook, LookCache, sweep_look_cache};
use crate::shader_material::{ShaderMaterial, build_shader_material, wesl_source};
use crate::volume_stage::VolumeStages;
use bevy::asset::AssetId;
use bevy::camera::{
    primitives::{Aabb, MeshAabb},
    visibility::VisibilitySystems,
};
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::shader::Shader;
use lunco_materials::image_loader::ShaderImageAssets;
use lunco_materials::{ColorMip, LinearMip, NormalMip, PreparedShaderImage};
use lunco_materials::{
    ParamSchema, ShaderLook, ShaderLookBound, ShaderLookKey, ShaderLookReady,
    ShaderLookSourceInterface, ShaderStage, TextureLayer, validate_shader_stage,
};
use lunco_render::{ProceduralSkybox, SurfaceAlpha};
use std::sync::Arc;

/// Shared `ShaderMaterial` per distinct [`ShaderLookKey`] — see the module docs.
/// Sharing, the `unshared` bypass, and eviction all live in
/// [`LookCache`](crate::look_cache::LookCache), shared with the PBR binder.
pub type ShaderLookCache = LookCache<ShaderLook>;

#[derive(Component, PartialEq)]
struct DisplacementPadding(f32);

fn sync_displacement_padding(
    mut commands: Commands,
    mut looks: Query<
        (
            Entity,
            Option<&ShaderLook>,
            Option<&mut DisplacementPadding>,
        ),
        Or<(
            Changed<ShaderLook>,
            (With<DisplacementPadding>, Without<ShaderLook>),
        )>,
    >,
) {
    for (entity, look, previous) in &mut looks {
        let padding = match look.and_then(|look| look.values().get("displacement_bound_m")) {
            Some(lunco_materials::ParamValue::F32(value)) => *value,
            _ => 0.0,
        };
        if let Some(mut previous) = previous {
            previous.set_if_neq(DisplacementPadding(padding));
        } else if padding != 0.0 {
            commands
                .entity(entity)
                .try_insert(DisplacementPadding(padding));
        }
    }
}

/// Culling uses a conservative authored bound for vertex-displaced geometry.
/// Always derive it from the original mesh, never an already expanded AABB.
fn update_displaced_mesh_bounds(
    mut commands: Commands,
    meshes: Res<Assets<Mesh>>,
    mut faults: Option<ResMut<lunco_core::PresentationFaults>>,
    query: Query<
        (Entity, &Mesh3d, &DisplacementPadding),
        Or<(
            Changed<DisplacementPadding>,
            Changed<Mesh3d>,
            AssetChanged<Mesh3d>,
            Added<Aabb>,
        )>,
    >,
) {
    for (entity, mesh, &DisplacementPadding(padding)) in &query {
        let Some(mut bounds) = meshes.get(mesh.id()).and_then(MeshAabb::get_aabb) else {
            continue;
        };
        if !padding.is_finite() || padding < 0.0 {
            let detail = format!(
                "invalid displacement_bound_m on {entity:?}: {padding}; expected a finite nonnegative bound"
            );
            error!("[shader-render] {detail}");
            if let Some(faults) = faults.as_deref_mut() {
                faults.raise(
                    "shader-displacement-bounds-invalid",
                    Some(entity),
                    format!("entity {entity:?}"),
                    &detail,
                );
            }
            lunco_core::trigger_runtime_error(
                &mut commands,
                "shader-displacement-bounds-invalid",
                detail,
            );
            continue;
        }
        bounds.half_extents += bevy::math::Vec3A::splat(padding);
        commands.entity(entity).try_insert(bounds);
        if padding == 0.0 {
            commands.entity(entity).try_remove::<DisplacementPadding>();
        }
    }
}

#[derive(Component)]
pub(crate) struct ShaderLookSourcePending {
    handle: Handle<Shader>,
    shader: String,
}

#[derive(Component)]
struct ShaderLookSourceHandle {
    handle: Handle<Shader>,
    shader: String,
}

impl CachedLook for ShaderLook {
    type Key = ShaderLookKey;
    type Material = ShaderMaterial;

    fn look_key(&self) -> ShaderLookKey {
        self.key()
    }
    fn is_unshared(&self) -> bool {
        self.unshared
    }
}

struct ShaderLoadHandles {
    /// The authored shader of a surface or a volume.
    fragment: Handle<Shader>,
    /// The fragment stage that the renderer makes for a volume shader.
    volume_stage: Option<Handle<Shader>>,
    vertex: Option<Handle<Shader>>,
}

pub(crate) fn load_shader(
    path: &str,
    asset_server: &AssetServer,
) -> Result<Handle<Shader>, String> {
    let path = lunco_assets_core::asset_path::load_asset_path(path, None, None, None)
        .map_err(|error| error.to_string())?;
    Ok(asset_server.load::<Shader>(path))
}

fn shader_load_handles(
    look: &ShaderLook,
    asset_server: &AssetServer,
    shaders: &Assets<Shader>,
    cache: &mut ShaderSourceCache,
) -> Result<ShaderLoadHandles, (ShaderStage, String)> {
    let fragment =
        load_shader(&look.shader, asset_server).map_err(|error| (picture_stage(look), error))?;
    let vertex = look
        .vertex_shader
        .as_deref()
        .map(|path| load_shader(path, asset_server))
        .transpose()
        .map_err(|error| (ShaderStage::Vertex, error))?;
    let volume_stage = look
        .medium
        .then(|| cache.volume_stages.stage(fragment.id(), shaders));
    Ok(ShaderLoadHandles {
        fragment,
        volume_stage,
        vertex,
    })
}

/// What the shader of a look has to be for its place on the material.
fn picture_stage(look: &ShaderLook) -> ShaderStage {
    if look.medium {
        ShaderStage::Volume
    } else {
        ShaderStage::Fragment
    }
}

/// Build the concrete `ShaderMaterial` a look describes.
fn shader_material(
    look: &ShaderLook,
    handles: &ShaderLoadHandles,
    rasters: &ShaderImageAssets,
    schemas: &crate::ShaderSchemas,
) -> ShaderMaterial {
    let mut m = ShaderMaterial {
        // A path, not a handle, in the intent — `bevy::shader` pulls naga, so the
        // domain crate cannot hold `Handle<Shader>`. Reuse the admitted handle.
        vertex_shader: handles.vertex.clone(),
        vertex_lod_morph: schemas.morphs_by_distance(handles.vertex.as_ref()),
        volume_stage: handles.volume_stage.clone(),
        // `live` params are real shader params — they are merely absent from the
        // sharing key, so a freshly-built material still has to carry them.
        values: look
            .values()
            .iter()
            .map(|(name, value)| (name.clone(), *value))
            .chain(
                look.live_values()
                    .map(|(name, value)| (name.to_owned(), value)),
            )
            .collect(),
        // The same mapping `lunco-render-bevy`'s PBR binder applies to a `PbrLook`,
        // so a prim's authored transparency means the same thing on either path.
        alpha_mode: match look.alpha {
            SurfaceAlpha::Opaque => AlphaMode::Opaque,
            SurfaceAlpha::Mask(t) => AlphaMode::Mask(t),
            SurfaceAlpha::Blend => AlphaMode::Blend,
            SurfaceAlpha::Add => AlphaMode::Add,
        },
        // Same rule as `alpha_mode`: authored `doubleSided` means the same thing
        // on either material path.
        double_sided: look.double_sided,
        volume_resolution: look.volume_resolution,
        radial_normals: look.radial_normals,
        ..Default::default()
    };
    for (layer, image) in &look.textures {
        let slot = match layer {
            TextureLayer::Height => &mut m.height_map,
            TextureLayer::Albedo => &mut m.albedo_map,
            TextureLayer::Mineral => &mut m.mineral_map,
            TextureLayer::Surface => &mut m.surface_map,
            TextureLayer::Normal => &mut m.normal_map,
            TextureLayer::TerrainRelief => &mut m.terrain_relief_map,
            TextureLayer::CraterPage => &mut m.crater_page,
            TextureLayer::ShadowCache => &mut m.shadow_cache,
            TextureLayer::ContinuationAlbedo => &mut m.continuation_albedo_map,
            TextureLayer::RegionalAlbedo => &mut m.regional_albedo_map,
            TextureLayer::ContinuationSurface => &mut m.continuation_surface_map,
            TextureLayer::SurfaceAnnotations => &mut m.surface_annotations,
            TextureLayer::DetailAlbedo => &mut m.detail_albedo_map,
            TextureLayer::DetailNormal => &mut m.detail_normal_map,
            TextureLayer::DetailSurface => &mut m.detail_surface_map,
            TextureLayer::Displacement => &mut m.displacement_map,
        };
        *slot = rasters.get(image).cloned();
    }
    // A new content key can be bound and extracted in this same frame. Pack
    // against the loaded shader's authoritative layout before publishing it;
    // asset events and the reflection sweep may run in a later frame.
    if let Some(schema) = schemas.get(handles.fragment.id()) {
        m.set_schema(schema.clone());
    } else {
        // The source has not been reflected yet; readiness holds publication
        // until reflect_shader_schemas installs its layout.
        m.repack();
    }
    build_shader_material(handles.fragment.clone(), m)
}

/// Shader-source facts shared by binding, readiness, and reflection.
/// Asset publication invalidates them before the next render-owner Update.
#[derive(Resource, Default)]
pub(crate) struct ShaderSourceCache {
    ids_by_path: HashMap<String, AssetId<Shader>>,
    stage_failures: HashMap<(AssetId<Shader>, ShaderStage), Option<String>>,
    schemas: HashMap<AssetId<Shader>, Option<Arc<ParamSchema>>>,
    interfaces: HashMap<AssetId<Shader>, ShaderLookSourceInterface>,
    /// Shaders whose pipeline failed, until one of their modules changes.
    compile_failures: HashMap<AssetId<Shader>, CompileFailure>,
    /// Shaders whose looks must be checked again without an own asset event.
    revalidate: HashSet<AssetId<Shader>>,
    /// Rejections already in the log, by the path of the shader.
    logged: HashMap<String, String>,
    /// Logged rejections that Recent Events does not show yet.
    unannounced: Vec<String>,
    pub(crate) volume_stages: VolumeStages,
}

struct CompileFailure {
    detail: String,
    modules: HashSet<AssetId<Shader>>,
}

impl ShaderSourceCache {
    fn shader_id(
        &mut self,
        path: &str,
        asset_server: &AssetServer,
    ) -> Result<AssetId<Shader>, String> {
        if let Some(id) = self.ids_by_path.get(path) {
            return Ok(*id);
        }
        let id = load_shader(path, asset_server)?.id();
        self.ids_by_path.insert(path.to_owned(), id);
        Ok(id)
    }

    pub(crate) fn failure(
        &mut self,
        id: AssetId<Shader>,
        stage: ShaderStage,
        source: &str,
    ) -> Option<String> {
        if let Some(failure) = self.compile_failures.get(&id) {
            return Some(failure.detail.clone());
        }
        self.stage_failures
            .entry((id, stage))
            .or_insert_with(|| {
                let _span =
                    bevy::log::info_span!("shader_source_validate", shader = ?id, stage = ?stage)
                        .entered();
                validate_shader_stage(source, stage)
                    .err()
                    .map(|error| error.to_string())
            })
            .clone()
    }

    /// Whether the source can draw a surface or a volume.
    pub(crate) fn draws(&mut self, id: AssetId<Shader>, source: &str) -> bool {
        [ShaderStage::Fragment, ShaderStage::Volume]
            .into_iter()
            .any(|stage| self.failure(id, stage, source).is_none())
    }

    pub(crate) fn schema(&mut self, id: AssetId<Shader>, source: &str) -> Option<Arc<ParamSchema>> {
        self.schemas
            .entry(id)
            .or_insert_with(|| {
                let _span = bevy::log::info_span!("shader_source_schema", shader = ?id).entered();
                ParamSchema::parse(source).map(Arc::new)
            })
            .clone()
    }

    fn interface(
        &mut self,
        id: AssetId<Shader>,
        path: &str,
        shader: &Shader,
    ) -> ShaderLookSourceInterface {
        if !self.interfaces.contains_key(&id) {
            let source = wesl_source(shader);
            let source_valid = source.is_some_and(|source| self.draws(id, source));
            let schema = source.and_then(|source| self.schema(id, source));
            self.interfaces.insert(
                id,
                ShaderLookSourceInterface {
                    shader: shader.path.clone(),
                    identifier: source
                        .and_then(lunco_materials::dyn_params::shader_interface_identifier)
                        .map(str::to_owned),
                    source_valid,
                    capabilities: schema
                        .as_ref()
                        .map(|schema| schema.capabilities.clone())
                        .or_else(|| source.map(lunco_materials::dyn_params::shader_capabilities))
                        .unwrap_or_default(),
                    defaults: schema
                        .as_ref()
                        .map(|schema| {
                            schema
                                .fields
                                .iter()
                                .filter_map(|field| {
                                    field.default.map(|value| (field.name.clone(), value))
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                },
            );
        }
        let mut interface = self.interfaces[&id].clone();
        if interface.shader != path {
            interface.shader = path.to_owned();
        }
        interface
    }

    /// Reject a shader whose pipeline does not compile.
    pub(crate) fn fail_compile(
        &mut self,
        id: AssetId<Shader>,
        detail: String,
        modules: HashSet<AssetId<Shader>>,
    ) {
        self.interfaces.remove(&id);
        self.revalidate.insert(id);
        self.compile_failures
            .insert(id, CompileFailure { detail, modules });
    }

    pub(crate) fn compile_failed(&self, id: AssetId<Shader>) -> bool {
        self.compile_failures.contains_key(&id)
    }

    /// The message of a rejection, written to the log once until the shader is
    /// valid again, however many objects use it. `subject` names this object.
    fn log_rejection(
        &mut self,
        subject: &str,
        look: &ShaderLook,
        stage: ShaderStage,
        detail: &str,
    ) -> String {
        let reason = rejection_message(look, stage, detail);
        let message = format!("{subject}: {reason}");
        let path = stage_path(look, stage);
        if self.logged.get(path) != Some(&reason) {
            error!("[shader-render] {message}");
            self.logged.insert(path.to_owned(), reason);
            self.unannounced.push(message.clone());
        }
        message
    }

    fn invalidate(&mut self, id: AssetId<Shader>) {
        let revalidate = &mut self.revalidate;
        let interfaces = &mut self.interfaces;
        self.compile_failures.retain(|failed, failure| {
            let keep = *failed != id && !failure.modules.contains(&id);
            if !keep {
                revalidate.insert(*failed);
                interfaces.remove(failed);
            }
            keep
        });
        self.ids_by_path.retain(|_, cached| *cached != id);
        self.stage_failures.retain(|(cached, _), _| *cached != id);
        self.schemas.remove(&id);
        self.interfaces.remove(&id);
    }
}

/// Return a stage error only when the requested shader asset is already loaded.
/// Unloaded assets are not errors yet: the normal asset event will validate them
/// at publication time. Keeping this distinction lets a command-created look
/// added after an asset event obey the same no-invalid-pipeline contract without
/// turning asset loading into a polling loop.
fn loaded_shader_stage_failure(
    look: &ShaderLook,
    shaders: &Assets<Shader>,
    asset_server: &AssetServer,
    cache: &mut ShaderSourceCache,
) -> Option<(ShaderStage, String)> {
    let stage = picture_stage(look);
    let fragment_id = match cache.shader_id(&look.shader, asset_server) {
        Ok(id) => id,
        Err(error) => return Some((stage, error)),
    };
    if let Some(source) = shaders.get(fragment_id).and_then(wesl_source) {
        if let Some(detail) = cache.failure(fragment_id, stage, source) {
            return Some((stage, detail));
        }
    }

    let vertex_path = look.vertex_shader.as_deref()?;
    let vertex_id = match cache.shader_id(vertex_path, asset_server) {
        Ok(id) => id,
        Err(error) => return Some((ShaderStage::Vertex, error)),
    };
    shaders
        .get(vertex_id)
        .and_then(wesl_source)
        .and_then(|source| {
            cache
                .failure(vertex_id, ShaderStage::Vertex, source)
                .map(|detail| (ShaderStage::Vertex, detail))
        })
}

// Retiring a material does not retire facts about its independently loaded source.
fn clear_shader_render_components(commands: &mut Commands, entity: Entity) {
    commands
        .entity(entity)
        .try_remove::<MeshMaterial3d<ShaderMaterial>>()
        .try_remove::<MeshMaterial3d<StandardMaterial>>()
        .try_remove::<ShaderLookBound>()
        .try_remove::<ShaderLookReady>()
        .try_remove::<ShaderLookRejected>()
        .try_remove::<crate::procedural_sky::ProceduralSkyboxMaterial>();
}

/// Colour of a surface whose shader is rejected.
const REJECTED_SHADER_COLOR: Color = Color::srgb(1.0, 0.0, 1.0);

/// The shader of this object is rejected, for this reason.
#[derive(Component)]
pub(crate) struct ShaderLookRejected(pub(crate) String);

fn reject_shader_look(commands: &mut Commands, entity: Entity, reason: String) {
    clear_shader_render_components(commands, entity);
    commands
        .entity(entity)
        .try_insert(ShaderLookRejected(reason));
}

/// Draw rejected surfaces in the error colour, also when their mesh arrives
/// after the rejection. A sky has no surface to colour.
fn colour_rejected_shader_looks(
    rejected: Query<
        Entity,
        (
            With<ShaderLookRejected>,
            With<Mesh3d>,
            Without<ProceduralSkybox>,
            Without<MeshMaterial3d<StandardMaterial>>,
        ),
    >,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut material: Local<Option<Handle<StandardMaterial>>>,
    mut commands: Commands,
) {
    let Some(mut materials) = materials.filter(|_| !rejected.is_empty()) else {
        return;
    };
    let material = material.get_or_insert_with(|| {
        materials.add(StandardMaterial {
            base_color: REJECTED_SHADER_COLOR,
            unlit: true,
            ..default()
        })
    });
    for entity in &rejected {
        commands
            .entity(entity)
            .try_insert(MeshMaterial3d(material.clone()));
    }
}

fn shader_rejection(entity: Entity, message: String) -> lunco_core::RuntimeDiagnostic {
    lunco_core::RuntimeDiagnostic {
        code: "render-shader-stage".to_owned(),
        severity: lunco_core::DiagnosticSeverity::Error,
        producer: lunco_materials::SHADER_DIAGNOSTIC_PRODUCER.to_owned(),
        subject: format!("entity {entity:?}"),
        message,
    }
}

fn stage_path(look: &ShaderLook, stage: ShaderStage) -> &str {
    match stage {
        ShaderStage::Fragment | ShaderStage::Volume => &look.shader,
        ShaderStage::Vertex => look.vertex_shader.as_deref().unwrap_or(&look.shader),
    }
}

fn rejection_message(look: &ShaderLook, stage: ShaderStage, detail: &str) -> String {
    let path = stage_path(look, stage);
    let stage = stage.label();
    // A compile error already starts with the file it is in.
    if detail.starts_with(path) {
        format!("{stage} shader is invalid: {detail}")
    } else {
        format!("{stage} shader `{path}` is invalid: {detail}")
    }
}

/// Reject one look: error colour, one log line, and its finding.
fn reject_loaded_shader_look(
    commands: &mut Commands,
    cache: &mut ShaderSourceCache,
    diagnostics: Option<&mut lunco_core::RuntimeDiagnostics>,
    subjects: &Subjects,
    entity: Entity,
    look: &ShaderLook,
    stage: ShaderStage,
    detail: &str,
) {
    let message = cache.log_rejection(&subjects.name(entity), look, stage, detail);
    reject_shader_look(commands, entity, message.clone());
    if let Some(diagnostics) = diagnostics {
        let finding = shader_rejection(entity, message);
        diagnostics.findings.retain(|known| {
            !(known.producer == finding.producer && known.subject == finding.subject)
        });
        diagnostics.findings.push(finding);
    }
}

/// Resolve a look to a handle. Sharing + the `unshared` bypass are
/// [`LookCache::resolve`]'s job; this only supplies the build recipe.
fn material_for(
    look: &ShaderLook,
    cache: &mut ShaderLookCache,
    materials: &mut Assets<ShaderMaterial>,
    asset_server: &AssetServer,
    rasters: &ShaderImageAssets,
    schemas: &crate::ShaderSchemas,
    shaders: &Assets<Shader>,
    sources: &mut ShaderSourceCache,
) -> Result<Option<Handle<ShaderMaterial>>, (ShaderStage, String)> {
    if look
        .textures
        .values()
        .any(|source| rasters.get(source).is_none())
    {
        return Ok(None);
    }
    let handles = shader_load_handles(look, asset_server, shaders, sources)?;
    Ok(Some(cache.resolve(look, materials, |look| {
        shader_material(look, &handles, rasters, schemas)
    })))
}

/// Bind a shader look to its one render owner.
///
/// A procedural sky uses the dedicated fullscreen background pass. It has no
/// mesh material because its shader is a fullscreen fragment stage, not a mesh
/// vertex/fragment pair. Keeping both render paths on the same entity would
/// submit an invalid mesh pipeline in addition to the valid background item.
fn bind_shader_render_components(
    entity: Entity,
    handle: Handle<ShaderMaterial>,
    skybox: bool,
    materials: &Assets<ShaderMaterial>,
    commands: &mut Commands,
) {
    let Some(material) = materials.get(&handle) else {
        error!("shader material disappeared before render binding");
        clear_shader_render_components(commands, entity);
        lunco_core::trigger_runtime_error(
            commands,
            "shader-material-binding-failed",
            "shader material disappeared before render binding",
        );
        return;
    };
    let shader = material.shader.clone();
    let mut entity_commands = commands.entity(entity);
    entity_commands.try_remove::<(MeshMaterial3d<StandardMaterial>, ShaderLookRejected)>();
    if skybox {
        entity_commands.try_remove::<MeshMaterial3d<ShaderMaterial>>();
        entity_commands.try_insert((
            ShaderLookBound,
            crate::procedural_sky::ProceduralSkyboxMaterial::new(handle, shader),
        ));
    } else {
        entity_commands.try_insert((MeshMaterial3d(handle), ShaderLookBound));
        entity_commands.try_remove::<crate::procedural_sky::ProceduralSkyboxMaterial>();
    }
}

/// Does the material carry exactly the texture set the look states?
///
/// Slot-by-slot identity compare, so a driven TEXTURED look can take the
/// param-only update path. A textured look retains its material when its
/// resolved image identities are unchanged. A detail slot holding the engine's
/// synthesized regolith matches a look that authors no detail texture; the
/// regolith binder owns that slot.
fn textures_match(
    m: &ShaderMaterial,
    look: &ShaderLook,
    rasters: &ShaderImageAssets,
    regolith: Option<&lunco_materials::RegolithDetail>,
) -> bool {
    use TextureLayer::*;
    [
        Height,
        Albedo,
        Mineral,
        Surface,
        Normal,
        TerrainRelief,
        CraterPage,
        ShadowCache,
        ContinuationAlbedo,
        RegionalAlbedo,
        ContinuationSurface,
        SurfaceAnnotations,
        DetailAlbedo,
        DetailNormal,
        DetailSurface,
        Displacement,
    ]
    .iter()
    .all(|layer| {
        let slot = match layer {
            Height => &m.height_map,
            Albedo => &m.albedo_map,
            Mineral => &m.mineral_map,
            Surface => &m.surface_map,
            Normal => &m.normal_map,
            TerrainRelief => &m.terrain_relief_map,
            CraterPage => &m.crater_page,
            ShadowCache => &m.shadow_cache,
            ContinuationAlbedo => &m.continuation_albedo_map,
            RegionalAlbedo => &m.regional_albedo_map,
            ContinuationSurface => &m.continuation_surface_map,
            SurfaceAnnotations => &m.surface_annotations,
            DetailAlbedo => &m.detail_albedo_map,
            DetailNormal => &m.detail_normal_map,
            DetailSurface => &m.detail_surface_map,
            Displacement => &m.displacement_map,
        };
        let want = look
            .textures
            .get(layer)
            .and_then(|image| rasters.get(image))
            .map(Handle::id);
        let engine_detail = matches!(layer, DetailAlbedo | DetailNormal | DetailSurface)
            && want.is_none()
            && crate::regolith_detail::is_engine_detail(slot.as_ref(), regolith);
        engine_detail || slot.as_ref().map(Handle::id) == want
    })
}

/// `On<Add<ShaderLook>>` — the moment intent appears, give it a material.
fn bind_shader_look(
    add: On<Add<ShaderLook>>,
    looks: Query<&ShaderLook>,
    skyboxes: Query<(), With<ProceduralSkybox>>,
    mut cache: ResMut<ShaderLookCache>,
    mut materials: ResMut<Assets<ShaderMaterial>>,
    asset_server: Res<AssetServer>,
    rasters: ShaderImageAssets,
    schemas: Res<crate::ShaderSchemas>,
    shaders: Res<Assets<Shader>>,
    subjects: Subjects,
    mut shader_cache: ResMut<ShaderSourceCache>,
    mut diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut commands: Commands,
) {
    let e = add.entity;
    let Ok(look) = looks.get(e) else { return };
    if let Some((stage, detail)) =
        loaded_shader_stage_failure(look, &shaders, &asset_server, &mut shader_cache)
    {
        reject_loaded_shader_look(
            &mut commands,
            &mut shader_cache,
            diagnostics.as_deref_mut(),
            &subjects,
            e,
            look,
            stage,
            &detail,
        );
        return;
    }
    let handle = match material_for(
        look,
        &mut cache,
        &mut materials,
        &asset_server,
        &rasters,
        &schemas,
        &shaders,
        &mut shader_cache,
    ) {
        Ok(Some(handle)) => handle,
        Ok(None) => {
            clear_shader_render_components(&mut commands, e);
            return;
        }
        Err((stage, detail)) => {
            reject_loaded_shader_look(
                &mut commands,
                &mut shader_cache,
                diagnostics.as_deref_mut(),
                &subjects,
                e,
                look,
                stage,
                &detail,
            );
            return;
        }
    };
    // Appearance intent is exclusive, but USD's visual projection and this
    // observer run in different schedules. A `PbrLook` may therefore already
    // have produced its concrete material before the projection swaps to a
    // `ShaderLook`. Remove that stale draw before adding ours: leaving both
    // material component types on one mesh submits it twice with incompatible
    // pipelines (visible as bright, serrated fragments at wheel silhouettes).
    let skybox = skyboxes.get(e).is_ok();
    bind_shader_render_components(e, handle, skybox, &materials, &mut commands);
    apply_shadow_intent(&mut commands, e, look);
}

/// If the USD reader adds the explicit sky marker after the shader look, move
/// the already-resolved look onto the same render-side sky material contract.
fn bind_added_skybox_shader_look(
    add: On<Add<ProceduralSkybox>>,
    looks: Query<&ShaderLook>,
    mut cache: ResMut<ShaderLookCache>,
    mut materials: ResMut<Assets<ShaderMaterial>>,
    asset_server: Res<AssetServer>,
    rasters: ShaderImageAssets,
    schemas: Res<crate::ShaderSchemas>,
    shaders: Res<Assets<Shader>>,
    subjects: Subjects,
    mut shader_cache: ResMut<ShaderSourceCache>,
    mut diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut commands: Commands,
) {
    let e = add.entity;
    let Ok(look) = looks.get(e) else { return };
    if let Some((stage, detail)) =
        loaded_shader_stage_failure(look, &shaders, &asset_server, &mut shader_cache)
    {
        reject_loaded_shader_look(
            &mut commands,
            &mut shader_cache,
            diagnostics.as_deref_mut(),
            &subjects,
            e,
            look,
            stage,
            &detail,
        );
        return;
    }
    let handle = match material_for(
        look,
        &mut cache,
        &mut materials,
        &asset_server,
        &rasters,
        &schemas,
        &shaders,
        &mut shader_cache,
    ) {
        Ok(Some(handle)) => handle,
        Ok(None) => {
            clear_shader_render_components(&mut commands, e);
            return;
        }
        Err((stage, detail)) => {
            reject_loaded_shader_look(
                &mut commands,
                &mut shader_cache,
                diagnostics.as_deref_mut(),
                &subjects,
                e,
                look,
                stage,
                &detail,
            );
            return;
        }
    };
    bind_shader_render_components(e, handle, true, &materials, &mut commands);
}

/// Mirror the shader look's independent cast and receive intent onto Bevy markers.
///
/// Both markers belong to render-free `bevy_light`, but they are applied
/// *here*, in the only crate that binds materials, so the render-free half of the
/// graph states the intent and never names the flag.
///
/// The shader look is the exclusive appearance owner, so this is a full
/// reconciliation: clearing an opt-out removes its stale derived marker.
fn apply_shadow_intent(commands: &mut Commands, e: Entity, look: &ShaderLook) {
    if look.no_shadow_cast {
        commands.entity(e).try_insert(NotShadowCaster);
    } else {
        commands.entity(e).try_remove::<NotShadowCaster>();
    }
    if look.no_shadow_receive {
        commands.entity(e).try_insert(NotShadowReceiver);
    } else {
        commands.entity(e).try_remove::<NotShadowReceiver>();
    }
}

/// Re-bind when a look is edited in place — a terrain tile changing mode,
/// an overlay re-tune, a late-bound derived map, an Inspector edit.
///
/// Structural shared-look changes swap a cached handle. Live parameters and
/// explicitly unshared looks update their material in place. Unchanged looks
/// perform no binding work.
fn rebind_changed_shader_look(
    changed: Query<
        (
            Entity,
            &ShaderLook,
            Option<&MeshMaterial3d<ShaderMaterial>>,
            Has<ShaderLookReady>,
            Has<ProceduralSkybox>,
        ),
        Changed<ShaderLook>,
    >,
    mut cache: ResMut<ShaderLookCache>,
    mut materials: ResMut<Assets<ShaderMaterial>>,
    asset_server: Res<AssetServer>,
    rasters: ShaderImageAssets,
    shaders: Res<Assets<Shader>>,
    subjects: Subjects,
    images: Option<Res<Assets<Image>>>,
    schemas: Res<crate::ShaderSchemas>,
    regolith: Option<Res<lunco_materials::RegolithDetail>>,
    mut commands: Commands,
    mut diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut shader_cache: ResMut<ShaderSourceCache>,
) {
    // Shared materials already written this run. Every terrain tile carries the same
    // global overlay values, so without this the one material they share would be
    // re-packed once per tile per change — hundreds of redundant writes per frame.
    let mut written: HashSet<AssetId<ShaderMaterial>> = HashSet::default();

    for (e, look, current, was_ready, skybox) in &changed {
        if look
            .textures
            .values()
            .any(|source| rasters.get(source).is_none())
        {
            clear_shader_render_components(&mut commands, e);
            continue;
        }
        if let Some((stage, detail)) =
            loaded_shader_stage_failure(look, &shaders, &asset_server, &mut shader_cache)
        {
            reject_loaded_shader_look(
                &mut commands,
                &mut shader_cache,
                diagnostics.as_deref_mut(),
                &subjects,
                e,
                look,
                stage,
                &detail,
            );
            continue;
        }
        apply_shadow_intent(&mut commands, e, look);
        if look.unshared {
            // Private material: overwrite the asset it already owns, rather than
            // adding one per change (that would leak a material per frame).
            let current_handle = current.map(|material| material.0.clone());
            if let Some(mut existing) = current.and_then(|m| materials.get_mut(&m.0)) {
                // Driven values pack once into the retained material. Rebuild
                // only when shader, texture, or pipeline structure changes;
                // construction selects the new shader's cached layout.
                let want_shader_id = match shader_cache.shader_id(&look.shader, &asset_server) {
                    Ok(id) => id,
                    Err(detail) => {
                        reject_loaded_shader_look(
                            &mut commands,
                            &mut shader_cache,
                            diagnostics.as_deref_mut(),
                            &subjects,
                            e,
                            look,
                            picture_stage(look),
                            &detail,
                        );
                        continue;
                    }
                };
                let want_vertex_shader_id = match look
                    .vertex_shader
                    .as_deref()
                    .map(|path| shader_cache.shader_id(path, &asset_server))
                    .transpose()
                {
                    Ok(id) => id,
                    Err(detail) => {
                        reject_loaded_shader_look(
                            &mut commands,
                            &mut shader_cache,
                            diagnostics.as_deref_mut(),
                            &subjects,
                            e,
                            look,
                            ShaderStage::Vertex,
                            &detail,
                        );
                        continue;
                    }
                };
                let structural = existing.shader.id() != want_shader_id
                    || existing.vertex_shader.as_ref().map(Handle::id) != want_vertex_shader_id
                    || existing.volume_stage.is_some() != look.medium
                    || existing.volume_resolution != look.volume_resolution
                    || existing.radial_normals != look.radial_normals
                    || !textures_match(&existing, look, &rasters, regolith.as_deref());
                if structural {
                    let handles =
                        match shader_load_handles(look, &asset_server, &shaders, &mut shader_cache)
                        {
                            Ok(handles) => handles,
                            Err((stage, detail)) => {
                                reject_loaded_shader_look(
                                    &mut commands,
                                    &mut shader_cache,
                                    diagnostics.as_deref_mut(),
                                    &subjects,
                                    e,
                                    look,
                                    stage,
                                    &detail,
                                );
                                continue;
                            }
                        };
                    *existing = shader_material(look, &handles, &rasters, &schemas);
                    // The rebuild loaded the shader afresh; make the id cache agree
                    // with the material so the compare above stays quiet next tick.
                    shader_cache
                        .ids_by_path
                        .insert(look.shader.clone(), existing.shader.id());
                    if let (Some(path), Some(id)) = (
                        look.vertex_shader.as_deref(),
                        existing.vertex_shader.as_ref().map(Handle::id),
                    ) {
                        shader_cache.ids_by_path.insert(path.to_owned(), id);
                    }
                } else {
                    existing.set_many(
                        look.values()
                            .iter()
                            .map(|(name, value)| (name.as_str(), *value))
                            .chain(look.live_values()),
                    );
                }
                if skybox {
                    commands
                        .entity(e)
                        .try_remove::<MeshMaterial3d<ShaderMaterial>>();
                    if let Some(handle) = current_handle {
                        commands.entity(e).try_insert(
                            crate::procedural_sky::ProceduralSkyboxMaterial::new(
                                handle,
                                existing.shader.clone(),
                            ),
                        );
                    }
                } else {
                    commands
                        .entity(e)
                        .try_remove::<crate::procedural_sky::ProceduralSkyboxMaterial>();
                }
                continue;
            }
        }
        let handle = match material_for(
            look,
            &mut cache,
            &mut materials,
            &asset_server,
            &rasters,
            &schemas,
            &shaders,
            &mut shader_cache,
        ) {
            Ok(Some(handle)) => handle,
            Ok(None) => {
                clear_shader_render_components(&mut commands, e);
                continue;
            }
            Err((stage, detail)) => {
                reject_loaded_shader_look(
                    &mut commands,
                    &mut shader_cache,
                    diagnostics.as_deref_mut(),
                    &subjects,
                    e,
                    look,
                    stage,
                    &detail,
                );
                continue;
            }
        };
        let same_material = current.is_some_and(|m| m.0.id() == handle.id());
        bind_shader_render_components(e, handle.clone(), skybox, &materials, &mut commands);
        // A content-key change normally needs to clear the entity's readiness
        // latch: the replacement material may still be waiting for reflection
        // or one of its declared images. Edge-stitch updates are the important
        // exception for streamed terrain: they select another cached material
        // with the same already-loaded shader and images. Preserve readiness when
        // that replacement is already render-ready, otherwise the deferred
        // remove/re-add cycle makes the terrain cover alternate every ECS turn.
        if !same_material && was_ready {
            let replacement_ready =
                materials
                    .get(&handle)
                    .zip(images.as_deref())
                    .is_some_and(|(material, images)| {
                        material_is_render_ready(
                            material,
                            &shaders,
                            images,
                            &schemas,
                            &mut shader_cache,
                        )
                    });
            if !replacement_ready {
                commands.entity(e).try_remove::<ShaderLookReady>();
            }
        }

        // The look changed but resolved to the material it is ALREADY on ⇒ only
        // `live` params moved (they are outside the key). Write them into that
        // material rather than leaving it stale: re-keying is what mints a new,
        // unprepared material every slider tick and makes the terrain flicker.
        if same_material && look.has_live_values() && written.insert(handle.id()) {
            if let Some(mut mat) = materials.get_mut(&handle) {
                mat.set_many(look.live_values());
            }
        }
    }
}

/// Validate loaded shader stages on the asset event that changed them.
///
/// This is deliberately event-driven. A rejected surface gets the error colour
/// and a finding, and its invalid pipeline is not submitted every frame. A corrected asset is rebound by
/// the same owner, so an authored USD/Rhai edit can repair the scene without a
/// process restart.
fn validate_shader_assets_on_change(
    mut events: MessageReader<AssetEvent<Shader>>,
    looks: Query<(
        Entity,
        &ShaderLook,
        Option<&MeshMaterial3d<ShaderMaterial>>,
        Has<ProceduralSkybox>,
    )>,
    shaders: Option<Res<Assets<Shader>>>,
    subjects: Subjects,
    mut cache: ResMut<ShaderLookCache>,
    mut materials: ResMut<Assets<ShaderMaterial>>,
    asset_server: Res<AssetServer>,
    rasters: ShaderImageAssets,
    schemas: Res<crate::ShaderSchemas>,
    mut commands: Commands,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut shader_cache: ResMut<ShaderSourceCache>,
) {
    let mut changed: HashSet<AssetId<Shader>> = HashSet::default();
    let mut removed: HashSet<AssetId<Shader>> = HashSet::default();
    for event in events.read() {
        match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::LoadedWithDependencies { id } => {
                changed.insert(*id);
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                changed.insert(*id);
                removed.insert(*id);
            }
        }
    }
    changed.extend(shader_cache.revalidate.drain());
    if changed.is_empty() {
        return;
    }
    let Some(shaders) = shaders else {
        return;
    };

    let mut findings = Vec::new();
    let mut repairs = Vec::new();
    let mut rejections = Vec::new();

    for (entity, look, current, skybox) in &looks {
        let handles = match shader_load_handles(look, &asset_server, &shaders, &mut shader_cache) {
            Ok(handles) => handles,
            Err((stage, detail)) => {
                let message =
                    shader_cache.log_rejection(&subjects.name(entity), look, stage, &detail);
                findings.push(shader_rejection(entity, message.clone()));
                rejections.push((entity, message));
                continue;
            }
        };
        let fragment = handles.fragment;
        let picture = picture_stage(look);
        let vertex = handles.vertex;
        let fragment_changed = changed.contains(&fragment.id());
        let vertex_changed = vertex
            .as_ref()
            .is_some_and(|handle| changed.contains(&handle.id()));
        let affected = fragment_changed || vertex_changed;

        // Inspect every live look whenever any shader asset changes. The event
        // identifies when validation is needed, but the diagnostic set is the
        // complete current state for this producer; otherwise an unrelated
        // reload would erase an older shader error from the status surface.
        let fragment_source = shaders.get(&fragment).and_then(wesl_source);
        let fragment_loaded = fragment_source.is_some() || removed.contains(&fragment.id());
        let mut failure = fragment_source
            .and_then(|source| {
                shader_cache
                    .failure(fragment.id(), picture, source)
                    .map(|error| (picture, error))
            })
            .or_else(|| {
                removed.contains(&fragment.id()).then_some((
                    picture,
                    "shader asset was removed before a valid stage was available".to_string(),
                ))
            });

        let vertex_loaded = vertex.as_ref().is_none_or(|vertex_handle| {
            shaders.get(vertex_handle).and_then(wesl_source).is_some()
                || removed.contains(&vertex_handle.id())
        });
        if failure.is_none() {
            if let Some(vertex_handle) = vertex.as_ref() {
                failure = shaders
                    .get(vertex_handle)
                    .and_then(wesl_source)
                    .and_then(|source| {
                        shader_cache
                            .failure(vertex_handle.id(), ShaderStage::Vertex, source)
                            .map(|error| (ShaderStage::Vertex, error))
                    })
                    .or_else(|| {
                        removed.contains(&vertex_handle.id()).then_some((
                            ShaderStage::Vertex,
                            "shader asset was removed before a valid stage was available"
                                .to_string(),
                        ))
                    });
            }
        }

        if let Some((stage, detail)) = failure {
            let message = shader_cache.log_rejection(&subjects.name(entity), look, stage, &detail);
            findings.push(shader_rejection(entity, message.clone()));
            if affected {
                rejections.push((entity, message));
            }
            continue;
        }
        if affected {
            shader_cache.logged.remove(&look.shader);
            if let Some(vertex) = &look.vertex_shader {
                shader_cache.logged.remove(vertex);
            }
            if current.is_none() && fragment_loaded && vertex_loaded {
                repairs.push((entity, skybox));
            }
        }
    }

    for (entity, message) in rejections {
        reject_shader_look(&mut commands, entity, message);
    }
    for (entity, skybox) in repairs {
        let Ok((_, look, _, _)) = looks.get(entity) else {
            continue;
        };
        let handle = match material_for(
            look,
            &mut cache,
            &mut materials,
            &asset_server,
            &rasters,
            &schemas,
            &shaders,
            &mut shader_cache,
        ) {
            Ok(Some(handle)) => handle,
            Ok(None) => {
                clear_shader_render_components(&mut commands, entity);
                continue;
            }
            Err((stage, detail)) => {
                let message =
                    shader_cache.log_rejection(&subjects.name(entity), look, stage, &detail);
                findings.push(shader_rejection(entity, message.clone()));
                reject_shader_look(&mut commands, entity, message);
                continue;
            }
        };
        bind_shader_render_components(entity, handle, skybox, &materials, &mut commands);
        apply_shadow_intent(&mut commands, entity, look);
    }
    if let Some(mut diagnostics) = diagnostics {
        diagnostics.replace_producer(lunco_materials::SHADER_DIAGNOSTIC_PRODUCER, findings);
    }
}

/// Show each logged rejection in Recent Events.
fn announce_shader_rejections(
    mut cache: ResMut<ShaderSourceCache>,
    mut events: ResMut<lunco_status_core::status_bus::StatusBus>,
) {
    for message in cache.unannounced.drain(..) {
        events.push(
            lunco_status_core::status_bus::RENDER_SOURCE,
            lunco_status_core::status_bus::StatusLevel::Error,
            message,
        );
    }
}

/// Wire the `ShaderLook` binder into an app. Called by
/// [`LuncoRenderPlugin`](crate::LuncoRenderPlugin).
///
/// NOTE: this does **not** add [`ShaderMaterialPlugin`](crate::ShaderMaterialPlugin)
/// — [`LuncoRenderPlugin`](crate::LuncoRenderPlugin) installs that plugin once,
/// after this binder. Keeping the two separate lets this
/// binder be unit-tested on a bare `MinimalPlugins` app, with no render pipeline.
pub(crate) fn build(app: &mut App) {
    if !app.is_plugin_added::<lunco_materials::LuncoImagePlugin>() {
        app.add_plugins(lunco_materials::LuncoImagePlugin);
    }
    // Register only absent stores: init_asset replaces Assets and its handle
    // provider, so re-registering an existing Shader store breaks live handles.
    // The binder needs both stores even without the GPU pipeline plugin.
    if !app.world().contains_resource::<Assets<ShaderMaterial>>() {
        bevy::asset::AssetApp::init_asset::<ShaderMaterial>(app);
    }
    if !app.world().contains_resource::<Assets<Shader>>() {
        bevy::asset::AssetApp::init_asset::<Shader>(app);
    }
    app.init_resource::<crate::ShaderSchemas>()
        .init_resource::<ShaderSourceCache>()
        .add_systems(
            PostUpdate,
            (
                invalidate_shader_source_cache,
                refresh_resized_image_materials,
            )
                .after(bevy::asset::AssetEventSystems),
        )
        .add_systems(
            PostUpdate,
            (sync_displacement_padding, update_displaced_mesh_bounds)
                .chain()
                .after(VisibilitySystems::CalculateBounds)
                .before(VisibilitySystems::CheckVisibility),
        )
        .init_resource::<ShaderLookCache>()
        .add_observer(bind_shader_look)
        .add_observer(bind_added_skybox_shader_look)
        .add_systems(
            Update,
            (
                queue_shader_look_source_reflection,
                reflect_shader_look_source_interfaces.after(queue_shader_look_source_reflection),
                refresh_prepared_shader_looks.before(rebind_changed_shader_look),
                rebind_changed_shader_look.in_set(lunco_materials::ShaderLookApplySet),
                invalidate_shader_look_ready,
                crate::volume_stage::write_volume_stages.before(mark_shader_look_ready),
                crate::failed_pipelines::explain_failed_pipelines
                    .before(validate_shader_assets_on_change),
                mark_shader_look_ready
                    .after(crate::reflect_shader_schemas)
                    .after(invalidate_shader_look_ready),
                validate_shader_assets_on_change.after(crate::reflect_shader_schemas),
                announce_shader_rejections
                    .run_if(resource_exists::<lunco_status_core::status_bus::StatusBus>)
                    .run_if(|cache: Res<ShaderSourceCache>| !cache.unannounced.is_empty())
                    .after(validate_shader_assets_on_change),
                colour_rejected_shader_looks
                    .run_if(any_with_component::<ShaderLookRejected>)
                    .after(validate_shader_assets_on_change),
                sweep_look_cache::<ShaderLook>,
            ),
        );
    app.add_systems(
        lunco_core_runtime::PresentationSettle,
        (
            rebind_changed_shader_look.in_set(lunco_materials::ShaderLookApplySet),
            mark_shader_look_ready.after(lunco_materials::ShaderLookApplySet),
        ),
    );
    // Shader parameters become connection targets in `lunco-usd-sim`'s
    // `lunco-usd-sim-shader::ports` — beside the pass that authors `ShaderLook::driven`, so a
    // shader wire lands in a headless build too. The writes arrive in
    // `ShaderLook::live`, which `rebind_changed_shader_look` above drains.
}

/// Resolve the actual WESL interface for every authored look, including USD
/// material carriers that do not own a render mesh. The source path remains in
/// `ShaderLook`; this render-side fact only records what the loaded asset says.
fn queue_shader_look_source_reflection(
    mut commands: Commands,
    changed: Query<(Entity, &ShaderLook, Option<&ShaderLookSourceHandle>), Changed<ShaderLook>>,
    asset_server: Option<Res<AssetServer>>,
) {
    let Some(asset_server) = asset_server else {
        return;
    };
    for (entity, look, current) in &changed {
        let handle = match load_shader(&look.shader, &asset_server) {
            Ok(handle) => handle,
            Err(error) => {
                commands
                    .entity(entity)
                    .try_remove::<ShaderLookSourceInterface>()
                    .try_remove::<ShaderLookSourceHandle>()
                    .try_remove::<ShaderLookSourcePending>();
                error!("shader reflection asset admission failed: {error}");
                lunco_core::trigger_runtime_error(
                    &mut commands,
                    "shader-source-admission-failed",
                    error,
                );
                continue;
            }
        };
        if current.is_some_and(|current| current.handle.id() == handle.id()) {
            continue;
        }
        commands
            .entity(entity)
            .try_remove::<ShaderLookSourceInterface>()
            .try_remove::<ShaderLookSourceHandle>()
            .try_insert(ShaderLookSourcePending {
                handle,
                shader: look.shader.clone(),
            });
    }
}

/// Publish shader-source reflection after asset loading or hot reload. Pending
/// entries are only the unresolved shader assets; resolved looks are event
/// driven and do not rescan the shader store each frame.
fn reflect_shader_look_source_interfaces(
    mut commands: Commands,
    mut shader_events: Option<MessageReader<AssetEvent<Shader>>>,
    mut removed_looks: RemovedComponents<ShaderLook>,
    pending: Query<(Entity, &ShaderLookSourcePending)>,
    reflected: Query<(Entity, &ShaderLookSourceHandle)>,
    shaders: Option<Res<Assets<Shader>>>,
    asset_server: Option<Res<AssetServer>>,
    mut shader_cache: ResMut<ShaderSourceCache>,
) {
    let (Some(shaders), Some(asset_server), Some(shader_events)) =
        (shaders, asset_server, shader_events.as_mut())
    else {
        return;
    };
    let mut changed = HashSet::new();
    let mut removed = HashSet::new();
    for entity in removed_looks.read() {
        commands
            .entity(entity)
            .try_remove::<ShaderLookSourceInterface>()
            .try_remove::<ShaderLookSourcePending>()
            .try_remove::<ShaderLookSourceHandle>();
    }
    for event in shader_events.read() {
        match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                changed.insert(*id);
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                removed.insert(*id);
            }
            AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }

    if !changed.is_empty() || !removed.is_empty() {
        for (entity, handle) in &reflected {
            if removed.contains(&handle.handle.id()) {
                commands
                    .entity(entity)
                    .try_remove::<ShaderLookSourceInterface>()
                    .try_remove::<ShaderLookSourceHandle>()
                    .try_insert(ShaderLookSourcePending {
                        handle: handle.handle.clone(),
                        shader: handle.shader.clone(),
                    });
            } else if changed.contains(&handle.handle.id()) {
                if let Some(shader) = shaders.get(&handle.handle) {
                    commands.entity(entity).try_insert(shader_cache.interface(
                        handle.handle.id(),
                        &handle.shader,
                        shader,
                    ));
                }
            }
        }
    }

    for (entity, pending) in &pending {
        if let Some(shader) = shaders.get(&pending.handle) {
            commands
                .entity(entity)
                .try_remove::<ShaderLookSourcePending>()
                .try_insert((
                    shader_cache.interface(pending.handle.id(), &pending.shader, shader),
                    ShaderLookSourceHandle {
                        handle: pending.handle.clone(),
                        shader: pending.shader.clone(),
                    },
                ));
        } else if asset_server
            .get_load_state(pending.handle.id())
            .is_some_and(|state| state.is_failed())
        {
            // A terminal asset failure is reflected as a resolved-invalid
            // source so required consumers can fail visibly instead of waiting
            // forever for an event that cannot arrive.
            commands
                .entity(entity)
                .try_remove::<ShaderLookSourcePending>()
                .try_insert((
                    ShaderLookSourceInterface {
                        shader: pending.shader.clone(),
                        identifier: None,
                        source_valid: false,
                        capabilities: Default::default(),
                        defaults: Default::default(),
                    },
                    ShaderLookSourceHandle {
                        handle: pending.handle.clone(),
                        shader: pending.shader.clone(),
                    },
                ));
        }
    }
}

fn invalidate_shader_source_cache(
    mut events: MessageReader<AssetEvent<Shader>>,
    mut cache: ResMut<ShaderSourceCache>,
) {
    for event in events.read() {
        match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::Removed { id }
            | AssetEvent::Unused { id } => cache.invalidate(*id),
            AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }
}

/// Image content uploads reuse the GPU binding only while its descriptor stays
/// unchanged. A resized image keeps its asset ID but receives a new GPU texture;
/// dependent materials must rebuild their bind groups without hiding the mesh.
fn refresh_resized_image_materials(
    mut events: MessageReader<AssetEvent<Image>>,
    images: Res<Assets<Image>>,
    mut materials: ResMut<Assets<ShaderMaterial>>,
    mut descriptors: Local<
        HashMap<AssetId<Image>, bevy::render::render_resource::TextureDescriptor<'static>>,
    >,
) {
    let mut resized = HashSet::new();
    for event in events.read() {
        match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                let Some(image) = images.get(*id) else {
                    continue;
                };
                let previous = descriptors.insert(*id, image.texture_descriptor.clone());
                if previous.as_ref() != Some(&image.texture_descriptor)
                    && matches!(event, AssetEvent::Modified { .. })
                {
                    resized.insert(*id);
                }
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                descriptors.remove(id);
            }
            AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }
    if resized.is_empty() {
        return;
    }
    let affected: Vec<_> = materials
        .iter()
        .filter_map(|(id, material)| {
            material_texture_handles(material)
                .any(|handle| resized.contains(&handle.id()))
                .then_some(id)
        })
        .collect();
    for id in affected {
        if let Some(material) = materials.get_mut(id) {
            // AssetMut is lazy: explicitly publish the descriptor-dependent
            // bind-group refresh even though material fields stay unchanged.
            let _ = material.into_inner();
        }
    }
}

/// A shader hot reload invalidates the material layout that was previously
/// proven ready. Keep the mesh hidden until reflection and material repacking
/// have completed for the new source; otherwise a reload can expose a zeroed
/// uniform block for exactly one frame and create a black terrain tile.
///
/// An image's contents are allowed to change in place: Bevy's `Added` and
/// `Modified` notifications do not make an already-bound material unusable.
/// Treating those notifications as dependency loss removes `ShaderLookReady`
/// for one ECS turn, which makes streamed terrain disappear and reappear while
/// an image is being published. Only removal of a referenced image invalidates
/// the dependency contract.
fn invalidate_shader_look_ready(
    mut shader_events: Option<MessageReader<AssetEvent<Shader>>>,
    mut image_events: Option<MessageReader<AssetEvent<Image>>>,
    q: Query<(Entity, &MeshMaterial3d<ShaderMaterial>), With<ShaderLook>>,
    materials: Option<Res<Assets<ShaderMaterial>>>,
    mut commands: Commands,
) {
    let (Some(shader_events), Some(image_events), Some(materials)) =
        (shader_events.as_mut(), image_events.as_mut(), materials)
    else {
        return;
    };
    let changed_shaders: HashSet<AssetId<Shader>> = shader_events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => Some(*id),
            AssetEvent::Removed { .. }
            | AssetEvent::Unused { .. }
            | AssetEvent::LoadedWithDependencies { .. } => None,
        })
        .collect();
    let changed_images: HashSet<AssetId<Image>> = image_events
        .read()
        .filter_map(image_dependency_removed)
        .collect();
    if changed_shaders.is_empty() && changed_images.is_empty() {
        return;
    }
    for (entity, material) in &q {
        let Some(material_asset) = materials.get(&material.0) else {
            continue;
        };
        let shader_changed = changed_shaders.contains(&material_asset.shader.id());
        let image_changed = changed_images
            .iter()
            .any(|id| material_texture_handles(material_asset).any(|handle| handle.id() == *id));
        if shader_changed || image_changed {
            commands.entity(entity).try_remove::<ShaderLookReady>();
        }
    }
}

/// Return the image assets whose disappearance can make a ready material
/// invalid. Content publication (`Added`/`Modified`) is safe in place and must
/// not toggle the render-readiness latch.
fn image_dependency_removed(event: &AssetEvent<Image>) -> Option<AssetId<Image>> {
    match event {
        AssetEvent::Removed { id } | AssetEvent::Unused { id } => Some(*id),
        AssetEvent::Added { .. }
        | AssetEvent::Modified { .. }
        | AssetEvent::LoadedWithDependencies { .. } => None,
    }
}

fn material_is_render_ready(
    material: &ShaderMaterial,
    shaders: &Assets<Shader>,
    images: &Assets<Image>,
    schemas: &crate::ShaderSchemas,
    cache: &mut ShaderSourceCache,
) -> bool {
    let Some(shader) = shaders.get(&material.shader) else {
        return false;
    };
    let Some(source) = wesl_source(shader) else {
        return false;
    };
    let stage = match &material.volume_stage {
        Some(stage) if !shaders.contains(stage) => return false,
        Some(_) => ShaderStage::Volume,
        None => ShaderStage::Fragment,
    };
    if cache.failure(material.shader.id(), stage, source).is_some() {
        return false;
    }
    let schema_ready = if let Some(reflected) = schemas.get(material.shader.id()) {
        Arc::ptr_eq(reflected, &material.schema)
    } else {
        cache.schema(material.shader.id(), source).is_none()
    };
    let vertex_ready = material.vertex_shader.as_ref().is_none_or(|vertex_handle| {
        shaders
            .get(vertex_handle)
            .and_then(wesl_source)
            .is_some_and(|source| {
                cache
                    .failure(vertex_handle.id(), ShaderStage::Vertex, source)
                    .is_none()
            })
    });
    schema_ready && vertex_ready && material_texture_dependencies_ready(material, images)
}

/// A material is render-ready only when every texture it declares has an image
/// asset. Bevy can bind its fallback image for an absent optional handle, but
/// that is not a valid state for a terrain material: it turns a late streamed
/// map into a dark/black tile for one or more frames. The binder owns this
/// dependency invariant for every custom material, so terrain does not need a
/// second visibility workaround.
fn material_texture_dependencies_ready(material: &ShaderMaterial, images: &Assets<Image>) -> bool {
    material_texture_handles(material).all(|handle| images.get(handle).is_some())
}

fn material_texture_handles(material: &ShaderMaterial) -> impl Iterator<Item = &Handle<Image>> {
    [
        material.height_map.as_ref(),
        material.albedo_map.as_ref(),
        material.mineral_map.as_ref(),
        material.surface_map.as_ref(),
        material.normal_map.as_ref(),
        material.terrain_relief_map.as_ref(),
        material.crater_page.as_ref(),
        material.shadow_cache.as_ref(),
        material.continuation_albedo_map.as_ref(),
        material.regional_albedo_map.as_ref(),
        material.continuation_surface_map.as_ref(),
        material.surface_annotations.as_ref(),
        material.detail_albedo_map.as_ref(),
        material.detail_normal_map.as_ref(),
        material.detail_surface_map.as_ref(),
        material.displacement_map.as_ref(),
    ]
    .into_iter()
    .flatten()
}

/// Promote a custom look only after its shader source and reflected material
/// layout are available. The binder must create the asset before asynchronous
/// asset loading completes, but terrain visibility must not use that interval
/// as a render state: an empty schema packs terrain uniforms as zero.
fn mark_shader_look_ready(
    mut commands: Commands,
    q: Query<
        (Entity, &MeshMaterial3d<ShaderMaterial>),
        (With<ShaderLook>, Without<ShaderLookReady>),
    >,
    materials: Option<Res<Assets<ShaderMaterial>>>,
    shaders: Option<Res<Assets<Shader>>>,
    images: Option<Res<Assets<Image>>>,
    schemas: Option<Res<crate::ShaderSchemas>>,
    mut shader_cache: ResMut<ShaderSourceCache>,
) {
    let (Some(materials), Some(shaders), Some(images)) = (materials, shaders, images) else {
        return;
    };
    let Some(schemas) = schemas.as_deref() else {
        return;
    };
    for (entity, material_handle) in &q {
        let Some(material) = materials.get(&material_handle.0) else {
            continue;
        };
        if material_is_render_ready(material, &shaders, &images, schemas, &mut shader_cache) {
            commands.entity(entity).try_insert(ShaderLookReady);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ShaderSchemas;
    use lunco_materials::ParamValue;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        // Native image and mesh plugins own these stores and their asset events
        // in production. The bare binder fixture supplies the same prerequisites.
        app.init_asset::<Image>().init_asset::<Mesh>();
        build(&mut app);
        app
    }

    #[test]
    fn displaced_bounds_follow_mesh_and_look_lifetimes() {
        use bevy::camera::visibility::{NoAutoAabb, calculate_bounds};
        use bevy::math::Vec3A;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_resource::<lunco_core::PresentationFaults>()
            .add_systems(
                PostUpdate,
                (
                    calculate_bounds,
                    sync_displacement_padding,
                    update_displaced_mesh_bounds,
                )
                    .chain()
                    .after(bevy::asset::AssetEventSystems),
            );
        let mesh = app.world().resource::<Assets<Mesh>>().reserve_handle();
        let mut look = ShaderLook::new("surface.wesl");
        look.set_value("displacement_bound_m", ParamValue::F32(0.5));
        let displaced = app.world_mut().spawn((Mesh3d(mesh.clone()), look)).id();
        let manual = Aabb::from_min_max(Vec3::ZERO, Vec3::splat(12.0));
        let plain = app
            .world_mut()
            .spawn((
                Mesh3d(mesh.clone()),
                ShaderLook::new("surface.wesl"),
                NoAutoAabb,
                manual,
            ))
            .id();
        app.update();
        assert!(app.world().get::<Aabb>(displaced).is_none());

        let extent = |app: &App| app.world().get::<Aabb>(displaced).unwrap().half_extents;
        let set_mesh = |app: &mut App, edge| {
            app.world_mut()
                .resource_mut::<Assets<Mesh>>()
                .insert(mesh.id(), Mesh::from(Cuboid::new(edge, edge, edge)))
                .unwrap();
        };
        set_mesh(&mut app, 2.0);
        app.update();
        assert_eq!(extent(&app), Vec3A::splat(1.5));
        set_mesh(&mut app, 6.0);
        app.update();
        assert_eq!(extent(&app), Vec3A::splat(3.5));
        app.world_mut()
            .entity_mut(displaced)
            .insert(Mesh3d(mesh.clone()));
        app.update();
        assert_eq!(extent(&app), Vec3A::splat(3.5));
        app.world_mut().entity_mut(displaced).remove::<Aabb>();
        app.update();
        assert_eq!(extent(&app), Vec3A::splat(3.5));
        app.world_mut().entity_mut(displaced).remove::<ShaderLook>();
        app.update();
        assert_eq!(extent(&app), Vec3A::splat(3.0));
        assert!(app.world().get::<DisplacementPadding>(displaced).is_none());
        assert_eq!(app.world().get::<Aabb>(plain), Some(&manual));

        let mut invalid = ShaderLook::new("surface.wesl");
        invalid.set_value("displacement_bound_m", ParamValue::F32(-0.5));
        app.world_mut().entity_mut(displaced).insert(invalid);
        app.update();
        assert!(
            app.world()
                .resource::<lunco_core::PresentationFaults>()
                .active()
        );
        assert_eq!(extent(&app), Vec3A::splat(3.0));
    }

    #[test]
    fn shadow_receiver_intent_reconciles_independently_of_casting() {
        let mut app = App::new();
        app.add_systems(
            Update,
            |mut commands: Commands, looks: Query<(Entity, &ShaderLook)>| {
                for (entity, look) in &looks {
                    apply_shadow_intent(&mut commands, entity, look);
                }
            },
        );
        let terrain = app.world_mut().spawn(ShaderLook::new("surface.wesl")).id();
        let mut shell_look = ShaderLook::new("surface.wesl");
        shell_look.no_shadow_cast = true;
        shell_look.no_shadow_receive = true;
        assert_eq!(shell_look.key(), ShaderLook::new("surface.wesl").key());
        let shell = app.world_mut().spawn(shell_look).id();
        app.update();
        assert!(app.world().entity(shell).contains::<NotShadowReceiver>());
        assert!(app.world().entity(shell).contains::<NotShadowCaster>());
        assert!(!app.world().entity(terrain).contains::<NotShadowReceiver>());
        assert!(!app.world().entity(terrain).contains::<NotShadowCaster>());

        app.world_mut()
            .entity_mut(shell)
            .get_mut::<ShaderLook>()
            .unwrap()
            .no_shadow_receive = false;
        app.update();
        assert!(!app.world().entity(shell).contains::<NotShadowReceiver>());
        assert!(app.world().entity(shell).contains::<NotShadowCaster>());
    }

    #[test]
    fn shader_material_readiness_includes_declared_images() {
        let mut app = App::new();
        app.add_plugins(AssetPlugin::default());
        app.init_asset::<Image>();
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let mut material = ShaderMaterial::default();

        assert!(material_texture_dependencies_ready(
            &material,
            app.world().resource::<Assets<Image>>()
        ));

        material.height_map = Some(image);
        assert!(material_texture_dependencies_ready(
            &material,
            app.world().resource::<Assets<Image>>()
        ));

        material.shadow_cache = Some(Handle::default());
        assert!(!material_texture_dependencies_ready(
            &material,
            app.world().resource::<Assets<Image>>()
        ));
    }

    #[test]
    fn render_ready_requires_loaded_shader_and_declared_images() {
        let mut app = App::new();
        app.add_plugins(AssetPlugin::default());
        app.init_asset::<Image>();
        app.init_asset::<Shader>();

        let shader = app
            .world_mut()
            .resource_mut::<Assets<Shader>>()
            .add(Shader::from_wesl(
                "@fragment fn fragment() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
                "test.wesl",
            ));
        let mut material = ShaderMaterial {
            shader,
            ..Default::default()
        };
        let schemas = ShaderSchemas::default();
        let mut cache = ShaderSourceCache::default();

        assert!(material_is_render_ready(
            &material,
            app.world().resource::<Assets<Shader>>(),
            app.world().resource::<Assets<Image>>(),
            &schemas,
            &mut cache,
        ));

        material.height_map = Some(Handle::default());
        assert!(!material_is_render_ready(
            &material,
            app.world().resource::<Assets<Shader>>(),
            app.world().resource::<Assets<Image>>(),
            &schemas,
            &mut cache,
        ));
    }

    #[test]
    fn surface_annotation_resize_refreshes_only_dependent_materials() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<Image>().init_asset::<ShaderMaterial>();
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let material = app
            .world_mut()
            .resource_mut::<Assets<ShaderMaterial>>()
            .add(ShaderMaterial {
                surface_annotations: Some(image.clone()),
                ..Default::default()
            });
        app.world_mut()
            .write_message(AssetEvent::<Image>::Added { id: image.id() });
        app.world_mut()
            .run_system_cached(refresh_resized_image_materials)
            .unwrap();
        app.update();
        let mut events = app
            .world()
            .resource::<Messages<AssetEvent<ShaderMaterial>>>()
            .get_cursor_current();
        app.world_mut()
            .write_message(AssetEvent::<Image>::Modified { id: image.id() });
        app.world_mut()
            .run_system_cached(refresh_resized_image_materials)
            .unwrap();
        app.update();
        assert!(
            !events
                .read(
                    app.world()
                        .resource::<Messages<AssetEvent<ShaderMaterial>>>()
                )
                .any(|event| matches!(event,AssetEvent::Modified { id } if *id==material.id()))
        );
        app.world_mut()
            .resource_mut::<Assets<Image>>()
            .get_mut(&image)
            .unwrap()
            .texture_descriptor
            .size
            .height += 1;
        app.world_mut().clear_trackers();
        app.world_mut()
            .write_message(AssetEvent::<Image>::Modified { id: image.id() });
        app.world_mut()
            .run_system_cached(refresh_resized_image_materials)
            .unwrap();
        app.update();
        assert!(
            events
                .read(
                    app.world()
                        .resource::<Messages<AssetEvent<ShaderMaterial>>>()
                )
                .any(|event| matches!(event,AssetEvent::Modified { id } if *id==material.id()))
        );
    }

    #[test]
    fn image_content_publication_does_not_invalidate_ready_materials() {
        let id = Handle::<Image>::default().id();

        assert_eq!(
            image_dependency_removed(&AssetEvent::Added { id }),
            None,
            "adding an image cannot invalidate a material already bound to it"
        );
        assert_eq!(
            image_dependency_removed(&AssetEvent::Modified { id }),
            None,
            "in-place image content updates preserve material readiness"
        );
        assert_eq!(
            image_dependency_removed(&AssetEvent::Removed { id }),
            Some(id)
        );
        assert_eq!(
            image_dependency_removed(&AssetEvent::Unused { id }),
            Some(id)
        );
    }

    #[test]
    fn material_retirement_preserves_reflection_until_the_source_is_removed() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<Shader>()
            .init_asset::<ShaderMaterial>()
            .init_asset::<Image>()
            .init_resource::<ShaderSourceCache>();
        let shader = app.world_mut().resource_mut::<Assets<Shader>>().add(
            Shader::from_wesl(
                "//!@interface test-source\n@fragment fn fragment() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
                "inline.wesl",
            ),
        );
        let material = app
            .world_mut()
            .resource_mut::<Assets<ShaderMaterial>>()
            .add(ShaderMaterial {
                shader: shader.clone(),
                ..Default::default()
            });
        let entity = app
            .world_mut()
            .spawn((
                ShaderLook::new("inline.wesl"),
                ShaderLookSourceHandle {
                    handle: shader.clone(),
                    shader: "inline.wesl".into(),
                },
                ShaderLookReady,
                MeshMaterial3d(material),
            ))
            .id();
        app.world_mut()
            .write_message(AssetEvent::<Shader>::Modified { id: shader.id() });
        app.world_mut()
            .run_system_cached(reflect_shader_look_source_interfaces)
            .unwrap();
        let reflected = app
            .world()
            .get::<ShaderLookSourceInterface>(entity)
            .unwrap()
            .clone();
        assert!(reflected.source_valid);
        assert_eq!(reflected.identifier.as_deref(), Some("test-source"));

        app.world_mut()
            .run_system_cached(invalidate_shader_look_ready)
            .unwrap();
        assert!(app.world().get::<ShaderLookReady>(entity).is_none());
        assert_eq!(
            app.world().get::<ShaderLookSourceInterface>(entity),
            Some(&reflected)
        );
        app.world_mut()
            .run_system_cached(
                |mut commands: Commands, entities: Query<Entity, With<ShaderLook>>| {
                    for entity in &entities {
                        clear_shader_render_components(&mut commands, entity);
                    }
                },
            )
            .unwrap();
        assert!(
            app.world()
                .get::<MeshMaterial3d<ShaderMaterial>>(entity)
                .is_none()
        );
        assert_eq!(
            app.world().get::<ShaderLookSourceInterface>(entity),
            Some(&reflected)
        );

        app.world_mut()
            .resource_mut::<Assets<Shader>>()
            .remove(shader.id());
        app.world_mut()
            .write_message(AssetEvent::<Shader>::Removed { id: shader.id() });
        app.world_mut()
            .run_system_cached(reflect_shader_look_source_interfaces)
            .unwrap();
        assert!(
            app.world()
                .get::<ShaderLookSourceInterface>(entity)
                .is_none()
        );
        assert!(app.world().get::<ShaderLookSourcePending>(entity).is_some());
    }

    #[test]
    fn shader_source_facts_are_shared_and_invalidated_at_publication() {
        let mut app = app();
        let valid = "struct Material { gain: f32 }
@fragment fn fragment() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
        let shader = app
            .world_mut()
            .resource_mut::<Assets<Shader>>()
            .add(Shader::from_wesl(valid, "test.wesl"));
        // Publish initial addition before using the source cache.
        app.update();
        let id = shader.id();
        let source = Shader::from_wesl(valid, "test.wesl");
        let first_schema;
        {
            let mut cache = app.world_mut().resource_mut::<ShaderSourceCache>();
            assert_eq!(cache.failure(id, ShaderStage::Fragment, valid), None);
            assert!(cache.failure(id, ShaderStage::Vertex, valid).is_some());
            first_schema = cache.schema(id, valid).expect("Material layout");
            for _ in 0..500 {
                assert_eq!(cache.failure(id, ShaderStage::Fragment, valid), None);
                assert!(Arc::ptr_eq(
                    &first_schema,
                    &cache.schema(id, valid).unwrap()
                ));
                let interface = cache.interface(id, "alias.wesl", &source);
                assert!(interface.source_valid);
                assert_eq!(interface.shader, "alias.wesl");
            }
            assert_eq!(cache.stage_failures.len(), 2);
            assert_eq!(cache.schemas.len(), 1);
            assert_eq!(cache.interfaces.len(), 1);
            cache.ids_by_path.insert("test.wesl".to_owned(), id);
        }
        // An in-place reload keeps asset identity but retires all derived facts.
        *app.world_mut()
            .resource_mut::<Assets<Shader>>()
            .get_mut(id)
            .unwrap() = Shader::from_wesl("not a shader", "test.wesl");
        app.update();
        {
            let mut cache = app.world_mut().resource_mut::<ShaderSourceCache>();
            assert!(cache.stage_failures.is_empty());
            assert!(cache.schemas.is_empty());
            assert!(cache.interfaces.is_empty());
            assert!(cache.ids_by_path.is_empty());
            let invalid = Shader::from_wesl("not a shader", "test.wesl");
            assert!(!cache.interface(id, "test.wesl", &invalid).source_valid);
            assert!(
                cache
                    .failure(id, ShaderStage::Fragment, "not a shader")
                    .is_some()
            );
        }
        *app.world_mut()
            .resource_mut::<Assets<Shader>>()
            .get_mut(id)
            .unwrap() = Shader::from_wesl(valid, "test.wesl");
        app.update();
        {
            let mut cache = app.world_mut().resource_mut::<ShaderSourceCache>();
            assert!(cache.interface(id, "test.wesl", &source).source_valid);
            let restored = cache.schema(id, valid).expect("restored layout");
            assert!(!Arc::ptr_eq(&first_schema, &restored));
        }
        app.world_mut().resource_mut::<Assets<Shader>>().remove(id);
        app.update();
        let cache = app.world().resource::<ShaderSourceCache>();
        assert!(cache.stage_failures.is_empty());
        assert!(cache.schemas.is_empty());
        assert!(cache.interfaces.is_empty());
    }

    fn material_of(app: &App, e: Entity) -> Handle<ShaderMaterial> {
        app.world()
            .entity(e)
            .get::<MeshMaterial3d<ShaderMaterial>>()
            .expect("bound")
            .0
            .clone()
    }

    /// THE property the cache exists for: N tiles in the same LOD band
    /// step must share ONE material and ONE bind group. If this regresses, terrain
    /// batching dies and the draw-call count goes linear in the tile count.
    #[test]
    fn identical_looks_share_one_material() {
        let mut app = app();
        let look = ShaderLook::new("shaders/terrain_layered.wesl")
            .with_vertex_shader("shaders/terrain_geomorph.wesl")
            .with("morph_start", ParamValue::F32(0.7))
            .with("morph_end", ParamValue::F32(1.0));
        let ids: Vec<Entity> = (0..64)
            .map(|_| app.world_mut().spawn(look.clone()).id())
            .collect();
        app.update();

        let handles: Vec<_> = ids.iter().map(|&e| material_of(&app, e)).collect();
        assert!(
            handles.windows(2).all(|w| w[0] == w[1]),
            "64 identical looks must share one material handle"
        );
        assert_eq!(app.world().resource::<Assets<ShaderMaterial>>().len(), 1);
        assert_eq!(app.world().resource::<ShaderLookCache>().len(), 1);
    }

    /// Two genuinely different looks must NOT collide into one material.
    #[test]
    fn different_looks_get_different_materials() {
        let mut app = app();
        app.world_mut().spawn(
            ShaderLook::new("shaders/terrain_layered.wesl")
                .with("morph_start", ParamValue::F32(0.0)),
        );
        app.world_mut().spawn(
            ShaderLook::new("shaders/terrain_layered.wesl")
                .with("morph_start", ParamValue::F32(1.0)),
        );
        // A different shader path is also a different material.
        app.world_mut()
            .spawn(ShaderLook::new("shaders/terrain_debug.wesl"));
        app.update();
        assert_eq!(app.world().resource::<Assets<ShaderMaterial>>().len(), 3);
    }

    /// A `Changed<ShaderLook>` re-binds — this is how a tile's late-bound maps and the
    /// live overlay re-tune reach the GPU, WITHOUT mutating any material asset.
    #[test]
    fn changed_look_rebinds_from_the_cache() {
        let mut app = app();
        let e = app
            .world_mut()
            .spawn(
                ShaderLook::new("shaders/terrain_layered.wesl")
                    .with("morph_start", ParamValue::F32(0.0)),
            )
            .id();
        app.update();
        let first = material_of(&app, e);

        // Edit a param in place — the same shape of edit the tile pipeline makes.
        app.world_mut()
            .entity_mut(e)
            .get_mut::<ShaderLook>()
            .unwrap()
            .set_value("morph_start", ParamValue::F32(0.5));
        app.update();
        let second = material_of(&app, e);
        assert_ne!(
            first, second,
            "a changed look must bind a different material"
        );
        assert_eq!(app.world().resource::<Assets<ShaderMaterial>>().len(), 2);

        // …and stepping BACK to a look already seen reuses the cached material
        // instead of minting a third (the band lattice is a small shared set).
        app.world_mut()
            .entity_mut(e)
            .get_mut::<ShaderLook>()
            .unwrap()
            .set_value("morph_start", ParamValue::F32(0.0));
        app.update();
        assert_eq!(material_of(&app, e), first);
        assert_eq!(app.world().resource::<Assets<ShaderMaterial>>().len(), 2);
    }

    #[test]
    fn newly_keyed_material_uses_loaded_layout_before_binding() {
        let mut app = app();
        app.init_resource::<ShaderSchemas>();
        let source = "struct Material { morph_start: f32, }\n@fragment fn fragment() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
        let shader: Handle<Shader> = app.world().resource::<AssetServer>().load("test.wesl");
        app.world_mut()
            .resource_mut::<Assets<Shader>>()
            .insert(shader.id(), Shader::from_wesl(source, "test.wesl"))
            .unwrap();
        app.world_mut()
            .write_message(AssetEvent::<Shader>::Added { id: shader.id() });
        app.world_mut()
            .run_system_cached(crate::reflect_shader_schemas)
            .unwrap();
        let layout = app
            .world()
            .resource::<ShaderSchemas>()
            .get(shader.id())
            .unwrap()
            .clone();
        let entity = app
            .world_mut()
            .spawn(ShaderLook::new("test.wesl").with("morph_start", ParamValue::F32(1.0)))
            .id();
        // Binding occurs immediately in the Add observer, before another asset
        // event or reflection sweep can repair the material for extraction.
        let handle = material_of(&app, entity);
        let material = app
            .world()
            .resource::<Assets<ShaderMaterial>>()
            .get(&handle)
            .unwrap();
        assert!(
            Arc::ptr_eq(&material.schema, &layout),
            "new material must carry its loaded layout before extraction"
        );
        assert_eq!(material.raw[0].x, 1.0);
        app.world_mut().entity_mut(entity).insert(ShaderLookReady);
        app.world_mut()
            .entity_mut(entity)
            .get_mut::<ShaderLook>()
            .unwrap()
            .set_value("morph_start", ParamValue::F32(2.0));
        app.world_mut()
            .run_system_cached(rebind_changed_shader_look)
            .unwrap();
        let replacement = material_of(&app, entity);
        assert_ne!(handle, replacement);
        let material = app
            .world()
            .resource::<Assets<ShaderMaterial>>()
            .get(&replacement)
            .unwrap();
        assert!(
            Arc::ptr_eq(&material.schema, &layout),
            "replacement must be packed before replacing the bound material"
        );
        assert_eq!(material.raw[0].x, 2.0);
        assert!(app.world().entity(entity).contains::<ShaderLookReady>());
    }

    #[test]
    fn live_parameter_update_keeps_ready_cached_material() {
        let mut app = app();
        let e = app
            .world_mut()
            .spawn(ShaderLook::new("shaders/terrain_layered.wesl"))
            .id();
        app.update();
        let handle = material_of(&app, e);
        app.world_mut().entity_mut(e).insert(ShaderLookReady);
        app.world_mut()
            .entity_mut(e)
            .get_mut::<ShaderLook>()
            .expect("look")
            .set_live("transition", ParamValue::F32(0.5));

        app.update();

        assert_eq!(material_of(&app, e), handle);
        assert!(app.world().entity(e).contains::<ShaderLookReady>());
    }

    /// Texture layers land on the right `ShaderMaterial` slots, and two looks that
    /// differ ONLY by a bound texture do not share a material (per-place quality:
    /// the near tile's 2048² albedo and the far tile's 256² one are two materials).
    #[test]
    fn texture_layers_map_onto_material_slots() {
        let mut app = app();
        let surface: Handle<Image> = app.world().resource::<AssetServer>().load("a.png");
        let normal: Handle<Image> = app.world().resource::<AssetServer>().load("b.png");
        let e = app
            .world_mut()
            .spawn(
                ShaderLook::new("shaders/terrain_layered.wesl")
                    .with_texture(TextureLayer::Surface, surface.clone())
                    .with_texture(TextureLayer::Normal, normal.clone()),
            )
            .id();
        app.world_mut()
            .spawn(ShaderLook::new("shaders/terrain_layered.wesl"));
        app.update();

        let h = material_of(&app, e);
        let mats = app.world().resource::<Assets<ShaderMaterial>>();
        let m = mats.get(&h).expect("material");
        assert_eq!(m.surface_map.as_ref(), Some(&surface));
        assert_eq!(m.normal_map.as_ref(), Some(&normal));
        assert!(m.height_map.is_none());
        assert_eq!(mats.len(), 2, "a bound texture is part of the sharing key");
    }

    /// A USD material can be projected as plain PBR before its WESL binding is
    /// resolved. Taking the shader path must replace the concrete material too,
    /// not merely the render-free intent, or Bevy draws the mesh twice.
    #[test]
    fn shader_look_replaces_a_preexisting_standard_material() {
        let mut app = app();
        app.init_asset::<StandardMaterial>();
        let standard = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        let e = app
            .world_mut()
            .spawn((
                MeshMaterial3d(standard),
                ShaderLook::new("shaders/wheel.wesl"),
            ))
            .id();

        app.update();

        let entity = app.world().entity(e);
        assert!(entity.contains::<MeshMaterial3d<ShaderMaterial>>());
        assert!(
            !entity.contains::<MeshMaterial3d<StandardMaterial>>(),
            "the shader material must replace, not overlay, the PBR material"
        );
    }

    #[test]
    fn procedural_skybox_owns_background_pass_without_mesh_material() {
        let mut app = app();
        let existing = app
            .world_mut()
            .resource_mut::<Assets<ShaderMaterial>>()
            .add(ShaderMaterial::default());
        let before_look = app
            .world_mut()
            .spawn((
                ShaderLook::new("shaders/starfield.wesl"),
                ProceduralSkybox,
                MeshMaterial3d(existing),
            ))
            .id();
        let after_look = app
            .world_mut()
            .spawn(ShaderLook::new("shaders/starfield.wesl"))
            .id();

        app.update();
        app.world_mut()
            .entity_mut(after_look)
            .insert(ProceduralSkybox);
        app.update();

        for entity in [before_look, after_look] {
            let entity_ref = app.world().entity(entity);
            assert!(
                !entity_ref.contains::<MeshMaterial3d<ShaderMaterial>>(),
                "a procedural sky must not enter the mesh material pipeline"
            );
            assert!(entity_ref.contains::<crate::procedural_sky::ProceduralSkyboxMaterial>());
        }
    }
}

/// Source publication changes readiness, not authored texture identity.
/// Refresh only looks referencing an asset event; no idle scene scan occurs.
fn refresh_prepared_shader_looks(
    mut colors: MessageReader<AssetEvent<PreparedShaderImage<ColorMip>>>,
    mut linear: MessageReader<AssetEvent<PreparedShaderImage<LinearMip>>>,
    mut normals: MessageReader<AssetEvent<PreparedShaderImage<NormalMip>>>,
    mut looks: Query<&mut ShaderLook>,
) {
    let mut changed = HashSet::new();
    for event in colors.read() {
        let id = match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::Removed { id }
            | AssetEvent::Unused { id }
            | AssetEvent::LoadedWithDependencies { id } => id,
        };
        changed.insert(id.untyped());
    }
    for event in linear.read() {
        let id = match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::Removed { id }
            | AssetEvent::Unused { id }
            | AssetEvent::LoadedWithDependencies { id } => id,
        };
        changed.insert(id.untyped());
    }
    for event in normals.read() {
        let id = match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::Removed { id }
            | AssetEvent::Unused { id }
            | AssetEvent::LoadedWithDependencies { id } => id,
        };
        changed.insert(id.untyped());
    }
    if changed.is_empty() {
        return;
    }
    for mut look in &mut looks {
        if look
            .textures
            .values()
            .any(|source| changed.contains(&source.id()))
        {
            look.set_changed();
        }
    }
}
