//! The fragment stage of volume shaders.
//!
//! A shader on `outputs:volume` declares `light_along` and returns physical
//! light (`lunco://shaders/volume.wesl`). Its pipeline runs the shader's own text
//! with one fragment after it, which is the same for every volume. That
//! fragment makes the ray and turns the light into the picture through
//! `lunco://shaders/volume_stage.wesl`: scene depth, exposure and the air before
//! the volume have this one place.
//!
//! The text is not imported, because the name of an import has only letters,
//! digits and `_`, and the folder of a Twin may have others.

use crate::shader_compile::{ShaderCompileError, ShaderLibrary};
use crate::shader_look::ShaderSourceCache;
use crate::shader_material::wesl_source;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::shader::{Shader, ShaderDefVal};
use lunco_materials::{ShaderStage, VOLUME_FUNCTION};

/// The functions that the fragment calls.
pub(crate) const VOLUME_STAGE_SHADER: &str = "lunco://shaders/volume_stage.wesl";

fn stage_path(shader: &Shader) -> Option<String> {
    Some(format!("{}-stage.wesl", shader.path.strip_suffix(".wesl")?))
}

/// The stage of one volume shader. It is beside the shader, so `super::` in the
/// text means the same, and the lines of the shader keep their numbers.
pub(crate) fn volume_stage(shader: &Shader) -> Option<Shader> {
    let source = wesl_source(shader)?;
    let text = format!(
        "import lunco::shaders::volume_stage; import bevy_pbr::render::forward_io::VertexOutput as VolumeVertex; {source}
@fragment
fn fragment(
    input: VolumeVertex,
    @if(MULTISAMPLED) @builtin(sample_mask) coverage: u32,
) -> @location(0) vec4<f32> {{
    // Without the scene's depth the volume would cover what stands in front of it.
    // WebGL has no depth to read, and there the depth test hides it.
    @if(!DEPTH_PREPASS && !WEBGL2) return vec4<f32>(0.0);
    @if((DEPTH_PREPASS || WEBGL2) && !MULTISAMPLED) let coverage = 1u;
    @if(DEPTH_PREPASS || WEBGL2) let ray = volume_stage::volume_ray(input, coverage);
    @if(DEPTH_PREPASS || WEBGL2) return volume_stage::volume_picture(ray, {VOLUME_FUNCTION}(ray));
}}
"
    );
    Some(Shader::from_wesl(text, stage_path(shader)?))
}

/// Compile a stage, or the compute shader of a grid. An error names the shader that its author wrote.
pub(crate) fn compile_stage(
    library: &ShaderLibrary,
    stage: AssetId<Shader>,
    definitions: &[ShaderDefVal],
    shader: &Shader,
) -> Result<(), ShaderCompileError> {
    library.compile(stage, definitions).map_err(|error| {
        let own = [stage_path(shader), crate::volume_grid::grid_path(shader)];
        if !own.contains(&Some(error.file.clone())) {
            return error;
        }
        let lines = shader.source.as_str().lines().count();
        ShaderCompileError {
            file: shader.path.clone(),
            line: error.line.filter(|line| *line <= lines),
            reason: error.reason,
        }
    })
}

/// The stages of the volume shaders in use, by the shader's asset.
#[derive(Default)]
pub(crate) struct VolumeStages {
    stages: HashMap<AssetId<Shader>, Handle<Shader>>,
    /// Shaders whose stage has no text yet or an old one.
    stale: HashSet<AssetId<Shader>>,
    /// The shader that each compute shader of a grid was made from.
    grids: HashMap<AssetId<Shader>, AssetId<Shader>>,
}

impl VolumeStages {
    /// The stage of a shader. Its text follows when the shader has loaded.
    pub(crate) fn stage(
        &mut self,
        shader: AssetId<Shader>,
        shaders: &Assets<Shader>,
    ) -> Handle<Shader> {
        self.stages
            .entry(shader)
            .or_insert_with(|| {
                self.stale.insert(shader);
                shaders.reserve_handle()
            })
            .clone()
    }

    pub(crate) fn add_grid(&mut self, grid: AssetId<Shader>, shader: AssetId<Shader>) {
        self.grids.retain(|_, of| *of != shader);
        self.grids.insert(grid, shader);
    }

