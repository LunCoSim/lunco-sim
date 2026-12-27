//! USD → [`ShaderLook`] authoring, **race-free by construction**.
//!
//! [`ShaderLook`](lunco_materials::ShaderLook) is the custom-shader appearance
//! **intent**: a shader asset path plus an OPEN, user-defined parameter set
//! (`BTreeMap<String, ParamValue>` — exactly what a USD prim's authored primvars
//! are). It is render-free; `lunco-render-bevy` observes it and binds the real
//! `ShaderMaterial`. This crate therefore never names `MeshMaterial3d` — see
//! `docs/architecture/render-decoupling.md`.
//!
//! ## Why a system, not an observer
//!
//! The obvious implementation is an `On<Add<UsdSceneProjected>>` observer that
//! swaps in the look. That works for prims nobody else touches
//! (balloons, panels), but it **races** any consumer that runs synchronously in
//! the same frame and mutates the prim's appearance — notably the wheel
//! physics/visual split in the USD simulation projector,
//! which moves the look onto a child entity. An observer's `insert` is a
//! *deferred* command flushed at an unspecified later sync point, so some wheels
//! got split while still carrying the plain `PbrLook` → plain wheels.
//!
//! Instead this is a plain system, [`apply_usd_shader_materials`], explicitly
//! ordered `after(sync_usd_visuals).before(process_usd_sim_prims)`. Bevy's
//! automatic sync-point insertion flushes its commands *before* any consumer
//! runs, so the `ShaderLook` is always present by the time a wheel is split.
//! Adding a new consumer needs no special handling — the ordering guarantees it.
//!
//! ## One look per entity
//!
//! Taking the shader path **removes** the prim's [`PbrLook`]. An entity carrying
//! both would get a `MeshMaterial3d<StandardMaterial>` *and* a
//! `MeshMaterial3d<ShaderMaterial>` from the two binders — the mesh would draw
//! twice. Replacing the material is not enough; the intent must be removed.

use bevy::prelude::*;
use lunco_materials::engine_params::prim_color_value;
use lunco_materials::{
    AttrRead, EngineSource, MediumBound, ParamValue, ShaderLook, TextureLayer, to_snake_case,
};
use lunco_render::{PbrLook, ProceduralSkybox, SurfaceAlpha, SurfaceDrawOrder, VolumeResolution};
use lunco_usd_bevy_scene::{ShapeDims, UsdPrimPath, UsdSceneProjected, read_shape_dims};
use lunco_usd_bevy_scene::{UsdSceneProjectionReset, UsdVisualProjectionSet};
use lunco_usd_bevy_stage::read::get_attribute_as_vec3;
use lunco_usd_bevy_stage::read::{
    UsdReadObject, read_authored_bool_strict, read_primvar_f32_strict, read_primvar_vec3_strict,
};
use lunco_usd_bevy_stage::{MaterialTerminal, UsdStageAsset, canonical::CanonicalStages};
use lunco_usd_sim_core::UsdSimSet;
use openusd::sdf::Path as SdfPath;
use std::collections::BTreeMap;
use wires::driven_shader_inputs;

/// Appearance edits made while a scene runs.
pub mod live_look;
/// Port backend for shader parameters driven by USD connections.
pub mod ports;
/// Which connections drive a shader parameter, and which drive nothing.
pub mod wires;

/// Marks a prim whose `ShaderLook` authoring has been evaluated, so the
/// every-frame query collapses to empty once the scene settles. We mark a prim
/// resolved whether or not it actually wanted a shader (a non-shader prim is
/// "resolved: nothing to do"), but **only after its stage has loaded** — until
/// then we leave it unmarked and retry next frame.
#[derive(Component)]
pub struct UsdShaderResolved;

/// Installs the USD shader-intent projection.
///
/// Shader authoring is an independent projection phase. Its only ordering
/// contract with simulation is the shared `ProjectionPrepare` boundary; the
/// vehicle projector does not need to import this implementation crate. A
/// presentation World installs it to draw the scene's materials.
pub struct UsdShaderPlugin;

/// Installs the shader-parameter port backend, through which co-simulation
/// connections drive a [`ShaderLook`]'s live values, and the retirement of
/// [`live_look::LiveLook`] edits that an authored look replaces. The simulation
/// installs it with [`UsdShaderPlugin`].
pub struct ShaderPortsPlugin;

impl Plugin for ShaderPortsPlugin {
    fn build(&self, app: &mut App) {
        ports::build(app);
        app.add_observer(live_look::retire_replaced::<PbrLook>)
            .add_observer(live_look::retire_replaced::<ShaderLook>);
    }
}

