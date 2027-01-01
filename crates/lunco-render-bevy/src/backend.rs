//! Bind the selected renderer through upstream Bevy plugins. The reference path
//! tracer is an offline image producer; it never advances simulation time.

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraMainTextureUsages, MainPassResolutionOverride, Viewport};
use bevy::core_pipeline::{
    core_3d::Transparent3d,
    oit::OrderIndependentTransparencySettings,
    schedule::{Core3d, Core3dSystems},
    tonemapping::tonemapping,
};
use bevy::light::{PointLightTexture, RectLight, Skybox, SpotLightTexture};
use bevy::material::descriptor::PipelineDescriptor;
use bevy::math::DVec3;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::prelude::*;
use bevy::render::sync_world::MainEntity;
use bevy::render::{
    ExtractSchedule, MainWorld, Render, RenderApp, RenderSystems,
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    render_phase::ViewSortedRenderPhases,
    render_resource::{CachedPipelineState, PipelineCache, RenderPassDescriptor, StoreOp},
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    view::{ExtractedView, ViewDepthStencilTexture, ViewTarget},
};
use bevy::solari::{
    SolariPlugins,
    pathtracer::{Pathtracer, PathtracerStatus, PathtracingPlugin, PathtracingSystems},
    scene::{
        ExtractedMedia, MAX_RAYTRACING_MEDIA, RaytracingLight, RaytracingMedium, RaytracingMesh3d,
        RaytracingOrder, RaytracingSceneBindings, RaytracingScenePlugin, RaytracingSurface,
    },
};
use lunco_core::{AppSceneExt, SceneResource};
use lunco_materials::{ShaderLook, ShaderLookSourceInterface};
use lunco_render::{
    OfflineImageSampling, RendererSettings, RendererStatus, RenderingBackend, TwinRendererOverride,
};
use lunco_settings::AppSettingsExt;
use std::collections::HashMap;

use crate::sample_ack::{ImageProblem, Missing, SampleAck, Waiting};
use crate::traced_functions::{Media, Surfaces, TracedFunctions, update_traced_functions};
use crate::traced_media::{
    MediumAdmission, TracedMedia, admit_medium, extract_traced_media, kept_ranges, overrun_problem,
};
use crate::traced_surfaces::{WAY_OUT, admit_surface};

/// Whether the GPU a run selects by default has the ray-query features of the
/// path tracer. It asks the adapter only: no device and no window is created.
#[cfg(not(target_family = "wasm"))]
pub fn hardware_ray_tracing_available() -> bool {
    let settings = bevy::render::settings::WgpuSettings::default();
    let Some(backends) = settings.backends else {
        return false;
    };
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    descriptor.backends = backends;
    let instance = wgpu::Instance::new(descriptor);
    let options = wgpu::RequestAdapterOptions {
        power_preference: settings.power_preference,
        force_fallback_adapter: settings.force_fallback_adapter,
        ..Default::default()
    };
    bevy::tasks::block_on(instance.request_adapter(&options)).is_ok_and(|adapter| {
        adapter
            .features()
            .contains(SolariPlugins::required_wgpu_features())
    })
}

/// Install only in the rendering host; no ray tracing dependency reaches physics.
pub(crate) fn build(app: &mut App) {
    app.register_settings_section::<RendererSettings>()
        .register_type::<Pathtracer>()
        .register_type::<RaytracingLight>()
        .register_type::<RaytracingMedium>()
        .register_type::<RaytracingOrder>()
        .register_type::<RaytracingMesh3d>()
        .register_type::<RaytracingSurface>()
        .register_type::<RendererSettings>()
        .register_type::<RendererStatus>()
        .init_resource::<TwinRendererOverride>()
        .init_scene_resource::<OfflineImageSampling>()
        .init_resource::<RendererStatus>()
        .init_resource::<TracerWaits>()
        .init_scene_resource::<RayMeshCache>();
    if app.get_sub_app(RenderApp).is_none() {
        return;
    }
    app.init_resource::<TracedFunctions<Media>>()
        .init_resource::<TracedFunctions<Surfaces>>()
        .add_plugins((RaytracingScenePlugin, PathtracingPlugin))
        .add_systems(
            PostUpdate,
            (
                update_traced_functions::<Media>,
                update_traced_functions::<Surfaces>,
                bind_backend,
                crate::ray_order::order_ray_scene.run_if(path_tracer_requested),
            )
                .chain()
                .in_set(lunco_render::RenderCameraBindingSet)
                .after(TransformSystems::Propagate),
        );
    app.sub_app_mut(RenderApp)
        .init_resource::<SampleAck>()
        .init_resource::<TracedMedia>()
        .add_systems(
            ExtractSchedule,
            (
                extract_sample_request,
                extract_traced_media,
                report_what_the_tracer_lacks,
            ),
        )
        .add_systems(Render, check_finished_image.in_set(RenderSystems::Cleanup))
        .add_systems(
            Core3d,
            composite_path_traced_effects
                .after(PathtracingSystems::Trace)
                .before(Core3dSystems::EarlyPostProcess),
        )
        .add_systems(Core3d, acknowledge_path_sample.after(tonemapping));
}

/// The label of Solari's pipeline.
const PATH_TRACER_PIPELINE: &str = "pathtracer_pipeline";

/// What the last frame of the render World lacked, in a window as in a take.
/// Without a pipeline the path tracer draws nothing, and a surface that is still
/// on its way is not in the picture.
#[derive(Resource, Default, PartialEq)]
enum TracerWaits {
    #[default]
    Nothing,
    For(Missing),
    /// This part of the scene does not come. The picture is drawn without it, and a
    /// take, which must not lack it, ends by its own ticket.
    GaveUp(ImageProblem),
    /// Nothing is drawn.
    Failed(ImageProblem),
}

fn report_what_the_tracer_lacks(
    mut main: ResMut<MainWorld>,
    pipelines: Res<PipelineCache>,
    bindings: Option<Res<RaytracingSceneBindings>>,
    main_entities: Query<&MainEntity>,
    mut waiting: Local<Waiting>,
) {
    let requested = main.resource::<RendererStatus>().requested;
    let missing = (requested == RenderingBackend::PathTracer)
        .then(|| missing_part(&pipelines, bindings.as_deref(), &main_entities))
        .flatten();
    let given_up = waiting.note(missing);
    // A pipeline that waits for its shader is in an error state until it comes.
    let failure = (missing != Some(Missing::Pipelines))
        .then(|| path_tracer_failure(&pipelines))
        .flatten();
    main.resource_mut::<TracerWaits>()
        .set_if_neq(match (failure, given_up, missing) {
            (Some(failure), ..) => TracerWaits::Failed(failure),
            (None, Some(problem), _) => TracerWaits::GaveUp(problem),
            (None, None, Some(missing)) => TracerWaits::For(missing),
            (None, None, None) => TracerWaits::Nothing,
        });
}

