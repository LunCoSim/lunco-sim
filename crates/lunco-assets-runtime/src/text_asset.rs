//! Generic UTF-8 text assets and the declared JSON documents of each scope.
//!
//! The asset type is intentionally language-neutral. Modelica and Rhai keep
//! their richer loaders, while small catalogs and text datasets can use one
//! asynchronous Bevy path on native and wasm instead of synchronous file reads
//! or compiled-in snapshots.
//!
//! JSON documents that configure the application or a Twin are declared by
//! role: the engine library in `documents.toml`, a Twin in the `[documents]`
//! table of `twin.toml`. This module loads only those documents and publishes
//! each scope's snapshot once every declared read has settled.

use bevy::asset::{AssetEvent, AssetLoadFailedEvent, AssetLoader, LoadContext, io::Reader};
use bevy::prelude::*;
use std::collections::HashMap;

use crate::discovery::AssetManifest;
use lunco_twin::{
    DocumentDeclarations, DocumentRole, ENGINE_DOCUMENTS_FILENAME, EngineDocuments,
    document_part_paths,
};

/// UTF-8 text loaded from the runtime asset tree.
#[derive(Asset, TypePath, Debug, Clone)]
pub struct TextAsset {
    /// The decoded text.
    pub text: String,
}

/// Loader for UTF-8 text assets.
#[derive(Default, TypePath)]
pub struct TextAssetLoader;

impl AssetLoader for TextAssetLoader {
    type Asset = TextAsset;
    type Settings = ();
    type Error = anyhow::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        // The reader doubles its buffer as it fills, and the asset keeps the text.
        bytes.shrink_to_fit();
        Ok(TextAsset {
            text: String::from_utf8(bytes)?,
        })
    }

    fn extensions(&self) -> &[&str] {
        &["json", "toml", "csv"]
    }
}

/// One declared JSON document of the engine library or an open Twin.
#[derive(Clone, Debug)]
pub struct TextAssetEntry {
    /// The logical asset path used with [`AssetServer::load`].
    pub asset_path: String,
    /// Workspace Twin identity for Twin-owned content.
    pub twin_id: Option<lunco_workspace::TwinId>,
    /// Exact asset source authority assigned to a Twin.
    pub twin_authority: Option<String>,
    /// Human-readable Twin name for policy and presentation.
    pub twin_display_name: Option<String>,
    /// The role the scope declared this document for.
    pub role: DocumentRole,
    /// The declaration, for messages: `twin.toml [documents] runtime_ui = "…"`.
    pub declared: String,
    /// The asynchronously loaded text.
    pub handle: Handle<TextAsset>,
    /// The declared document that names this file as a part, for a part.
    pub part_of: Option<AssetId<TextAsset>>,
}

/// One declared document in a complete asynchronous JSON scope snapshot.
#[derive(Clone, Debug)]
pub struct JsonAssetRecord {
    /// The role the scope declared this document for.
    pub role: DocumentRole,
    /// The declaration, for messages: `twin.toml [documents] runtime_ui = "…"`.
    pub declared: String,
    /// Address used to read this source. Twin addresses retain their exact
    /// mount authority; canonicalize through `asset_path::source_uri_for_address`
    /// before exposing or persisting them as source identity.
    pub asset_uri: String,
    /// Current authored text, or the asset owner's read diagnostic.
    pub content: Result<String, String>,
    /// The files the document names in `parts`, in that order. A `parts` list
    /// that cannot be read is one part with that diagnostic.
    pub parts: Vec<JsonAssetPart>,
}

/// One part of a declared document: a further file of the same kind.
#[derive(Clone, Debug)]
pub struct JsonAssetPart {
    /// Address used to read the part, in the form of the document's.
    pub asset_uri: String,
    /// Current authored text, or the asset owner's read diagnostic.
    pub content: Result<String, String>,
}

impl JsonAssetRecord {
    /// The document's text after checking its `kind` against the role's
    /// format version. Both failures name the declaration.
    pub fn checked_text(&self) -> Result<&str, String> {
        let text = self
            .content
            .as_deref()
            .map_err(|error| format!("{}: the file cannot be read: {error}", self.declared))?;
        self.role.check_kind(&self.declared, text)?;
        Ok(text)
    }
}

