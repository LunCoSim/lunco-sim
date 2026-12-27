//! Native per-camera opaque depth and sensor image post-processing.
use bevy::camera::CameraUpdateSystems;
use bevy::core_pipeline::{
    FullscreenShader,
    prepass::ViewPrepassTextures,
    schedule::{Core3d, Core3dSystems},
    tonemapping::tonemapping,
};
use bevy::prelude::*;
use bevy::render::{
    Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
    camera::{ExtractedCamera, extract_cameras},
    extract_component::{
        ComponentUniforms, DynamicUniformIndex, ExtractComponent, ExtractComponentPlugin,
        UniformComponentPlugin,
    },
    render_resource::{
        binding_types::{sampler, texture_2d, uniform_buffer},
        *,
    },
    renderer::{RenderContext, RenderDevice, ViewQuery},
    sync_world::RenderEntity,
    view::{PostProcessBindGroupCache, PostProcessBindGroupCacheBuilder, ViewTarget},
};
use bevy::shader::ShaderDefVal;
use lunco_render::camera::{
    CameraRetiring, EditorPreviewCamera, SceneViewDemand, SceneViewOutput,
    ViewportExposureSettings, exposure_multiplier,
};
use lunco_render::camera_image::{CameraImageEffects, CameraImageMode, CameraImagePresentation};
use lunco_settings::AppSettingsExt;

#[derive(Component, Clone, Copy, ExtractComponent, ShaderType)]
#[extract_app(RenderApp)]
struct ImageUniform {
    view_from_clip: Mat4,
    viewport: Vec4,
    range: Vec4,
    noise: Vec4,
    timing: UVec4,
}
#[derive(Component, Clone, ExtractComponent)]
#[extract_app(RenderApp)]
struct EffectShader(Handle<Shader>);
#[derive(Component, Clone, ExtractComponent)]
#[extract_app(RenderApp)]
struct ImagePresentation(CameraImagePresentation);
#[derive(Component)]
struct ImageSourceKey(String);

pub(crate) fn build(app: &mut App) {
    app.register_settings_section::<ViewportExposureSettings>()
        .register_type::<CameraImageEffects>()
        .add_plugins((
            ExtractComponentPlugin::<ImageUniform>::default(),
            UniformComponentPlugin::<ImageUniform>::default(),
            ExtractComponentPlugin::<EffectShader>::default(),
            ExtractComponentPlugin::<ImagePresentation>::default(),
        ))
        .add_systems(PostUpdate, sync_image_intent.after(CameraUpdateSystems));
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render
            .init_resource::<SpecializedRenderPipelines<ImagePipeline>>()
            .add_systems(
                ExtractSchedule,
                extract_exposure_overrides.after(extract_cameras),
            )
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(Render, prepare.in_set(RenderSystems::PrepareBindGroups))
            .add_systems(
                Core3d,
                draw.in_set(Core3dSystems::PostProcess).after(tonemapping),
            )
            .add_systems(
                Render,
                (mark_clean_presented, mark_scene_presented).after(RenderSystems::Render),
            );
    }
}

/// Amend native exposure after Bevy extracts it from the source. The ordinary
/// extraction supplies scene exposure again as soon as an override is cleared.
fn extract_exposure_overrides(
    settings: Extract<Res<ViewportExposureSettings>>,
    cameras: Extract<
        Query<
            (
                &RenderEntity,
                &Camera,
                Option<&SceneViewDemand>,
                Option<&CameraImageEffects>,
            ),
            (
                Or<(With<SceneViewDemand>, With<CameraImageEffects>)>,
                Without<EditorPreviewCamera>,
                Without<CameraRetiring>,
            ),
        >,
    >,
    mut commands: Commands,
) {
    let viewport_exposure = exposure_multiplier(settings.ev100).ok().flatten();
    for (render_entity, camera, demand, effects) in &cameras {
        if !camera.is_active {
            continue;
        }
        let exposure = match effects.and_then(|effects| effects.exposure_ev100) {
            Some(ev100) => exposure_multiplier(Some(ev100)).ok().flatten(),
            None if demand.is_some_and(|view| view.output == SceneViewOutput::MainViewport) => {
                viewport_exposure
            }
            None => None,
        };
        if let Some(exposure) = exposure {
            let render_entity = render_entity.id();
            commands.queue(move |world: &mut World| {
                if let Some(mut camera) = world.get_mut::<ExtractedCamera>(render_entity) {
                    camera.exposure = exposure;
                }
            });
        }
    }
}

