//! Draws marched volumes into a smaller image and scales it up along edges.
//!
//! A volume whose look asks for a half or quarter resolution has a pipeline that
//! writes only the small image: one sample, no depth attachment, and
//! [`VOLUME_BLOCK`] in its definitions. Its shader takes the scene's depth from
//! the opaque prepass through `volume_resolution.wesl`.
//!
//! The volume keeps its place in Bevy's sorted transparent phase. Neighbours in
//! that order with one resolution share a small image, drawn before the main
//! transparent pass. In that pass the first of them draws the image over the
//! picture, weighted by depth (`volume_composite.wesl`), and the others draw
//! nothing. What is in front of or behind the volumes therefore stays so.
//!
//! A volume at full resolution is an ordinary transparent mesh; without a
//! reduced one there is no image and no pass.

use std::ops::Range;

use bevy::core_pipeline::{
    FullscreenShader,
    core_3d::{CORE_3D_DEPTH_FORMAT, Transparent3d, main_transparent_pass_3d},
    prepass::ViewPrepassTextures,
    schedule::{Core3d, Core3dSystems},
};
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::pbr::DrawMaterial;
use bevy::prelude::*;
use bevy::render::{
    Render, RenderApp, RenderStartup, RenderSystems,
    diagnostic::RecordDiagnostics,
    render_phase::{
        Draw, DrawError, DrawFunctions, PhaseItem, TrackedRenderPass, ViewSortedRenderPhases,
    },
    render_resource::{
        binding_types::{texture_2d, uniform_buffer},
        *,
    },
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    sync_world::MainEntity,
    texture::{CachedTexture, TextureCache},
    view::{ExtractedView, ViewTarget},
};
use bevy::shader::ShaderDefVal;
use lunco_materials::dyn_params::{VOLUME_DEPTH_CAPABILITY, VOLUME_RESOLUTION_CAPABILITY};
use lunco_materials::{ShaderLook, ShaderLookSourceInterface};
use lunco_render::{SurfaceAlpha, VolumeResolution};

/// Side in pixels of the block that one texel of the small image stands for. The
/// shaders read it as `constants::VOLUME_BLOCK`; it is defined only for a volume
/// that is drawn small.
pub(crate) const VOLUME_BLOCK: &str = "VOLUME_BLOCK";

/// The small image holds light and cover in linear units, whatever the picture has.
pub(crate) const VOLUME_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

const COMPOSITE_SHADER: &str = "lunco://shaders/volume_composite.wesl";

pub(super) fn build(app: &mut App) {
    app.add_systems(Update, report_unsupported);
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render
        .init_resource::<DrawFunctions<Transparent3d>>()
        .init_resource::<ReducedVolumes>()
        .init_resource::<SpecializedRenderPipelines<CompositePipeline>>()
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(Render, begin_frame.in_set(RenderSystems::PhaseSort))
        .add_systems(
            Core3d,
            (plan_volumes, draw_volumes)
                .chain()
                .in_set(Core3dSystems::MainPass)
                .before(main_transparent_pass_3d),
        );
    render
        .world()
        .resource::<DrawFunctions<Transparent3d>>()
        .write()
        .add(DrawReducedVolumes);
}

/// Neighbours in the drawing order that share one small image.
struct VolumeRun {
    /// Their places in the sorted phase.
    items: Range<usize>,
    /// The item in whose place the small image is drawn.
    first: MainEntity,
    size: UVec2,
    image: CachedTexture,
    composite: CachedRenderPipelineId,
    bind_group: BindGroup,
}

/// The small images of this frame, by view.
#[derive(Resource, Default)]
pub(crate) struct ReducedVolumes(EntityHashMap<Vec<VolumeRun>>);

impl ReducedVolumes {
    /// Whether every volume of the view can be shown.
    pub(crate) fn ready(&self, view: Entity, cache: &PipelineCache) -> bool {
        self.0.get(&view).is_none_or(|runs| {
            runs.iter()
                .all(|run| cache.get_render_pipeline(run.composite).is_some())
        })
    }
}

