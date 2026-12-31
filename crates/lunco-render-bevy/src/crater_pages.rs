//! Fills the textures of small craters around the cameras
//! ([`lunco_render::crater_pages`]) before the cameras draw.
//!
//! A frame fills a limited number of blocks: first the empty ones, from the
//! smallest texels a camera sees to the largest, then those with an old Sun. A
//! block that shows other ground than it should is emptied in the same frame, and
//! the terrain shader works out the pixels over an empty block itself.

use crate::shader_material::{ShaderMaterial, WEBGL};
use bevy::core_pipeline::schedule::camera_driver;
use bevy::math::DVec2;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{
    storage_buffer_read_only, texture_storage_2d_array, uniform_buffer,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{
    RenderContext, RenderDevice, RenderGraph, RenderGraphSystems, RenderQueue,
};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};
use lunco_materials::ParamValue;
use lunco_render::crater_pages::{
    CRATER_PAGE_BLOCKS as BLOCKS, CRATER_PAGE_LEVELS as LEVELS, CRATER_PAGE_SHARPER,
    CRATER_PAGE_TEXEL_M, CraterPageView, CraterPageViews,
};

/// Where the terrain shader finds the page in the group of its material.
pub(crate) const PAGE_BINDING: u32 = 30;
const SHADER: &str = "lunco://shaders/crater_page.wesl";
/// Side of a workgroup, as in the shader.
const WORKGROUP: u32 = 8;
/// Texels that a frame may fill, for all pages.
const TEXELS_PER_FRAME: u32 = 1 << 19;
/// The Sun moves by a tenth of a degree before a block is filled again.
const SUN_STEP: f32 = 0.001_75;

/// The craters of a terrain, as in `crater_page.wesl`. The last one is the
/// direction to the Sun with the half extent of the terrain.
#[derive(ShaderType, Clone, Copy, PartialEq, Debug)]
struct Fill {
    population: Vec4,
    shape: Vec4,
    reach: Vec4,
    clear_a: Vec4,
    clear_b: Vec4,
    clear_rule: Vec4,
    sun: Vec4,
}

impl Fill {
    fn of(material: &ShaderMaterial) -> Option<Self> {
        let vector = |name: &str| match material.get(name) {
            Some(ParamValue::Vec4(value)) => Some(Vec4::from_array(value)),
            _ => None,
        };
        let sun = Vec3::from(material.get_vec3("sun_dir")?);
        Some(Self {
            population: vector("fine_craters")?,
            shape: vector("fine_craters_shape")?,
            reach: vector("fine_craters_reach")?,
            clear_a: vector("fine_craters_clear_a")?,
            clear_b: vector("fine_craters_clear_b")?,
            clear_rule: vector("fine_craters_clear")?,
            sun: sun
                .normalize_or_zero()
                .extend(material.get_scalar("terrain_half_extent")?),
        })
    }

    fn same_ground(&self, other: &Self) -> bool {
        Self {
            sun: other.sun,
            ..*self
        } == *other
            && self.sun.w == other.sun.w
    }
}

#[derive(Resource, Default)]
struct RequestedPages(Vec<(CraterPageView, Fill)>);

#[derive(Resource)]
struct FillPipeline {
    layout: BindGroupLayoutDescriptor,
    id: CachedComputePipelineId,
}

/// What a page holds: for each block of each layer its ground and its Sun.
struct Page {
    fill: Fill,
    blocks: Vec<Option<(IVec2, Vec3)>>,
}

/// A block on the ground, its layer, and whether it is filled or emptied.
type Job = IVec4;

impl Page {
    fn new(fill: Fill) -> Self {
        Self {
            fill,
            blocks: vec![None; (BLOCKS * BLOCKS) as usize * LEVELS as usize],
        }
    }