/// Why the path tracer's own shader does not compile, if it does not.
fn path_tracer_failure(pipelines: &PipelineCache) -> Option<ImageProblem> {
    pipelines
        .pipelines()
        .find_map(|pipeline| match (&pipeline.descriptor, &pipeline.state) {
            (
                PipelineDescriptor::ComputePipelineDescriptor(descriptor),
                CachedPipelineState::Err(error),
            ) if descriptor.label.as_deref() == Some(PATH_TRACER_PIPELINE) => {
                Some(ImageProblem::Other(format!(
                    "The path tracer's shader does not compile: {error}"
                )))
            }
            _ => None,
        })
}

/// The part of the scene that a frame of the path tracer lacks, if any.
fn missing_part(
    pipelines: &PipelineCache,
    bindings: Option<&RaytracingSceneBindings>,
    main_entities: &Query<&MainEntity>,
) -> Option<Missing> {
    if pipelines.waiting_pipelines().next().is_some() {
        return Some(Missing::Pipelines);
    }
    let Some(bindings) = bindings else {
        return Some(Missing::Scene);
    };
    let unresolved: Vec<_> = bindings
        .unresolved_instances()
        .map(|(entity, reason)| (main_entities.get(entity).ok().map(MainEntity::id), reason))
        .collect();
    unresolved
        .iter()
        .min_by_key(|(entity, _)| (entity.is_none(), *entity))
        .map(|&(entity, reason)| Missing::Surfaces {
            count: unresolved.len(),
            entity,
            reason,
        })
        .or_else(|| bindings.bind_group.is_none().then_some(Missing::Scene))
}

fn path_tracer_requested(status: Res<RendererStatus>) -> bool {
    status.requested == RenderingBackend::PathTracer
}

/// Composite native sorted transparency onto the traced opaque image, with the
/// targets of Bevy's own transparent pass and the opaque depth; effects never
/// enter the accumulation texture. A traced medium is in the traced image and
/// is left out here. While an image ticket gathers samples, only the frame its
/// owner reads is composited: the frames before it are seen by no one.
fn composite_path_traced_effects(
    world: &World,
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
        Option<&MainPassResolutionOverride>,
    )>,
    transparent_phases: Res<ViewSortedRenderPhases<Transparent3d>>,
    traced_media: Res<TracedMedia>,
    mut context: RenderContext,
) {
    let entity = view.entity();
    if world.get::<Pathtracer>(entity).is_none() || !world.resource::<SampleAck>().presents {
        return;
    }
    let (camera, extracted, target, depth, resolution_override) = view.into_inner();
    let Some(phase) = transparent_phases.get(&extracted.retained_view_entity) else {
        return;
    };
    // The items of one batch share a material, so a batch is traced as a whole.
    let forward = kept_ranges(
        phase
            .items
            .values()
            .map(|item| traced_media.contains(&item.entity.1)),
    );
    if forward.is_empty() {
        return;
    }
    let diagnostics = context.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("path_traced_effects"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "path_traced_effects");
    if let Some(viewport) =
        Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
    {
        pass.set_camera_viewport(&viewport);
    }
    for range in forward {
        if let Err(error) = phase.render_range(&mut pass, world, entity, range) {
            error!("[renderer] the effects over the traced picture could not be drawn: {error:?}");
        }
    }
    span.end(&mut pass);
}

fn forward_transparent(mode: AlphaMode) -> bool {
    matches!(
        mode,
        AlphaMode::Blend | AlphaMode::Premultiplied | AlphaMode::Add | AlphaMode::Multiply
    )
}

/// Bind tracing only to cameras that write their image. Preview cameras are
/// excluded by the owning query.
fn writes_scene_image(camera: &Camera) -> bool {
    camera.is_active
        && matches!(
            camera.output_mode,
            bevy::camera::CameraOutputMode::Write { .. }
        )
}

/// Derived GPU geometry is private to the ray tracer; authored/shared raster
/// mesh buffers are never modified to meet another backend's vertex layout.
/// A mesh without triangles has none.
#[derive(Resource, Default)]
struct RayMeshCache(HashMap<AssetId<Mesh>, Option<Handle<Mesh>>>);
impl SceneResource for RayMeshCache {}

#[derive(Component)]
struct RasterCameraState {
    msaa: Msaa,
    usages: CameraMainTextureUsages,
    hdr: bool,
}

/// A triangle without area has no direction to face, so a mesh with flat
/// shading carries a zero normal at its corners. No ray can hit such a
/// triangle, but the surface frame of every vertex must be finite. A vertex
/// that a triangle with area also uses takes that triangle's direction.
fn stand_in_for_zero_normals(mesh: &mut Mesh) {
    let Some(VertexAttributeValues::Float32x3(normals)) = mesh.attribute(Mesh::ATTRIBUTE_NORMAL)
    else {
        return;
    };
    let zero = |normal: &[f32; 3]| Vec3::from_array(*normal).try_normalize().is_none();
    if !normals.iter().any(zero) {
        return;
    }
    let mut normals = normals.clone();
    if let Some(VertexAttributeValues::Float32x3(positions)) =
        mesh.attribute(Mesh::ATTRIBUTE_POSITION)
    {
        let corners: Vec<usize> = mesh
            .indices()
            .map(|indices| indices.iter().collect())
            .unwrap_or_else(|| (0..positions.len()).collect());
        for triangle in corners.chunks_exact(3) {
            if triangle.iter().any(|&i| i >= positions.len()) {
                continue;
            }
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(positions[triangle[k]]));
            let Some(facing) = (b - a).cross(c - a).try_normalize() else {
                continue;
            };
            for &i in triangle {
                if zero(&normals[i]) {
                    normals[i] = facing.to_array();
                }
            }
        }
    }
    for normal in &mut normals {
        if zero(normal) {
            *normal = Vec3::Y.to_array();
        }
    }
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
}

/// How an error names the object it is about: its prim path, else its name,
/// else its entity.
fn subject_name(prim: Option<&str>, name: Option<&Name>, entity: Entity) -> String {
    match (prim, name) {
        (Some(path), _) => format!("`{path}`"),
        (None, Some(name)) => format!("`{name}` ({entity})"),
        (None, None) => format!("Entity {entity}"),
    }
}