fn begin_frame(mut volumes: ResMut<ReducedVolumes>) {
    volumes.0.clear();
}

/// A setting that the shader or the surface cannot follow is an error of the
/// scene; the volume is then drawn at full resolution.
fn report_unsupported(
    looks: Query<
        (Entity, &ShaderLook, &ShaderLookSourceInterface),
        Or<(Changed<ShaderLook>, Changed<ShaderLookSourceInterface>)>,
    >,
    mut reported: Local<EntityHashSet>,
    mut commands: Commands,
) {
    for (entity, look, source) in &looks {
        let problem = if look.volume_resolution == VolumeResolution::Full || !source.source_valid {
            None
        } else if ![VOLUME_DEPTH_CAPABILITY, VOLUME_RESOLUTION_CAPABILITY]
            .iter()
            .all(|capability| source.capabilities.contains(*capability))
        {
            Some(format!(
                "the shader does not declare `{VOLUME_DEPTH_CAPABILITY}` and `{VOLUME_RESOLUTION_CAPABILITY}`"
            ))
        } else if !matches!(look.alpha, SurfaceAlpha::Blend | SurfaceAlpha::Add) {
            Some("the surface is not see-through".to_owned())
        } else {
            None
        };
        let Some(problem) = problem else {
            reported.remove(&entity);
            continue;
        };
        if reported.insert(entity) {
            lunco_core::trigger_runtime_error(
                &mut commands,
                "volume-resolution-unsupported",
                format!(
                    "`{}` has no effect on {entity:?} with shader `{}`: {problem}",
                    VolumeResolution::PROPERTY,
                    look.shader
                ),
            );
        }
    }
}

/// The block of a pipeline that draws into a small image. The pipeline itself is
/// asked, because it cannot be used in the main pass, whatever the look says now.
fn pipeline_block(cache: &PipelineCache, id: CachedRenderPipelineId) -> Option<u32> {
    let pipeline = cache.pipelines().nth(id.id())?;
    let PipelineDescriptor::RenderPipelineDescriptor(descriptor) = &pipeline.descriptor else {
        return None;
    };
    descriptor
        .fragment
        .as_ref()?
        .shader_defs
        .iter()
        .find_map(|definition| match definition {
            ShaderDefVal::UInt(name, block) if name == VOLUME_BLOCK => Some(*block),
            _ => None,
        })
}

/// Group a sorted phase. Each item gives the length of its batch, zero when it is
/// not drawn, and its block. The items of a batch after the first are skipped, as
/// in Bevy's own walk through the phase.
fn group_runs(items: &[(usize, Option<u32>)]) -> Vec<(u32, Range<usize>)> {
    let mut runs: Vec<(u32, Range<usize>)> = Vec::new();
    let mut open = false;
    let mut index = 0;
    while let Some(&(batch, block)) = items.get(index) {
        if batch == 0 {
            index += 1;
            continue;
        }
        let end = index + batch;
        if let Some(block) = block {
            let joins = open && runs.last().is_some_and(|(last, _)| *last == block);
            if joins && let Some((_, range)) = runs.last_mut() {
                range.end = end;
            } else {
                runs.push((block, index..end));
            }
        }
        open = block.is_some();
        index = end;
    }
    runs
}