fn sync_image_intent(
    sources: Query<(
        Entity,
        Ref<CameraImageEffects>,
        Ref<Projection>,
        &Camera,
        Option<&ImageSourceKey>,
        Option<&CameraImagePresentation>,
    )>,
    retired: Query<Entity, (With<CameraImagePresentation>, Without<CameraImageEffects>)>,
    frames: Res<bevy::diagnostic::FrameCount>,
    server: Res<AssetServer>,
    mut commands: Commands,
) {
    for entity in &retired {
        commands.entity(entity).try_remove::<(
            ImageUniform,
            EffectShader,
            ImageSourceKey,
            CameraImagePresentation,
            ImagePresentation,
        )>();
    }
    for (entity, effect, projection, camera, shader, presentation) in &sources {
        let dimensions = camera.physical_viewport_size();
        if effect.is_changed()
            || projection.is_changed()
            || presentation.is_none_or(|current| {
                current.dimensions != dimensions || current.settings != *effect
            })
        {
            let receipt = CameraImagePresentation::new((*effect).clone(), dimensions);
            commands
                .entity(entity)
                .try_insert((receipt.clone(), ImagePresentation(receipt)));
        }
        let shader_enabled = effect.enabled();
        if (shader_enabled || effect.exposure_ev100.is_some())
            && let Err(error) = effect.validate()
        {
            if effect.is_changed() {
                lunco_core::trigger_runtime_error(&mut commands, "camera-image-effects", error);
            }
            commands
                .entity(entity)
                .try_remove::<(ImageUniform, EffectShader, ImageSourceKey)>();
            continue;
        }
        if !shader_enabled {
            if shader.is_some() {
                commands
                    .entity(entity)
                    .try_remove::<(ImageUniform, EffectShader, ImageSourceKey)>();
            }
            continue;
        }
        let Some(viewport) = camera.physical_viewport_rect() else {
            continue;
        };
        // Explicit GPU boundary: validated, bounded image parameters become f32.
        let uniform = ImageUniform {
            view_from_clip: projection.get_clip_from_view().inverse(),
            viewport: Vec4::new(
                viewport.min.x as f32,
                viewport.min.y as f32,
                viewport.width() as f32,
                viewport.height() as f32,
            ),
            range: Vec4::new(
                effect.near_m as f32,
                effect.far_m as f32,
                if effect.mode == CameraImageMode::Depth {
                    1.0
                } else {
                    0.0
                },
                0.0,
            ),
            noise: Vec4::new(
                effect.read_noise as f32,
                effect.shot_noise as f32,
                effect.row_noise as f32,
                effect.dropout as f32,
            ),
            timing: UVec4::new(
                effect.seed,
                if effect.animated { frames.0 } else { 0 },
                effect.quantization_levels,
                0,
            ),
        };
        if shader.is_none_or(|current| current.0 != effect.shader) {
            let handle = server.load(effect.shader.clone());
            commands
                .entity(entity)
                .try_insert((EffectShader(handle), ImageSourceKey(effect.shader.clone())));
        }
        commands.entity(entity).try_insert(uniform);
    }
}

