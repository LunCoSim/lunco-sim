//! The `bevy_pbr` binding layer — the one crate that turns appearance *intent*
//! into a real material.
//!
//! Domain crates spawn `Mesh3d` + a [`lunco_render::PbrLook`] and stop. This crate
//! observes the intent and inserts `MeshMaterial3d<StandardMaterial>`. It is the
//! **only** crate in the domain graph that depends on `bevy_pbr`, which is what
//! keeps `bevy_render` → wgpu + naga out of the `--no-ui` server and the wasm
//! worker.
//!
//! Headless does not add [`LuncoRenderPlugin`]. That is the entire gate — there is
//! no `#[cfg(feature = "render")]` anywhere in the simulation crates.
//!
//! See `docs/architecture/render-decoupling.md`.

mod annotations;
mod backend;
mod camera_image;
mod crater_pages;
mod data_texture;
mod draw_order;
mod environment_filter;
mod failed_pipelines;
mod glass;
mod gpu_culling;
mod gpu_memory;
mod horizon_cache;
pub mod horizon_shade;
mod light_texture;
mod light_transform_safety;
pub mod link_beams;
mod link_markers;
mod local_light_shadow_relevance;
pub mod look_cache;
mod part_merge;
#[cfg(not(target_family = "wasm"))]
mod pipeline_store;
mod planet_air;
mod planet_shadow;
mod procedural_sky;
mod ray_order;
mod regolith_detail;
mod sample_ack;
mod scene_camera;
mod scene_depth;
mod scene_view_shadows;
mod sensor_beams;
pub mod shader_compile;
mod shader_look;
pub mod shader_material;
mod shadow_range_fit;
mod shadow_receiver_crop;
mod shadow_view_schedule;
mod sky_picture;
mod sunlit_cameras;
mod traced_functions;
mod traced_media;
mod traced_surfaces;
mod volume_grid;
mod volume_resolution;
mod volume_stage;

mod world_label;

#[cfg(not(target_family = "wasm"))]
pub use backend::hardware_ray_tracing_available;
#[cfg(not(target_family = "wasm"))]
pub use pipeline_store::save_compiled_pipelines;
pub use scene_camera::scene_camera_format;
pub use shader_look::ShaderLookCache;
// The concrete custom-shader material + its render pipeline. It lived in
// `lunco-materials` until the render decoupling; that crate is now render-free and
// holds only the *intent* (`ShaderLook`) and the reflected schema. Export the
// concrete render type from this crate's public render façade so GUI binaries
// do not depend on the implementation module directly.
pub use shader_material::*;
// Hosts configure native PBR through this renderer boundary.
pub use bevy::pbr::PbrPlugin;

use bevy::light::NotShadowCaster;
use bevy::pbr::{
    MaterialExtractionSystems, MeshExtractionSystems, MeshMaterial3d, StandardMaterial,
    wireframe::Wireframe,
};
use bevy::prelude::*;
use bevy::render::material_bind_groups::RenderMaterialBindings;
use bevy::render::{ExtractSchedule, Render, RenderApp, RenderSystems};
use lunco_render::{
    FailedPbrLook, PbrLook, PbrLookKey, PbrViewColor, PendingPbrLook, SurfaceAlpha,
};
use lunco_usd_bevy_scene::UsdPrimDisplayMode;

/// Render-only state retained while a prim has a display override.
///
/// The original visibility is kept for all three modes so removing an
/// override returns to the composed USD presentation. Surface handles are
/// retained only while the contour pass has replaced them.
#[derive(Component, Debug, Clone)]
struct UsdPrimDisplayState {
    authored_visibility: Visibility,
    standard: Option<Handle<StandardMaterial>>,
    shader: Option<Handle<ShaderMaterial>>,
    contour: bool,
}

/// Startup-only rendering policy selected by the desktop binary.
///
/// [`RenderProfile::Fast`] is deliberately a compatibility mode, not a second
/// appearance model: it keeps authored meshes and colours visible but replaces
/// ordinary PBR materials with texture-free unlit materials. GPU rendering still
/// requires Bevy's built-in shader; it avoids the expensive lighting, texture
/// sampling, HDR/bloom and MSAA paths rather than promising an impossible
/// "no-shader" renderer. It does not replace or bypass an authored
/// `ShaderLook`; custom shader stage errors remain errors in every profile.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderProfile {
    #[default]
    Standard,
    Fast,
}

impl RenderProfile {
    pub const fn is_fast(self) -> bool {
        matches!(self, Self::Fast)
    }
}

/// Binds appearance intent to concrete materials. Add this in render builds; omit
/// it headless.
///
/// Three kinds of intent, three binders:
/// - [`PbrLook`] → `MeshMaterial3d<StandardMaterial>` (below) — a plain surface;
/// - [`lunco_materials::ShaderLook`] → `MeshMaterial3d<ShaderMaterial>`
///   (`shader_look`) — a custom `.wesl` with an open, user-defined parameter set;
/// - [`lunco_render::SceneCamera`] → `Camera3d` + tonemapping + MSAA + bloom
///   (`scene_camera`) — because `Camera3d` was being used as the *query filter* for
///   "which entity is the scene camera", which made domain crates link a GPU stack
///   just to ask a question.
///
/// The look binders cache by *content*, so identical looks share one material and
/// one bind group. That sharing is not an optimisation afterthought: the rock
/// scatter and the terrain LOD band lattice depend on it for batching.
///
/// It also hosts the render-only code that has **no intent form** and therefore had
/// to move here bodily rather than be expressed as a component:
/// - `horizon_shade` — the per-frame heightfield/sun *uniform feed* into the terrain
///   `ShaderMaterial`;
///   Terrain-derived map selection remains render-free on the terrain's
///   `ShaderLook`; this crate only binds that intent to the generic GPU material.
///
/// **Screenshots deliberately do NOT live here** — they live in
/// `lunco_capture::screenshot`. This crate is the 3D *material* binder, and `lunica`
/// takes screenshots without ever adding it; putting capture here would silently kill the
/// Modelica workbench's screenshots. The workbench is the smallest crate for which "this
/// binary can render something" is already true, and both GUI binaries add it.
///
/// A second `#[Command]` + observer once existed (in `lunco-avatar`, and briefly here) that
/// also spawned `Screenshot::primary_window()`; it was **unreachable dead code**. Gone. Do
/// not re-add it.
pub struct LuncoRenderPlugin;