/// `subject_name` for the systems that report about an entity. A part of a prim
/// has the name of the prim.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Subjects<'w, 's> {
    prims: Query<'w, 's, &'static lunco_usd_bevy_scene::UsdPrimPath>,
    names: Query<'w, 's, &'static Name>,
    parents: Query<'w, 's, &'static ChildOf>,
}

impl Subjects<'_, '_> {
    pub(crate) fn name(&self, entity: Entity) -> String {
        let prim = std::iter::once(entity)
            .chain(self.parents.iter_ancestors(entity))
            .find_map(|entity| self.prims.get(entity).ok());
        subject_name(
            prim.map(|prim| prim.path.as_str()),
            self.names.get(entity).ok(),
            entity,
        )
    }
}

/// `subject_name` in the main World, for an entity of a render acknowledgement.
/// A picture's camera is named by the authored camera whose view it takes.
fn subject_in(world: &World, entity: Entity) -> String {
    let entity = world
        .get::<lunco_render::camera::SceneViewDemand>(entity)
        .map_or(entity, |demand| demand.source);
    let prim = std::iter::successors(Some(entity), |entity| {
        world.get::<ChildOf>(*entity).map(ChildOf::parent)
    })
    .find_map(|entity| world.get::<lunco_usd_bevy_scene::UsdPrimPath>(entity));
    subject_name(
        prim.map(|prim| prim.path.as_str()),
        world.get::<Name>(entity),
        entity,
    )
}

/// Whether a ray can meet a surface with this transform. `Ok(false)` is one
/// that is shrunk to a line or a point, which no renderer draws. An error
/// completes the sentence that starts with the surface's name.
fn traceable_transform(transform: &GlobalTransform) -> Result<bool, &'static str> {
    let affine = transform.affine();
    if !affine.is_finite() {
        return Err("is a surface with a transform that is not a finite number");
    }
    let axes = affine.matrix3;
    let [x, y, z] = [axes.x_axis, axes.y_axis, axes.z_axis].map(|axis| axis.as_dvec3());
    // Smaller parts than this are the rounding of the axes in single precision.
    const FLAT: f64 = 1.0e-6;
    let spans = |a: DVec3, b: DVec3| a.cross(b).length() > FLAT * a.length() * b.length();
    if x.cross(y).dot(z).abs() > FLAT * x.length() * y.length() * z.length() {
        return Ok(true);
    }
    if spans(x, y) || spans(y, z) || spans(z, x) {
        Err(
            "is a surface whose scale flattens it, which the path tracer cannot draw: give it a small thickness or hide it",
        )
    } else {
        Ok(false)
    }
}

/// The mesh as the ray tracer reads it, or `None` if it has no triangles.
fn ray_mesh(source: &Mesh) -> Result<Option<Mesh>, String> {
    if source.primitive_topology() != PrimitiveTopology::TriangleList {
        return Err("path tracing requires triangle-list geometry".into());
    }
    if !source.contains_attribute(Mesh::ATTRIBUTE_POSITION)
        || !source.contains_attribute(Mesh::ATTRIBUTE_NORMAL)
    {
        return Err("path tracing requires mesh positions and normals".into());
    }
    if source
        .indices()
        .map_or(source.count_vertices(), Indices::len)
        < 3
    {
        return Ok(None);
    }
    let mut mesh = source.clone();
    let kept = [
        Mesh::ATTRIBUTE_POSITION.id,
        Mesh::ATTRIBUTE_NORMAL.id,
        Mesh::ATTRIBUTE_UV_0.id,
        Mesh::ATTRIBUTE_TANGENT.id,
    ];
    let removed: Vec<_> = mesh
        .attributes()
        .map(|(attribute, _)| attribute.id)
        .filter(|id| !kept.contains(id))
        .collect();
    for id in removed {
        mesh.remove_attribute(id);
    }
    stand_in_for_zero_normals(&mut mesh);
    let vertices = mesh.count_vertices();
    if !mesh.contains_attribute(Mesh::ATTRIBUTE_UV_0) {
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0, 0.0]; vertices]);
    }
    if !mesh.contains_attribute(Mesh::ATTRIBUTE_TANGENT) {
        // An untextured primitive has no meaningful UV gradient. Its orthonormal
        // tangent frame still has to be finite for the upstream BRDF boundary.
        if let Some(VertexAttributeValues::Float32x3(normals)) =
            mesh.attribute(Mesh::ATTRIBUTE_NORMAL)
        {
            let tangents: Vec<[f32; 4]> = normals
                .iter()
                .map(|normal| {
                    let n = Vec3::from_array(*normal)
                        .try_normalize()
                        .ok_or("zero mesh normal")?;
                    let t = n.any_orthonormal_vector();
                    Ok([t.x, t.y, t.z, 1.0])
                })
                .collect::<Result<_, &str>>()
                .map_err(str::to_owned)?;
            mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, tangents);
        } else {
            return Err("path tracing requires float3 normals".into());
        }
    }
    let indices = mesh
        .indices()
        .map(|indices| indices.iter().map(|i| i as u32).collect())
        .unwrap_or_else(|| (0..vertices as u32).collect());
    mesh.insert_indices(Indices::U32(indices));
    mesh.enable_raytracing = true;
    Ok(Some(mesh))
}