#[derive(Resource)]
struct ImagePipeline {
    layouts: [BindGroupLayoutDescriptor; 2],
    sampler: Sampler,
    fullscreen: FullscreenShader,
}
#[derive(Clone, Hash, PartialEq, Eq)]
struct ImageKey {
    format: TextureFormat,
    multisampled: bool,
    shader: Handle<Shader>,
}
fn image_layout(multisampled: bool) -> BindGroupLayoutDescriptor {
    let mut entries = BindGroupLayoutEntries::sequential(
        ShaderStages::FRAGMENT,
        (
            texture_2d(TextureSampleType::Float { filterable: true }),
            sampler(SamplerBindingType::Filtering),
            uniform_buffer::<ImageUniform>(true),
        ),
    )
    .to_vec();
    entries.push(BindGroupLayoutEntry {
        binding: 3,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Depth,
            view_dimension: TextureViewDimension::D2,
            multisampled,
        },
        count: None,
    });
    BindGroupLayoutDescriptor::new("camera_image_layout", &entries)
}
fn init_pipeline(
    mut commands: Commands,
    device: Res<RenderDevice>,
    fullscreen: Res<FullscreenShader>,
) {
    commands.insert_resource(ImagePipeline {
        layouts: [image_layout(false), image_layout(true)],
        sampler: device.create_sampler(&SamplerDescriptor::default()),
        fullscreen: fullscreen.clone(),
    });
}
impl SpecializedRenderPipeline for ImagePipeline {
    type Key = ImageKey;
    fn specialize(&self, key: ImageKey) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("camera_image".into()),
            layout: vec![self.layouts[usize::from(key.multisampled)].clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: key.shader,
                shader_defs: vec![ShaderDefVal::Bool(
                    "CAMERA_MULTISAMPLED".into(),
                    key.multisampled,
                )],
                targets: vec![Some(ColorTargetState {
                    format: key.format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        }
    }
}
#[derive(Component)]
struct PreparedImage {
    cache: PostProcessBindGroupCache,
    depth: TextureViewId,
    buffer: BufferId,
    key: ImageKey,
    pipeline: CachedRenderPipelineId,
}
fn prepare(
    mut commands: Commands,
    mut views: Query<
        (
            Entity,
            &ViewTarget,
            &ViewPrepassTextures,
            &Msaa,
            &EffectShader,
            Option<&mut PreparedImage>,
        ),
        With<ImageUniform>,
    >,
    pipeline: Option<Res<ImagePipeline>>,
    mut pipelines: ResMut<SpecializedRenderPipelines<ImagePipeline>>,
    cache: Res<PipelineCache>,
    uniforms: Res<ComponentUniforms<ImageUniform>>,
    device: Res<RenderDevice>,
    retired: Query<Entity, (With<PreparedImage>, Without<ImageUniform>)>,
) {
    for entity in &retired {
        commands.entity(entity).remove::<PreparedImage>();
    }
    let Some(pipeline) = pipeline else {
        return;
    };
    let Some(binding) = uniforms.uniforms().binding() else {
        return;
    };
    let Some(buffer) = uniforms.uniforms().buffer() else {
        return;
    };
    let buffer_id = buffer.id();
    for (entity, target, depth, msaa, shader, prepared) in &mut views {
        let Some(depth) = depth.depth_only_view() else {
            continue;
        };
        let key = ImageKey {
            format: target.main_texture_format(),
            multisampled: msaa.samples() > 1,
            shader: shader.0.clone(),
        };
        let pipeline_id = pipelines.specialize(&cache, &pipeline, key.clone());
        let builder = PostProcessBindGroupCacheBuilder::new(|texture: &TextureView| {
            (
                texture.id(),
                device.create_bind_group(
                    "camera_image_bindings",
                    &cache.get_bind_group_layout(&pipeline.layouts[usize::from(key.multisampled)]),
                    &BindGroupEntries::sequential((
                        texture,
                        &pipeline.sampler,
                        binding.clone(),
                        depth,
                    )),
                ),
            )
        });
        if let Some(mut prepared) = prepared {
            if prepared.depth != depth.id()
                || prepared.buffer != buffer_id
                || prepared.key != key
                || prepared.cache.should_update(target)
            {
                prepared.cache.update(target, builder);
                prepared.depth = depth.id();
                prepared.buffer = buffer_id;
                prepared.key = key;
            }
            prepared.pipeline = pipeline_id;
        } else {
            commands.entity(entity).insert(PreparedImage {
                cache: builder.generate_bind_groups(target),
                depth: depth.id(),
                buffer: buffer_id,
                key,
                pipeline: pipeline_id,
            });
        }
    }
}
fn mark_clean_presented(
    views: Query<&ImagePresentation, (With<ViewTarget>, Without<ImageUniform>)>,
) {
    for receipt in &views {
        receipt.0.mark_presented();
    }
}
/// Scene submission is separate from target allocation and image processing.
/// A feed that explicitly requires geometry must not acknowledge a clear-only
/// image while its material pipelines are still being prepared.
fn mark_scene_presented(
    views: Query<
        (
            Entity,
            &bevy::render::view::ExtractedView,
            &ImagePresentation,
            crate::planet_air::AirOfView,
        ),
        With<ViewTarget>,
    >,
    air: Option<Res<bevy::pbr::air::PlanetAir>>,
    volumes: Res<crate::volume_resolution::ReducedVolumes>,
    opaque: Res<
        bevy::render::render_phase::ViewBinnedRenderPhases<bevy::core_pipeline::core_3d::Opaque3d>,
    >,
    masked: Res<
        bevy::render::render_phase::ViewBinnedRenderPhases<
            bevy::core_pipeline::core_3d::AlphaMask3d,
        >,
    >,
    transparent: Res<
        bevy::render::render_phase::ViewSortedRenderPhases<
            bevy::core_pipeline::core_3d::Transparent3d,
        >,
    >,
    pipelines: Res<PipelineCache>,
) {
    for (entity, view, receipt, (shows_air, has_air)) in &views {
        let opaque_items = ready_scene_bins(
            opaque.0.get(&view.retained_view_entity),
            &pipelines,
            |key| key.pipeline,
        );
        let masked_items = ready_scene_bins(
            masked.0.get(&view.retained_view_entity),
            &pipelines,
            |key| key.pipeline,
        );
        let transparent_items = transparent
            .0
            .get(&view.retained_view_entity)
            .map_or(Some(0), |phase| {
                phase
                    .items
                    .values()
                    .all(|item| pipelines.get_render_pipeline(item.pipeline).is_some())
                    .then_some(phase.items.len())
            })
            .filter(|_| volumes.ready(entity, &pipelines));
        let ready = opaque_items
            .zip(masked_items)
            .zip(transparent_items)
            .filter(|_| crate::planet_air::air_is_drawn(air.as_deref(), shows_air, has_air))
            .map_or(0, |((opaque, masked), transparent)| {
                opaque + masked + transparent
            });
        receipt.0.mark_scene_presented(ready);
    }
}

/// Use Bevy's queued phase keys as the pipeline authority for both opaque
/// and alpha-masked bins. No mesh-name assumptions or private pipeline list.
fn ready_scene_bins<T: bevy::render::render_phase::BinnedPhaseItem>(
    phase: Option<&bevy::render::render_phase::BinnedRenderPhase<T>>,
    cache: &PipelineCache,
    pipeline: impl Fn(&T::BatchSetKey) -> CachedRenderPipelineId,
) -> Option<usize> {
    let Some(phase) = phase else { return Some(0) };
    let keys = phase
        .multidrawable_meshes
        .keys()
        .chain(phase.batchable_meshes.keys().map(|(key, _)| key))
        .chain(phase.unbatchable_meshes.keys().map(|(key, _)| key))
        .chain(phase.non_mesh_items.keys().map(|(key, _)| key));
    keys.into_iter()
        .all(|key| cache.get_render_pipeline(pipeline(key)).is_some())
        .then_some(
            phase.multidrawable_meshes.len()
                + phase.batchable_meshes.len()
                + phase.unbatchable_meshes.len()
                + phase.non_mesh_items.len(),
        )
}

fn draw(
    view: ViewQuery<(
        &ViewTarget,
        &DynamicUniformIndex<ImageUniform>,
        &PreparedImage,
        &ImageUniform,
        &ImagePresentation,
    )>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, index, prepared, _, presentation) = view.into_inner();
    let Some(pipeline) = cache.get_render_pipeline(prepared.pipeline) else {
        return;
    };
    let post = target.post_process_write();
    let mut pass = ctx
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some("camera_image"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: post.destination,
                depth_slice: None,
                resolve_target: None,
                ops: Operations::default(),
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(
        0,
        prepared.cache.get_current_bind_group(post.source),
        &[index.index()],
    );
    pass.draw(0..3, 0..1);
    presentation.0.mark_presented();
}