impl Plugin for UsdShaderPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_materials::LuncoImagePlugin>() {
            app.add_plugins(lunco_materials::LuncoImagePlugin);
        }
        app.init_resource::<lunco_render::RenderingQualitySettings>();
        app.configure_sets(
            Update,
            UsdSimSet::ProjectionPrepare.before(UsdSimSet::Projection),
        )
        .add_systems(
            Update,
            (reset_usd_shader_resolution, apply_usd_shader_materials)
                .chain()
                .after(UsdVisualProjectionSet)
                .in_set(UsdSimSet::ProjectionPrepare),
        );
        app.add_observer(refresh_surface_shader);
    }
}

fn refresh_surface_shader(
    edit: On<lunco_usd_bevy_scene::UsdSurfaceShaderEdit>,
    mut commands: Commands,
) {
    if edit.custom {
        commands.entity(edit.prim).remove::<UsdShaderResolved>();
    } else {
        commands.entity(edit.target).remove::<(
            ShaderLook,
            lunco_materials::ShaderLookBound,
            lunco_materials::ShaderLookReady,
            lunco_usd_bevy_scene::UsdVisualShaderBound,
        )>();
    }
}

fn reset_usd_shader_resolution(
    mut resets: MessageReader<UsdSceneProjectionReset>,
    resolved: Query<(), With<UsdShaderResolved>>,
    mut commands: Commands,
) {
    for reset in resets.read() {
        if resolved.get(reset.entity).is_ok() {
            commands.entity(reset.entity).remove::<UsdShaderResolved>();
        }
    }
}

/// Authors [`ShaderLook`] from the `UsdShade` material a prim is bound to — the
/// `Shader` prim's `info:wesl:sourceAsset` and its `inputs:`. Runs between
/// `sync_usd_visuals` and the sim consumers (see module docs).
pub fn apply_usd_shader_materials(
    q: Query<
        (
            Entity,
            &UsdPrimPath,
            Option<&lunco_usd_bevy_scene::UsdVisualMeshTarget>,
            Has<ProceduralSkybox>,
        ),
        (With<UsdSceneProjected>, Without<UsdShaderResolved>),
    >,
    stages: Res<Assets<UsdStageAsset>>,
    // Initial projection reads the immutable plan prepared by the asset
    // loader. Later authored generations read the canonical live stage.
    canonical: NonSend<CanonicalStages>,
    mut commands: Commands,
    // Composed identifiers retain each contributing layer; preparation admits
    // native sources before the shared typed asset-server boundary.
    asset_server: Res<AssetServer>,
    twin_roots: Option<Res<lunco_assets_core::TwinRoots>>,
    quality: Res<lunco_render::RenderingQualitySettings>,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
) {
    let mut evaluated = false;
    let mut findings = Vec::new();
    for (entity, prim_path, visual_target, procedural_skybox) in q.iter() {
        let id = prim_path.stage_handle.id();
        let Some(stage_asset) = stages.get(&prim_path.stage_handle) else {
            continue;
        };
        let (reader, _generation) = canonical.reader_for(id, stage_asset);
        evaluated = true;
        let Ok(sdf_path) = SdfPath::new(&prim_path.path) else {
            commands.entity(entity).try_insert(UsdShaderResolved);
            continue;
        };
        if let Some(finding) = apply_usd_shader_material_read(
            &reader,
            entity,
            prim_path,
            &sdf_path,
            &mut commands,
            &asset_server,
            visual_target.map(|target| target.0),
            procedural_skybox,
            twin_roots.as_deref(),
            &quality,
        ) {
            findings.push(finding);
        }
    }
    if evaluated {
        if let Some(mut diagnostics) = diagnostics {
            diagnostics.replace_producer("usd-shader", findings);
        }
    }
}