/// Whether the path tracer can draw a local light. `Ok(false)` is a light
/// without power, which needs no tracing. An error completes the sentence that
/// starts with the light's name.
fn traceable_local_light(
    transform: &GlobalTransform,
    point: Option<&PointLight>,
    spot: Option<&SpotLight>,
    rect: Option<&RectLight>,
    textured: bool,
) -> Result<bool, &'static str> {
    let (color, intensity, range, sizes) = match (point, spot, rect) {
        (Some(light), None, None) => (light.color, light.intensity, light.range, [light.radius; 2]),
        (None, Some(light), None) => {
            if !light.inner_angle.is_finite() || !light.outer_angle.is_finite() {
                return Err("has a cone angle that is not a finite number");
            }
            (light.color, light.intensity, light.range, [light.radius; 2])
        }
        (None, None, Some(light)) => (
            light.color,
            light.intensity,
            light.range,
            [light.width, light.height],
        ),
        (None, None, None) => return Ok(false),
        _ => return Err("has more than one kind of local light, and the path tracer draws one"),
    };
    if intensity == 0.0 {
        return Ok(false);
    }
    if !(intensity.is_finite() && intensity > 0.0) {
        return Err("has a light power that is negative or not a finite number");
    }
    let linear = color.to_linear();
    if !Vec3::new(linear.red, linear.green, linear.blue).is_finite() {
        return Err("has a light colour that is not a finite number");
    }
    // The renderers divide by the square of the range, which must not be zero.
    if !(range.is_finite() && range > 0.0 && range * range > 0.0) {
        return Err("has a light range that is not positive and finite");
    }
    if !transform.to_matrix().is_finite() {
        return Err("has a light transform that is not a finite number");
    }
    if !sizes.iter().all(|size| size.is_finite() && *size >= 0.0) {
        return Err("has a light size that is negative or not a finite number");
    }
    if rect.is_some() {
        let axes = transform.affine().matrix3;
        let area = sizes[0] * axes.x_axis.length() * (sizes[1] * axes.y_axis.length());
        if !area.is_normal() {
            return Err("is a rectangle light without an area");
        }
    }
    if spot.is_some() || rect.is_some() {
        let backward = Vec3::from(transform.affine().matrix3.z_axis);
        if backward.try_normalize().is_none() {
            return Err("is a light without a direction: its scale along Z is zero");
        }
    }
    if textured {
        return Err("has a light texture, which the path tracer cannot draw");
    }
    Ok(true)
}