/// Declared-document loading began for an application or Twin scope.
#[derive(Event, Clone, Debug)]
pub struct JsonAssetScopeLoading {
    /// Workspace Twin identity, or `None` for the engine asset library.
    pub twin_id: Option<lunco_workspace::TwinId>,
    /// Assigned Twin asset authority when the scope is Twin-owned.
    pub twin_display_name: Option<String>,
    /// Read root used to qualify references owned by this scope. Twin roots
    /// retain their exact mount authority; canonicalize through
    /// `asset_path::source_uri_for_address` before exposing them as identity.
    pub asset_root_uri: String,
    /// Number of declared documents whose asynchronous read must settle.
    pub document_count: usize,
}

/// A complete snapshot of a scope's declared documents is ready or has changed.
#[derive(Event, Clone, Debug)]
pub struct JsonAssetScopeChanged {
    /// Workspace Twin identity, or `None` for the engine asset library.
    pub twin_id: Option<lunco_workspace::TwinId>,
    /// Assigned Twin asset authority when the scope is Twin-owned.
    pub twin_display_name: Option<String>,
    /// Read root used to qualify references owned by this scope. Twin roots
    /// retain their exact mount authority; canonicalize through
    /// `asset_path::source_uri_for_address` before exposing them as identity.
    pub asset_root_uri: String,
    /// Every declared document of this scope and its read result, at most one
    /// per role.
    pub documents: Vec<JsonAssetRecord>,
}

impl JsonAssetScopeChanged {
    /// The document declared for `role`, if the scope declares one.
    pub fn document(&self, role: DocumentRole) -> Option<&JsonAssetRecord> {
        self.documents.iter().find(|record| record.role == role)
    }
}

/// Runtime catalog of the declared JSON documents of the engine library and
/// open Twins.
///
/// The engine library declares its documents in `documents.toml` at the asset
/// root; a Twin declares its own in the `[documents]` table of `twin.toml`.
/// Only declared documents are loaded, and each owner selects its role.
#[derive(Resource, Default)]
pub struct TextAssetCatalog {
    entries: Vec<TextAssetEntry>,
    engine_declaration: Option<Handle<TextAsset>>,
    ready: bool,
}

#[derive(Resource, Default)]
struct TextAssetReadiness {
    terminal: HashMap<AssetId<TextAsset>, Result<(), String>>,
}

impl TextAssetCatalog {
    /// Whether the engine library's declarations have been admitted.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// The engine library's document declared for `role`, if any.
    pub fn engine_document(&self, role: DocumentRole) -> Option<&TextAssetEntry> {
        self.entries
            .iter()
            .find(|entry| entry.twin_id.is_none() && entry.role == role && entry.part_of.is_none())
    }
}