/// Per-prim shader authoring over the shared composed read surface. Initial
/// generation uses the immutable prepared plan; authored generations use the
/// canonical live stage. Marks the prim [`UsdShaderResolved`] once that reader
/// is available, whether or not it ends up wanting a shader.
#[allow(clippy::too_many_arguments)]
fn apply_usd_shader_material_read(
    reader: &dyn UsdReadObject,
    entity: Entity,
    prim_path: &UsdPrimPath,
    sdf_path: &SdfPath,
    commands: &mut Commands,
    asset_server: &AssetServer,
    visual_target: Option<Entity>,
    procedural_skybox: bool,
    twin_roots: Option<&lunco_assets_core::TwinRoots>,
    quality: &lunco_render::RenderingQualitySettings,
) -> Option<lunco_core::RuntimeDiagnostic> {
    // From here on the prim is evaluated regardless of outcome.
    commands.entity(entity).try_insert(UsdShaderResolved);

    // Asset-backed scene payloads own their visual material in the payload and
    // are not terrain surfaces. A DEM terrain is different: its standard
    // UsdShade binding is the authoritative production material template for
    // both the static mesh and streamed CDLOD tiles. The terrain systems add
    // only their engine-owned geometry/map inputs to that intent.
    if reader.text(sdf_path, "lunco:assetMode").is_some()
        && !reader.has_api_schema(sdf_path, "LunCoTerrainAPI")
    {
        return None;
    }

    // A shader is bound the way USD binds shaders: `rel material:binding` → a
    // `Material` → the `Shader` its surface comes from. Nothing here is ours — a WESL
    // shader is simply a shader whose source is named for the `wgsl` render context
    // (`info:wesl:sourceAsset`), exactly as an MDL shader is named by
    // `info:mdl:sourceAsset`. So usdview, Blender and Omniverse all see a material
    // where a material is, and a prim bound to a `UsdPreviewSurface` instead keeps its
    // `PbrLook` — it has no `wgsl` source, and that is the whole test.
    let (shader_prim, medium) = match reader.bound_terminal(sdf_path) {
        Ok(Some(shader)) => (shader.path, shader.terminal == MaterialTerminal::Volume),
        Ok(None) => return None,
        Err(error) => {
            return Some(reject_shader_material(
                commands,
                entity,
                visual_target,
                prim_path,
                "material-terminal",
                error,
            ));
        }
    };
    let shader_path = match resolved_shader_asset(
        reader,
        &shader_prim,
        "info:wesl:sourceAsset",
        asset_server,
        prim_path.stage_handle.id(),
        twin_roots,
    ) {
        Ok(Some(path)) => path.to_string(),
        // Without this the geometry would show as a solid body.
        Ok(None) if medium => {
            return Some(reject_shader_material(
                commands,
                entity,
                visual_target,
                prim_path,
                "medium-source",
                format!("the volume shader {shader_prim} has no WESL source"),
            ));
        }
        Ok(None) => return None,
        Err(error) => {
            return Some(reject_shader_material(
                commands,
                entity,
                visual_target,
                prim_path,
                "source-asset",
                error,
            ));
        }
    };
    if reader
        .text(&shader_prim, "info:implementationSource")
        .as_deref()
        != Some("sourceAsset")
    {
        return Some(reject_shader_material(
            commands,
            entity,
            visual_target,
            prim_path,
            "implementation-source",
            "WESL source is authored but info:implementationSource is not `sourceAsset`",
        ));
    }
    // The shader's parameters are the Shader prim's `inputs:` — typed, declared, and
    // belonging to the shader that consumes them.
    let mut values = read_shader_inputs(reader, &shader_prim);
    // …plus the engine-provided inputs that are read off the GPRIM itself
    // (`primvars:displayColor` → `display_color`). Authored `inputs:` already in
    // the map WIN — see `fill_prim_engine_params`.
    if let Err(attribute) = fill_prim_engine_params(reader, sdf_path, &mut values) {
        return Some(reject_shader_material(
            commands,
            entity,
            visual_target,
            prim_path,
            "material-attribute",
            format!("malformed authored material attribute `{attribute}`"),
        ));
    }
    if medium {
        match medium_bound(reader, sdf_path) {
            Ok(bound) => {
                for (name, value) in bound.params() {
                    values.insert(name.to_owned(), value);
                }
            }
            Err(error) => {
                return Some(reject_shader_material(
                    commands,
                    entity,
                    visual_target,
                    prim_path,
                    "medium-bound",
                    error,
                ));
            }
        }
    }
    // Each texture inherits the contributing USD layer's canonical identifier.
    // Stage preparation admits native addresses before this projection runs.
    let mut textures: BTreeMap<TextureLayer, lunco_materials::ShaderTexture> = BTreeMap::new();
    let mut texture_error = None;
    let inputs = match read_shader_texture_inputs(reader, &shader_prim) {
        Ok(inputs) => inputs,
        Err(error) => {
            return Some(reject_shader_material(
                commands,
                entity,
                visual_target,
                prim_path,
                "texture-source",
                error,
            ));
        }
    };
    if let Some(ParamValue::F32(scale)) = values.get("displacement_scale_m")
        && *scale > 0.0
    {
        let scalar = |name: &str| match values.get(name) {
            Some(ParamValue::F32(value)) if value.is_finite() => Some(*value),
            _ => None,
        };
        let offset = scalar("displacement_offset_m");
        let bound = scalar("displacement_bound_m");
        let valid = inputs
            .iter()
            .any(|(layer, _)| *layer == TextureLayer::Displacement)
            && offset
                .zip(bound)
                .is_some_and(|(offset, bound)| bound >= offset.abs().max((offset + scale).abs()));
        if !valid {
            return Some(reject_shader_material(
                commands,
                entity,
                visual_target,
                prim_path,
                "displacement-contract",
                "positive displacement requires a displacement_map, finite offset and a bound covering its complete height range",
            ));
        }
    }
    for (layer, identifier) in inputs {
        let path = match lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
            asset_server,
            prim_path.stage_handle.id(),
            &identifier,
            twin_roots,
            reader.native_asset_paths(),
        ) {
            Ok(path) => path,
            Err(error) => {
                texture_error = Some(error.to_string());
                break;
            }
        };
        let profile = match quality.validated_profile() {
            Ok(profile) => profile,
            Err(error) => {
                texture_error = Some(error.to_string());
                break;
            }
        };
        let texture = match lunco_materials::ShaderTexture::load_raster(
            asset_server,
            path,
            layer,
            profile.terrain_derived_texture_anisotropy,
        ) {
            Ok(texture) => texture,
            Err(error) => {
                texture_error = Some(error.to_string());
                break;
            }
        };
        textures.insert(layer, texture);
    }
    if let Some(detail) = texture_error {
        return Some(reject_shader_material(
            commands,
            entity,
            visual_target,
            prim_path,
            "texture-source",
            detail,
        ));
    }
    debug!("[shader] applied {} to {}", shader_path, prim_path.path);
    let shader = shader_path;
    // `primvars:doNotCastShadows` — read on the GPRIM, not on the shader, because
    // two prims sharing one material can legitimately disagree about casting. Same
    // attribute and same polarity the `PbrLook` path reads in `lunco-usd-bevy`;
    // it has to be carried here too because taking the shader path REMOVES the
    // `PbrLook`, which dropped the author's shadow intent on the floor the moment a
    // prim gained a `.wesl`.
    let no_shadow_cast =
        match read_authored_bool_strict(reader, sdf_path, "primvars:doNotCastShadows") {
            Ok(value) => value.unwrap_or(false),
            Err(_) => {
                return Some(reject_shader_material(
                    commands,
                    entity,
                    visual_target,
                    prim_path,
                    "material-attribute",
                    "malformed authored material attribute `primvars:doNotCastShadows`",
                ));
            }
        };
    // `doubleSided` — the standard `UsdGeomGprim` attribute, read on the GPRIM like
    // the two above and carried for the same reason: the PBR path maps it to
    // `cull_mode: None`, and removing the `PbrLook` dropped it on the floor. This
    // remains a property of authored gprims; procedural camera backgrounds use
    // the fullscreen pass and never reach this mesh-material path.
    let double_sided = match read_authored_bool_strict(reader, sdf_path, "doubleSided") {
        Ok(value) => value.unwrap_or(false),
        Err(_) => {
            return Some(reject_shader_material(
                commands,
                entity,
                visual_target,
                prim_path,
                "material-attribute",
                "malformed authored material attribute `doubleSided`",
            ));
        }
    };
    // Read on the gprim for the same reason as `no_shadow_cast` above: a driven value
    // is per-instance — four landing legs bound to one strut material each report
    // their own load — so the material must be private, or the cache paints every
    // sibling with whichever leg wrote last. `unshared` makes
    // `rebind_changed_shader_look` mutate this entity's own material in place.
    let driven = driven_shader_inputs(reader, sdf_path, &shader_prim);
    let unshared = !driven.is_empty();
    // `primvars:displayOpacity`, read on the GPRIM for exactly the reason above, and
    // carried here for the same one: the shader path removes the `PbrLook` that
    // would otherwise have expressed the author's transparency. Same attribute and
    // same sub-1-means-blend rule the PBR path applies in `lunco-usd-bevy`. An
    // emissive VOLUME depends on it outright — an opaque plume is a solid cone.
    //
    // `lunco:surface:additive` wins over both, because it is not a competing
    // spelling of opacity — it selects a different BLEND EQUATION, and
    // UsdPreviewSurface has no concept of one. `inputs:opacity` and
    // `opacityThreshold` model how much light a surface TRANSMITS, which covers
    // opaque, cutout and sorted blending but can never express `dst + src`. So
    // this is a vendor attribute covering only the genuinely new part (AGENTS.md
    // rule 1); opacity keeps its standard meaning in the following branch.
    //
    // What it buys: an emissive surface that must not OCCLUDE. An additive
    // surface is binned into the transparent phase, which depth-TESTS but does
    // not depth-WRITE — so geometry in front still hides it, while anything
    // farther away still shows through it. Procedural camera backgrounds use
    // their dedicated Core3d pass instead and do not need this surface mode.
    let additive = match read_authored_bool_strict(reader, sdf_path, "lunco:surface:additive") {
        Ok(value) => value.unwrap_or(false),
        Err(_) => {
            return Some(reject_shader_material(
                commands,
                entity,
                visual_target,
                prim_path,
                "material-attribute",
                "malformed authored material attribute `lunco:surface:additive`",
            ));
        }
    };
    // The place among the other see-through surfaces, for either blend mode.
    let draw_order = match reader.attr_value(sdf_path, SurfaceDrawOrder::PROPERTY) {
        None => Some(SurfaceDrawOrder::Normal),
        Some(openusd::sdf::Value::Token(token)) => SurfaceDrawOrder::from_token(token.as_str()),
        Some(_) => None,
    };
    let Some(draw_order) = draw_order else {
        return Some(reject_shader_material(
            commands,
            entity,
            visual_target,
            prim_path,
            "material-attribute",
            format!(
                "malformed authored material attribute `{}`",
                SurfaceDrawOrder::PROPERTY
            ),
        ));
    };
    let volume_resolution = match reader.attr_value(sdf_path, VolumeResolution::PROPERTY) {
        None => Some(VolumeResolution::Full),
        Some(openusd::sdf::Value::Double(share)) => VolumeResolution::from_value(share),
        Some(_) => None,
    };
    let Some(volume_resolution) = volume_resolution else {
        return Some(reject_shader_material(
            commands,
            entity,
            visual_target,
            prim_path,
            "material-attribute",
            format!(
                "authored material attribute `{}` must be the double 1, 0.5 or 0.25",
                VolumeResolution::PROPERTY
            ),
        ));
    };
    let display_opacity = match read_primvar_f32_strict(reader, sdf_path, "primvars:displayOpacity")
    {
        Ok(Some(value)) if (0.0..=1.0).contains(&value) => Some(value),
        Ok(None) => None,
        Ok(Some(_)) | Err(_) => {
            return Some(reject_shader_material(
                commands,
                entity,
                visual_target,
                prim_path,
                "material-attribute",
                "malformed authored material attribute `primvars:displayOpacity`",
            ));
        }
    };
    // A medium adds its own light and dims what is behind it, which is the
    // premultiplied blend of the additive mode.
    let alpha = if additive || medium {
        SurfaceAlpha::Add
    } else {
        match display_opacity {
            Some(o) if o < 1.0 => SurfaceAlpha::Blend,
            _ => SurfaceAlpha::Opaque,
        }
    };
    // Optional per-material VERTEX stage, named exactly as the fragment source is:
    // `info:wesl:vertexAsset` on the same `Shader` prim. Procedural camera
    // backgrounds always use the renderer's fullscreen vertex and therefore do
    // not read or carry a mesh vertex stage.
    let vertex_shader = if procedural_skybox {
        None
    } else {
        match resolved_shader_asset(
            reader,
            &shader_prim,
            "info:wesl:vertexAsset",
            asset_server,
            prim_path.stage_handle.id(),
            twin_roots,
        ) {
            Ok(path) => path.map(|path| path.to_string()),
            Err(error) => {
                return Some(reject_shader_material(
                    commands,
                    entity,
                    visual_target,
                    prim_path,
                    "vertex-source",
                    error,
                ));
            }
        }
    };
    let interface = reader.text(&shader_prim, "info:wesl:interface");
    let mut look = ShaderLook::new(shader)
        .with_values(values)
        .with_driven(driven);
    look.vertex_shader = vertex_shader;
    look.interface = interface;
    look.textures = textures;
    // The bound of a medium is no body: it casts no solid shadow, and the camera
    // may be inside it.
    look.no_shadow_cast = no_shadow_cast || medium;
    look.unshared = unshared;
    look.alpha = alpha;
    look.draw_order = draw_order;
    look.volume_resolution = volume_resolution;
    look.double_sided = double_sided || medium;
    look.medium = medium;
    look.volume_light = medium && reader.has_api_schema(sdf_path, "VolumeLightAPI");
    // REMOVE the `PbrLook`, don't just overlay: an entity carrying both intents
    // gets two materials from the two binders and the mesh draws TWICE.
    // ShaderLook is also the owner of the shader-parameter port backend. Publish
    // the generic surface contract together with the look so USD connections on
    // the bound gprim (for example a plume's `inputs:throttle`) are admitted by
    // the wiring pass. `UsdSceneProjected` only says that a prim was projected; it
    // is not proof that the prim owns a named port surface.
    let material_entity = visual_target.unwrap_or(entity);
    let mut entity_commands = commands.entity(material_entity);
    entity_commands.remove::<PbrLook>().try_insert((
        look,
        lunco_port_core::PortSurfaceReady,
        lunco_usd_bevy_scene::UsdVisualShaderBound,
    ));
    None
}