impl Plugin for LuncoRenderPlugin {
    fn build(&self, app: &mut App) {
        camera_image::build(app);
        failed_pipelines::build(app);
        #[cfg(not(target_family = "wasm"))]
        pipeline_store::build(app);
        gpu_memory::install(app);
        if !app.is_plugin_added::<lunco_materials::LuncoImagePlugin>() {
            app.add_plugins(lunco_materials::LuncoImagePlugin);
        }
        app.init_resource::<RenderProfile>()
            .init_resource::<lunco_render::CommunicationLineSettings>()
            .init_resource::<lunco_render::SceneBloomOverride>()
            .init_resource::<PbrLookCache>()
            // `PbrLook` derives `Reflect` but was never REGISTERED, which left it
            // invisible to every generic reflection surface in the codebase:
            // `get(id, "PbrLook.emissive.red")` from any scripting language, the
            // HTTP API's component reads and the MCP bridge all resolve a
            // component by short type path through `AppTypeRegistry`, and an
            // unregistered type is simply not there.
            //
            // That gap mattered the moment anything wanted to ASK what a surface
            // looks like rather than assert it. `PbrLook` is already the resolved
            // answer to exactly that question: the USD loader fills it by walking
            // the standard UsdShade chain — `material:binding` → `Material` →
            // `outputs:surface.connect` → `Shader` → `inputs:*`
            // (`lunco_usd_bevy_stage::UsdRead::bound_shader`) — so the component holds the
            // scene's authored `UsdPreviewSurface` intent in typed, render-free
            // form. Registering it is what turns that from an internal detail into
            // a UNIVERSAL read surface: one line, no new verb, no per-language
            // adapter — anything that wants to know what a surface looks like asks the
            // component the loader already filled, rather than re-deriving it.
            .register_type::<PbrLook>()
            .register_type::<PendingPbrLook>()
            .register_type::<FailedPbrLook>()
            .register_type::<bevy::camera::visibility::RenderLayers>()
            .add_observer(bind_pbr_look)
            .add_observer(
                |event: On<Insert<PbrViewColor>>, mut looks: Query<&mut PbrLook>| {
                    if let Ok(mut look) = looks.get_mut(event.entity) {
                        look.set_changed();
                    }
                },
            )
            .add_observer(
                |event: On<Remove<PbrViewColor>>, mut looks: Query<&mut PbrLook>| {
                    if let Ok(mut look) = looks.get_mut(event.entity) {
                        look.set_changed();
                    }
                },
            )
            .add_observer(reject_default_usd_material)
            .add_observer(retire_pending_pbr_look)
            .add_systems(
                Update,
                (
                    wake_repaired_pbr_images.run_if(
                        bevy::ecs::schedule::common_conditions::on_message::<AssetEvent<Image>>,
                    ),
                    look_cache::sweep_look_cache::<PbrLook>,
                ),
            )
            .add_systems(
                PostUpdate,
                rebind_changed_pbr_look.in_set(lunco_render::LookRebind),
            );
        // The wireframe pass is a render concern. Keeping it here avoids
        // pulling `bevy_pbr` into the render-free USD scene and viewport crates.
        // Minimal render-free unit compositions still use this plugin for the
        // material binder, so only install the GPU pass when RenderApp exists.
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            // CPU mesh extraction packs the material slot into each instance.
            // A newly visible mesh needs this frame's material association.
            render_app.configure_sets(
                ExtractSchedule,
                MeshExtractionSystems.after(MaterialExtractionSystems),
            );
            render_app.add_systems(
                Render,
                reconcile_cpu_material_bindings
                    .after(RenderSystems::PrepareAssets)
                    .before(RenderSystems::Specialize)
                    .before(RenderSystems::Queue),
            );
            // WebGL cannot draw lines from triangles, so there the pass would
            // only check every mesh in every frame.
            #[cfg(not(target_arch = "wasm32"))]
            app.add_plugins(bevy::pbr::wireframe::WireframePlugin::default());
            // Run after scene projection, animation, and authored visibility
            // updates have settled for the frame.
            app.add_systems(PostUpdate, apply_usd_prim_display_modes);
        }
        part_merge::build(app);
        scene_camera::build(app);
        scene_view_shadows::build(app);
        backend::build(app);
        planet_air::build(app);
        environment_filter::build(app);
        glass::build(app);
        sky_picture::build(app);
        scene_depth::build(app);
        gpu_culling::build(app);
        data_texture::build(app);
        horizon_cache::build(app);
        crater_pages::build(app);
        draw_order::build(app);
        volume_grid::build(app);
        volume_resolution::build(app);
        light_transform_safety::build(app);
        light_texture::build(app);
        local_light_shadow_relevance::build(app);
        shadow_view_schedule::build(app);
        shadow_range_fit::build(app);
        sunlit_cameras::build(app);
        shadow_receiver_crop::build(app);
        // Shadow filtering is a render policy, not a workbench concern. Attach it
        // when a camera enters the render graph so windowed and offscreen captures
        // use the same lunar terminator without either binary having a second
        // implementation or a per-frame sweep.
        app.add_observer(ensure_lunar_shadow_filtering);
        app.add_systems(
            Update,
            apply_graphics_shadow_filtering
                .run_if(resource_changed::<lunco_render::RenderingQualitySettings>),
        );
        // Lights and transforms become connection targets, so a value the
        // simulation publishes reaches them through the ordinary port graph rather
        // than through a script that samples a port every tick.
        // `shader_look::build` first: it registers the `ShaderMaterial` + `Shader`
        // asset stores (idempotently), which `ShaderMaterialPlugin` needs in place
        // before it loads the shared WESL modules through the `AssetServer`.
        shader_look::build(app);
        procedural_sky::build(app);
        // The `ShaderMaterial` RENDER PIPELINE. Added here and ONLY here — it used
        // to be added by hand in `lunco-luncosim`'s UI plugin and `luncosim`'s main;
        // both were deleted when the material moved into this crate, because Bevy
        // panics on a duplicate plugin.
        app.add_plugins(shader_material::ShaderMaterialPlugin);
        horizon_shade::build(app);
        regolith_detail::build(app);
        world_label::build(app);
        sensor_beams::build(app);
        // Connectivity beams: runtime-spawned mesh, authored look, local Transform (no
        // gizmo, no GlobalTransform, no jitter). This is the only connectivity visual.
        link_beams::build(app);
        link_markers::build(app);
        annotations::build(app);
        planet_shadow::build(app);
    }

    fn finish(&self, app: &mut App) {
        shadow_view_schedule::finish(app);
        // Before the cleanup, in which a window moves its render app to a thread.
        local_light_shadow_relevance::finish(app);
    }
}

/// The native CPU extractor runs before GPU material preparation. A newly
/// prepared material can therefore be queueable this frame while its mesh
/// instance still contains the previous/default slot. Reconcile the native
/// instance's slot from the allocator's committed association before any phase
/// specializes, queues or packs the instance. GPU mesh building already waits
/// for this association at its own native preparation boundary.
fn reconcile_cpu_material_bindings(
    materials: Option<Res<bevy::pbr::RenderMaterialInstances>>,
    bindings: Option<Res<RenderMaterialBindings>>,
    instances: Option<Res<bevy::pbr::RenderMeshInstances>>,
) {
    let (Some(materials), Some(bindings), Some(instances)) = (materials, bindings, instances)
    else {
        return;
    };
    if !bindings.is_changed() {
        return;
    }
    let bevy::pbr::RenderMeshInstances::CpuBuilding(instances) = &*instances else {
        return;
    };
    for (entity, instance) in instances.iter() {
        let Some(material) = materials.instances.get(entity) else {
            continue;
        };
        // The native queue cannot submit an unprepared material. Only the
        // allocator's actual published slot is eligible, never a guessed zero.
        let Some(binding) = bindings.get(&material.asset_id) else {
            continue;
        };
        let current = instance.material_bindings_index();
        if current.group != binding.group || current.slot != binding.slot {
            instance.set_material_bindings_index(*binding);
        }
    }
}