/// Read the engine library's `documents.toml` and load the documents it
/// declares. A missing or invalid declaration leaves the engine scope empty;
/// every owner then reports its missing role.
fn discover_text_assets(
    mut catalog: ResMut<TextAssetCatalog>,
    manifest: Option<Res<AssetManifest>>,
    asset_server: Option<Res<AssetServer>>,
    assets: Option<Res<Assets<TextAsset>>>,
    mut readiness: ResMut<TextAssetReadiness>,
    mut commands: Commands,
) {
    if catalog.ready {
        return;
    }
    let (Some(manifest), Some(asset_server), Some(assets)) = (manifest, asset_server, assets)
    else {
        return;
    };
    if !manifest.ready() {
        return;
    }
    let declaration = match &catalog.engine_declaration {
        Some(handle) => handle.clone(),
        None => {
            match lunco_assets_core::asset_path::load_asset_path(
                ENGINE_DOCUMENTS_FILENAME,
                None,
                None,
                None,
            ) {
                Ok(path) => {
                    let handle = asset_server.load::<TextAsset>(path);
                    catalog.engine_declaration = Some(handle.clone());
                    handle
                }
                Err(error) => {
                    lunco_core::trigger_runtime_error(
                        &mut commands,
                        "engine-documents-invalid",
                        format!("{ENGINE_DOCUMENTS_FILENAME}: {error}"),
                    );
                    catalog.ready = true;
                    publish_engine_scope(&catalog, &readiness, &assets, &mut commands);
                    return;
                }
            }
        }
    };
    let table = match assets.get(&declaration) {
        Some(text) => toml::from_str::<EngineDocuments>(&text.text)
            .map_err(|error| format!("{ENGINE_DOCUMENTS_FILENAME}: {error}")),
        None if asset_server
            .get_load_state(declaration.id())
            .is_some_and(|state| state.is_failed()) =>
        {
            Err(format!(
                "{ENGINE_DOCUMENTS_FILENAME} could not be read from the engine asset library"
            ))
        }
        None => return,
    };
    let declared = match table {
        Ok(table) => {
            DocumentDeclarations::admit(ENGINE_DOCUMENTS_FILENAME, &table.documents, false)
        }
        Err(error) => {
            lunco_core::trigger_runtime_error(&mut commands, "engine-documents-invalid", error);
            DocumentDeclarations::default()
        }
    };
    for problem in declared.problems {
        lunco_core::trigger_runtime_error(&mut commands, "engine-documents-invalid", problem);
    }

    catalog.entries.retain(|entry| entry.twin_id.is_some());
    for document in declared.documents {
        let declared = format!(
            "{ENGINE_DOCUMENTS_FILENAME} [documents] {} = \"{}\"",
            document.role, document.path
        );
        let path = match lunco_assets_core::asset_path::load_asset_path(
            &document.path,
            None,
            None,
            None,
        ) {
            Ok(path) => path,
            Err(error) => {
                lunco_core::trigger_runtime_error(
                    &mut commands,
                    "engine-documents-invalid",
                    format!("{declared}: {error}"),
                );
                continue;
            }
        };
        catalog.entries.push(TextAssetEntry {
            asset_path: document.path,
            twin_id: None,
            twin_authority: None,
            twin_display_name: None,
            role: document.role,
            declared,
            handle: asset_server.load::<TextAsset>(path),
            part_of: None,
        });
    }
    catalog.ready = true;
    seed_ready_assets(
        &catalog.entries,
        None,
        &asset_server,
        &assets,
        &mut readiness,
    );
    admit_parts(&mut catalog, None, &asset_server, &assets, &mut readiness);
    publish_engine_scope(&catalog, &readiness, &assets, &mut commands);
}

fn publish_engine_scope(
    catalog: &TextAssetCatalog,
    readiness: &TextAssetReadiness,
    assets: &Assets<TextAsset>,
    commands: &mut Commands,
) {
    let asset_root_uri = lunco_assets_core::engine_asset_uri("");
    commands.trigger(JsonAssetScopeLoading {
        twin_id: None,
        twin_display_name: None,
        asset_root_uri: asset_root_uri.clone(),
        document_count: scope_entries(&catalog.entries, None).count(),
    });
    publish_json_scope_if_ready(
        None,
        None,
        asset_root_uri,
        catalog,
        readiness,
        Some(assets),
        commands,
    );
}

fn load_twin_text_assets(
    trigger: On<crate::TwinAssetMounted>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    asset_server: Option<Res<AssetServer>>,
    assets: Option<Res<Assets<TextAsset>>>,
    mut catalog: ResMut<TextAssetCatalog>,
    mut readiness: ResMut<TextAssetReadiness>,
    mut commands: Commands,
) {
    let Some(twin) = workspace
        .as_deref()
        .and_then(|workspace| workspace.twin(trigger.event().twin))
    else {
        return;
    };
    if twin.manifest.is_none() {
        return;
    }
    let twin_id = trigger.event().twin;
    readiness.terminal.retain(|id, _| {
        !catalog
            .entries
            .iter()
            .any(|entry| entry.twin_id == Some(twin_id) && entry.handle.id() == *id)
    });
    catalog
        .entries
        .retain(|entry| entry.twin_id != Some(twin_id));
    let Some(asset_server) = asset_server else {
        return;
    };
    let asset_root_uri = lunco_assets_core::twin_uri(&trigger.event().authority, "");
    // Declaration problems are reported when the Twin opens; only admitted
    // documents are read.
    for document in twin.document_declarations().documents {
        let asset_path = lunco_assets_core::twin_uri(&trigger.event().authority, &document.path);
        let path =
            match lunco_assets_core::asset_path::load_asset_path(&asset_path, None, None, None) {
                Ok(path) => path,
                Err(error) => {
                    warn!("invalid Twin document `{asset_path}`: {error}");
                    continue;
                }
            };
        catalog.entries.push(TextAssetEntry {
            declared: format!(
                "{} [documents] {} = \"{}\"",
                lunco_twin::MANIFEST_FILENAME,
                document.role,
                document.path
            ),
            asset_path,
            twin_id: Some(twin_id),
            twin_authority: Some(trigger.event().authority.clone()),
            twin_display_name: Some(trigger.event().display_name.clone()),
            role: document.role,
            handle: asset_server.load::<TextAsset>(path),
            part_of: None,
        });
    }
    if let Some(assets) = assets.as_deref() {
        seed_ready_assets(
            &catalog.entries,
            Some(twin_id),
            &asset_server,
            assets,
            &mut readiness,
        );
        admit_parts(
            &mut catalog,
            Some(twin_id),
            &asset_server,
            assets,
            &mut readiness,
        );
    }
    commands.trigger(JsonAssetScopeLoading {
        twin_id: Some(twin_id),
        twin_display_name: Some(trigger.event().display_name.clone()),
        asset_root_uri: asset_root_uri.clone(),
        document_count: scope_entries(&catalog.entries, Some(twin_id)).count(),
    });
    publish_json_scope_if_ready(
        Some(twin_id),
        Some(trigger.event().display_name.clone()),
        asset_root_uri,
        &catalog,
        &readiness,
        assets.as_deref(),
        &mut commands,
    );
}