/// Native feature checks and compatibility admission are visible. Unsupported
/// authored content must never disappear silently from a recorded image.
fn bind_backend(
    settings: Res<RendererSettings>,
    project: Res<TwinRendererOverride>,
    device: Res<RenderDevice>,
    mut status: ResMut<RendererStatus>,
    mut cache: ResMut<RayMeshCache>,
    mut mesh_events: MessageReader<AssetEvent<Mesh>>,
    mut meshes: ResMut<Assets<Mesh>>,
    materials: Res<Assets<StandardMaterial>>,
    custom_materials: Res<Assets<crate::ShaderMaterial>>,
    // A merged piece repeats parts that are traced themselves.
    instances: Query<
        (
            Entity,
            (&Mesh3d, &GlobalTransform),
            Option<&MeshMaterial3d<StandardMaterial>>,
            Option<&MeshMaterial3d<crate::ShaderMaterial>>,
            Option<&InheritedVisibility>,
            Option<&RaytracingMesh3d>,
            Option<&RenderLayers>,
        ),
        Without<lunco_render::MergedPiece>,
    >,
    (
        subjects,
        parents,
        local_lights,
        looks,
        (media_functions, surface_functions, tracer_waits, rejected),
        (provenance, global_ids, instance_roots),
    ): (
        Query<(
            Option<&lunco_usd_bevy_scene::UsdPrimPath>,
            Option<&Name>,
            Has<lunco_render::PendingPbrLook>,
            Has<crate::shader_look::ShaderLookSourcePending>,
            Option<&lunco_render::FailedPbrLook>,
        )>,
        Query<&ChildOf>,
        Query<
            (
                Entity,
                &GlobalTransform,
                Option<&InheritedVisibility>,
                Option<&RenderLayers>,
                Option<&PointLight>,
                Option<&SpotLight>,
                Option<&RectLight>,
                (Has<PointLightTexture>, Has<SpotLightTexture>),
                Has<RaytracingLight>,
                Option<&lunco_render::LightStandsFor>,
            ),
            Or<(
                With<PointLight>,
                With<SpotLight>,
                With<RectLight>,
                With<RaytracingLight>,
            )>,
        >,
        Query<
            (
                Entity,
                &GlobalTransform,
                Option<&ShaderLook>,
                Option<&ShaderLookSourceInterface>,
                Option<&RaytracingMedium>,
                Option<&RaytracingSurface>,
            ),
            Or<(
                With<ShaderLook>,
                With<RaytracingMedium>,
                With<RaytracingSurface>,
            )>,
        >,
        (
            Res<TracedFunctions<Media>>,
            Res<TracedFunctions<Surfaces>>,
            Res<TracerWaits>,
            Query<&crate::shader_look::ShaderLookRejected>,
        ),
        (
            Query<&lunco_core::Provenance>,
            Query<&lunco_core::GlobalEntityId>,
            Query<(), With<lunco_usd_bevy_stage::UsdInstanceRoot>>,
        ),
    ),
    oit_cameras: Query<
        &Camera,
        (
            With<Camera3d>,
            Without<lunco_render::EditorPreviewCamera>,
            With<OrderIndependentTransparencySettings>,
        ),
    >,
    (mut cameras, lenses): (
        Query<
            (
                Entity,
                &Camera,
                Option<&mut Pathtracer>,
                Option<&Msaa>,
                Option<&CameraMainTextureUsages>,
                Has<bevy::camera::Hdr>,
                Option<&RasterCameraState>,
                Option<&RenderLayers>,
                Option<&lunco_render::camera::SceneViewDemand>,
                (
                    Option<&GeneratedEnvironmentMapLight>,
                    Option<&EnvironmentMapLight>,
                    Option<&Skybox>,
                ),
            ),
            (With<Camera3d>, Without<lunco_render::EditorPreviewCamera>),
        >,
        Query<&lunco_render::CameraLens>,
    ),
    sampling: Res<OfflineImageSampling>,
    (mut last_request, mut last_environment, mut lacked_a_part, mut bound): (
        Local<Option<u64>>,
        Local<Option<(AssetId<Image>, f32)>>,
        Local<bool>,
        Local<bool>,
    ),
    mut commands: Commands,
) {
    // The prim that an entity draws: its own, or that of the nearest ancestor.
    let prim_of = |entity: Entity| {
        std::iter::once(entity)
            .chain(parents.iter_ancestors(entity))
            .find_map(|entity| Some((entity, subjects.get(entity).ok()?.0?)))
    };
    let named = |entity: Entity| {
        subject_name(
            prim_of(entity).map(|(_, prim)| prim.path.as_str()),
            subjects.get(entity).ok().and_then(|subject| subject.1),
            entity,
        )
    };
    let mut next = RendererStatus {
        hardware_ray_tracing: device
            .features()
            .contains(SolariPlugins::required_wgpu_features()),
        ..default()
    };
    let resolved = project.resolve(*settings);
    let effective = match resolved {
        Ok(value) => value,
        Err(error) => {
            next.error = Some(error);
            status.set_if_neq(next);
            return;
        }
    };
    next.requested = effective.backend;
    next.samples_per_pixel = effective.samples_per_pixel;
    if sampling
        .capture_settings
        .is_some_and(|locked| locked != effective)
    {
        next.error = Some("Renderer settings changed during a take; restore them or stop recording before selecting another backend".into());
        status.set_if_neq(next);
        return;
    }
    for event in mesh_events.read() {
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = event {
            cache.0.remove(id);
        }
    }
    let layers = cameras
        .iter()
        .find(|(_, camera, ..)| writes_scene_image(camera))
        .map(|(_, _, _, _, _, _, _, layers, ..)| layers.cloned().unwrap_or_default());
    let visible = |visibility: Option<&InheritedVisibility>, mesh_layers: Option<&RenderLayers>| {
        visibility.is_none_or(|v| v.get())
            && layers.as_ref().is_some_and(|camera_layers| {
                camera_layers.intersects(&mesh_layers.cloned().unwrap_or_default())
            })
    };
    let mut media: HashMap<Entity, RaytracingMedium> = HashMap::new();
    let mut function_surfaces: HashMap<Entity, RaytracingSurface> = HashMap::new();
    if effective.backend == RenderingBackend::PathTracer {
        if !next.hardware_ray_tracing {
            next.error = Some("The selected GPU lacks Bevy's required ray-query features".into());
        } else if let Some((entity, problem)) = local_lights.iter().find_map(
            |(
                entity,
                transform,
                visibility,
                layers,
                point,
                spot,
                rect,
                (point_map, spot_map),
                ..,
            )| {
                let textured = point_map || spot_map;
                visible(visibility, layers)
                    .then(|| traceable_local_light(transform, point, spot, rect, textured).err())
                    .flatten()
                    .map(|problem| (entity, problem))
            },
        ) {
            next.error = Some(format!("{} {problem}", named(entity)));
        } else if oit_cameras.iter().any(writes_scene_image) {
            next.error = Some("Offline path tracing supports sorted transparency, not order-independent transparency".into());
        } else {
            for (entity, (mesh, _), material, custom, visibility, _, mesh_layers) in &instances {
                if !visible(visibility, mesh_layers) {
                    continue;
                }
                // An error that does not say which object it is about cannot
                // be acted on in a scene of hundreds of meshes.
                let subject = || named(entity);
                // The error colour is no part of the scene.
                if let Ok(rejected) = rejected.get(entity) {
                    next.error = Some(rejected.0.clone());
                    break;
                }
                let alpha = if let Some(custom) = custom {
                    let Some(surface) = custom_materials.get(&custom.0) else {
                        next.pending_reason =
                            Some("The custom shader material is not ready".into());
                        break;
                    };
                    let look =
                        looks
                            .get(entity)
                            .ok()
                            .and_then(|(_, transform, look, source, ..)| {
                                Some((transform, look?, source))
                            });
                    if let Some((transform, look, source)) = look {
                        let function = media_functions.get(&look.shader);
                        match admit_medium(look, source, surface, function, transform) {
                            Ok(MediumAdmission::Surface) => {}
                            Ok(MediumAdmission::Pending) => {
                                next.pending_reason =
                                    Some(format!("{} waits for its volume shader", subject()));
                                break;
                            }
                            Ok(MediumAdmission::Medium(medium)) => {
                                media.insert(entity, medium);
                                continue;
                            }
                            Ok(MediumAdmission::Empty) => continue,
                            Err(problem) => {
                                next.error = Some(format!("{} {problem}", subject()));
                                break;
                            }
                        }
                    }
                    // A see-through surface is drawn over the traced picture.
                    if forward_transparent(surface.alpha_mode) {
                        continue;
                    }
                    let admitted = match look {
                        Some((_, look, source)) => {
                            let function = surface_functions.get(&look.shader);
                            admit_surface(look, source, surface, function)
                        }
                        None => Err(format!(
                            "has a custom shader material that the path tracer cannot trace: {WAY_OUT}"
                        )),
                    };
                    match admitted {
                        Ok(Some(traced)) => {
                            function_surfaces.insert(entity, traced);
                        }
                        Ok(None) => {
                            next.pending_reason =
                                Some(format!("{} waits for its surface shader", subject()));
                            break;
                        }
                        Err(problem) => {
                            next.error = Some(format!("{} {problem}", subject()));
                            break;
                        }
                    }
                    // The function leaves the holes of an alpha test itself.
                    AlphaMode::Opaque
                } else if let Some(material) = material {
                    let Some(surface) = materials.get(&material.0) else {
                        next.pending_reason = Some("The standard material is not ready".into());
                        break;
                    };
                    surface.alpha_mode
                } else {
                    // A material whose textures or shader source are still
                    // loading arrives in a later frame; only one that failed
                    // or was never asked for ends the take.
                    match subjects.get(entity) {
                        Ok((.., true, _, _)) | Ok((.., true, _)) => {
                            next.pending_reason =
                                Some(format!("{} waits for its material to load", subject()));
                        }
                        Ok((.., Some(failure))) => {
                            next.error = Some(format!(
                                "The material of {} failed: {}",
                                subject(),
                                failure.0
                            ));
                        }
                        _ => {
                            next.error = Some(format!(
                                "{} is a surface without a supported material",
                                subject()
                            ));
                        }
                    }
                    break;
                };
                if alpha != AlphaMode::Opaque && !forward_transparent(alpha) {
                    next.error = Some(format!(
                        "{} is an alpha-tested surface, which the reference path tracer cannot render",
                        subject()
                    ));
                    break;
                }
                // Without it the picture would lack the surface.
                if alpha == AlphaMode::Opaque
                    && !cache.0.contains_key(&mesh.0.id())
                    && !meshes.contains(&mesh.0)
                {
                    next.pending_reason = Some(format!("{} waits for its mesh to load", subject()));
                    break;
                }
            }
            let filled = media.values().filter(|medium| !medium.is_empty()).count();
            if next.error.is_none() && filled > MAX_RAYTRACING_MEDIA {
                next.error = Some(format!(
                    "The scene shows {filled} media and the path tracer draws up to {MAX_RAYTRACING_MEDIA}: hide some for the take"
                ));
            }
        }
    }
    let trace = effective.backend == RenderingBackend::PathTracer
        && next.error.is_none()
        && next.pending_reason.is_none();
    if trace
        && sampling.requested
        && cameras
            .iter()
            .filter(|(_, camera, ..)| writes_scene_image(camera))
            .count()
            != 1
    {
        next.error = Some("Offline path tracing requires exactly one active scene camera".into());
    }
    // The scene is bound for a trace and released once after it, so a frame of
    // the raster backend visits no object.
    let binds = std::mem::replace(&mut *bound, trace) || trace;
    for (entity, (mesh, transform), material, _, visibility, existing, mesh_layers) in
        binds.then_some(&instances).into_iter().flatten()
    {
        let opaque = function_surfaces.contains_key(&entity)
            || material
                .and_then(|h| materials.get(&h.0))
                .is_some_and(|surface| surface.alpha_mode == AlphaMode::Opaque);
        if !trace || !opaque || !visible(visibility, mesh_layers) {
            if existing.is_some() {
                commands.entity(entity).remove::<RaytracingMesh3d>();
            }
            continue;
        }
        let solid = match traceable_transform(transform) {
            Ok(solid) => solid,
            Err(problem) => {
                next.error = Some(format!("{} {problem}", named(entity)));
                break;
            }
        };
        let handle = if !solid {
            None
        } else if let Some(handle) = cache.0.get(&mesh.0.id()) {
            handle.clone()
        } else {
            let Some(source) = meshes.get(&mesh.0) else {
                continue;
            };
            match ray_mesh(source) {
                Ok(mesh_copy) => {
                    let handle = mesh_copy.map(|mesh| meshes.add(mesh));
                    cache.0.insert(mesh.0.id(), handle.clone());
                    handle
                }
                Err(error) => {
                    next.error = Some(format!("{}: {error}", named(entity)));
                    break;
                }
            }
        };
        match (existing, handle) {
            (Some(ray), Some(handle)) if ray.0 == handle => {}
            (_, Some(handle)) => {
                commands.entity(entity).insert(RaytracingMesh3d(handle));
            }
            (Some(_), None) => {
                commands.entity(entity).remove::<RaytracingMesh3d>();
            }
            (None, None) => {}
        }
    }
    // A path names one prim in each copy of an asset, so the copy is part of it.
    let copy_of = |entity: Entity, prim: &lunco_usd_bevy_scene::UsdPrimPath| {
        (
            prim.stage_handle.id(),
            lunco_usd_bevy_scene::instance_key(entity, &provenance, &global_ids, &instance_roots),
        )
    };
    let traced_volumes: std::collections::HashSet<_> = media
        .keys()
        .filter_map(|entity| prim_of(*entity))
        .map(|(entity, prim)| (copy_of(entity, prim), prim.path.as_str()))
        .collect();
    for (
        entity,
        transform,
        visibility,
        layers,
        point,
        spot,
        rect,
        (point_map, spot_map),
        marked,
        stands_for,
    ) in binds.then_some(&local_lights).into_iter().flatten()
    {
        // Rays gather the emission of a traced volume, so its lamp would add
        // the same light again.
        let replaced = stands_for
            .zip(prim_of(entity))
            .is_some_and(|(volume, (entity, prim))| {
                traced_volumes.contains(&(copy_of(entity, prim), volume.0.as_str()))
            });
        let textured = point_map || spot_map;
        let traced = trace
            && !replaced
            && visible(visibility, layers)
            && traceable_local_light(transform, point, spot, rect, textured) == Ok(true);
        if traced && !marked {
            commands.entity(entity).insert(RaytracingLight);
        } else if !traced && marked {
            commands.entity(entity).remove::<RaytracingLight>();
        }
    }
    for (entity, .., medium, surface) in binds.then_some(&looks).into_iter().flatten() {
        set_traced(
            &mut commands,
            entity,
            medium,
            media.get(&entity).filter(|_| trace),
        );
        let wanted = function_surfaces.get(&entity).filter(|_| trace);
        set_traced(&mut commands, entity, surface, wanted);
    }
    // Frames that lacked a surface are no samples of the complete scene.
    let completed = match &*tracer_waits {
        TracerWaits::For(Missing::Surfaces { .. } | Missing::Scene) => {
            *lacked_a_part = true;
            false
        }
        TracerWaits::Nothing => std::mem::take(&mut *lacked_a_part),
        _ => false,
    };
    let reset = completed || sampling.requested && *last_request != Some(sampling.revision());
    if sampling.requested {
        *last_request = Some(sampling.revision());
    }
    for (entity, camera, pathtracer, msaa, usages, hdr, raster, _, demand, environment) in
        &mut cameras
    {
        if trace && camera.is_active && next.error.is_none() {
            // `CameraOutputMode::Skip` still runs Bevy's prepasses, and the
            // cameras of one render target share its texture key: they must
            // agree on HDR, samples and usages even though only the color
            // writer owns a path integrator and sampling receipts.
            if raster.is_none() {
                commands.entity(entity).insert(RasterCameraState {
                    msaa: msaa.copied().unwrap_or(Msaa::Off),
                    usages: usages.copied().unwrap_or_default(),
                    hdr,
                });
            }
            if msaa.is_none_or(|msaa| *msaa != Msaa::Off) {
                commands.entity(entity).insert(Msaa::Off);
            }
            if !hdr {
                commands.entity(entity).insert(bevy::camera::Hdr);
            }
            let target_usages = usages
                .copied()
                .unwrap_or_default()
                .with(bevy::render::render_resource::TextureUsages::STORAGE_BINDING);
            if usages.is_none_or(|current| current.0 != target_usages.0) {
                commands.entity(entity).insert(target_usages);
            }
            if writes_scene_image(camera) {
                // The lens of the camera whose picture this is: the opening
                // its rays leave from and the plane they meet in. A pinhole
                // when it has none, or when its focus is not solved yet.
                let (aperture_radius, focus_distance) = lenses
                    .get(demand.map_or(entity, |demand| demand.source))
                    .ok()
                    .filter(|lens| lens.has_depth_of_field())
                    .map_or((0.0, 0.0), |lens| {
                        (lens.aperture_radius(), lens.focus_distance)
                    });
                // The picture that `extract_raytracing_environment_map_light`
                // reads. It turns with the sky, which is no other picture.
                let (generated, filtered, background) = environment;
                let light = match (generated, filtered) {
                    (Some(light), _) => Some((light.environment_map.id(), light.intensity)),
                    (None, Some(light)) => Some((light.specular_map.id(), light.intensity)),
                    (None, None) => None,
                };
                let environment = light.map(|(picture, intensity)| {
                    let background = background.and_then(|sky| sky.image.as_ref());
                    (background.map_or(picture, |image| image.id()), intensity)
                });
                let environment_changed = *last_environment != environment;
                *last_environment = environment;
                if let Some(mut pathtracer) = pathtracer {
                    // Samples taken through another lens are another picture.
                    let lens_changed = pathtracer.aperture_radius != aperture_radius
                        || pathtracer.focus_distance != focus_distance;
                    pathtracer.reset = reset || lens_changed || environment_changed;
                    if lens_changed {
                        pathtracer.aperture_radius = aperture_radius;
                        pathtracer.focus_distance = focus_distance;
                    }
                } else {
                    commands.entity(entity).insert(Pathtracer {
                        reset: true,
                        aperture_radius,
                        focus_distance,
                    });
                }
            } else if pathtracer.is_some() {
                commands.entity(entity).remove::<Pathtracer>();
            }
        } else if raster.is_some() || pathtracer.is_some() {
            let mut entity = commands.entity(entity);
            entity.remove::<Pathtracer>();
            if let Some(raster) = raster {
                entity.insert((raster.msaa, raster.usages));
                if !raster.hdr {
                    entity.remove::<bevy::camera::Hdr>();
                }
                entity.remove::<RasterCameraState>();
            }
        }
    }
    // The camera keeps its path tracer, which asks for the pipelines, and the
    // surfaces stay with it.
    if trace && next.error.is_none() {
        match &*tracer_waits {
            TracerWaits::Nothing => {}
            TracerWaits::For(missing) => next.pending_reason = Some(missing.describe(named)),
            TracerWaits::GaveUp(problem) => {
                if tracer_waits.is_changed() {
                    warn!("[renderer] {}", problem.describe(named));
                }
            }
            TracerWaits::Failed(problem) => next.error = Some(problem.describe(named)),
        }
    }
    if next.error != status.error
        && let Some(error) = &next.error
    {
        error!("[renderer] {error}");
    }
    status.set_if_neq(next);
}