fn reject_shader_material(
    commands: &mut Commands,
    entity: Entity,
    visual_target: Option<Entity>,
    prim_path: &UsdPrimPath,
    code_suffix: &str,
    detail: impl Into<String>,
) -> lunco_core::RuntimeDiagnostic {
    let material_entity = visual_target.unwrap_or(entity);
    commands
        .entity(material_entity)
        .remove::<PbrLook>()
        .remove::<ShaderLook>()
        .remove::<lunco_materials::ShaderLookBound>()
        .remove::<lunco_materials::ShaderLookReady>()
        .remove::<lunco_port_core::PortSurfaceReady>()
        .remove::<lunco_usd_bevy_scene::UsdVisualShaderBound>();
    let detail = detail.into();
    error!(
        "[shader] prim {} rejected authored shader material: {}",
        prim_path.path, detail
    );
    lunco_core::RuntimeDiagnostic {
        code: format!("usd-shader-{code_suffix}"),
        severity: lunco_core::DiagnosticSeverity::Error,
        producer: "usd-shader".to_string(),
        subject: prim_path.path.clone(),
        message: detail,
    }
}

/// Fills the engine-provided parameters (`lunco_materials::engine_params`) whose
/// source is an attribute on the shaded GPRIM — today `display_color` from
/// `primvars:displayColor`, so a prim's colour is authored ONCE, in the standard
/// USD place, and works whether the prim renders through plain PBR (`PbrLook`)
/// or through a shader that declares `//!@engine display_color`.
///
/// Driven off the registry, not off names: the loop walks `prim_sourced()` and
/// dispatches on the *reading rule* ([`AttrRead`]), so registering another
/// prim-sourced input needs no code here.
///
/// **Precedence — an authored `inputs:` wins.** A name already in `values` came
/// from the `Shader` prim's own `inputs:` and is the author's explicit override;
/// the engine fill skips it. That is the same rule every authored param has.
///
/// Names the shader does not declare pack to nothing, so filling
/// `display_color` for a prim whose shader ignores it is harmless.
fn fill_prim_engine_params(
    reader: &dyn UsdReadObject,
    sdf_path: &SdfPath,
    values: &mut BTreeMap<String, ParamValue>,
) -> Result<(), String> {
    for p in lunco_materials::engine_params().prim_sourced() {
        // An explicit `inputs:` override beats the engine fill.
        if values.contains_key(p.name) {
            continue;
        }
        let EngineSource::PrimAttr { attr, read } = p.source else {
            continue;
        };
        let v = match read {
            // `color3f[]`, `constant` interpolation → element 0. The dedicated
            // ARRAY reader, not the scalar one: `color3f primvars:displayColor`
            // is the wrong type by schema and must not silently work.
            AttrRead::Color3fArray0 => read_primvar_vec3_strict(reader, sdf_path, attr)
                .map_err(|_| attr.to_string())?
                .map(prim_color_value),
        };
        if let Some(v) = v {
            values.insert(p.name.to_string(), v);
        }
    }
    Ok(())
}