fn release_twin_text_assets(
    trigger: On<lunco_workspace::TwinClosed>,
    mut catalog: ResMut<TextAssetCatalog>,
    mut readiness: ResMut<TextAssetReadiness>,
) {
    let twin_id = trigger.event().twin;
    let closed_ids = scope_entries(&catalog.entries, Some(twin_id))
        .map(|entry| entry.handle.id())
        .collect::<Vec<_>>();
    catalog
        .entries
        .retain(|entry| entry.twin_id != Some(twin_id));
    readiness.terminal.retain(|id, _| !closed_ids.contains(id));
}

fn seed_ready_assets(
    entries: &[TextAssetEntry],
    twin_id: Option<lunco_workspace::TwinId>,
    asset_server: &AssetServer,
    assets: &Assets<TextAsset>,
    readiness: &mut TextAssetReadiness,
) {
    for entry in scope_entries(entries, twin_id) {
        let id = entry.handle.id();
        if assets.get(id).is_some() {
            readiness.terminal.insert(id, Ok(()));
        } else if asset_server
            .get_load_state(id)
            .is_some_and(|state| state.is_failed())
        {
            readiness
                .terminal
                .insert(id, Err("the asset had already failed to load".to_owned()));
        }
    }
}

/// Load the parts that each loaded document of a scope names, and release the
/// parts a document names no longer.
fn admit_parts(
    catalog: &mut TextAssetCatalog,
    twin_id: Option<lunco_workspace::TwinId>,
    asset_server: &AssetServer,
    assets: &Assets<TextAsset>,
    readiness: &mut TextAssetReadiness,
) {
    let named: Vec<_> = scope_entries(&catalog.entries, twin_id)
        .filter(|entry| entry.part_of.is_none() && entry.role.has_parts())
        .filter_map(|entry| {
            let text = &assets.get(&entry.handle)?.text;
            // A list that cannot be read has no parts; the snapshot reports it.
            let parts = document_part_paths(&entry.asset_path, text).unwrap_or_default();
            Some((entry.clone(), parts))
        })
        .collect();
    for (document, parts) in named {
        let of_document = |entry: &TextAssetEntry| entry.part_of == Some(document.handle.id());
        let loaded = catalog.entries.iter().filter(|entry| of_document(entry));
        if loaded.map(|entry| &entry.asset_path).eq(&parts) {
            continue;
        }
        catalog.entries.retain(|entry| !of_document(entry));
        for asset_path in parts {
            let path =
                match lunco_assets_core::asset_path::load_asset_path(&asset_path, None, None, None)
                {
                    Ok(path) => path,
                    Err(error) => {
                        warn!("invalid document part `{asset_path}`: {error}");
                        continue;
                    }
                };
            catalog.entries.push(TextAssetEntry {
                declared: format!("{}, part `{asset_path}`", document.declared),
                asset_path,
                handle: asset_server.load::<TextAsset>(path),
                part_of: Some(document.handle.id()),
                ..document.clone()
            });
        }
    }
    let entries = &catalog.entries;
    readiness
        .terminal
        .retain(|id, _| entries.iter().any(|entry| entry.handle.id() == *id));
    seed_ready_assets(entries, twin_id, asset_server, assets, readiness);
}