/// Apply the USD prim display intent at the concrete render boundary.
///
/// `Contour` deliberately removes either concrete surface material before
/// adding Bevy's wireframe marker. That makes the wire pass the only draw for
/// the mesh, including custom shader surfaces; the original handle is retained
/// on the entity and restored when the mode changes.
fn apply_usd_prim_display_modes(
    mut commands: Commands,
    mut active: Query<(
        Entity,
        &UsdPrimDisplayMode,
        &mut Visibility,
        Has<Mesh3d>,
        Option<&MeshMaterial3d<StandardMaterial>>,
        Option<&MeshMaterial3d<ShaderMaterial>>,
        Option<&mut UsdPrimDisplayState>,
    )>,
    mut restored: Query<
        (Entity, &UsdPrimDisplayState, &mut Visibility),
        Without<UsdPrimDisplayMode>,
    >,
) {
    for (entity, mode, mut visibility, has_mesh, standard, shader, state) in &mut active {
        let Some(mut state) = state else {
            let mut new_state = UsdPrimDisplayState {
                authored_visibility: *visibility,
                standard: None,
                shader: None,
                contour: false,
            };
            match mode {
                UsdPrimDisplayMode::Visible => *visibility = Visibility::Visible,
                UsdPrimDisplayMode::Invisible => *visibility = Visibility::Hidden,
                UsdPrimDisplayMode::Contour => {
                    *visibility = Visibility::Visible;
                    if has_mesh {
                        new_state.standard = standard.map(|material| material.0.clone());
                        new_state.shader = shader.map(|material| material.0.clone());
                        new_state.contour = true;
                        commands
                            .entity(entity)
                            .try_remove::<MeshMaterial3d<StandardMaterial>>()
                            .try_remove::<MeshMaterial3d<ShaderMaterial>>()
                            .try_insert(Wireframe);
                    }
                }
            }
            commands.entity(entity).try_insert(new_state);
            continue;
        };

        match mode {
            UsdPrimDisplayMode::Contour => {
                *visibility = Visibility::Visible;
                if has_mesh && !state.contour {
                    state.standard = standard.map(|material| material.0.clone());
                    state.shader = shader.map(|material| material.0.clone());
                    state.contour = true;
                    commands
                        .entity(entity)
                        .try_remove::<MeshMaterial3d<StandardMaterial>>()
                        .try_remove::<MeshMaterial3d<ShaderMaterial>>()
                        .try_insert(Wireframe);
                } else if has_mesh {
                    // A mesh refresh may have rebound a new surface material
                    // while the override stayed active. Retain that latest
                    // handle so returning to Visible restores the new look.
                    if let Some(material) = standard {
                        state.standard = Some(material.0.clone());
                        state.shader = None;
                    }
                    if let Some(material) = shader {
                        state.shader = Some(material.0.clone());
                        state.standard = None;
                    }
                    commands
                        .entity(entity)
                        .try_remove::<MeshMaterial3d<StandardMaterial>>()
                        .try_remove::<MeshMaterial3d<ShaderMaterial>>()
                        .try_insert(Wireframe);
                }
            }
            UsdPrimDisplayMode::Visible | UsdPrimDisplayMode::Invisible => {
                if state.contour {
                    if let Some(material) = &state.standard {
                        commands
                            .entity(entity)
                            .try_insert(MeshMaterial3d(material.clone()));
                    }
                    if let Some(material) = &state.shader {
                        commands
                            .entity(entity)
                            .try_insert(MeshMaterial3d(material.clone()));
                    }
                    commands.entity(entity).try_remove::<Wireframe>();
                    state.contour = false;
                }
                *visibility = if matches!(mode, UsdPrimDisplayMode::Visible) {
                    Visibility::Visible
                } else {
                    Visibility::Hidden
                };
            }
        }
    }

    // A mode inherited from a parent can disappear from a target when the
    // authored projection rebuilds its hierarchy. Restore the original
    // composed visibility and any retained contour material before dropping
    // the render-only bookkeeping.
    for (entity, state, mut visibility) in &mut restored {
        if state.contour {
            if let Some(material) = &state.standard {
                commands
                    .entity(entity)
                    .try_insert(MeshMaterial3d(material.clone()));
            }
            if let Some(material) = &state.shader {
                commands
                    .entity(entity)
                    .try_insert(MeshMaterial3d(material.clone()));
            }
        }
        *visibility = state.authored_visibility;
        commands
            .entity(entity)
            .try_remove::<Wireframe>()
            .try_remove::<UsdPrimDisplayState>();
    }
}

/// Apply the selected Graphics shadow filter to cameras without an existing
/// choice, including cameras created after startup by an asynchronously loaded
/// USD scene.
fn ensure_lunar_shadow_filtering(
    add: On<Add<Camera3d>>,
    profile: Res<RenderProfile>,
    settings: Res<lunco_render::RenderingQualitySettings>,
    cameras: Query<(), Without<bevy::light::ShadowFilteringMethod>>,
    mut commands: Commands,
) {
    if profile.is_fast() {
        return;
    }
    let entity = add.entity;
    if cameras.get(entity).is_ok() {
        commands.entity(entity).try_insert((
            bevy_shadow_filter(settings.shadow_filtering_quality),
            GraphicsShadowFiltering,
        ));
    }
}

/// Marks a camera filter supplied by Graphics so a settings edit can update it
/// without replacing a filter authored by another camera owner.
#[derive(Component)]
struct GraphicsShadowFiltering;

fn bevy_shadow_filter(
    quality: lunco_render::ShadowFilteringQuality,
) -> bevy::light::ShadowFilteringMethod {
    match quality {
        lunco_render::ShadowFilteringQuality::Hardware2x2 => {
            bevy::light::ShadowFilteringMethod::Hardware2x2
        }
        lunco_render::ShadowFilteringQuality::Tent3x3 => {
            bevy::light::ShadowFilteringMethod::Tent3x3
        }
        lunco_render::ShadowFilteringQuality::Gaussian => {
            bevy::light::ShadowFilteringMethod::Gaussian
        }
    }
}

fn apply_graphics_shadow_filtering(
    settings: Res<lunco_render::RenderingQualitySettings>,
    mut cameras: Query<&mut bevy::light::ShadowFilteringMethod, With<GraphicsShadowFiltering>>,
) {
    let next = bevy_shadow_filter(settings.shadow_filtering_quality);
    for mut filtering in &mut cameras {
        if *filtering != next {
            *filtering = next;
        }
    }
}

/// Shared `StandardMaterial` per distinct [`PbrLookKey`].
///
/// This is load-bearing for batching, not an optimisation afterthought: scattering
/// 6000 rocks that all look alike must cost ONE material and ONE bind group. The
/// pre-decoupling code achieved that by hand-threading a single `Handle` through
/// the scatter loop; the cache makes it automatic and impossible to forget.
///
/// Sharing, the `unshared` bypass, and eviction are
/// [`LookCache`](look_cache::LookCache)'s — shared with the `ShaderLook` binder, so
/// the two cannot drift apart on policy again (they already had: this one never
/// swept, and grew without bound).
type PbrLookCache = look_cache::LookCache<PbrLook>;