/// The bound of the medium that fills a gprim: a shape whose crossing by a ray
/// has a closed form.
fn medium_bound(reader: &dyn UsdReadObject, prim: &SdfPath) -> Result<MediumBound, String> {
    let kind = reader.type_name(prim).unwrap_or_default();
    match read_shape_dims(reader, prim, &kind) {
        Some(ShapeDims::Sphere { radius }) => Ok(MediumBound::Sphere { radius }),
        Some(ShapeDims::Cylinder { radius, height, .. }) => Ok(MediumBound::Cylinder {
            radius,
            half_height: height * 0.5,
        }),
        Some(ShapeDims::Cube { size }) => Ok(MediumBound::Cube {
            half_size: size * 0.5,
        }),
        _ => Err(format!(
            "a volume material fills a Sphere, Cylinder or Cube with a valid size, not this {}",
            if kind.is_empty() {
                "prim"
            } else {
                kind.as_str()
            }
        )),
    }
}

/// Reads a `Shader` prim's authored `inputs:*` into the look's parameter map, by
/// name — so a shader is configured by exactly the parameters it declares, and each
/// one is a typed, schema-visible property of the shader that consumes it.
///
/// Colours are read as `vec3`, everything else as a scalar; the material's reflected
/// schema resolves the final packing once the shader loads. Names the shader does not
/// declare pack to nothing (harmless).
///
/// Inputs that are CONNECTED (fed by another shader node) are skipped: this pipeline
/// binds a single shader, not a graph, and a connected input has no authored value to
/// read anyway. A per-instance drive is a different thing entirely and is authored on
/// the bound GEOMETRY — see [`wires`].
fn read_shader_inputs(
    reader: &dyn UsdReadObject,
    shader_prim: &SdfPath,
) -> BTreeMap<String, ParamValue> {
    let mut values = BTreeMap::new();
    for attr in reader.attr_names(shader_prim) {
        let Some(name) = attr.strip_prefix("inputs:") else {
            continue;
        };
        if !reader.connections(shader_prim, &attr).is_empty() {
            continue;
        }
        let key = to_snake_case(name);
        if let Some(c) = get_attribute_as_vec3(reader, shader_prim, &attr) {
            values.insert(key.into_owned(), ParamValue::Vec4([c.x, c.y, c.z, 1.0]));
        } else if let Some(v) = reader.real_f32(shader_prim, &attr) {
            values.insert(key.into_owned(), ParamValue::F32(v));
        }
    }
    values
}