fn scope_entries(
    entries: &[TextAssetEntry],
    twin_id: Option<lunco_workspace::TwinId>,
) -> impl Iterator<Item = &TextAssetEntry> {
    entries.iter().filter(move |entry| entry.twin_id == twin_id)
}

fn json_asset_uri(entry: &TextAssetEntry) -> String {
    if entry.twin_id.is_some() {
        entry.asset_path.clone()
    } else {
        lunco_assets_core::engine_asset_uri(&entry.asset_path)
    }
}

fn publish_json_scope_if_ready(
    twin_id: Option<lunco_workspace::TwinId>,
    twin_display_name: Option<String>,
    asset_root_uri: String,
    catalog: &TextAssetCatalog,
    readiness: &TextAssetReadiness,
    assets: Option<&Assets<TextAsset>>,
    commands: &mut Commands,
) {
    let entries = scope_entries(&catalog.entries, twin_id).collect::<Vec<_>>();
    if entries
        .iter()
        .any(|entry| !readiness.terminal.contains_key(&entry.handle.id()))
    {
        return;
    }
    let read = |entry: &TextAssetEntry| match readiness.terminal.get(&entry.handle.id()) {
        Some(Ok(())) => assets
            .and_then(|assets| assets.get(&entry.handle))
            .map(|asset| asset.text.clone())
            .ok_or_else(|| "the asset was marked loaded but has no text".into()),
        Some(Err(error)) => Err(error.clone()),
        None => Err("asset readiness changed while building the snapshot".into()),
    };
    let documents = entries
        .iter()
        .filter(|entry| entry.part_of.is_none())
        .map(|entry| {
            let content = read(entry);
            let listed = match &content {
                Ok(text) if entry.role.has_parts() => {
                    document_part_paths(&entry.asset_path, text).map(|_| ())
                }
                _ => Ok(()),
            };
            let parts = match listed {
                Ok(()) => entries
                    .iter()
                    .filter(|part| part.part_of == Some(entry.handle.id()))
                    .map(|part| JsonAssetPart {
                        asset_uri: json_asset_uri(part),
                        content: read(part),
                    })
                    .collect(),
                Err(error) => vec![JsonAssetPart {
                    asset_uri: json_asset_uri(entry),
                    content: Err(error),
                }],
            };
            JsonAssetRecord {
                role: entry.role,
                declared: entry.declared.clone(),
                asset_uri: json_asset_uri(entry),
                content,
                parts,
            }
        })
        .collect();
    commands.trigger(JsonAssetScopeChanged {
        twin_id,
        twin_display_name,
        asset_root_uri,
        documents,
    });
}

fn publish_json_asset_changes(
    mut changes: MessageReader<AssetEvent<TextAsset>>,
    mut failures: MessageReader<AssetLoadFailedEvent<TextAsset>>,
    mut catalog: ResMut<TextAssetCatalog>,
    asset_server: Option<Res<AssetServer>>,
    assets: Option<Res<Assets<TextAsset>>>,
    mut readiness: ResMut<TextAssetReadiness>,
    mut commands: Commands,
) {
    let mut dirty_scopes = Vec::new();
    let entry_for =
        |id: AssetId<TextAsset>| catalog.entries.iter().find(|entry| entry.handle.id() == id);
    for change in changes.read() {
        let (id, terminal) = match change {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => (
                *id,
                if assets
                    .as_deref()
                    .is_some_and(|assets| assets.get(*id).is_some())
                {
                    Ok(())
                } else {
                    Err("the asset event arrived without loaded text".to_owned())
                },
            ),
            AssetEvent::LoadedWithDependencies { .. } => continue,
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => (
                *id,
                Err("the asset was removed before its owning scope closed".to_owned()),
            ),
        };
        let Some(entry) = entry_for(id) else {
            continue;
        };
        readiness.terminal.insert(id, terminal);
        dirty_scopes.push(entry.twin_id);
    }
    for failure in failures.read() {
        let Some(entry) = entry_for(failure.id) else {
            continue;
        };
        readiness
            .terminal
            .insert(failure.id, Err(failure.error.to_string()));
        dirty_scopes.push(entry.twin_id);
    }
    dirty_scopes.sort_by_key(|scope| scope.map(lunco_workspace::TwinId::raw));
    dirty_scopes.dedup();
    for twin_id in dirty_scopes {
        if let (Some(asset_server), Some(assets)) = (&asset_server, &assets) {
            admit_parts(&mut catalog, twin_id, asset_server, assets, &mut readiness);
        }
        let scope = scope_entries(&catalog.entries, twin_id).next();
        let twin_authority = scope.and_then(|entry| entry.twin_authority.clone());
        let twin_display_name = scope.and_then(|entry| entry.twin_display_name.clone());
        let asset_root_uri = match (twin_id, twin_authority.as_deref()) {
            (None, None) => lunco_assets_core::engine_asset_uri(""),
            (Some(_), Some(name)) if !name.is_empty() => lunco_assets_core::twin_uri(name, ""),
            _ => {
                warn!("[assets] cannot publish JSON snapshot without its asset scope authority");
                continue;
            }
        };
        publish_json_scope_if_ready(
            twin_id,
            twin_display_name,
            asset_root_uri,
            &catalog,
            &readiness,
            assets.as_deref(),
            &mut commands,
        );
    }
}

