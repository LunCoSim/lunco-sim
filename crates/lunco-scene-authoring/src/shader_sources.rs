//! The shader sources of live looks, and asynchronous preparation of live WESL
//! edits. Registered asset readers own dependency resolution; only the newest
//! edit for a live source may publish.

use bevy::{
    asset::LoadState,
    prelude::*,
    shader::Shader,
    tasks::{IoTaskPool, Task, futures_lite::future},
};
use lunco_assets_core::twin_source::TwinRoots;
use lunco_core::SceneResource;
use lunco_materials::{ParamSchema, ShaderLook};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

/// The shader sources the looks of this World name, kept loaded for the scene.
///
/// A parameter edit is checked against the parameters its shader declares. The
/// World that owns the edit may draw nothing, and then no material holds the
/// source.
#[derive(Resource, Default)]
pub struct LookShaders(HashMap<String, Result<Handle<Shader>, String>>);

impl SceneResource for LookShaders {
    fn clear_scene(&mut self) {
        self.0.clear();
    }
}

impl LookShaders {
    /// The parameters declared by the shader at `path`, or why they are not
    /// known. Unknown parameters are never inferred.
    pub fn schema(
        &self,
        path: &str,
        server: &AssetServer,
        shaders: &Assets<Shader>,
    ) -> Result<ParamSchema, String> {
        let handle = match self.0.get(path) {
            Some(Ok(handle)) => handle,
            Some(Err(error)) => return Err(error.clone()),
            None => return Err("the shader source is still loading".into()),
        };
        let Some(shader) = shaders.get(handle) else {
            return Err(match server.load_state(handle) {
                LoadState::Failed(_) => "the shader source could not be loaded".into(),
                _ => "the shader source is still loading".into(),
            });
        };
        let bevy::shader::Source::Wesl(source) = &shader.source else {
            return Err("the shader is not a WESL source".into());
        };
        ParamSchema::parse(source).ok_or_else(|| "the shader declares no parameters".into())
    }
}

/// Load the shader of each look when the look appears or names another shader.
pub fn hold_look_shaders(
    looks: Query<&ShaderLook, Changed<ShaderLook>>,
    server: Res<AssetServer>,
    mut held: ResMut<LookShaders>,
) {
    for look in &looks {
        if held.0.contains_key(&look.shader) {
            continue;
        }
        let handle = lunco_assets_core::asset_path::load_asset_path(&look.shader, None, None, None)
            .map(|path| server.load::<Shader>(path))
            .map_err(|error| format!("invalid shader address: {error}"));
        held.0.insert(look.shader.clone(), handle);
    }
}

struct PendingSource {
    handle: Handle<Shader>,
    mount: Option<(String, PathBuf)>,
    task: Task<Result<Shader, String>>,
}

#[derive(Resource, Default)]
pub struct PendingShaderSources(BTreeMap<String, PendingSource>);

impl PendingShaderSources {
    pub fn cancel(&mut self, paths: &[String]) {
        self.0.retain(|path, _| !paths.contains(path));
    }

    pub fn queue(
        &mut self,
        server: &AssetServer,
        roots: Option<&TwinRoots>,
        paths: &[String],
        source: &str,
    ) -> Result<(), String> {
        // Resolve every lease before enqueuing any edit.
        let admitted = paths
            .iter()
            .map(|path| {
                let mount = if let Some((authority, _)) = lunco_assets_core::parse_twin_uri(path) {
                    let root = roots
                        .ok_or("Twin asset registry is unavailable")?
                        .root_for(authority)
                        .map_err(|error| error.to_string())?
                        .ok_or_else(|| "Shader source Twin mount is retired".to_owned())?;
                    Some((authority.to_owned(), root))
                } else {
                    None
                };
                let load_path =
                    lunco_assets_core::asset_path::load_asset_path(path, None, None, None)
                        .map_err(|error| error.to_string())?;
                Ok((path.clone(), mount, load_path))
            })
            .collect::<Result<Vec<_>, String>>()?;
        for (path, mount, load_path) in admitted {
            let handle = server.load::<Shader>(load_path);
            let pending_handle = handle.clone();
            let server = server.clone();
            let source = source.to_owned();
            let shader_path = path.clone();
            let task = IoTaskPool::get().spawn(async move {
                // Finish the native file load before publishing an edit so an
                // older load cannot overwrite the new source afterwards.
                server
                    .wait_for_asset(&pending_handle)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(Shader::from_wesl_with_dependencies(source, shader_path, &server).await)
            });
            // Dropping the superseded task cancels its publication.
            self.0.insert(
                path,
                PendingSource {
                    handle,
                    mount,
                    task,
                },
            );
        }
        Ok(())
    }
}

