//! The declared documents of a scene that this client received from a host.
//!
//! A joined client mounts the host's files but opens no Twin of its own, so
//! nothing reads that Twin's `twin.toml`. This module reads it and the JSON
//! documents it declares, once for each mounted scene, and publishes them as one
//! snapshot. Only files that the host's manifest names are read.

use std::collections::HashSet;

use bevy::prelude::*;
use lunco_core_session::{ReplicatedSceneMounted, ReplicationOwner, ReplicationOwnerRetired};
use lunco_twin::{
    DocumentDeclarations, DocumentRole, MANIFEST_FILENAME, TwinManifest, document_part_paths,
};
use lunco_workspace::ReplicatedSceneOwner;

use crate::text_asset::{JsonAssetPart, JsonAssetRecord, TextAsset};

/// The declared documents of the joined scene are ready. They are empty when
/// the scene has gone.
#[derive(Event, Clone, Debug, Default)]
pub struct SceneDocumentsChanged {
    /// Read root that qualifies the files the documents name.
    pub asset_root_uri: String,
    /// Every document the host's Twin declares, at most one per role.
    pub documents: Vec<JsonAssetRecord>,
}

impl SceneDocumentsChanged {
    /// The document declared for `role`, if the host's Twin declares one.
    pub fn document(&self, role: DocumentRole) -> Option<&JsonAssetRecord> {
        self.documents.iter().find(|record| record.role == role)
    }
}

/// The scene whose documents are being read.
#[derive(Resource, Default)]
pub(crate) struct SceneDocuments(Option<Reading>);

struct Reading {
    scene: ReplicatedSceneOwner,
    asset_root_uri: String,
    /// Files of the host's Twin, relative to its folder.
    files: HashSet<String>,
    manifest: Handle<TextAsset>,
    documents: Option<Vec<Document>>,
}

struct Document {
    role: DocumentRole,
    declared: String,
    asset_uri: String,
    text: Handle<TextAsset>,
    parts: Option<Parts>,
}

type Parts = Result<Vec<(String, Handle<TextAsset>)>, String>;

fn load(server: &AssetServer, uri: &str) -> Result<Handle<TextAsset>, String> {
    lunco_assets_core::asset_path::load_asset_path(uri, None, None, None)
        .map(|path| server.load::<TextAsset>(path))
        .map_err(|error| format!("{uri}: {error}"))
}

/// The text or the read error of a file, or `None` while it loads.
fn settled(
    handle: &Handle<TextAsset>,
    server: &AssetServer,
    assets: &Assets<TextAsset>,
) -> Option<Result<String, String>> {
    if let Some(asset) = assets.get(handle) {
        return Some(Ok(asset.text.clone()));
    }
    match server.get_load_state(handle.id()) {
        Some(bevy::asset::LoadState::Failed(error)) => Some(Err(error.to_string())),
        _ => None,
    }
}

pub(crate) fn request_scene_documents(
    mounted: On<ReplicatedSceneMounted>,
    server: Option<Res<AssetServer>>,
    mut reading: ResMut<SceneDocuments>,
    mut commands: Commands,
) {
    reading.0 = None;
    let files: HashSet<String> = mounted
        .files
        .iter()
        .filter_map(|file| file.strip_prefix(mounted.twin_prefix.as_str()))
        .map(str::to_owned)
        .collect();
    let asset_root_uri =
        lunco_assets_core::twin_uri(&mounted.scene.authority, &mounted.twin_prefix);
    let manifest = server
        .filter(|_| files.contains(MANIFEST_FILENAME))
        .map(|server| load(&server, &format!("{asset_root_uri}{MANIFEST_FILENAME}")));
    match manifest {
        Some(Ok(manifest)) => {
            reading.0 = Some(Reading {
                scene: mounted.scene.clone(),
                asset_root_uri,
                files,
                manifest,
                documents: None,
            });
        }
        // Nothing of the scene before it may stay.
        None => commands.trigger(SceneDocumentsChanged::default()),
        Some(Err(error)) => {
            warn!("[net] cannot read the Twin of the joined scene: {error}");
            commands.trigger(SceneDocumentsChanged::default());
        }
    }
}

pub(crate) fn retire_scene_documents(
    retired: On<ReplicationOwnerRetired>,
    mut reading: ResMut<SceneDocuments>,
    mut commands: Commands,
) {
    let ReplicationOwner::Twin { scene } = &retired.owner else {
        return;
    };
    if reading.0.as_ref().is_some_and(|now| now.scene == *scene) {
        reading.0 = None;
    }
    commands.trigger(SceneDocumentsChanged::default());
}

/// The documents that `text`, the `twin.toml` of the host, declares and sends.
fn declared_documents(
    text: &str,
    asset_root_uri: &str,
    files: &HashSet<String>,
    server: &AssetServer,
) -> Result<Vec<Document>, String> {
    let manifest = TwinManifest::parse(text).map_err(|error| error.to_string())?;
    let admitted = DocumentDeclarations::admit(MANIFEST_FILENAME, &manifest.documents, true);
    for problem in &admitted.problems {
        warn!("[net] joined scene: {problem}");
    }
    let mut documents = Vec::new();
    for document in admitted.documents {
        let declared = format!(
            "{MANIFEST_FILENAME} [documents] {} = \"{}\"",
            document.role, document.path
        );
        if !files.contains(&document.path) {
            warn!("[net] joined scene: {declared}: the host did not send this file");
            continue;
        }
        let asset_uri = format!("{asset_root_uri}{}", document.path);
        documents.push(Document {
            role: document.role,
            declared,
            text: load(server, &asset_uri)?,
            asset_uri,
            parts: None,
        });
    }
    Ok(documents)
}

