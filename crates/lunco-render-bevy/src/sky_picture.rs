//! Draws the cubemaps of the skies that [`SkyDrawings`] asks for, once each, before
//! the cameras of the same frame.
//!
//! A face is one fullscreen pass over the table of the sky, and the stars are added
//! to it as small quads. `sky_picture.wesl` has both.

use bevy::core_pipeline::{FullscreenShader, schedule::camera_driver};
use bevy::mesh::VertexBufferLayout;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{texture_2d, uniform_buffer};
use bevy::render::render_resource::*;
use bevy::render::renderer::{
    RenderContext, RenderDevice, RenderGraph, RenderGraphSystems, RenderQueue,
};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};
use lunco_environment::sky_picture::{SUN_DISC_VALUES, SkyDrawing, SkyDrawings, SkyPicture};

const SHADER: &str = "lunco://shaders/sky_picture.wesl";
const FACES: u32 = 6;
/// Direction and light of a star.
const STAR_FLOATS: usize = 6;

/// The drawings that do not exist yet.
#[derive(Resource, Default)]
struct RequestedSkies(Vec<SkyDrawing>);

#[derive(Resource)]
struct SkyPipelines {
    layout: BindGroupLayoutDescriptor,
    sky: CachedRenderPipelineId,
    stars: CachedRenderPipelineId,
}

/// `Sky` in the shader.
#[derive(ShaderType)]
struct SkyUniform {
    toward_sun: Vec3,
    sun_radius: f32,
    sun_elevation: f32,
    edge: f32,
    horizon: f32,
    face_size: f32,
    /// Columns, rows above the horizon and rows below it.
    table_size: UVec3,
    face: u32,
    sun_disc: [Vec4; SUN_DISC_VALUES],
}

pub(super) fn build(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render
        .init_resource::<RequestedSkies>()
        .add_systems(RenderStartup, init_pipelines)
        .add_systems(ExtractSchedule, extract_drawings)
        .add_systems(
            RenderGraph,
            draw_skies
                .in_set(RenderGraphSystems::Render)
                .before(camera_driver),
        );
}

fn init_pipelines(
    mut commands: Commands,
    fullscreen: Res<FullscreenShader>,
    assets: Res<AssetServer>,
    cache: Res<PipelineCache>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "sky_picture_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (
                uniform_buffer::<SkyUniform>(false),
                texture_2d(TextureSampleType::Float { filterable: false }),
            ),
        ),
    );
    let shader: Handle<Shader> = assets.load(SHADER);
    let target = |blend| {
        vec![Some(ColorTargetState {
            format: TextureFormat::Rgba16Float,
            blend,
            write_mask: ColorWrites::ALL,
        })]
    };
    let sky = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("sky_picture".into()),
        layout: vec![layout.clone()],
        vertex: fullscreen.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: shader.clone(),
            entry_point: Some("sky".into()),
            targets: target(None),
            ..default()
        }),
        ..default()
    });
    let add = BlendComponent {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    };
    let stars = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("sky_picture_stars".into()),
        layout: vec![layout.clone()],
        vertex: VertexState {
            shader: shader.clone(),
            entry_point: Some("star_corner".into()),
            buffers: vec![VertexBufferLayout::from_vertex_formats(
                VertexStepMode::Instance,
                [VertexFormat::Float32x3, VertexFormat::Float32x3],
            )],
            ..default()
        },
        fragment: Some(FragmentState {
            shader,
            entry_point: Some("star".into()),
            targets: target(Some(BlendState {
                color: add,
                alpha: BlendComponent {
                    src_factor: BlendFactor::Zero,
                    ..add
                },
            })),
            ..default()
        }),
        ..default()
    });
    commands.insert_resource(SkyPipelines { layout, sky, stars });
}

fn extract_drawings(skies: Extract<Query<&SkyDrawings>>, mut requested: ResMut<RequestedSkies>) {
    requested.0.clear();
    requested.0.extend(
        skies
            .iter()
            .flat_map(|drawings| &drawings.0)
            .filter(|drawing| !drawing.is_drawn())
            .cloned(),
    );
}

fn draw_skies(
    requested: Res<RequestedSkies>,
    pipelines: Option<Res<SkyPipelines>>,
    cache: Res<PipelineCache>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut ctx: RenderContext,
) {
    if requested.0.is_empty() {
        return;
    }
    let Some(pipelines) = pipelines else {
        return;
    };
    let (Some(sky), Some(stars)) = (
        cache.get_render_pipeline(pipelines.sky),
        cache.get_render_pipeline(pipelines.stars),
    ) else {
        return;
    };
    let layout = cache.get_bind_group_layout(&pipelines.layout);
    for drawing in &requested.0 {
        let Some(target) = images.get(&drawing.target) else {
            continue;
        };
        let picture = &*drawing.picture;
        let table = table_texture(picture, &device, &queue);
        let star_buffer = star_buffer(picture, &device);
        for face in 0..FACES {
            let mut uniform = UniformBuffer::from(uniform(picture, face));
            uniform.write_buffer(&device, &queue);
            let bind_group = device.create_bind_group(
                "sky_picture_bindings",
                &layout,
                &BindGroupEntries::sequential((&uniform, &table)),
            );
            let view = target.texture.create_view(&TextureViewDescriptor {
                label: Some("sky_picture_face"),
                dimension: Some(TextureViewDimension::D2),
                base_array_layer: face,
                array_layer_count: Some(1),
                ..default()
            });
            let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("sky_picture"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations::default(),
                })],
                ..default()
            });
            pass.set_bind_group(0, &bind_group, &[]);
            pass.set_render_pipeline(sky);
            pass.draw(0..3, 0..1);
            if let Some(buffer) = &star_buffer {
                pass.set_render_pipeline(stars);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..6, 0..picture.stars.len() as u32);
            }
        }
        drawing.mark_drawn();
    }
}

fn uniform(picture: &SkyPicture, face: u32) -> SkyUniform {
    let (above, below) = picture.table_size;
    SkyUniform {
        toward_sun: picture.toward_sun,
        sun_radius: picture.sun_radius,
        sun_elevation: picture.sun_elevation,
        edge: picture.edge,
        horizon: picture.horizon,
        face_size: picture.face_size as f32,
        table_size: above.extend(below),
        face,
        sun_disc: picture.sun_disc,
    }
}

fn table_texture(picture: &SkyPicture, device: &RenderDevice, queue: &RenderQueue) -> TextureView {
    let (above, below) = picture.table_size;
    device
        .create_texture_with_data(
            queue,
            &TextureDescriptor {
                label: Some("sky_picture_table"),
                size: Extent3d {
                    width: above.x,
                    height: above.y + below,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba32Float,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            TextureDataOrder::default(),
            bytemuck::cast_slice(&picture.table),
        )
        .create_view(&TextureViewDescriptor::default())
}

fn star_buffer(picture: &SkyPicture, device: &RenderDevice) -> Option<Buffer> {
    if picture.stars.is_empty() {
        return None;
    }
    let mut values: Vec<f32> = Vec::with_capacity(picture.stars.len() * STAR_FLOATS);
    for star in &picture.stars {
        values.extend(star.direction.to_array());
        values.extend(star.light.to_array());
    }
    Some(device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("sky_picture_stars"),
        contents: bytemuck::cast_slice(&values),
        usage: BufferUsages::VERTEX,
    }))
}