pub fn publish_shader_sources(
    mut pending: ResMut<PendingShaderSources>,
    roots: Option<Res<TwinRoots>>,
    mut shaders: ResMut<Assets<Shader>>,
) {
    pending.0.retain(|path, pending| {
        if let Some((authority, root)) = &pending.mount {
            match roots.as_deref().map(|roots| roots.root_for(authority)) {
                Some(Ok(Some(current))) if &current == root => {}
                Some(Err(error)) => {
                    warn!("SET_SHADER_SOURCE: Twin source registry unavailable: {error}");
                    return false;
                }
                _ => return false,
            }
        }
        let Some(result) = future::block_on(future::poll_once(&mut pending.task)) else {
            return true;
        };
        let label = lunco_assets_core::asset_path::display_source_path(path, roots.as_deref());
        match result {
            Ok(mut shader) => {
                let Some(current) = shaders.get(pending.handle.id()) else {
                    warn!(
                        "SET_SHADER_SOURCE: {label}: source asset was retired during preparation"
                    );
                    return false;
                };
                shader.shader_defs = current.shader_defs.clone();
                shader.validate_shader = current.validate_shader.clone();
                if let Err(error) = shaders.insert(pending.handle.id(), shader) {
                    warn!("SET_SHADER_SOURCE: {label}: {error}");
                }
            }
            Err(error) => {
                let error = match roots.as_deref() {
                    Some(roots) => match roots.stable_source_text(&error) {
                        Ok(error) => error,
                        Err(error) => {
                            format!("Shader diagnostic source identity is unavailable: {error}")
                        }
                    },
                    None => lunco_assets_core::twin_source::redact_opaque_twin_authorities(&error),
                };
                warn!("SET_SHADER_SOURCE: {label}: preparation failed: {error}");
            }
        }
        false
    });
}

pub fn retire_shader_sources(
    closed: On<lunco_workspace::TwinClosed>,
    mut pending: ResMut<PendingShaderSources>,
) {
    pending.0.retain(|_, pending| {
        pending
            .mount
            .as_ref()
            .is_none_or(|(_, root)| root != &closed.root)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::{
        AssetApp, AssetMetaCheck, AssetPlugin,
        io::{
            AssetSourceBuilder,
            memory::{Dir, MemoryAssetReader},
        },
    };
    use std::{
        path::Path,
        time::{Duration, Instant},
    };

    #[test]
    fn asynchronous_source_publication_keeps_latest_dependencies_and_honors_cancellation() {
        let directory = Dir::default();
        directory.insert_asset(Path::new("root.wesl"), b"fn original() {}".as_slice());
        directory.insert_asset(
            Path::new("helper.wesl"),
            b"fn value() -> f32 { return 0.5; }".as_slice(),
        );
        let mut app = App::new();
        app.register_asset_source(
            "lunco",
            AssetSourceBuilder::new(move || {
                Box::new(MemoryAssetReader {
                    root: directory.clone(),
                })
            }),
        );
        app.add_plugins((
            bevy::app::TaskPoolPlugin::default(),
            AssetPlugin {
                meta_check: AssetMetaCheck::Never,
                ..default()
            },
        ));
        app.init_asset::<Shader>()
            .init_asset_loader::<bevy::shader::ShaderLoader>();
        app.init_resource::<PendingShaderSources>()
            .add_systems(Update, publish_shader_sources);
        app.finish();
        app.cleanup();
        let server = app.world().resource::<AssetServer>().clone();
        let handle = server.load::<Shader>("lunco://root.wesl");
        let paths = vec!["lunco://root.wesl".to_owned()];
        let latest = "import super::helper::value; fn latest() -> f32 { return value(); }";
        let pending = &mut *app.world_mut().resource_mut::<PendingShaderSources>();
        pending
            .queue(&server, None, &paths, "fn superseded() {}")
            .unwrap();
        pending.queue(&server, None, &paths, latest).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            if app.world().resource::<PendingShaderSources>().0.is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "source preparation did not settle"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let shader = app
            .world()
            .resource::<Assets<Shader>>()
            .get(&handle)
            .unwrap();
        assert_eq!(shader.source.as_str(), latest);
        assert_eq!(shader.file_dependencies.len(), 1);
        let mut pending = app.world_mut().resource_mut::<PendingShaderSources>();
        pending
            .queue(&server, None, &paths, "fn cancelled() {}")
            .unwrap();
        pending.cancel(&paths);
        assert!(
            pending
                .queue(
                    &server,
                    None,
                    &["twin://retired/root.wesl".to_owned()],
                    latest
                )
                .is_err()
        );
        drop(pending);
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<Shader>>()
                .get(&handle)
                .unwrap()
                .source
                .as_str(),
            latest
        );
    }
}