/// Give an entity this component, or take it away. An equal one is left alone,
/// so that it does not count as changed.
fn set_traced<T: Component + Copy + PartialEq>(
    commands: &mut Commands,
    entity: Entity,
    existing: Option<&T>,
    wanted: Option<&T>,
) {
    match wanted {
        Some(wanted) if existing != Some(wanted) => {
            commands.entity(entity).try_insert(*wanted);
        }
        None if existing.is_some() => {
            commands.entity(entity).try_remove::<T>();
        }
        _ => {}
    }
}

/// Why an image with all its samples is not the scene, if it is not. `surface`
/// gives the main World's entity of a place in the path tracer's surfaces.
fn image_problem(
    status: &PathtracerStatus,
    media: &ExtractedMedia,
    traced: &TracedMedia,
    device: &RenderDevice,
    queue: &RenderQueue,
    surface: impl Fn(u32) -> Option<Entity>,
) -> Option<ImageProblem> {
    let overruns = match status.read(device, queue) {
        Ok(overruns) => overruns,
        Err(error) => {
            return Some(ImageProblem::Other(format!(
                "The path tracer's status could not be read: {error}"
            )));
        }
    };
    if overruns.wrong_surfaces > 0 {
        return Some(ImageProblem::WrongSurface {
            entity: surface(overruns.wrong_surface),
            paths: overruns.wrong_surfaces,
        });
    }
    overrun_problem(&overruns, |index| traced.name(media.entities()[index]))
        .map(ImageProblem::Other)
}