/// Records whether the material currently attached to a PBR look is private.
///
/// `PbrLook::unshared` can change after the initial USD projection (waypoint
/// visit tinting is one such session-only change). Without this binding state,
/// the first transition from a cached shared material to an unshared look would
/// mutate the shared asset in place and recolour every entity using that handle.
/// The asset ID also distinguishes a valid binding from an externally replaced
/// material when mesh geometry is refreshed.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
struct PbrLookBinding {
    material_id: AssetId<StandardMaterial>,
    private: bool,
}

impl look_cache::CachedLook for PbrLook {
    type Key = PbrLookKey;
    type Material = StandardMaterial;

    fn look_key(&self) -> PbrLookKey {
        self.key()
    }
    fn is_unshared(&self) -> bool {
        self.unshared
    }
}

/// Bevy's `reflectance` for a given index of refraction.
///
/// Both parameterise the SAME physical quantity — the normal-incidence specular
/// reflectance F₀ — just on different curves:
///
/// ```text
/// Fresnel (USD):      F0 = ((1 - ior) / (1 + ior))²
/// Filament (Bevy):    F0 = 0.16 · reflectance²
/// ```
///
/// Equating them and solving gives the closed form below. It is a bijection, not an
/// approximation: `ior` 1.5 → `reflectance` 0.5, and both mean F₀ = 0.04, the 4%
/// dielectric every non-metal has. That is why this conversion is a no-op for
/// every existing look.
///
/// This function is the ONLY place in the workspace that knows Filament's curve —
/// which is correct, because the curve is a fact about *Bevy*, not about the
/// material. `PbrLook` carries the physics (`ior`); the backend adapter remaps.
///
/// Bevy's `reflectance` saturates at 1.0, which `ior` reaches at 2.33 — above a
/// diamond's 2.42 and far above anything in a lunar scene, so the clamp is a
/// boundary of Bevy's parameterisation, not a limit we impose.
fn bevy_reflectance_from_ior(ior: f32) -> f32 {
    (2.5 * (ior - 1.0) / (ior + 1.0)).clamp(0.0, 1.0)
}

/// Build the concrete `StandardMaterial` a look describes.
fn standard_material(look: &PbrLook, profile: RenderProfile) -> StandardMaterial {
    if profile.is_fast() {
        return StandardMaterial {
            // Flat colour keeps the authored scene legible without lighting,
            // texture sampling, normal maps, clearcoat or environment probes.
            base_color: Color::from(look.base_color),
            emissive: look.emissive,
            unlit: true,
            double_sided: look.double_sided,
            alpha_mode: match look.alpha {
                SurfaceAlpha::Opaque => AlphaMode::Opaque,
                SurfaceAlpha::Mask(t) => AlphaMode::Mask(t),
                SurfaceAlpha::Blend => AlphaMode::Blend,
                SurfaceAlpha::Add => AlphaMode::Add,
            },
            cull_mode: if look.double_sided {
                None
            } else {
                Some(bevy::render::render_resource::Face::Back)
            },
            ..default()
        };
    }

    StandardMaterial {
        base_color: Color::from(look.base_color),
        emissive: look.emissive,
        perceptual_roughness: look.perceptual_roughness,
        metallic: look.metallic,
        reflectance: bevy_reflectance_from_ior(look.ior),
        ior: look.ior,
        clearcoat: look.clearcoat,
        clearcoat_perceptual_roughness: look.clearcoat_perceptual_roughness,
        specular_tint: Color::from(look.specular_tint),
        unlit: look.unlit,
        double_sided: look.double_sided,
        alpha_mode: match look.alpha {
            SurfaceAlpha::Opaque => AlphaMode::Opaque,
            SurfaceAlpha::Mask(t) => AlphaMode::Mask(t),
            SurfaceAlpha::Blend => AlphaMode::Blend,
            SurfaceAlpha::Add => AlphaMode::Add,
        },
        base_color_texture: look.textures.base_color.clone(),
        emissive_texture: look.textures.emissive.clone(),
        metallic_roughness_texture: look.textures.metallic_roughness.clone(),
        normal_map_texture: look.textures.normal_map.clone(),
        occlusion_texture: look.textures.occlusion.clone(),
        // A double-sided material with default culling renders its back faces
        // unlit-black; Bevy wants culling off too.
        cull_mode: if look.double_sided {
            None
        } else {
            Some(bevy::render::render_resource::Face::Back)
        },
        ..default()
    }
}

/// Resolve a look to a handle. Sharing + the `unshared` bypass are
/// [`LookCache::resolve`](look_cache::LookCache::resolve)'s job; this only supplies
/// the build recipe.
fn material_for(
    look: &PbrLook,
    profile: RenderProfile,
    cache: &mut PbrLookCache,
    materials: &mut Assets<StandardMaterial>,
) -> Handle<StandardMaterial> {
    cache.resolve(look, materials, |look| standard_material(look, profile))
}

fn pbr_images(look: &PbrLook) -> impl Iterator<Item = &Handle<Image>> {
    let textures = &look.textures;
    [
        &textures.base_color,
        &textures.emissive,
        &textures.metallic_roughness,
        &textures.normal_map,
        &textures.occlusion,
    ]
    .into_iter()
    .flatten()
}

/// Inspect only the texture dependencies of this actual rendering profile.
fn pbr_images_ready(
    look: &PbrLook,
    profile: RenderProfile,
    images: &Assets<Image>,
    server: &AssetServer,
) -> Result<bool, String> {
    if profile.is_fast() {
        return Ok(true);
    }
    let mut ready = true;
    for handle in pbr_images(look) {
        if images.get(handle).is_some() {
            continue;
        }
        match server.get_load_state(handle.id()) {
            Some(bevy::asset::LoadState::Loaded) => continue,
            Some(bevy::asset::LoadState::Failed(error)) => {
                return Err(format!(
                    "PBR texture {:?} failed to load: {error}",
                    handle.id()
                ));
            }
            _ => ready = false,
        }
    }
    Ok(ready)
}

/// Wait only for unresolved look dependencies; never substitute a debug
/// material. A terminal load failure remains visible through diagnostics.
fn admit_pbr_look(
    entity: Entity,
    result: Result<bool, String>,
    was_pending: bool,
    failure: Option<&FailedPbrLook>,
    commands: &mut Commands,
) -> bool {
    match result {
        Ok(true) => {
            if failure.is_some() {
                commands.entity(entity).try_remove::<FailedPbrLook>();
            }
            if was_pending {
                commands.entity(entity).try_remove::<PendingPbrLook>();
            }
            true
        }
        Ok(false) => {
            if failure.is_some() {
                commands.entity(entity).try_remove::<FailedPbrLook>();
            }
            if !was_pending {
                commands.entity(entity).try_insert(PendingPbrLook);
            }
            false
        }
        Err(message) => {
            if was_pending {
                commands.entity(entity).try_remove::<PendingPbrLook>();
            }
            if failure.is_some_and(|previous| previous.0 == message) {
                return false;
            }
            commands
                .entity(entity)
                .try_insert(FailedPbrLook(message.clone()));
            warn!("PBR appearance for {entity:?} rejected: {message}");
            lunco_core::trigger_runtime_error(commands, "pbr-texture-load-failed", message);
            false
        }
    }
}

