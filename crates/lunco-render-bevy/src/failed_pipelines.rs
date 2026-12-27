//! Explains render pipelines that Bevy could not compile.
//!
//! Bevy keeps a failed pipeline as an error state and leaves its objects out
//! of the frame. The render world lists the shaders of those pipelines; the
//! main world compiles them again with [`ShaderLibrary`], which names the file
//! and line, and rejects the looks that use them.

use crate::shader_compile::ShaderLibrary;
use crate::shader_look::ShaderSourceCache;
use crate::volume_stage::compile_stage;
use bevy::asset::{AssetId, LoadState};
use bevy::material::descriptor::PipelineDescriptor;
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::render::render_resource::{CachedPipelineState, PipelineCache};
use bevy::render::{MainWorld, Render, RenderApp, RenderSystems};
use bevy::shader::{Shader, ShaderCacheError, ShaderDefVal};

/// Frames without a shader change before a failure is judged. The render world
/// runs behind the main world and first reports the state of the old source.
const SETTLED_FRAMES: u32 = 3;

#[derive(Clone, PartialEq)]
struct FailedPipeline {
    stages: Vec<(AssetId<Shader>, Vec<ShaderDefVal>)>,
    error: String,
}

#[derive(Resource, Default)]
pub(crate) struct FailedPipelines(Vec<FailedPipeline>);

pub(crate) fn build(app: &mut App) {
    app.init_resource::<FailedPipelines>();
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        render_app
            .init_resource::<FailedPipelines>()
            .add_systems(ExtractSchedule, publish_failed_pipelines)
            .add_systems(
                Render,
                collect_failed_pipelines.in_set(RenderSystems::Cleanup),
            );
    }
}

/// The cache has no event for a state change, and a pipeline can fail within
/// the frame that queued it, so this looks at every state.
fn collect_failed_pipelines(cache: Res<PipelineCache>, mut failed: ResMut<FailedPipelines>) {
    failed.0 = cache
        .pipelines()
        .filter_map(|pipeline| {
            let CachedPipelineState::Err(error) = &pipeline.state else {
                return None;
            };
            let mut stages = Vec::new();
            match &pipeline.descriptor {
                PipelineDescriptor::RenderPipelineDescriptor(descriptor) => {
                    let vertex = &descriptor.vertex;
                    stages.push((vertex.shader.id(), vertex.shader_defs.clone()));
                    if let Some(fragment) = &descriptor.fragment {
                        stages.push((fragment.shader.id(), fragment.shader_defs.clone()));
                    }
                }
                PipelineDescriptor::ComputePipelineDescriptor(descriptor) => {
                    stages.push((descriptor.shader.id(), descriptor.shader_defs.clone()));
                }
                PipelineDescriptor::MeshPipelineDescriptor(_) => return None,
            }
            Some(FailedPipeline {
                stages,
                error: match error {
                    ShaderCacheError::CreateShaderModule(text)
                    | ShaderCacheError::ProcessShaderError(text) => text.clone(),
                    error => error.to_string(),
                },
            })
        })
        .collect();
}

fn publish_failed_pipelines(mut main: ResMut<MainWorld>, failed: Res<FailedPipelines>) {
    if let Some(mut published) = main.get_resource_mut::<FailedPipelines>()
        && published.0 != failed.0
    {
        published.0.clone_from(&failed.0);
    }
}

/// Name the cause of every new failure and hand it to the look owner.
pub(crate) fn explain_failed_pipelines(
    failed: Option<Res<FailedPipelines>>,
    shaders: Option<Res<Assets<Shader>>>,
    asset_server: Res<AssetServer>,
    mut events: MessageReader<AssetEvent<Shader>>,
    mut settled: Local<u32>,
    mut sources: ResMut<ShaderSourceCache>,
) {
    *settled = if events.read().next().is_some() {
        0
    } else {
        settled.saturating_add(1)
    };
    let (Some(failed), Some(shaders)) = (failed, shaders) else {
        return;
    };
    if *settled < SETTLED_FRAMES {
        return;
    }
    let mut library = None;
    for pipeline in &failed.0 {
        // A shader or an import that still loads is not an error yet.
        let open = pipeline.stages.iter().any(|(id, _)| {
            let id = sources.volume_stages.shader_of(*id).unwrap_or(*id);
            sources.compile_failed(id)
                || asset_server
                    .get_recursive_dependency_load_state(id)
                    .is_some_and(|state| state.is_loading())
        });
        if open {
            continue;
        }
        let library = library.get_or_insert_with(|| {
            ShaderLibrary::new(shaders.iter().map(|(id, shader)| (id, shader.clone())))
        });
        let mut explained = false;
        for (id, definitions) in &pipeline.stages {
            let volume = sources
                .volume_stages
                .shader_of(*id)
                .and_then(|shader| shaders.get(shader));
            let compiled = match (asset_server.get_load_state(*id), volume) {
                (Some(LoadState::Failed(error)), _) => Err(error.to_string()),
                (_, Some(volume)) => compile_stage(library, *id, definitions, volume)
                    .map_err(|error| error.to_string()),
                (_, None) => library
                    .compile(*id, definitions)
                    .map_err(|error| error.to_string()),
            };
            let Err(detail) = compiled else {
                continue;
            };
            explained = true;
            reject(&mut sources, library, *id, detail);
        }
        // The driver refused what Naga accepts: pass on its own words. The
        // last stage is the authored one; Bevy's vertex stage is its default.
        if !explained && let Some((id, _)) = pipeline.stages.last() {
            reject(&mut sources, library, *id, pipeline.error.clone());
        }
    }
}

fn reject(
    sources: &mut ShaderSourceCache,
    library: &ShaderLibrary,
    id: AssetId<Shader>,
    detail: String,
) {
    let modules: HashSet<_> = library.closure(id);
    // The looks know a volume's stage by the shader it was made from.
    let id = sources.volume_stages.shader_of(id).unwrap_or(id);
    sources.fail_compile(id, detail, modules);
}