pub(crate) fn read_scene_documents(
    mut reading: ResMut<SceneDocuments>,
    server: Option<Res<AssetServer>>,
    assets: Option<Res<Assets<TextAsset>>>,
    mut commands: Commands,
) {
    let (Some(server), Some(assets)) = (server, assets) else {
        return;
    };
    let Some(now) = reading.bypass_change_detection().0.as_mut() else {
        return;
    };
    if now.documents.is_none() {
        let Some(text) = settled(&now.manifest, &server, &assets) else {
            return;
        };
        let declared = text
            .and_then(|text| declared_documents(&text, &now.asset_root_uri, &now.files, &server));
        now.documents = Some(declared.unwrap_or_else(|error| {
            warn!("[net] joined scene: {MANIFEST_FILENAME}: {error}");
            Vec::new()
        }));
    }
    let documents = now.documents.get_or_insert_default();
    for document in documents.iter_mut().filter(|d| d.parts.is_none()) {
        document.parts = settled(&document.text, &server, &assets).map(|text| match text {
            Ok(text) if document.role.has_parts() => {
                document_part_paths(&document.asset_uri, &text).and_then(|paths| {
                    paths
                        .into_iter()
                        .map(|uri| load(&server, &uri).map(|handle| (uri, handle)))
                        .collect()
                })
            }
            _ => Ok(Vec::new()),
        });
    }
    let snapshot: Option<Vec<_>> = documents
        .iter()
        .map(|document| {
            let parts = match document.parts.as_ref()? {
                Ok(parts) => parts
                    .iter()
                    .map(|(uri, handle)| {
                        settled(handle, &server, &assets).map(|content| JsonAssetPart {
                            asset_uri: uri.clone(),
                            content,
                        })
                    })
                    .collect::<Option<Vec<_>>>()?,
                Err(error) => vec![JsonAssetPart {
                    asset_uri: document.asset_uri.clone(),
                    content: Err(error.clone()),
                }],
            };
            Some(JsonAssetRecord {
                role: document.role,
                declared: document.declared.clone(),
                asset_uri: document.asset_uri.clone(),
                content: settled(&document.text, &server, &assets)?,
                parts,
            })
        })
        .collect();
    if let Some(documents) = snapshot {
        commands.trigger(SceneDocumentsChanged {
            asset_root_uri: now.asset_root_uri.clone(),
            documents,
        });
        reading.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_joined_scene_publishes_its_documents_and_leaves_with_its_scene() {
        let folder = tempfile::tempdir().unwrap();
        let roots = lunco_assets_core::TwinRoots::default();
        let authority = roots
            .register_authority_with_display_name("uuid-probe", "Probe", folder.path())
            .unwrap();
        for (file, text) in [
            (
                MANIFEST_FILENAME,
                "name = \"Probe\"\nversion = \"0.1.0\"\n\n[documents]\nruntime_ui = \"ui/surfaces.json\"\n",
            ),
            (
                "ui/surfaces.json",
                r#"{"kind":"lunco.runtime-ui-manifest.v1","parts":["more.json"]}"#,
            ),
            ("ui/more.json", "{}"),
        ] {
            let path = folder.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut app = App::new();
        crate::register_lunco_asset_sources(&mut app, roots).unwrap();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            crate::TextAssetPlugin,
        ));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let observed = seen.clone();
        app.add_observer(move |event: On<SceneDocumentsChanged>| {
            observed.lock().unwrap().push(event.event().clone());
        });
        let scene = ReplicatedSceneOwner {
            connection: Entity::PLACEHOLDER,
            host_twin: lunco_workspace::TwinId::new(1),
            authority,
            root: folder.path().to_path_buf(),
            owns_mount: true,
        };
        app.world_mut().trigger(ReplicatedSceneMounted {
            scene: scene.clone(),
            twin_prefix: String::new(),
            files: vec![
                MANIFEST_FILENAME.into(),
                "ui/surfaces.json".into(),
                "ui/more.json".into(),
            ],
        });
        let started = std::time::Instant::now();
        while seen.lock().unwrap().is_empty() && started.elapsed().as_secs() < 20 {
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        {
            let seen = seen.lock().unwrap();
            let document = seen[0].document(DocumentRole::RuntimeUi).expect("declared");
            assert!(document.checked_text().is_ok());
            assert_eq!(document.parts.len(), 1);
            assert_eq!(document.parts[0].content.as_deref(), Ok("{}"));
        }
        app.world_mut().trigger(ReplicationOwnerRetired {
            owner: ReplicationOwner::Twin { scene },
        });
        app.update();
        assert!(seen.lock().unwrap().last().unwrap().documents.is_empty());
    }
}