/// The texture slot a shader input name addresses — the `asset`-typed half of
/// the `inputs:` contract. Snake-cased names match the `ShaderMaterial` slot
/// fields ([`TextureLayer`] is the fixed, binding-limited set); anything else
/// returns `None` (a value param or a graph-only port, not a slot).
fn texture_layer_for_input(snake: &str) -> Option<TextureLayer> {
    match snake {
        "albedo_map" => Some(TextureLayer::Albedo),
        "regional_albedo_map" => Some(TextureLayer::RegionalAlbedo),
        "mineral_map" => Some(TextureLayer::Mineral),
        "surface_map" => Some(TextureLayer::Surface),
        "normal_map" => Some(TextureLayer::Normal),
        "detail_albedo_map" => Some(TextureLayer::DetailAlbedo),
        "detail_normal_map" => Some(TextureLayer::DetailNormal),
        "detail_surface_map" => Some(TextureLayer::DetailSurface),
        "displacement_map" => Some(TextureLayer::Displacement),
        // `height_map` and `shadow_cache` are engine-filled (horizon system);
        // authoring them from USD would fight the engine writer, so they are
        // deliberately NOT addressable here.
        _ => None,
    }
}

/// Reads the `asset`-typed `inputs:*` of a `Shader` prim: `(slot, canonical
/// identifier)` pairs. CONNECTED inputs are skipped for the same reason as in
/// [`read_shader_inputs`] — a connected port is fed by a producer node
/// (doc 18 Tier B), not by an authored file.
fn read_shader_texture_inputs(
    reader: &dyn UsdReadObject,
    shader_prim: &SdfPath,
) -> Result<Vec<(TextureLayer, String)>, String> {
    let mut out = Vec::new();
    for attr in reader.attr_names(shader_prim) {
        let Some(name) = attr.strip_prefix("inputs:") else {
            continue;
        };
        let Some(layer) = texture_layer_for_input(&to_snake_case(name)) else {
            continue;
        };
        if !reader.connections(shader_prim, &attr).is_empty()
            || reader.attr_type_name(shader_prim, &attr).as_deref() != Some("asset")
        {
            continue;
        }
        if let Some(path) = reader
            .asset_identifier(shader_prim, &attr)
            .map_err(|error| error.to_string())?
        {
            out.push((layer, path));
        }
    }
    Ok(out)
}