/// Withhold the acknowledgement of an image that lacks light. It runs after the
/// frame's work is submitted, and waits for the GPU once per finished image.
fn check_finished_image(
    mut ack: ResMut<SampleAck>,
    media: Option<Res<ExtractedMedia>>,
    bindings: Option<Res<RaytracingSceneBindings>>,
    main_entities: Query<&MainEntity>,
    traced: Res<TracedMedia>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    // The path tracer has all of them, or none.
    let (Some(status), Some(media), Some(bindings)) = (ack.status.take(), media, bindings) else {
        return;
    };
    let surface = |slot| {
        let entity = bindings.surface_entity(slot)?;
        main_entities.get(entity).ok().map(MainEntity::id)
    };
    if let Some(problem) = image_problem(&status, &media, &traced, &device, &queue, surface) {
        ack.submitted = None;
        ack.problem = Some(problem);
    }
}

fn extract_sample_request(mut main: ResMut<MainWorld>, mut ack: ResMut<SampleAck>) {
    let settings = main.resource::<RendererStatus>().clone();
    let problem = ack
        .problem
        .as_ref()
        .map(|problem| problem.describe(|entity| subject_in(&main, entity)));
    let mut sampling = main.resource_mut::<OfflineImageSampling>();
    if let Some((revision, samples, required)) = ack.submitted.take() {
        sampling.acknowledge(revision, samples, required);
        sampling.note_restarts(revision, ack.restarts);
    }
    if std::mem::take(&mut ack.drawn)
        && let Some(revision) = ack.revision
    {
        sampling.note_drawn(revision);
    }
    ack.presents = !sampling.requested || sampling.presents;
    if !sampling.requested {
        ack.begin(None);
        return;
    }
    if ack.begins_again && ack.revision == Some(sampling.revision()) {
        sampling.begin_image();
    }
    let new_ticket = ack.revision != Some(sampling.revision());
    if new_ticket {
        ack.begin(Some(sampling.revision()));
    }
    if let Some(error) = settings.error {
        sampling.error = Some(error);
        return;
    }
    if let Some(problem) = problem.filter(|_| !new_ticket) {
        sampling.error = Some(problem);
        return;
    }
    // The render World may have what it waited for before the status says so.
    ack.required = settings.samples_per_pixel;
    if settings.requested == RenderingBackend::Raster && settings.pending_reason.is_none() {
        let revision = sampling.revision();
        sampling.acknowledge(revision, 1, 1);
    }
}

/// The upstream pass has run before tonemapping. A frame that lacks a pipeline
/// or a part of the scene is not a sample and must not advance an image ticket.
fn acknowledge_path_sample(
    view: ViewQuery<(&MainEntity, &Pathtracer, &PathtracerStatus)>,
    pipelines: Res<PipelineCache>,
    bindings: Option<Res<RaytracingSceneBindings>>,
    main_entities: Query<&MainEntity>,
    mut ack: ResMut<SampleAck>,
) {
    let (camera, pathtracer, status) = view.into_inner();
    if ack.revision.is_none() {
        return;
    }
    if let Some(error) = pipelines
        .pipelines()
        .find_map(|pipeline| match &pipeline.state {
            CachedPipelineState::Err(error) => {
                Some(format!("GPU pipeline compilation failed: {error}"))
            }
            _ => None,
        })
    {
        ack.problem = Some(ImageProblem::Other(error));
        return;
    }
    let missing = missing_part(&pipelines, bindings.as_deref(), &main_entities);
    if ack.note_frame(missing, pathtracer.reset, camera.id()) {
        ack.status = Some(status.clone());
    }
}