    /// Bring the page towards what `eye` needs with at most `budget` filled
    /// blocks. Afterwards no block shows other ground than the shader looks for.
    fn plan(
        &mut self,
        eye: DVec2,
        pixel_m: f64,
        block_texels: u32,
        fill: Fill,
        budget: usize,
    ) -> Vec<Job> {
        let same_ground = self.fill.same_ground(&fill);
        self.fill = fill;
        let sun = fill.sun.truncate();
        let finest = ((pixel_m / CRATER_PAGE_TEXEL_M).log2() - CRATER_PAGE_SHARPER).floor();
        let mut jobs = Vec::new();
        let mut empty = Vec::new();
        let mut old = Vec::new();
        for level in 0..LEVELS as i32 {
            let block_m = f64::from(block_texels) * CRATER_PAGE_TEXEL_M * f64::from(1_u32 << level);
            let place = eye / block_m;
            let start = place.round().as_ivec2() - BLOCKS / 2;
            for z in start.y..start.y + BLOCKS {
                for x in start.x..start.x + BLOCKS {
                    let ground = IVec2::new(x, z);
                    let slot = slot(ground, level);
                    let holds = self.blocks[slot];
                    let right = same_ground && holds.is_some_and(|(held, _)| held == ground);
                    if holds.is_some() && !right {
                        self.blocks[slot] = None;
                        jobs.push(ground.extend(level).extend(0));
                    }
                    // Smaller texels than the camera's smallest pixel are not read.
                    if f64::from(level) < finest {
                        continue;
                    }
                    let far = (ground.as_dvec2() + 0.5 - place).abs().max_element();
                    if !right {
                        empty.push((level, far, ground));
                    } else if holds.is_some_and(|(_, held)| held.distance(sun) > SUN_STEP) {
                        old.push((level, far, ground));
                    }
                }
            }
        }
        for list in [&mut empty, &mut old] {
            list.sort_by(|a, b| (a.0, a.1).partial_cmp(&(b.0, b.1)).unwrap());
        }
        for (level, _, ground) in empty.into_iter().chain(old).take(budget) {
            self.blocks[slot(ground, level)] = Some((ground, sun));
            // Filling replaces emptying.
            let emptied = ground.extend(level).extend(0);
            jobs.retain(|job| *job != emptied);
            jobs.push(ground.extend(level).extend(1));
        }
        jobs
    }
}

fn slot(ground: IVec2, level: i32) -> usize {
    let at = ground.rem_euclid(IVec2::splat(BLOCKS));
    ((level * BLOCKS + at.y) * BLOCKS + at.x) as usize
}

pub(super) fn build(app: &mut App) {
    if WEBGL {
        return;
    }
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render
        .init_resource::<RequestedPages>()
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(ExtractSchedule, extract_pages)
        .add_systems(
            RenderGraph,
            fill_pages
                .in_set(RenderGraphSystems::Render)
                .before(camera_driver),
        );
}

fn init_pipeline(mut commands: Commands, assets: Res<AssetServer>, cache: Res<PipelineCache>) {
    let layout = BindGroupLayoutDescriptor::new(
        "crater_page_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer::<Fill>(false),
                storage_buffer_read_only::<Vec<IVec4>>(false),
                texture_storage_2d_array(
                    TextureFormat::Rgba16Float,
                    StorageTextureAccess::WriteOnly,
                ),
            ),
        ),
    );
    let id = cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("crater_page".into()),
        layout: vec![layout.clone()],
        shader: assets.load(SHADER),
        entry_point: Some("fill".into()),
        ..default()
    });
    commands.insert_resource(FillPipeline { layout, id });
}

/// The craters and the Sun of a page are those of the materials that show it.
fn extract_pages(
    views: Extract<Option<Res<CraterPageViews>>>,
    materials: Extract<Option<Res<Assets<ShaderMaterial>>>>,
    mut requested: ResMut<RequestedPages>,
) {
    requested.0.clear();
    let (Some(views), Some(materials)) = (&*views, &*materials) else {
        return;
    };
    for view in &views.0 {
        let fill = materials
            .iter()
            .filter(|(_, material)| material.crater_page.as_ref() == Some(&view.image))
            .find_map(|(_, material)| Fill::of(material));
        if let Some(fill) = fill {
            requested.0.push((view.clone(), fill));
        }
    }
}