    /// The shader that a stage or the compute shader of a grid was made from.
    pub(crate) fn shader_of(&self, stage: AssetId<Shader>) -> Option<AssetId<Shader>> {
        self.stages
            .iter()
            .find_map(|(shader, handle)| (handle.id() == stage).then_some(*shader))
            .or_else(|| self.grids.get(&stage).copied())
    }
}

/// Write the stages of new and changed volume shaders.
pub(crate) fn write_volume_stages(
    mut events: MessageReader<AssetEvent<Shader>>,
    shaders: Option<ResMut<Assets<Shader>>>,
    asset_server: Res<AssetServer>,
    mut sources: ResMut<ShaderSourceCache>,
) {
    for event in events.read() {
        match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                if sources.volume_stages.stages.contains_key(id) {
                    sources.volume_stages.stale.insert(*id);
                }
            }
            AssetEvent::Unused { id } => {
                sources.volume_stages.stages.remove(id);
                sources.volume_stages.stale.remove(id);
            }
            AssetEvent::Removed { .. } | AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }
    if sources.volume_stages.stale.is_empty() {
        return;
    }
    let Some(mut shaders) = shaders else {
        return;
    };
    for id in std::mem::take(&mut sources.volume_stages.stale) {
        let Some(shader) = shaders.get(id) else {
            // Its load has an event.
            continue;
        };
        // The owner of the looks refuses a shader that is no volume.
        let refused = wesl_source(shader)
            .is_none_or(|source| sources.failure(id, ShaderStage::Volume, source).is_some());
        if refused {
            continue;
        }
        let Some(mut stage) = volume_stage(shader) else {
            continue;
        };
        stage
            .file_dependencies
            .push(asset_server.load(VOLUME_STAGE_SHADER));
        let Some(target) = sources.volume_stages.stages.get(&id).map(Handle::id) else {
            continue;
        };
        if let Err(error) = shaders.insert(target, stage) {
            error!("[shader-render] the stage of a volume shader was not stored: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOG: &str = "//! A test.
import lunco::shaders::volume::Light;
struct Material { level: f32 }
@group(0) @binding(0) var<uniform> mat: Material;
fn light_along(ray: f32) -> Light {
    return Light(mat.level * ray);
}
";

    /// Compile the stage of a shader with stubs for the engine's modules.
    fn compile(volume: String) -> Result<(), String> {
        let mut assets = Assets::<Shader>::default();
        // Not a name that an import can have.
        let shader = Shader::from_wesl(volume, "twin://night-landing/fog.wesl");
        let stage = volume_stage(&shader).unwrap();
        let id = assets.add(stage.clone()).id();
        let mut library = ShaderLibrary::new([(id, stage)]);
        for (path, source) in [
            (
                VOLUME_STAGE_SHADER,
                "import super::volume::Light;
import bevy_pbr::render::forward_io::VertexOutput;
fn volume_ray(input: VertexOutput, coverage: u32) -> f32 { return input.depth; }
fn volume_picture(ray: f32, light: Light) -> vec4<f32> { return vec4<f32>(light.level); }",
            ),
            ("lunco://shaders/volume.wesl", "struct Light { level: f32 }"),
            (
                "embedded://bevy_pbr/render/forward_io.wesl",
                "struct VertexOutput { @location(0) depth: f32 }",
            ),
        ] {
            let module = Shader::from_wesl(source, path);
            library.insert(assets.add(module.clone()).id(), module);
        }
        let definitions: [ShaderDefVal; 2] = ["DEPTH_PREPASS".into(), "MULTISAMPLED".into()];
        compile_stage(&library, id, &definitions, &shader).map_err(|error| error.to_string())
    }

    #[test]
    fn the_stage_calls_the_function_of_its_shader() {
        assert_eq!(compile(FOG.into()), Ok(()));
    }

    #[test]
    fn an_error_names_the_line_of_the_authored_shader() {
        let error = compile(FOG.replace("mat.level", "mat.depth")).unwrap_err();
        assert!(
            error.starts_with("twin://night-landing/fog.wesl:6: "),
            "{error}"
        );
        let error = compile(FOG.replace("(ray: f32)", "(ray: f32, more: f32)")).unwrap_err();
        assert!(
            error.starts_with("twin://night-landing/fog.wesl: "),
            "{error}"
        );
    }
}