#[cfg(test)]
mod ray_mesh_tests {
    use super::*;
    use bevy::asset::RenderAssetUsages;

    fn flat(positions: Vec<[f32; 3]>, normals: Vec<[f32; 3]>) -> Mesh {
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    }

    fn normals(mesh: &Mesh) -> Vec<Vec3> {
        let Some(VertexAttributeValues::Float32x3(normals)) =
            mesh.attribute(Mesh::ATTRIBUTE_NORMAL)
        else {
            panic!("the ray mesh keeps float3 normals");
        };
        normals.iter().map(|n| Vec3::from_array(*n)).collect()
    }

    #[test]
    fn a_triangle_without_area_does_not_refuse_the_mesh() {
        // The pole of a lathed tank: two corners of the last triangle coincide.
        let mesh = flat(
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
            ],
            vec![[0.0, -1.0, 0.0]; 3]
                .into_iter()
                .chain([[0.0; 3]; 3])
                .collect(),
        );
        let ray = ray_mesh(&mesh)
            .expect("a zero-area triangle is not an error")
            .expect("the mesh has triangles");
        let normals = normals(&ray);
        assert!(normals.iter().all(|n| (n.length() - 1.0).abs() < 1e-5));
        assert_eq!(
            &normals[..3],
            &[Vec3::NEG_Y; 3],
            "authored normals stay as they are"
        );
        let Some(VertexAttributeValues::Float32x4(tangents)) =
            ray.attribute(Mesh::ATTRIBUTE_TANGENT)
        else {
            panic!("the ray mesh has tangents");
        };
        assert!(tangents.iter().flatten().all(|c| c.is_finite()));
    }

    #[test]
    fn a_zero_normal_takes_the_direction_of_a_triangle_that_uses_its_vertex() {
        let mut mesh = flat(
            vec![[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
            vec![[0.0; 3], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
        );
        mesh.insert_indices(Indices::U32(vec![0, 1, 2]));
        let ray = ray_mesh(&mesh)
            .expect("the mesh is supported")
            .expect("the mesh has triangles");
        assert!((normals(&ray)[0] - Vec3::Y).length() < 1e-5);
    }

    #[test]
    fn a_mesh_without_triangles_leaves_nothing_to_trace() {
        let empty = flat(Vec::new(), Vec::new());
        assert!(ray_mesh(&empty).expect("it is no error").is_none());
        let mut unused = flat(vec![[0.0; 3]; 3], vec![[0.0, 1.0, 0.0]; 3]);
        unused.insert_indices(Indices::U32(Vec::new()));
        assert!(ray_mesh(&unused).expect("it is no error").is_none());
    }

    #[test]
    fn a_surface_that_is_flattened_is_refused_and_one_shrunk_away_is_left_out() {
        let scaled =
            |x, y, z| traceable_transform(&Transform::from_scale(Vec3::new(x, y, z)).into());
        assert_eq!(scaled(1.0, 2.0, 3.0), Ok(true));
        assert_eq!(scaled(1.0e-9, 1.0e-9, -1.0e-9), Ok(true));
        assert!(scaled(1.0, 1.0, 0.0).unwrap_err().contains("flattens"));
        assert_eq!(scaled(1.0, 0.0, 0.0), Ok(false));
        assert_eq!(scaled(0.0, 0.0, 0.0), Ok(false));
        // The scale of a parent flattens a child that is turned in it.
        let turned =
            |angle| Transform::from_rotation(Quat::from_euler(EulerRot::XYZ, angle, 1.0, 0.3));
        let flat = GlobalTransform::from(turned(0.4))
            * Transform::from_scale(Vec3::new(1.0, 0.0, 1.0))
            * turned(0.7);
        assert!(traceable_transform(&flat).is_err());
        assert!(scaled(1.0, f32::NAN, 1.0).unwrap_err().contains("finite"));
    }

    #[test]
    fn a_local_light_is_traced_or_refused_with_the_reason() {
        let still = GlobalTransform::IDENTITY;
        let point = PointLight::default();
        let spot = SpotLight::default();
        let rect = RectLight::default();
        let admit =
            |point: Option<&PointLight>, spot: Option<&SpotLight>, rect: Option<&RectLight>| {
                traceable_local_light(&still, point, spot, rect, false)
            };
        assert_eq!(admit(Some(&point), None, None), Ok(true));
        assert_eq!(admit(None, Some(&spot), None), Ok(true));
        assert_eq!(admit(None, None, Some(&rect)), Ok(true));

        let unlit = PointLight {
            intensity: 0.0,
            ..point
        };
        assert_eq!(admit(Some(&unlit), None, None), Ok(false));

        assert!(admit(Some(&point), Some(&spot), None).is_err());
        assert!(traceable_local_light(&still, Some(&point), None, None, true).is_err());
        for broken in [
            PointLight {
                intensity: f32::NAN,
                ..point
            },
            PointLight {
                intensity: -1.0,
                ..point
            },
            PointLight {
                range: 0.0,
                ..point
            },
            PointLight {
                range: f32::NAN,
                ..point
            },
            PointLight {
                range: f32::INFINITY,
                ..point
            },
            PointLight {
                radius: f32::NAN,
                ..point
            },
            PointLight {
                color: Color::linear_rgb(f32::NAN, 1.0, 1.0),
                ..point
            },
        ] {
            assert!(admit(Some(&broken), None, None).is_err(), "{broken:?}");
        }

        let flat = RectLight { width: 0.0, ..rect };
        assert!(admit(None, None, Some(&flat)).is_err());
        let squashed = GlobalTransform::from(Transform::from_scale(Vec3::new(1.0, 1.0, 0.0)));
        assert!(traceable_local_light(&squashed, None, Some(&spot), None, false).is_err());
        assert!(traceable_local_light(&squashed, None, None, Some(&rect), false).is_err());
        assert_eq!(
            traceable_local_light(&squashed, Some(&point), None, None, false),
            Ok(true),
            "a point light has no direction"
        );
        let lost = GlobalTransform::from(Transform::from_xyz(f32::NAN, 0.0, 0.0));
        assert!(traceable_local_light(&lost, Some(&point), None, None, false).is_err());
    }
}