/// A hot-reloaded texture can recover a terminal binding without changing USD.
fn wake_repaired_pbr_images(
    mut events: MessageReader<AssetEvent<Image>>,
    mut failed: Query<&mut PbrLook, With<FailedPbrLook>>,
) {
    if failed.is_empty() {
        events.clear();
        return;
    }
    let ready: std::collections::HashSet<_> = events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::LoadedWithDependencies { id } => Some(*id),
            _ => None,
        })
        .collect();
    if ready.is_empty() {
        return;
    }
    for mut look in &mut failed {
        if pbr_images(&look).any(|image| ready.contains(&image.id())) {
            look.set_changed();
        }
    }
}

/// A retired appearance no longer owns preparation work.
fn retire_pending_pbr_look(removed: On<Remove<PbrLook>>, mut commands: Commands) {
    commands
        .entity(removed.entity)
        .try_remove::<(PendingPbrLook, FailedPbrLook)>();
}

/// `On<Add<PbrLook>>` — the moment intent appears, give it a material.
fn bind_pbr_look(
    add: On<Add<PbrLook>>,
    looks: Query<(&PbrLook, Option<&PbrViewColor>, Option<&FailedPbrLook>)>,
    profile: Res<RenderProfile>,
    images: Res<Assets<Image>>,
    server: Res<AssetServer>,
    mut cache: ResMut<PbrLookCache>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut commands: Commands,
) {
    let e = add.entity;
    let Ok((authored, color, was_failed)) = looks.get(e) else {
        return;
    };
    let resolved = authored.with_view_color(color);
    let look = resolved.as_ref();
    if !admit_pbr_look(
        e,
        pbr_images_ready(look, *profile, &images, &server),
        false,
        was_failed,
        &mut commands,
    ) {
        return;
    }
    let handle = material_for(look, *profile, &mut cache, &mut materials);
    let binding = PbrLookBinding {
        material_id: handle.id(),
        private: look.unshared,
    };

    let mut ec = commands.entity(e);
    // Keep the concrete render material exclusive too. Although callers must
    // replace the render-free look, a late observer can otherwise leave an old
    // WESL material beside this StandardMaterial and submit the same mesh twice.
    // `try_remove` for the same reason as the `try_insert` beside it: the entity may
    // already be despawned when the deferred command runs, and a plain `remove` turns
    // that into a formatted error through the command error handler every frame.
    ec.try_remove::<MeshMaterial3d<ShaderMaterial>>();
    ec.try_insert(MeshMaterial3d(handle));
    ec.try_insert(binding);
    // Reconcile both sides of the authored intent. An entity can be reused by
    // a scene reload after previously carrying `NotShadowCaster`; leaving that
    // marker in place would silently exclude a normal surface from every
    // shadow map, even though its new `PbrLook` allows casting.
    apply_shadow_flag(&mut commands, e, look);
}

/// Bevy deliberately assigns a bright magenta debug material to the default
/// StandardMaterial handle. A projected surface without a resolved look must
/// not submit that handle as an intermediate render state. The actual look
/// owner will bind a concrete material when it is available.
fn reject_default_usd_material(
    inserted: On<Insert<MeshMaterial3d<StandardMaterial>>>,
    materials: Query<&MeshMaterial3d<StandardMaterial>>,
    projected: Query<
        (),
        Or<(
            With<lunco_usd_bevy_scene::UsdPrimPath>,
            With<lunco_usd_bevy_scene::UsdVisualShaderBound>,
            With<PbrLook>,
        )>,
    >,
    mut commands: Commands,
) {
    let entity = inserted.entity;
    if !projected.contains(entity)
        || !materials
            .get(entity)
            .is_ok_and(|material| material.0.id() == Handle::<StandardMaterial>::default().id())
    {
        return;
    }
    commands.queue(move |world: &mut World| {
        let Ok(mut target) = world.get_entity_mut(entity) else {
            return;
        };
        // A real material may have been bound in the same command batch.
        if target
            .get::<MeshMaterial3d<StandardMaterial>>()
            .is_some_and(|material| material.0.id() == Handle::<StandardMaterial>::default().id())
        {
            target.remove::<MeshMaterial3d<StandardMaterial>>();
            if let Some(mut look) = target.get_mut::<PbrLook>() {
                look.set_changed();
            }
        }
    });
}

/// Re-bind when a look is edited in place (the Inspector or a script), and repair
/// a missing material when a mesh is attached to an existing look. Replacing a
/// mesh does not invalidate its material binding; re-inserting that unchanged
/// component dirties Bevy's material and shadow specialization caches.
///
/// **Animated (`unshared`) looks are MUTATED IN PLACE**, not re-added. Adding a new
/// material on every change would leak one per frame — the same trap the cache
/// bypass exists to close, just moved one system along.
///
/// **Contract for callers:** an entity must not carry `PbrLook` and a custom-shader
/// material at the same time. A system that takes over an entity's shading (e.g.
/// `lunco-usd-sim-shader`'s `apply_usd_shader_materials`) must `remove::<PbrLook>()`, not
/// merely replace the material — otherwise this system re-inserts
/// `MeshMaterial3d<StandardMaterial>` alongside the shader material and the mesh
/// draws twice.
fn rebind_changed_pbr_look(
    changed: Query<
        (
            Entity,
            Ref<PbrLook>,
            Option<&MeshMaterial3d<StandardMaterial>>,
            Option<&PbrLookBinding>,
            Has<MeshMaterial3d<ShaderMaterial>>,
            Has<NotShadowCaster>,
            Has<PendingPbrLook>,
            Option<&FailedPbrLook>,
            Option<&PbrViewColor>,
        ),
        Or<(Changed<PbrLook>, Changed<Mesh3d>, With<PendingPbrLook>)>,
    >,
    profile: Res<RenderProfile>,
    images: Res<Assets<Image>>,
    server: Res<AssetServer>,
    mut cache: ResMut<PbrLookCache>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut commands: Commands,
) {
    for (
        e,
        look_ref,
        current,
        binding,
        has_shader_material,
        has_not_shadow_caster,
        was_pending,
        was_failed,
        color,
    ) in &changed
    {
        let look_changed = look_ref.is_changed() || was_pending;
        let resolved = look_ref.with_view_color(color);
        let look = resolved.as_ref();
        if !admit_pbr_look(
            e,
            pbr_images_ready(look, *profile, &images, &server),
            was_pending,
            was_failed,
            &mut commands,
        ) {
            continue;
        }
        // Mesh identity and material identity are independent. Most meshes that
        // enter this branch already have the correct PBR binding; leave it
        // untouched so a geometry refresh cannot manufacture a material change
        // (and trigger render-world specialization) of its own.
        if !look_changed
            && current.is_some_and(|current| {
                binding.is_some_and(|binding| {
                    binding.private == look.unshared && binding.material_id == current.0.id()
                })
            })
            && !has_shader_material
            && has_not_shadow_caster == look.no_shadow_cast
        {
            continue;
        }

        if look.unshared {
            if binding.is_some_and(|binding| {
                binding.private
                    && current.is_some_and(|current| current.0.id() == binding.material_id)
            }) {
                // Private material: overwrite the asset it already owns.
                if let Some(mut existing) = current.and_then(|m| materials.get_mut(&m.0)) {
                    *existing = standard_material(look, *profile);
                    if has_not_shadow_caster != look.no_shadow_cast {
                        apply_shadow_flag(&mut commands, e, look);
                    }
                    continue;
                }
            }
            // The look just became unshared. Its current handle may still be a
            // cache-owned shared material, so allocate a fresh private asset
            // before any tint is applied. Mutating `current` here would recolour
            // every entity that shares the original handle.
            let handle = material_for(look, *profile, &mut cache, &mut materials);
            commands
                .entity(e)
                .try_remove::<MeshMaterial3d<ShaderMaterial>>()
                .try_insert((
                    MeshMaterial3d(handle.clone()),
                    PbrLookBinding {
                        material_id: handle.id(),
                        private: true,
                    },
                ));
            if has_not_shadow_caster != look.no_shadow_cast {
                apply_shadow_flag(&mut commands, e, look);
            }
            continue;
        }
        let handle = material_for(look, *profile, &mut cache, &mut materials);
        if !has_shader_material
            && current.is_some_and(|current| current.0.id() == handle.id())
            && binding.is_some_and(|binding| !binding.private && binding.material_id == handle.id())
        {
            if has_not_shadow_caster != look.no_shadow_cast {
                apply_shadow_flag(&mut commands, e, look);
            }
            continue;
        }
        // `try_insert`, not `insert`. The USD projector's despawns can no longer
        // race this (it runs in `PreUpdate`), but `ClearScene` and the preview
        // viewport still despawn entities *within* `Update`, and Bevy's deferred
        // commands make "queued insert on an entity despawned later this frame" a
        // real state. `try_insert` is Bevy's answer to exactly that; here it is
        // correct rather than a cover-up — the entity is genuinely gone, so there
        // is nothing to render and nothing to lose.
        commands
            .entity(e)
            .try_remove::<MeshMaterial3d<ShaderMaterial>>()
            .try_insert((
                MeshMaterial3d(handle.clone()),
                PbrLookBinding {
                    material_id: handle.id(),
                    private: false,
                },
            ));
        if has_not_shadow_caster != look.no_shadow_cast {
            apply_shadow_flag(&mut commands, e, look);
        }
    }
}

