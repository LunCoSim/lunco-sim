//! Evaluates the costly part of a volume once for each change of its parameters.
//!
//! A marched volume asks for its medium at many points of every ray. A volume
//! shader that declares a grid (`//!@grid 160 48 160`, [`volume_grid_size`])
//! has beside `light_along` the function
//!
//! ```wgsl
//! fn grid_point(at: vec3<f32>, m: Material) -> vec4<f32>
//! ```
//!
//! `at` goes from 0 to 1 along each axis, and the shader alone says which place of
//! its medium that is. A compute pass before the cameras stores the function at
//! every texel, and `light_along` reads the texture at binding
//! [`GRID_BINDING`] with the clamped linear sampler at 11. The work follows the
//! parameters and not the pixels: a picture without new parameters computes nothing,
//! and neither does a volume that no camera sees.
//!
//! A page has no compute shaders. `WEBGL2` leaves the texture out there, and the
//! shader evaluates its medium at each point.

use crate::shader_look::ShaderSourceCache;
use crate::shader_material::{ShaderMaterial, WEBGL, wesl_source};
use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::VisibilitySystems;
use bevy::core_pipeline::schedule::camera_driver;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{texture_storage_3d, uniform_buffer};
use bevy::render::render_resource::*;
use bevy::render::renderer::{
    RenderContext, RenderDevice, RenderGraph, RenderGraphSystems, RenderQueue,
};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, RenderApp};
use bevy::shader::ShaderDefVal;
use lunco_materials::dyn_params::BLOCK_VEC4S;
use lunco_materials::volume_grid_size;

/// Where `light_along` finds its grid in the group of the material.
pub(crate) const GRID_BINDING: u32 = 29;
const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Side of a workgroup, as in the text of [`grid_shader`].
const WORKGROUP: u32 = 4;

type Parameters = [Vec4; BLOCK_VEC4S];

/// The compute shader of each volume shader with a grid.
#[derive(Resource, Default)]
struct GridShaders(HashMap<AssetId<Shader>, Option<GridShader>>);

struct GridShader {
    compute: Handle<Shader>,
    size: UVec3,
}

/// The grids of the materials in use, with the parameters they shall hold.
#[derive(Resource, Clone, Default)]
struct WantedGrids(Vec<WantedGrid>);

#[derive(Clone)]
struct WantedGrid {
    target: Handle<Image>,
    compute: Handle<Shader>,
    parameters: Parameters,
}

/// What a texture holds. A new device, a changed shader and new parameters each
/// make it another one.
#[derive(PartialEq)]
struct Contents {
    texture: TextureId,
    pipeline: ComputePipelineId,
    parameters: Parameters,
}

#[derive(Resource, Default)]
struct GridPipelines {
    layout: Option<BindGroupLayoutDescriptor>,
    by_shader: HashMap<AssetId<Shader>, CachedComputePipelineId>,
    contents: HashMap<AssetId<Image>, Contents>,
}

pub(super) fn build(app: &mut App) {
    if WEBGL {
        return;
    }
    app.init_resource::<GridShaders>()
        .init_resource::<WantedGrids>()
        .add_systems(
            PostUpdate,
            (
                (follow_shaders, give_grids)
                    .chain()
                    .before(bevy::asset::AssetEventSystems),
                list_grids.after(VisibilitySystems::CheckVisibility),
            ),
        );
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render
        .init_resource::<GridPipelines>()
        .init_resource::<WantedGrids>()
        .add_systems(ExtractSchedule, extract_grids)
        .add_systems(
            RenderGraph,
            fill_grids
                .in_set(RenderGraphSystems::Render)
                .before(camera_driver),
        );
}

pub(crate) fn grid_path(shader: &Shader) -> Option<String> {
    Some(format!("{}-grid.wesl", shader.path.strip_suffix(".wesl")?))
}

/// What the compute shader of a grid is compiled with. The material's own block is
/// named in the text and not used.
pub(crate) fn grid_definitions() -> Vec<ShaderDefVal> {
    vec![ShaderDefVal::UInt(
        "MATERIAL_BIND_GROUP".into(),
        bevy::pbr::MATERIAL_BIND_GROUP_INDEX as u32,
    )]
}