fn plan_volumes(
    view: ViewQuery<(
        &ExtractedView,
        Option<&ViewTarget>,
        Option<&ViewPrepassTextures>,
        Option<&Msaa>,
    )>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    draw_functions: Res<DrawFunctions<Transparent3d>>,
    cache: Res<PipelineCache>,
    pipeline: Option<Res<CompositePipeline>>,
    mut pipelines: ResMut<SpecializedRenderPipelines<CompositePipeline>>,
    mut textures: ResMut<TextureCache>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut volumes: ResMut<ReducedVolumes>,
) {
    let entity = view.entity();
    let (extracted, target, prepass, msaa) = view.into_inner();
    let Some(phase) = phases.0.get_mut(&extracted.retained_view_entity) else {
        return;
    };
    let items: Vec<_> = phase
        .items
        .values()
        .map(|item| {
            (
                item.batch_range().len(),
                pipeline_block(&cache, item.pipeline),
            )
        })
        .collect();
    if items.iter().all(|(_, block)| block.is_none()) {
        return;
    }
    // Phase items outlive the frame, and Bevy writes the pipeline and the draw
    // function of an item together, so an item changed here stays right.
    let place_image = draw_functions.read().id::<DrawReducedVolumes>();
    for (item, (_, block)) in phase.items.values_mut().zip(&items) {
        if block.is_some() {
            item.draw_function = place_image;
        }
    }
    // Without the opaque depth a volume draws nothing at any resolution.
    let (Some(target), Some(depth), Some(pipeline)) = (
        target,
        prepass.and_then(ViewPrepassTextures::depth_only_view),
        pipeline,
    ) else {
        return;
    };
    let viewport = extracted.viewport;
    if viewport.z == 0 || viewport.w == 0 {
        return;
    }
    let samples = msaa.map_or(1, Msaa::samples);
    let composite = pipelines.specialize(
        &cache,
        &pipeline,
        CompositeKey {
            format: target.main_texture_format(),
            samples,
        },
    );
    let layout = cache.get_bind_group_layout(&pipeline.layouts[usize::from(samples > 1)]);
    let mut runs = Vec::new();
    for (block, range) in group_runs(&items) {
        let Some((_, first)) = phase.items.get_index(range.start) else {
            continue;
        };
        // Rounded up, so that the last texel covers the last pixels.
        let size = UVec2::new(viewport.z.div_ceil(block), viewport.w.div_ceil(block));
        let image = textures.get(
            &device,
            TextureDescriptor {
                label: Some("reduced_volumes"),
                size: Extent3d {
                    width: size.x,
                    height: size.y,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: VOLUME_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );
        let mut uniform = UniformBuffer::from(CompositeUniform {
            view_from_clip: extracted.clip_from_view.inverse(),
            viewport: viewport.as_vec4(),
            size: size.as_vec2(),
            block: block as f32,
            padding: 0.0,
        });
        uniform.write_buffer(&device, &queue);
        let bind_group = device.create_bind_group(
            "reduced_volumes_bindings",
            &layout,
            &BindGroupEntries::sequential((&image.default_view, &uniform, depth)),
        );
        runs.push(VolumeRun {
            items: range,
            first: first.main_entity(),
            size,
            image,
            composite,
            bind_group,
        });
    }
    volumes.0.insert(entity, runs);
}

/// Draw each run into its small image with the draw function of the material.
fn draw_volumes(
    world: &World,
    view: ViewQuery<&ExtractedView>,
    phases: Res<ViewSortedRenderPhases<Transparent3d>>,
    volumes: Res<ReducedVolumes>,
    draw_functions: Res<DrawFunctions<Transparent3d>>,
    mut ctx: RenderContext,
) {
    let entity = view.entity();
    let Some(runs) = volumes.0.get(&entity).filter(|runs| !runs.is_empty()) else {
        return;
    };
    let Some(phase) = phases.0.get(&view.into_inner().retained_view_entity) else {
        return;
    };
    let mut draw_functions = draw_functions.write();
    let Some(draw_material) = draw_functions.get_id::<DrawMaterial>() else {
        return;
    };
    draw_functions.prepare(world);
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    for (number, run) in runs.iter().enumerate() {
        let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("reduced_volumes"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &run.image.default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Default::default()),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let span = diagnostics.pass_span(&mut pass, format!("reduced_volumes_{number}"));
        pass.set_viewport(0.0, 0.0, run.size.x as f32, run.size.y as f32, 0.0, 1.0);
        let mut index = run.items.start;
        while index < run.items.end {
            let Some((_, item)) = phase.items.get_index(index) else {
                break;
            };
            let batch = item.batch_range().len();
            if batch > 0
                && let Some(function) = draw_functions.get_mut(draw_material)
                && let Err(error) = function.draw(world, &mut pass, entity, item)
            {
                error!("[volume-resolution] a volume could not be drawn: {error:?}");
            }
            index += batch.max(1);
        }
        span.end(&mut pass);
    }
}

/// Puts a small image into the picture, in the place of the run's first volume.
struct DrawReducedVolumes;

impl Draw<Transparent3d> for DrawReducedVolumes {
    fn draw<'w>(
        &mut self,
        world: &'w World,
        pass: &mut TrackedRenderPass<'w>,
        view: Entity,
        item: &Transparent3d,
    ) -> Result<(), DrawError> {
        let Some(run) = world
            .resource::<ReducedVolumes>()
            .0
            .get(&view)
            .and_then(|runs| runs.iter().find(|run| run.first == item.main_entity()))
        else {
            return Ok(());
        };
        let Some(pipeline) = world
            .resource::<PipelineCache>()
            .get_render_pipeline(run.composite)
        else {
            return Ok(());
        };
        pass.set_render_pipeline(pipeline);
        pass.set_bind_group(0, &run.bind_group, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

#[derive(ShaderType)]
struct CompositeUniform {
    view_from_clip: Mat4,
    viewport: Vec4,
    size: Vec2,
    block: f32,
    padding: f32,
}

#[derive(Resource)]
struct CompositePipeline {
    /// For a picture with one sample, and with several.
    layouts: [BindGroupLayoutDescriptor; 2],
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CompositeKey {
    format: TextureFormat,
    samples: u32,
}

fn composite_layout(multisampled: bool) -> BindGroupLayoutDescriptor {
    let mut entries = BindGroupLayoutEntries::sequential(
        ShaderStages::FRAGMENT,
        (
            texture_2d(TextureSampleType::Float { filterable: false }),
            uniform_buffer::<CompositeUniform>(false),
        ),
    )
    .to_vec();
    entries.push(BindGroupLayoutEntry {
        binding: 2,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Depth,
            view_dimension: TextureViewDimension::D2,
            multisampled,
        },
        count: None,
    });
    BindGroupLayoutDescriptor::new("reduced_volumes_layout", &entries)
}

fn init_pipeline(
    mut commands: Commands,
    fullscreen: Res<FullscreenShader>,
    assets: Res<AssetServer>,
) {
    commands.insert_resource(CompositePipeline {
        layouts: [composite_layout(false), composite_layout(true)],
        shader: assets.load(COMPOSITE_SHADER),
        fullscreen: fullscreen.clone(),
    });
}

impl SpecializedRenderPipeline for CompositePipeline {
    type Key = CompositeKey;

    fn specialize(&self, key: CompositeKey) -> RenderPipelineDescriptor {
        let multisampled = key.samples > 1;
        RenderPipelineDescriptor {
            label: Some("reduced_volumes_composite".into()),
            layout: vec![self.layouts[usize::from(multisampled)].clone()],
            vertex: self.fullscreen.to_vertex_state(),
            // The main pass has a depth attachment; the weights replace its test.
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Always),
                stencil: StencilState::default(),
                bias: DepthBiasState::default(),
            }),
            multisample: MultisampleState {
                count: key.samples,
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs: vec![ShaderDefVal::Bool("MULTISAMPLED".into(), multisampled)],
                targets: vec![Some(ColorTargetState {
                    format: key.format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A surface between two volumes parts them, and so does another resolution;
    /// an item without instances does neither.
    #[test]
    fn neighbours_of_one_resolution_share_an_image() {
        let half = Some(2);
        let quarter = Some(4);
        assert_eq!(
            group_runs(&[(1, half), (0, None), (1, half), (1, None), (1, half)]),
            [(2, 0..3), (2, 4..5)]
        );
        assert_eq!(
            group_runs(&[(2, half), (7, None), (1, quarter), (1, None)]),
            [(2, 0..2), (4, 2..3)]
        );
        assert!(group_runs(&[(1, None), (0, half)]).is_empty());
    }
}
