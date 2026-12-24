//! Draws the terrain sun-visibility images that `lunco-environment` asks for.
//!
//! Each [`HorizonShadowCache`] names a heightfield, a Sun and a quality. A
//! fullscreen pass marches the heightfield once per texel, before the cameras of
//! the same frame, so the terrain shader samples the shadows of the Sun it is lit
//! by. An unchanged request on unchanged textures draws nothing; a texture that
//! the renderer has replaced is drawn again.

use bevy::core_pipeline::{FullscreenShader, schedule::camera_driver};
use bevy::prelude::*;
use bevy::render::diagnostic::{DiagnosticsRecorder, RecordDiagnostics};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{texture_2d, uniform_buffer};
use bevy::render::render_resource::*;
use bevy::render::renderer::{
    RenderContext, RenderDevice, RenderGraph, RenderGraphSystems, RenderQueue,
};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};
use lunco_environment::horizon::ShadowCacheDrawing;
use lunco_environment::{
    HorizonMap, HorizonShadowCache, HorizonShadowCacheRenderer, horizon_march_parameters,
};
use std::collections::HashMap;

const SHADER: &str = "lunco://shaders/horizon_cache.wesl";

/// The requests of this frame, with the footprint of their heightfields.
#[derive(Resource, Default)]
struct RequestedDrawings(Vec<(ShadowCacheDrawing, Vec2)>);

#[derive(Resource)]
struct CachePipeline {
    layout: BindGroupLayoutDescriptor,
    id: CachedRenderPipelineId,
}

#[derive(ShaderType)]
struct DrawingUniform {
    sun: Vec4,
    march: Vec4,
    size: Vec2,
    res: f32,
    samples: u32,
}

pub(super) fn build(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render
        .init_resource::<RequestedDrawings>()
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(ExtractSchedule, extract_drawings)
        .add_systems(
            RenderGraph,
            draw_caches
                .in_set(RenderGraphSystems::Render)
                .before(camera_driver),
        );
    app.init_resource::<HorizonShadowCacheRenderer>();
}

fn init_pipeline(
    mut commands: Commands,
    fullscreen: Res<FullscreenShader>,
    assets: Res<AssetServer>,
    cache: Res<PipelineCache>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "horizon_cache_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: false }),
                uniform_buffer::<DrawingUniform>(false),
            ),
        ),
    );
    let id = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("horizon_cache".into()),
        layout: vec![layout.clone()],
        vertex: fullscreen.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: assets.load(SHADER),
            targets: vec![Some(TextureFormat::R8Unorm.into())],
            ..default()
        }),
        ..default()
    });
    commands.insert_resource(CachePipeline { layout, id });
}

fn extract_drawings(
    caches: Extract<Query<(&HorizonShadowCache, &HorizonMap)>>,
    mut requested: ResMut<RequestedDrawings>,
) {
    requested.0.clear();
    requested.0.extend(
        caches
            .iter()
            .map(|(cache, map)| (cache.drawing(), map.field.size())),
    );
}

fn draw_caches(
    requested: Res<RequestedDrawings>,
    pipeline: Option<Res<CachePipeline>>,
    pipelines: Res<PipelineCache>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    recorder: Option<Res<DiagnosticsRecorder>>,
    // The textures and the request that each image shows.
    mut shown: Local<HashMap<AssetId<Image>, (TextureId, TextureId, u64)>>,
    mut ctx: RenderContext,
) {
    shown.retain(|id, _| requested.0.iter().any(|(drawing, _)| drawing.image == *id));
    let Some(pipeline) = pipeline else {
        return;
    };
    let Some(render_pipeline) = pipelines.get_render_pipeline(pipeline.id) else {
        return;
    };
    for (drawing, size) in &requested.0 {
        let (Some(target), Some(heights)) =
            (images.get(drawing.image), images.get(drawing.height_map))
        else {
            continue;
        };
        let shows = (target.texture.id(), heights.texture.id(), drawing.revision);
        if shown.get(&drawing.image) == Some(&shows) {
            continue;
        }
        let sample = drawing.sample;
        let mut uniform = UniformBuffer::from(DrawingUniform {
            sun: sample.sun_local.extend(sample.tan_radius),
            march: horizon_march_parameters(sample.march_steps),
            size: *size,
            res: target.texture_descriptor.size.width as f32,
            samples: sample.samples_per_axis as u32,
        });
        uniform.write_buffer(&device, &queue);
        let bind_group = device.create_bind_group(
            "horizon_cache_bindings",
            &pipelines.get_bind_group_layout(&pipeline.layout),
            &BindGroupEntries::sequential((&heights.texture_view, &uniform)),
        );
        if let Some(recorder) = &recorder {
            recorder.begin_time_span(ctx.command_encoder(), "lunco_horizon_cache".into());
        }
        {
            let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("horizon_cache"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &target.texture_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations::default(),
                })],
                ..default()
            });
            pass.set_render_pipeline(render_pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        if let Some(recorder) = &recorder {
            recorder.end_time_span(ctx.command_encoder());
        }
        shown.insert(drawing.image, shows);
        drawing.mark_drawn();
    }
}