/// The compute shader that fills the grid of a volume shader, and the size of the
/// grid, if the shader declares one. Like the fragment stage it is the shader's own
/// text with one function after it.
pub(crate) fn grid_shader(shader: &Shader) -> Option<(Shader, UVec3)> {
    let source = wesl_source(shader)?;
    let size = volume_grid_size(source)?;
    let text = format!(
        "{source}
@group(0) @binding(0) var<uniform> volume_grid_parameters: Material;
@group(0) @binding(1) var volume_grid_texels: texture_storage_3d<rgba16float, write>;

@compute @workgroup_size({WORKGROUP}, {WORKGROUP}, {WORKGROUP})
fn fill_volume_grid(@builtin(global_invocation_id) texel: vec3<u32>) {{
    let size = textureDimensions(volume_grid_texels);
    if any(texel >= size) {{ return; }}
    let at = (vec3<f32>(texel) + 0.5)/vec3<f32>(size);
    textureStore(volume_grid_texels, texel, grid_point(at, volume_grid_parameters));
}}
"
    );
    Some((Shader::from_wesl(text, grid_path(shader)?), size.into()))
}

/// Forget the compute shader of a shader whose text changed.
fn follow_shaders(mut events: MessageReader<AssetEvent<Shader>>, mut known: ResMut<GridShaders>) {
    for event in events.read() {
        if let AssetEvent::Modified { id }
        | AssetEvent::Removed { id }
        | AssetEvent::Unused { id } = event
        {
            known.0.remove(id);
        }
    }
}

/// Give each material whose shader declares a grid a texture for it.
fn give_grids(
    mut known: ResMut<GridShaders>,
    shaders: Option<ResMut<Assets<Shader>>>,
    materials: Option<ResMut<Assets<ShaderMaterial>>>,
    images: Option<ResMut<Assets<Image>>>,
    mut sources: ResMut<ShaderSourceCache>,
) {
    let (Some(mut shaders), Some(mut materials), Some(mut images)) = (shaders, materials, images)
    else {
        return;
    };
    let mut wrong = Vec::new();
    for (id, material) in materials.iter() {
        if material.volume_stage.is_none() {
            continue;
        }
        let shader = material.shader.id();
        if !known.0.contains_key(&shader) {
            let Some(source) = shaders.get(shader) else {
                continue;
            };
            let grid = grid_shader(source).map(|(compute, size)| {
                let compute = shaders.add(compute);
                sources.volume_stages.add_grid(compute.id(), shader);
                GridShader { compute, size }
            });
            known.0.insert(shader, grid);
        }
        let size = known
            .0
            .get(&shader)
            .and_then(Option::as_ref)
            .map(|grid| grid.size);
        let given = material
            .volume_grid
            .as_ref()
            .and_then(|image| images.get(image))
            .map(grid_size);
        if given != size {
            wrong.push((id, size));
        }
    }
    for (id, size) in wrong {
        let grid = size.map(|size| images.add(grid_image(size)));
        if let Some(mut material) = materials.get_mut(id) {
            material.volume_grid = grid;
        }
    }
}

/// List the grids of the volumes that a camera sees.
fn list_grids(
    drawn: Query<(&MeshMaterial3d<ShaderMaterial>, &ViewVisibility)>,
    known: Res<GridShaders>,
    materials: Option<Res<Assets<ShaderMaterial>>>,
    mut wanted: ResMut<WantedGrids>,
) {
    if wanted.0.is_empty() && known.0.values().all(Option::is_none) {
        return;
    }
    wanted.0.clear();
    let Some(materials) = materials else {
        return;
    };
    for (material, visibility) in &drawn {
        if !visibility.get() {
            continue;
        }
        let Some(material) = materials.get(material) else {
            continue;
        };
        let (Some(target), Some(Some(grid))) =
            (&material.volume_grid, known.0.get(&material.shader.id()))
        else {
            continue;
        };
        if wanted.0.iter().all(|other| other.target != *target) {
            wanted.0.push(WantedGrid {
                target: target.clone(),
                compute: grid.compute.clone(),
                parameters: material.raw,
            });
        }
    }
}

fn grid_size(image: &Image) -> UVec3 {
    let size = image.texture_descriptor.size;
    UVec3::new(size.width, size.height, size.depth_or_array_layers)
}

fn grid_image(size: UVec3) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: size.x,
            height: size.y,
            depth_or_array_layers: size.z,
        },
        TextureDimension::D3,
        FORMAT,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.usage |= TextureUsages::STORAGE_BINDING;
    image
}

fn extract_grids(main: Extract<Res<WantedGrids>>, mut wanted: ResMut<WantedGrids>) {
    wanted.0.clone_from(&main.0);
}