fn fill_pages(
    requested: Res<RequestedPages>,
    pipeline: Option<Res<FillPipeline>>,
    pipelines: Res<PipelineCache>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut pages: Local<HashMap<AssetId<Image>, ((TextureId, ComputePipelineId), Page)>>,
    mut ctx: RenderContext,
) {
    pages.retain(|id, _| requested.0.iter().any(|(view, _)| view.image.id() == *id));
    let Some(pipeline) = pipeline else {
        return;
    };
    let Some(compute) = pipelines.get_compute_pipeline(pipeline.id) else {
        return;
    };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    for (view, fill) in &requested.0 {
        let Some(target) = images.get(&view.image) else {
            continue;
        };
        // An edited shader has a new pipeline and fills the page again.
        let id = (target.texture.id(), compute.id());
        let (made_with, page) = pages
            .entry(view.image.id())
            .or_insert_with(|| (id, Page::new(*fill)));
        if *made_with != id {
            (*made_with, *page) = (id, Page::new(*fill));
        }
        let block_texels = target.texture_descriptor.size.width / BLOCKS as u32;
        let budget =
            TEXELS_PER_FRAME / (block_texels * block_texels) / requested.0.len().max(1) as u32;
        let jobs = page.plan(
            view.eye,
            view.pixel_m,
            block_texels,
            *fill,
            budget.max(1) as usize,
        );
        if jobs.is_empty() {
            continue;
        }
        let count = jobs.len() as u32;
        let mut uniform = UniformBuffer::from(*fill);
        uniform.write_buffer(&device, &queue);
        let mut blocks = StorageBuffer::from(jobs);
        blocks.write_buffer(&device, &queue);
        let bind_group = device.create_bind_group(
            "crater_page_bindings",
            &pipelines.get_bind_group_layout(&pipeline.layout),
            &BindGroupEntries::sequential((&uniform, &blocks, &target.texture_view)),
        );
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor {
                label: Some("crater_page"),
                timestamp_writes: None,
            });
        let span = diagnostics.pass_span(&mut pass, "crater_page");
        pass.set_pipeline(compute);
        pass.set_bind_group(0, &bind_group, &[]);
        let groups = block_texels.div_ceil(WORKGROUP);
        pass.dispatch_workgroups(groups, groups, count);
        span.end(&mut pass);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: usize = 64;
    const EVERYTHING: usize = usize::MAX;
    const BLOCK_TEXELS: u32 = 128;

    fn ground(sun: Vec3) -> Fill {
        Fill {
            population: Vec4::new(1.0, 0.5, 2.0, 0.05),
            shape: Vec4::ONE,
            reach: Vec4::ONE,
            clear_a: Vec4::ZERO,
            clear_b: Vec4::ZERO,
            clear_rule: Vec4::ZERO,
            sun: sun.extend(1000.0),
        }
    }

    /// Fills until a plan is empty, and gives the number of frames.
    fn settle(page: &mut Page, eye: DVec2, fill: Fill) -> usize {
        (0..200)
            .find(|_| page.plan(eye, 0.001, BLOCK_TEXELS, fill, BUDGET).is_empty())
            .expect("a resting camera needs a limited number of blocks")
    }

    fn filled(jobs: &[Job]) -> usize {
        jobs.iter().filter(|job| job.w == 1).count()
    }

    #[test]
    fn a_page_is_filled_from_the_smallest_texels_and_then_rests() {
        let fill = ground(Vec3::Y);
        let mut page = Page::new(fill);
        let eye = DVec2::new(130.0, -47.0);
        let first = page.plan(eye, 0.001, BLOCK_TEXELS, fill, BUDGET);
        assert_eq!((first.len(), filled(&first)), (BUDGET, BUDGET));
        assert!(first.iter().all(|job| job.z == 0));
        assert_eq!(settle(&mut page, eye, fill), 31, "8 layers of 256 blocks");
        assert!(page.blocks.iter().all(Option::is_some));

        // From high up the small texels are not needed.
        let mut high = Page::new(fill);
        let jobs = high.plan(eye, 0.5, BLOCK_TEXELS, fill, EVERYTHING);
        assert_eq!(jobs.iter().map(|job| job.z).min(), Some(4));
    }

    #[test]
    fn a_moving_camera_adds_the_edge_and_a_cut_empties_the_rest_at_once() {
        let fill = ground(Vec3::Y);
        let mut page = Page::new(fill);
        settle(&mut page, DVec2::ZERO, fill);
        // Over half a block of the first layer to the east: one column enters.
        let east = DVec2::new(2.0, 0.0);
        let jobs = page.plan(east, 0.001, BLOCK_TEXELS, fill, BUDGET);
        assert_eq!((jobs.len(), filled(&jobs)), (16, 16));
        settle(&mut page, east, fill);

        let far = DVec2::new(50_000.0, 9_000.0);
        let jobs = page.plan(far, 0.001, BLOCK_TEXELS, fill, BUDGET);
        assert_eq!((jobs.len(), filled(&jobs)), (2048, BUDGET));
        let mut slots: Vec<_> = jobs
            .iter()
            .map(|job| slot(job.truncate().truncate(), job.z))
            .collect();
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), 2048, "each block is written once");
        assert_eq!(page.blocks.iter().flatten().count(), BUDGET);
    }

    #[test]
    fn a_new_sun_replaces_the_blocks_and_new_craters_empty_them() {
        let fill = ground(Vec3::Y);
        let mut page = Page::new(fill);
        settle(&mut page, DVec2::ZERO, fill);
        let step = |angle: f32| ground(Vec3::new(angle.sin(), angle.cos(), 0.0));
        let nearly = step(0.0005);
        assert!(
            page.plan(DVec2::ZERO, 0.001, BLOCK_TEXELS, nearly, BUDGET)
                .is_empty()
        );
        let moved = step(0.01);
        let jobs = page.plan(DVec2::ZERO, 0.001, BLOCK_TEXELS, moved, BUDGET);
        assert_eq!((jobs.len(), filled(&jobs)), (BUDGET, BUDGET));
        assert!(page.blocks.iter().all(Option::is_some));

        let mut denser = moved;
        denser.population.y = 0.9;
        let jobs = page.plan(DVec2::ZERO, 0.001, BLOCK_TEXELS, denser, BUDGET);
        assert_eq!((jobs.len(), filled(&jobs)), (2048, BUDGET));
    }
}