fn apply_shadow_flag(commands: &mut Commands, e: Entity, look: &PbrLook) {
    // `try_insert` for the same reason as the caller: the entity can be despawned
    // (a live-edit subtree rebuild) before this command buffer applies. `remove`
    // on a despawned entity is already a no-op.
    let mut ec = commands.entity(e);
    if look.no_shadow_cast {
        ec.try_insert(NotShadowCaster);
    } else {
        ec.remove::<NotShadowCaster>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::light::ShadowFilteringMethod;

    fn material_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<StandardMaterial>()
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_resource::<bevy::light::DirectionalLightShadowMap>()
            .add_plugins(LuncoRenderPlugin);
        app
    }

    #[derive(Resource, Default)]
    struct PbrMaterialInsertions(usize);

    fn count_pbr_material_insertions(
        _: On<Insert<MeshMaterial3d<StandardMaterial>>>,
        mut count: ResMut<PbrMaterialInsertions>,
    ) {
        count.0 += 1;
    }

    #[test]
    fn graphics_selects_shadow_filtering_for_standard_cameras() {
        let mut app = App::new();
        let mut settings = lunco_render::RenderingQualitySettings::default();
        settings.shadow_filtering_quality = lunco_render::ShadowFilteringQuality::Gaussian;
        app.init_resource::<RenderProfile>()
            .insert_resource(settings)
            .add_observer(ensure_lunar_shadow_filtering);
        app.add_systems(
            Update,
            apply_graphics_shadow_filtering
                .run_if(resource_changed::<lunco_render::RenderingQualitySettings>),
        );

        let camera = app.world_mut().spawn(Camera3d::default()).id();
        app.update();

        assert_eq!(
            app.world().entity(camera).get::<ShadowFilteringMethod>(),
            Some(&ShadowFilteringMethod::Gaussian),
            "the selected Graphics filter is applied to new standard cameras"
        );

        app.world_mut()
            .resource_mut::<lunco_render::RenderingQualitySettings>()
            .shadow_filtering_quality = lunco_render::ShadowFilteringQuality::Hardware2x2;
        app.update();
        assert_eq!(
            app.world().entity(camera).get::<ShadowFilteringMethod>(),
            Some(&ShadowFilteringMethod::Hardware2x2),
            "Graphics edits update filters supplied by the Graphics settings"
        );
    }

    #[test]
    fn pending_texture_keeps_previous_material_until_ready() {
        let mut app = material_app();
        let entity = app.world_mut().spawn(PbrLook::default()).id();
        app.update();
        let before = app
            .world()
            .get::<MeshMaterial3d<StandardMaterial>>(entity)
            .unwrap()
            .0
            .clone();
        let image = app.world().resource::<Assets<Image>>().reserve_handle();
        app.world_mut()
            .get_mut::<PbrLook>(entity)
            .unwrap()
            .textures
            .base_color = Some(image.clone());
        app.update();
        assert_eq!(
            app.world()
                .get::<MeshMaterial3d<StandardMaterial>>(entity)
                .unwrap()
                .0
                .id(),
            before.id()
        );
        assert!(app.world().get::<PendingPbrLook>(entity).is_some());
        app.world_mut()
            .resource_mut::<Assets<Image>>()
            .insert(image.id(), Image::default())
            .unwrap();
        app.update();
        assert!(app.world().get::<PendingPbrLook>(entity).is_none());
        let bound = app
            .world()
            .get::<MeshMaterial3d<StandardMaterial>>(entity)
            .unwrap();
        assert_ne!(bound.0.id(), before.id());
        assert_eq!(
            app.world()
                .resource::<Assets<StandardMaterial>>()
                .get(&bound.0)
                .unwrap()
                .base_color_texture
                .as_ref()
                .unwrap()
                .id(),
            image.id()
        );
    }

    /// The property the whole cache exists for: N entities with the same look must
    /// share ONE material. If this regresses, batching dies and the draw-call count
    /// goes linear in the rock count.
    #[test]
    fn identical_looks_share_one_material() {
        let mut app = material_app();

        let look = PbrLook::matte(LinearRgba::rgb(0.22, 0.21, 0.20));
        let ids: Vec<Entity> = (0..64)
            .map(|_| app.world_mut().spawn(look.clone()).id())
            .collect();
        app.update();

        let handles: Vec<_> = ids
            .iter()
            .map(|&e| {
                app.world()
                    .entity(e)
                    .get::<MeshMaterial3d<StandardMaterial>>()
                    .unwrap()
                    .0
                    .clone()
            })
            .collect();
        assert!(
            handles.windows(2).all(|w| w[0] == w[1]),
            "64 identical looks must share one handle"
        );
        assert_eq!(app.world().resource::<Assets<StandardMaterial>>().len(), 1);
    }

    #[test]
    fn shadow_cast_intent_does_not_split_identical_materials() {
        let mut app = material_app();

        let look = PbrLook::matte(LinearRgba::rgb(0.22, 0.21, 0.20));
        let caster = app.world_mut().spawn(look.clone()).id();
        let non_caster = app.world_mut().spawn(look.no_shadows()).id();
        app.update();

        let caster_material = app
            .world()
            .entity(caster)
            .get::<MeshMaterial3d<StandardMaterial>>()
            .expect("caster PBR binding")
            .0
            .clone();
        let non_caster_material = app
            .world()
            .entity(non_caster)
            .get::<MeshMaterial3d<StandardMaterial>>()
            .expect("non-caster PBR binding")
            .0
            .clone();
        assert_eq!(caster_material, non_caster_material);
        assert_eq!(app.world().resource::<Assets<StandardMaterial>>().len(), 1);
        assert!(!app.world().entity(caster).contains::<NotShadowCaster>());
        assert!(app.world().entity(non_caster).contains::<NotShadowCaster>());

        let mut look = app.world_mut().get_mut::<PbrLook>(caster).unwrap();
        look.no_shadow_cast = true;
        drop(look);
        app.update();
        assert_eq!(
            app.world()
                .entity(caster)
                .get::<MeshMaterial3d<StandardMaterial>>()
                .unwrap()
                .0,
            caster_material
        );
        assert!(app.world().entity(caster).contains::<NotShadowCaster>());

        let mut look = app.world_mut().get_mut::<PbrLook>(caster).unwrap();
        look.no_shadow_cast = false;
        drop(look);
        app.update();
        assert_eq!(
            app.world()
                .entity(caster)
                .get::<MeshMaterial3d<StandardMaterial>>()
                .unwrap()
                .0,
            caster_material
        );
        assert!(!app.world().entity(caster).contains::<NotShadowCaster>());
    }

    /// Two different looks must NOT collide into one material.
    #[test]
    fn different_looks_get_different_materials() {
        let mut app = material_app();

        app.world_mut()
            .spawn(PbrLook::matte(LinearRgba::rgb(1.0, 0.0, 0.0)));
        app.world_mut()
            .spawn(PbrLook::matte(LinearRgba::rgb(0.0, 1.0, 0.0)));
        app.update();

        assert_eq!(app.world().resource::<Assets<StandardMaterial>>().len(), 2);
    }

    #[test]
    fn pbr_binding_skips_noop_rebinds_and_repairs_stale_state() {
        let mut app = material_app();
        app.init_resource::<PbrMaterialInsertions>()
            .add_observer(count_pbr_material_insertions);

        let entity = app
            .world_mut()
            .spawn((
                PbrLook::matte(LinearRgba::rgb(0.2, 0.3, 0.4)).unshared(),
                Mesh3d(Handle::<bevy::mesh::Mesh>::default()),
            ))
            .id();
        app.update();

        let material = app
            .world()
            .entity(entity)
            .get::<MeshMaterial3d<StandardMaterial>>()
            .expect("initial PBR binding")
            .0
            .clone();
        app.world_mut().resource_mut::<PbrMaterialInsertions>().0 = 0;

        // A producer may replace or refresh geometry without changing its
        // appearance intent. Rewriting the same mesh handle still marks its ECS
        // component changed, which exercises that lifecycle without asset I/O.
        let mut mesh = app.world_mut().get_mut::<Mesh3d>(entity).unwrap();
        *mesh = mesh.clone();
        drop(mesh);
        app.update();

        assert_eq!(
            app.world().resource::<PbrMaterialInsertions>().0,
            0,
            "mesh-only changes must not reinsert or repack a valid material"
        );
        assert_eq!(
            app.world()
                .entity(entity)
                .get::<MeshMaterial3d<StandardMaterial>>()
                .unwrap()
                .0,
            material
        );

        let wrong = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        app.world_mut()
            .entity_mut(entity)
            .insert(MeshMaterial3d(wrong.clone()));
        app.world_mut().resource_mut::<PbrMaterialInsertions>().0 = 0;
        let mut mesh = app.world_mut().get_mut::<Mesh3d>(entity).unwrap();
        *mesh = mesh.clone();
        drop(mesh);
        app.update();

        let rebound = app
            .world()
            .entity(entity)
            .get::<MeshMaterial3d<StandardMaterial>>()
            .unwrap();
        assert_ne!(rebound.0, wrong, "stale material handles are rebound");
        assert_eq!(
            app.world().resource::<PbrMaterialInsertions>().0,
            1,
            "a stale binding is replaced exactly once"
        );

        // A mesh lifecycle event still repairs an absent material binding.
        app.world_mut()
            .entity_mut(entity)
            .remove::<MeshMaterial3d<StandardMaterial>>();
        let mut mesh = app.world_mut().get_mut::<Mesh3d>(entity).unwrap();
        *mesh = mesh.clone();
        drop(mesh);
        app.update();

        assert!(
            app.world()
                .entity(entity)
                .contains::<MeshMaterial3d<StandardMaterial>>()
        );

        let shared_entity = app
            .world_mut()
            .spawn((
                PbrLook::matte(LinearRgba::rgb(0.5, 0.6, 0.7)),
                Mesh3d(Handle::<bevy::mesh::Mesh>::default()),
            ))
            .id();
        app.update();
        app.world_mut().resource_mut::<PbrMaterialInsertions>().0 = 0;
        let mut look = app.world_mut().get_mut::<PbrLook>(shared_entity).unwrap();
        *look = look.clone();
        drop(look);
        app.update();

        assert_eq!(
            app.world().resource::<PbrMaterialInsertions>().0,
            0,
            "unchanged shared looks must not reinsert their cached material"
        );
    }

    #[test]
    fn shared_material_is_detached_before_an_unshared_tint() {
        let mut app = material_app();

        let green = PbrLook::matte(LinearRgba::rgb(0.12, 0.72, 0.34));
        let reached = app.world_mut().spawn(green.clone()).id();
        let unreached = app.world_mut().spawn(green).id();
        app.update();

        let shared = app
            .world()
            .entity(reached)
            .get::<MeshMaterial3d<StandardMaterial>>()
            .expect("initial PBR binding")
            .0
            .clone();
        assert_eq!(
            shared,
            app.world()
                .entity(unreached)
                .get::<MeshMaterial3d<StandardMaterial>>()
                .expect("second initial PBR binding")
                .0
        );

        app.world_mut().entity_mut(reached).insert(PbrViewColor {
            base_color: Some(lunco_render::ViewColorChannel {
                rgb: [0.38; 3],
                script: None,
            }),
            emissive: None,
        });
        app.update();

        let reached_handle = app
            .world()
            .entity(reached)
            .get::<MeshMaterial3d<StandardMaterial>>()
            .unwrap()
            .0
            .clone();
        let unreached_handle = app
            .world()
            .entity(unreached)
            .get::<MeshMaterial3d<StandardMaterial>>()
            .unwrap()
            .0
            .clone();
        assert_ne!(reached_handle, unreached_handle);
        assert_eq!(
            app.world()
                .resource::<Assets<StandardMaterial>>()
                .get(&unreached_handle)
                .unwrap()
                .base_color,
            Color::from(LinearRgba::rgb(0.12, 0.72, 0.34))
        );
        assert_eq!(
            app.world()
                .resource::<Assets<StandardMaterial>>()
                .get(&reached_handle)
                .unwrap()
                .base_color,
            Color::from(LinearRgba::rgb(0.38, 0.38, 0.38))
        );
        app.world_mut().entity_mut(reached).remove::<PbrViewColor>();
        app.update();
        assert_eq!(
            app.world()
                .get::<MeshMaterial3d<StandardMaterial>>(reached)
                .unwrap()
                .0,
            shared,
            "clearing a live channel restores the shared authored material"
        );
    }

    /// `no_shadow_cast` must reach the render world as `NotShadowCaster` — the
    /// terrain/rock shadow saving depends on it.
    #[test]
    fn no_shadow_cast_inserts_not_shadow_caster() {
        let mut app = material_app();

        let e = app.world_mut().spawn(PbrLook::default().no_shadows()).id();
        app.update();
        assert!(app.world().entity(e).contains::<NotShadowCaster>());
    }

    /// A reused entity must not retain a previous surface's shadow opt-out when
    /// its replacement look is an ordinary caster.
    #[test]
    fn shadow_casting_look_removes_stale_not_shadow_caster() {
        let mut app = material_app();

        let e = app
            .world_mut()
            .spawn((NotShadowCaster, PbrLook::default()))
            .id();
        app.update();

        assert!(
            !app.world().entity(e).contains::<NotShadowCaster>(),
            "a normal PBR look must restore shadow casting on reused entities"
        );
    }

    /// A late PBR projection supersedes an existing WESL material instead of
    /// leaving two render pipelines attached to one mesh.
    #[test]
    fn pbr_look_replaces_a_preexisting_shader_material() {
        let mut app = material_app();
        let shader = app
            .world_mut()
            .resource_mut::<Assets<ShaderMaterial>>()
            .add(ShaderMaterial::default());
        let e = app
            .world_mut()
            .spawn((
                MeshMaterial3d(shader),
                PbrLook::matte(LinearRgba::rgb(0.2, 0.2, 0.2)),
            ))
            .id();

        app.update();

        let entity = app.world().entity(e);
        assert!(entity.contains::<MeshMaterial3d<StandardMaterial>>());
        assert!(
            !entity.contains::<MeshMaterial3d<ShaderMaterial>>(),
            "the PBR material must replace, not overlay, the shader material"
        );
    }

    fn app_with_n_distinct_looks(n: usize) -> (App, Vec<Entity>) {
        let mut app = material_app();
        let ids = (0..n)
            .map(|i| {
                // Distinct base colours ⇒ distinct keys ⇒ one cache entry each.
                let c = LinearRgba::rgb(i as f32 / n as f32, 0.5, 0.5);
                app.world_mut().spawn(PbrLook::matte(c)).id()
            })
            .collect();
        app.update();
        (app, ids)
    }

    /// The PBR cache used to grow WITHOUT BOUND — it had no sweep at all, while the
    /// shader cache next door swept at 1024. Both now share one policy. A scene swap
    /// (despawn everything) must reclaim the dead entries once the cache is
    /// implausibly large, or every dead look keeps pinning its textures forever.
    #[test]
    fn sweep_reclaims_entries_no_live_look_refers_to() {
        let (mut app, ids) = app_with_n_distinct_looks(1100);
        assert_eq!(app.world().resource::<PbrLookCache>().len(), 1100);

        for e in ids {
            app.world_mut().entity_mut(e).despawn();
        }
        app.update();

        assert_eq!(
            app.world().resource::<PbrLookCache>().len(),
            0,
            "no look is live, so the sweep must drop every cached material"
        );
    }

    /// …and BELOW the threshold it must not run: a steady scene pays nothing, and a
    /// look that is momentarily unspawned (a tile between LOD bands, a reloading
    /// prim) must still find its material cached when it comes back.
    #[test]
    fn sweep_does_not_run_below_the_threshold() {
        let (mut app, ids) = app_with_n_distinct_looks(10);
        for e in ids {
            app.world_mut().entity_mut(e).despawn();
        }
        app.update();

        assert_eq!(
            app.world().resource::<PbrLookCache>().len(),
            10,
            "under the sweep threshold the cache is retained for reuse"
        );
    }

    /// The IOR → reflectance remap must agree with Fresnel, because the two are the
    /// same physical quantity (F₀) on different curves — not an artistic choice.
    ///
    /// The anchor that matters: USD's default `ior` 1.5 must land exactly on Bevy's
    /// default `reflectance` 0.5. Both mean F₀ = 0.04, the 4% dielectric. That
    /// equality is *why* dropping the separate `reflectance` field re-looks nothing.
    #[test]
    fn ior_maps_to_bevy_reflectance_via_fresnel() {
        // F₀ from Fresnel (USD) vs from Filament's remap (Bevy) — same number.
        let f0_fresnel = |ior: f32| ((1.0 - ior) / (1.0 + ior)).powi(2);
        let f0_filament = |r: f32| 0.16 * r * r;

        for ior in [1.0f32, 1.2, 1.5, 1.8, 2.33] {
            let r = bevy_reflectance_from_ior(ior);
            assert!(
                (f0_filament(r) - f0_fresnel(ior)).abs() < 1e-6,
                "ior {ior} → reflectance {r}: F0 {} != Fresnel {}",
                f0_filament(r),
                f0_fresnel(ior),
            );
        }

        // The defaults coincide, and a vacuum reflects nothing.
        assert!((bevy_reflectance_from_ior(1.5) - 0.5).abs() < 1e-6);
        assert!(bevy_reflectance_from_ior(1.0).abs() < 1e-6);
        assert!((f0_fresnel(1.5) - 0.04).abs() < 1e-6);

        // Above Bevy's parameterisation ceiling the remap saturates rather than
        // producing a reflectance > 1.
        assert_eq!(bevy_reflectance_from_ior(3.0), 1.0);
    }

    /// `PbrLook::default()` must still produce Bevy's own `StandardMaterial` defaults.
    /// This is the regression guard for the field deletion: if the remap ever drifts,
    /// every material in the workspace silently changes its specular response.
    #[test]
    fn default_look_keeps_bevy_default_reflectance() {
        let m = standard_material(&PbrLook::default(), RenderProfile::Standard);
        assert!((m.reflectance - StandardMaterial::default().reflectance).abs() < 1e-6);
        assert!((m.ior - StandardMaterial::default().ior).abs() < 1e-6);
    }

    #[test]
    fn fast_profile_uses_unlit_texture_free_materials() {
        let mut look = PbrLook::matte(LinearRgba::rgb(0.2, 0.3, 0.4));
        look.textures.base_color = Some(Handle::default());
        look.textures.emissive = Some(Handle::default());
        look.textures.metallic_roughness = Some(Handle::default());
        look.textures.normal_map = Some(Handle::default());
        look.textures.occlusion = Some(Handle::default());

        let material = standard_material(&look, RenderProfile::Fast);
        assert!(material.unlit);
        assert!(material.base_color_texture.is_none());
        assert!(material.emissive_texture.is_none());
        assert!(material.metallic_roughness_texture.is_none());
        assert!(material.normal_map_texture.is_none());
        assert!(material.occlusion_texture.is_none());
    }
}