fn fill_grids(
    wanted: Res<WantedGrids>,
    mut pipelines: ResMut<GridPipelines>,
    cache: Res<PipelineCache>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut ctx: RenderContext,
) {
    let GridPipelines {
        layout,
        by_shader,
        contents,
    } = &mut *pipelines;
    if !contents.is_empty() {
        contents.retain(|target, _| wanted.0.iter().any(|grid| grid.target.id() == *target));
    }
    if wanted.0.is_empty() {
        return;
    }
    let layout = layout.get_or_insert_with(|| {
        BindGroupLayoutDescriptor::new(
            "volume_grid_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::COMPUTE,
                (
                    uniform_buffer::<Parameters>(false),
                    texture_storage_3d(FORMAT, StorageTextureAccess::WriteOnly),
                ),
            ),
        )
    });
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    for grid in &wanted.0 {
        let id = *by_shader.entry(grid.compute.id()).or_insert_with(|| {
            cache.queue_compute_pipeline(ComputePipelineDescriptor {
                label: Some("volume_grid".into()),
                layout: vec![layout.clone()],
                shader: grid.compute.clone(),
                shader_defs: grid_definitions(),
                entry_point: Some("fill_volume_grid".into()),
                ..default()
            })
        });
        let (Some(pipeline), Some(target)) =
            (cache.get_compute_pipeline(id), images.get(&grid.target))
        else {
            continue;
        };
        let now = Contents {
            texture: target.texture.id(),
            pipeline: pipeline.id(),
            parameters: grid.parameters,
        };
        if contents.get(&grid.target.id()) == Some(&now) {
            continue;
        }
        let mut parameters = UniformBuffer::from(grid.parameters);
        parameters.write_buffer(&device, &queue);
        let bind_group = device.create_bind_group(
            "volume_grid_bindings",
            &cache.get_bind_group_layout(layout),
            &BindGroupEntries::sequential((&parameters, &target.texture_view)),
        );
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor {
                label: Some("volume_grid"),
                timestamp_writes: None,
            });
        let span = diagnostics.pass_span(&mut pass, "volume_grid");
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        let size = target.texture_descriptor.size;
        pass.dispatch_workgroups(
            size.width.div_ceil(WORKGROUP),
            size.height.div_ceil(WORKGROUP),
            size.depth_or_array_layers.div_ceil(WORKGROUP),
        );
        span.end(&mut pass);
        drop(pass);
        contents.insert(grid.target.id(), now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_compile::ShaderLibrary;
    use crate::volume_stage::compile_stage;

    const FOG: &str = "//!@grid 16 8 32
struct Material { level: f32 }
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> mat: Material;
@group(constants::MATERIAL_BIND_GROUP) @binding(29) var grid: texture_3d<f32>;
fn grid_point(at: vec3<f32>, m: Material) -> vec4<f32> { return vec4<f32>(at*m.level, 1.0); }
fn light_along(ray: f32) -> f32 { return mat.level*textureLoad(grid, vec3<i32>(0), 0).x*ray; }
";

    fn compile(text: String) -> Result<UVec3, String> {
        let mut assets = Assets::<Shader>::default();
        let shader = Shader::from_wesl(text, "twin://night-landing/fog.wesl");
        let (grid, size) = grid_shader(&shader).ok_or("no grid")?;
        let id = assets.add(grid.clone()).id();
        let library = ShaderLibrary::new([(id, grid)]);
        compile_stage(&library, id, &grid_definitions(), &shader)
            .map(|()| size)
            .map_err(|error| error.to_string())
    }

    #[test]
    fn the_grid_of_a_shader_is_filled_by_its_own_function() {
        assert_eq!(compile(FOG.into()), Ok(UVec3::new(16, 8, 32)));
    }

    #[test]
    fn a_shader_without_a_usable_size_has_no_grid() {
        for size in [
            "",
            "//!@grid 16 8",
            "//!@grid 16 0 32",
            "//!@grid 16 8 5000",
        ] {
            let text = FOG.replace("//!@grid 16 8 32", size);
            assert_eq!(compile(text), Err("no grid".into()), "{size}");
        }
    }

    #[test]
    fn an_error_names_the_line_of_the_authored_shader() {
        let error = compile(FOG.replace("at*m.level", "at*m.depth")).unwrap_err();
        assert!(
            error.starts_with("twin://night-landing/fog.wesl:5: "),
            "{error}"
        );
    }
}