fn resolved_shader_asset(
    reader: &dyn UsdReadObject,
    prim: &SdfPath,
    property: &str,
    asset_server: &AssetServer,
    stage: bevy::asset::AssetId<UsdStageAsset>,
    roots: Option<&lunco_assets_core::TwinRoots>,
) -> Result<Option<bevy::asset::AssetPath<'static>>, String> {
    reader
        .asset_identifier(prim, property)
        .map_err(|error| error.to_string())?
        .filter(|identifier| !identifier.is_empty())
        .map(|identifier| {
            lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
                asset_server,
                stage,
                &identifier,
                roots,
                reader.native_asset_paths(),
            )
            .map_err(|error| error.to_string())
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_usd_bevy_stage::canonical::CanonicalStages;
    use lunco_usd_compose::recipe::StageRecipe;

    /// A gprim that binds a WESL material AND carries simulation wires — the shape
    /// every instrumented part in a scene has.
    ///
    /// `inputs:altitude` and `inputs:descent_rate` are SIMULATION ports feeding a
    /// model; they touch no uniform. Only `inputs:load_frac` drives the shader,
    /// and only because `StrutShader` declares it.
    const LEG: &str = r#"#usda 1.0
(
    defaultPrim = "World"
)
def Xform "World"
{
    def Scope "Looks"
    {
        def Material "StrutMat"
        {
            token outputs:surface.connect = </World/Looks/StrutMat/StrutShader.outputs:surface>
            def Shader "StrutShader"
            {
                uniform token info:implementationSource = "sourceAsset"
                uniform asset info:wesl:sourceAsset = @shaders/strut.wesl@
                float inputs:load_frac = 0.0
                token outputs:surface
            }
        }
    }
    def Cube "LegPX" (prepend apiSchemas = ["MaterialBindingAPI"])
    {
        rel material:binding = </World/Looks/StrutMat>
        float inputs:altitude.connect = </World/Sensors.outputs:range>
        float inputs:descent_rate.connect = </World/Body.outputs:velocity_y>
    }
    def Cube "LegPX_Lit" (prepend apiSchemas = ["MaterialBindingAPI"])
    {
        rel material:binding = </World/Looks/StrutMat>
        float inputs:altitude.connect = </World/Sensors.outputs:range>
        float inputs:load_frac.connect = </World/LegPX.outputs:load_frac>
    }
}
"#;

    fn stages() -> (CanonicalStages, AssetId<UsdStageAsset>) {
        let mut cs = CanonicalStages::default();
        let asset = UsdStageAsset::from_recipe(StageRecipe::from_source("leg.usda", LEG)).unwrap();
        let id: AssetId<UsdStageAsset> = AssetId::default();
        cs.get_or_build(id, &asset).expect("stage builds");
        cs.drain_all_changes();
        (cs, id)
    }

    #[test]
    fn a_medium_takes_its_bound_from_the_gprim() {
        const FOG: &str = r#"#usda 1.0
(
    metersPerUnit = 0.01
    upAxis = "Y"
)
def Sphere "Ball"
{
    double radius = 200
}
def Cylinder "Can"
{
    double radius = 100
    double height = 600
}
def Cube "Box"
{
    double size = 400
}
def Cone "Cone" {}
def Xform "Group" {}
"#;
        let mut stages = CanonicalStages::default();
        let asset = UsdStageAsset::from_recipe(StageRecipe::from_source("fog.usda", FOG)).unwrap();
        let id: AssetId<UsdStageAsset> = AssetId::default();
        stages.get_or_build(id, &asset).expect("stage builds");
        stages.drain_all_changes();
        let stage = stages.get(id).expect("canonical stage present");
        let view = stage.view();
        let bound = |path: &str| medium_bound(&view, &SdfPath::new(path).unwrap());

        assert_eq!(bound("/Ball"), Ok(MediumBound::Sphere { radius: 2.0 }));
        assert_eq!(
            bound("/Can"),
            Ok(MediumBound::Cylinder {
                radius: 1.0,
                half_height: 3.0
            })
        );
        assert_eq!(bound("/Box"), Ok(MediumBound::Cube { half_size: 2.0 }));
        for refused in ["/Cone", "/Group"] {
            assert!(bound(refused).unwrap_err().contains("Sphere, Cylinder"));
        }
    }

    /// THE REGRESSION. A bare `starts_with("inputs:")` test read the legs' Modelica
    /// wires as shader drives and made every leg's material private — four wasted
    /// materials for uniforms nobody writes. `inputs:` is the engine's spelling for
    /// every port, so the shader's own declared parameters are the only valid filter.
    #[test]
    fn simulation_wires_are_not_mistaken_for_shader_drives() {
        let (cs, id) = stages();
        let stage = cs.get(id).expect("canonical stage present");
        let view = stage.view();
        let shader = SdfPath::new("/World/Looks/StrutMat/StrutShader").unwrap();

        let sim_only = SdfPath::new("/World/LegPX").unwrap();
        assert!(
            driven_shader_inputs(&view, &sim_only, &shader).is_empty(),
            "altitude/descent_rate feed Modelica, not the shader — the material must stay shared"
        );

        let driven = SdfPath::new("/World/LegPX_Lit").unwrap();
        assert!(
            !driven_shader_inputs(&view, &driven, &shader).is_empty(),
            "load_frac IS declared by the shader, so this prim needs a private material"
        );
    }
}