/// Registers the generic text asset type.
pub struct TextAssetPlugin;

impl Plugin for TextAssetPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<TextAsset>()
            .init_asset_loader::<TextAssetLoader>()
            .init_resource::<TextAssetCatalog>()
            .init_resource::<TextAssetReadiness>()
            .add_observer(load_twin_text_assets)
            .add_observer(release_twin_text_assets)
            .init_resource::<crate::scene_documents::SceneDocuments>()
            .add_observer(crate::scene_documents::request_scene_documents)
            .add_observer(crate::scene_documents::retire_scene_documents)
            .add_systems(Update, crate::scene_documents::read_scene_documents)
            .add_systems(
                Update,
                (discover_text_assets, publish_json_asset_changes).chain(),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_scope_publishes_once_every_declared_document_settles() {
        let mut assets = Assets::<TextAsset>::default();
        let handle = assets.add(TextAsset {
            text: r#"{"kind":"lunco.runtime-ui-manifest.v1","surfaces":[]}"#.into(),
        });
        let declared = "documents.toml [documents] runtime_ui = \"ui/runtime_surfaces.json\"";
        let catalog = TextAssetCatalog {
            entries: vec![TextAssetEntry {
                asset_path: "ui/runtime_surfaces.json".into(),
                twin_id: None,
                twin_authority: None,
                twin_display_name: None,
                role: DocumentRole::RuntimeUi,
                declared: declared.into(),
                handle: handle.clone(),
                part_of: None,
            }],
            engine_declaration: None,
            ready: true,
        };
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let observed = snapshots.clone();
        let mut world = World::new();
        world.add_observer(move |event: On<JsonAssetScopeChanged>| {
            observed.lock().unwrap().push(event.event().clone());
        });
        let mut readiness = TextAssetReadiness::default();
        let mut publish = |readiness: &TextAssetReadiness| {
            publish_json_scope_if_ready(
                None,
                None,
                "lunco://".into(),
                &catalog,
                readiness,
                Some(&assets),
                &mut world.commands(),
            );
            world.flush();
        };
        publish(&readiness);
        assert!(
            snapshots.lock().unwrap().is_empty(),
            "a pending read holds the scope"
        );
        readiness.terminal.insert(handle.id(), Ok(()));
        publish(&readiness);
        let snapshots = snapshots.lock().unwrap();
        assert_eq!(snapshots.len(), 1);
        let record = snapshots[0]
            .document(DocumentRole::RuntimeUi)
            .expect("declared role");
        assert_eq!(record.declared, declared);
        assert!(record.checked_text().is_ok());
        assert!(snapshots[0].document(DocumentRole::InputBindings).is_none());
    }

    #[test]
    fn a_wrong_kind_or_unreadable_document_names_its_declaration() {
        let record = |content: Result<String, String>| JsonAssetRecord {
            role: DocumentRole::InputBindings,
            declared: "twin.toml [documents] input_bindings = \"input.json\"".into(),
            asset_uri: "twin://probe/input.json".into(),
            content,
            parts: Vec::new(),
        };
        let wrong = record(Ok(r#"{"kind":"lunco.tutorial-catalog.v1"}"#.into()))
            .checked_text()
            .unwrap_err();
        assert!(
            wrong.starts_with("twin.toml [documents] input_bindings"),
            "{wrong}"
        );
        let unreadable = record(Err("not found".into())).checked_text().unwrap_err();
        assert!(
            unreadable.contains("cannot be read: not found"),
            "{unreadable}"
        );
    }
}
