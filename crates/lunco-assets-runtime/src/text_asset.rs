//! Generic UTF-8 text assets for small runtime-authored catalogs and policies.
//!
//! The asset type is intentionally language-neutral. Modelica and Rhai keep
//! their richer loaders, while small catalogs and text datasets can use one
//! asynchronous Bevy path on native and wasm instead of synchronous file reads
//! or compiled-in snapshots.

use bevy::asset::{AssetEvent, AssetLoadFailedEvent, AssetLoader, LoadContext, io::Reader};
use bevy::prelude::*;
use std::collections::HashMap;

use crate::discovery::AssetManifest;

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
        Ok(TextAsset {
            text: String::from_utf8(bytes)?,
        })
    }

    fn extensions(&self) -> &[&str] {
        &["json", "toml", "csv"]
    }
}

/// One text asset discovered from the engine library or an open Twin.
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
    /// Source read ownership or a history identity whose body is loaded on demand.
    pub content: TextAssetContent,
}

/// Catalog content ownership. Completed histories never start catalog reads.
#[derive(Clone, Debug)]
pub enum TextAssetContent {
    /// The handle for asynchronously loaded authored text.
    Source(Handle<TextAsset>),
    /// Only the identity is cataloged; the experiment-artifact reader owns the body.
    PersistedResult,
}

impl TextAssetEntry {
    /// The source read, when this entry owns authored text rather than history metadata.
    pub fn source_handle(&self) -> Option<&Handle<TextAsset>> {
        match &self.content {
            TextAssetContent::Source(handle) => Some(handle),
            TextAssetContent::PersistedResult => None,
        }
    }
}

fn catalog_content(
    asset_uri: &str,
    results_root_uri: &str,
    load: impl FnOnce() -> Handle<TextAsset>,
) -> TextAssetContent {
    if asset_uri.starts_with(results_root_uri) && asset_uri.ends_with(".json") {
        TextAssetContent::PersistedResult
    } else {
        TextAssetContent::Source(load())
    }
}

/// One source identity in a complete asynchronous JSON asset-scope snapshot.
#[derive(Clone, Debug)]
pub struct JsonAssetRecord {
    /// Address used to read this source. Twin addresses retain their exact
    /// mount authority; canonicalize through `asset_path::source_uri_for_address`
    /// before exposing or persisting them as source identity.
    pub asset_uri: String,
    pub content: JsonAssetContent,
}

/// Authored source bytes or a completed-history identity owned elsewhere.
#[derive(Clone, Debug)]
pub enum JsonAssetContent {
    /// Current authored text, or the asset owner's read diagnostic.
    Source(Result<String, String>),
    /// Body admission belongs to the experiment-artifact reader.
    PersistedResult,
}

/// JSON asset enumeration began for an application or Twin scope.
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
    /// Number of JSON assets whose asynchronous read must settle.
    pub asset_count: usize,
}

/// A complete JSON asset snapshot is ready or has changed.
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
    /// Every indexed JSON source in this scope and its read result.
    pub assets: Vec<JsonAssetRecord>,
}

/// Runtime catalog of small text assets in the engine library and open Twins.
///
/// This catalog answers only “which text assets exist?” and starts authored
/// source loads. Completed experiment histories retain identity only. Consumers
/// inspect the loaded text and own its semantic kind/schema, so this layer
/// remains independent of domain and policy types.
#[derive(Resource, Default)]
pub struct TextAssetCatalog {
    entries: Vec<TextAssetEntry>,
    ready: bool,
}

#[derive(Resource, Default)]
struct TextAssetReadiness {
    terminal: HashMap<AssetId<TextAsset>, Result<(), String>>,
}

impl TextAssetCatalog {
    /// Whether the runtime manifest has been enumerated.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// All discovered JSON/TOML catalog assets in the engine library and open Twins.
    pub fn entries(&self) -> &[TextAssetEntry] {
        &self.entries
    }
}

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
    let (Some(manifest), Some(asset_server)) = (manifest, asset_server) else {
        return;
    };
    if !manifest.ready() {
        return;
    }

    let mut entries = catalog
        .entries
        .drain(..)
        .filter(|entry| entry.twin_id.is_some())
        .collect::<Vec<_>>();
    let asset_root_uri = lunco_assets_core::engine_asset_uri("");
    let results_root_uri = format!("{asset_root_uri}{}/", lunco_twin::RESULTS_DIR_NAME);
    let twin_roots = nested_twin_roots(manifest.rels());
    entries.extend(
        manifest
            .rels()
            .iter()
            .filter(|path| !inside_twin_root(path, &twin_roots))
            .filter(|path| {
                matches!(
                    std::path::Path::new(path)
                        .extension()
                        .and_then(|ext| ext.to_str()),
                    Some("json" | "toml")
                )
            })
            .filter_map(|asset_path| {
                let path = match lunco_assets_core::asset_path::load_asset_path(
                    asset_path, None, None, None,
                ) {
                    Ok(path) => path,
                    Err(error) => {
                        lunco_core::trigger_runtime_error(
                            &mut commands,
                            "text-asset-address-invalid",
                            error.to_string(),
                        );
                        return None;
                    }
                };
                Some(TextAssetEntry {
                    asset_path: asset_path.clone(),
                    twin_id: None,
                    twin_authority: None,
                    twin_display_name: None,
                    content: catalog_content(
                        &lunco_assets_core::engine_asset_uri(asset_path),
                        &results_root_uri,
                        || asset_server.load::<TextAsset>(path),
                    ),
                })
            })
            .collect::<Vec<_>>(),
    );
    catalog.entries = entries;
    catalog.ready = true;
    if let Some(assets) = assets.as_deref() {
        seed_ready_assets(
            &catalog.entries,
            None,
            &asset_server,
            assets,
            &mut readiness,
        );
    }
    let json_count = json_entries(&catalog.entries, None)
        .filter_map(TextAssetEntry::source_handle)
        .count();
    commands.trigger(JsonAssetScopeLoading {
        twin_id: None,
        twin_display_name: None,
        asset_root_uri: asset_root_uri.clone(),
        asset_count: json_count,
    });
    publish_json_scope_if_ready(
        None,
        None,
        asset_root_uri,
        &catalog,
        &readiness,
        assets.as_deref(),
        &mut commands,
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
        !catalog.entries.iter().any(|entry| {
            entry.twin_id == Some(twin_id)
                && entry
                    .source_handle()
                    .is_some_and(|handle| handle.id() == *id)
        })
    });
    catalog
        .entries
        .retain(|entry| entry.twin_id != Some(twin_id));
    let Some(asset_server) = asset_server else {
        return;
    };
    let asset_root_uri = lunco_assets_core::twin_uri(&trigger.event().authority, "");
    let results_root_uri = format!("{asset_root_uri}{}/", lunco_twin::RESULTS_DIR_NAME);
    for file in twin.files() {
        let extension = file
            .relative_path
            .extension()
            .and_then(|extension| extension.to_str());
        if !matches!(extension, Some("json" | "toml")) {
            continue;
        }
        let asset_path =
            lunco_assets_core::twin_uri(&trigger.event().authority, &file.relative_path);
        let path =
            match lunco_assets_core::asset_path::load_asset_path(&asset_path, None, None, None) {
                Ok(path) => path,
                Err(error) => {
                    warn!("invalid Twin text source `{asset_path}`: {error}");
                    continue;
                }
            };
        let content = catalog_content(&asset_path, &results_root_uri, || {
            asset_server.load::<TextAsset>(path)
        });
        catalog.entries.push(TextAssetEntry {
            asset_path,
            twin_id: Some(twin_id),
            twin_authority: Some(trigger.event().authority.clone()),
            twin_display_name: Some(trigger.event().display_name.clone()),
            content,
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
    }
    let json_count = json_entries(&catalog.entries, Some(twin_id))
        .filter_map(TextAssetEntry::source_handle)
        .count();
    commands.trigger(JsonAssetScopeLoading {
        twin_id: Some(twin_id),
        twin_display_name: Some(trigger.event().display_name.clone()),
        asset_root_uri: asset_root_uri.clone(),
        asset_count: json_count,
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
    let closed_ids = catalog
        .entries
        .iter()
        .filter(|entry| entry.twin_id == Some(twin_id))
        .filter_map(TextAssetEntry::source_handle)
        .map(Handle::id)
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
    for entry in json_entries(entries, twin_id) {
        let Some(handle) = entry.source_handle() else {
            continue;
        };
        let id = handle.id();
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

/// Folders of the engine library that hold a `twin.toml`. Their files are that
/// Twin's documents, read when the Twin is opened, not engine configuration.
fn nested_twin_roots(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter_map(|path| path.strip_suffix(lunco_twin::MANIFEST_FILENAME))
        .filter(|root| root.is_empty() || root.ends_with('/'))
        .map(str::to_owned)
        .collect()
}

fn inside_twin_root(path: &str, roots: &[String]) -> bool {
    roots.iter().any(|root| path.starts_with(root.as_str()))
}

fn json_entries(
    entries: &[TextAssetEntry],
    twin_id: Option<lunco_workspace::TwinId>,
) -> impl Iterator<Item = &TextAssetEntry> {
    entries.iter().filter(move |entry| {
        entry.twin_id == twin_id
            && std::path::Path::new(&entry.asset_path)
                .extension()
                .and_then(|extension| extension.to_str())
                == Some("json")
    })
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
    let entries = json_entries(&catalog.entries, twin_id).collect::<Vec<_>>();
    if entries
        .iter()
        .filter_map(|entry| entry.source_handle())
        .any(|handle| !readiness.terminal.contains_key(&handle.id()))
    {
        return;
    }
    let records = entries
        .iter()
        .map(|entry| {
            let asset_uri = json_asset_uri(entry);
            let content = match &entry.content {
                TextAssetContent::PersistedResult => JsonAssetContent::PersistedResult,
                TextAssetContent::Source(handle) => {
                    JsonAssetContent::Source(match readiness.terminal.get(&handle.id()) {
                        Some(Ok(())) => assets
                            .and_then(|assets| assets.get(handle))
                            .map(|asset| asset.text.clone())
                            .ok_or_else(|| "the asset was marked loaded but has no text".into()),
                        Some(Err(error)) => Err(error.clone()),
                        None => Err("asset readiness changed while building the snapshot".into()),
                    })
                }
            };
            JsonAssetRecord { asset_uri, content }
        })
        .collect();
    commands.trigger(JsonAssetScopeChanged {
        twin_id,
        twin_display_name,
        asset_root_uri,
        assets: records,
    });
}

fn publish_json_asset_changes(
    mut changes: MessageReader<AssetEvent<TextAsset>>,
    mut failures: MessageReader<AssetLoadFailedEvent<TextAsset>>,
    catalog: Res<TextAssetCatalog>,
    assets: Option<Res<Assets<TextAsset>>>,
    mut readiness: ResMut<TextAssetReadiness>,
    mut commands: Commands,
) {
    let mut dirty_scopes = Vec::new();
    for change in changes.read() {
        let id = match change {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => *id,
            AssetEvent::LoadedWithDependencies { .. } => continue,
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                let Some(entry) = catalog.entries.iter().find(|entry| {
                    entry
                        .source_handle()
                        .is_some_and(|handle| handle.id() == *id)
                }) else {
                    continue;
                };
                if entry.asset_path.ends_with(".json") {
                    readiness.terminal.insert(
                        *id,
                        Err("the asset was removed before its owning scope closed".into()),
                    );
                    dirty_scopes.push(entry.twin_id);
                }
                continue;
            }
        };
        let Some(entry) = catalog.entries.iter().find(|entry| {
            entry
                .source_handle()
                .is_some_and(|handle| handle.id() == id)
        }) else {
            continue;
        };
        if !entry.asset_path.ends_with(".json") {
            continue;
        }
        let terminal = if assets
            .as_deref()
            .is_some_and(|assets| assets.get(id).is_some())
        {
            Ok(())
        } else {
            Err("the asset event arrived without loaded text".to_owned())
        };
        readiness.terminal.insert(id, terminal);
        dirty_scopes.push(entry.twin_id);
    }
    for failure in failures.read() {
        let Some(entry) = catalog.entries.iter().find(|entry| {
            entry
                .source_handle()
                .is_some_and(|handle| handle.id() == failure.id)
        }) else {
            continue;
        };
        if entry.asset_path.ends_with(".json") {
            readiness
                .terminal
                .insert(failure.id, Err(failure.error.to_string()));
            dirty_scopes.push(entry.twin_id);
        }
    }
    dirty_scopes.sort_by_key(|scope| scope.map(lunco_workspace::TwinId::raw));
    dirty_scopes.dedup();
    for twin_id in dirty_scopes {
        let twin_authority = twin_id.and_then(|twin_id| {
            catalog
                .entries
                .iter()
                .find(|entry| entry.twin_id == Some(twin_id))
                .and_then(|entry| entry.twin_authority.clone())
        });
        let twin_display_name = twin_id.and_then(|twin_id| {
            catalog
                .entries
                .iter()
                .find(|entry| entry.twin_id == Some(twin_id))
                .and_then(|entry| entry.twin_display_name.clone())
        });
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
    fn history_identities_do_not_load_or_delay_authored_sources() {
        let root = "twin://catalog-probe/";
        let results_root = format!("{root}{}/", lunco_twin::RESULTS_DIR_NAME);
        let history_uri = format!("{results_root}snapshot.json");
        let history = catalog_content(&history_uri, &results_root, || {
            panic!("catalog history must not start a body read")
        });
        assert!(matches!(history, TextAssetContent::PersistedResult));

        let mut assets = Assets::<TextAsset>::default();
        let source = assets.add(TextAsset {
            text: "authored source".into(),
        });
        let sibling = catalog_content(
            "twin://catalog-probe/results-copy/catalog.json",
            &results_root,
            || source.clone(),
        );
        assert!(matches!(sibling, TextAssetContent::Source(_)));
        let other_scope =
            catalog_content("twin://other/results/catalog.json", &results_root, || {
                source.clone()
            });
        assert!(matches!(other_scope, TextAssetContent::Source(_)));
        let make_entry = |asset_path, content| TextAssetEntry {
            asset_path,
            twin_id: None,
            twin_authority: None,
            twin_display_name: None,
            content,
        };
        let mut catalog = TextAssetCatalog {
            entries: vec![make_entry(history_uri, history)],
            ready: true,
        };
        let mut readiness = TextAssetReadiness::default();
        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let observed = snapshots.clone();
        let mut world = World::new();
        world.add_observer(move |event: On<JsonAssetScopeChanged>| {
            observed.lock().unwrap().push(event.event().clone());
        });
        let mut publish = |catalog: &TextAssetCatalog, readiness: &TextAssetReadiness| {
            publish_json_scope_if_ready(
                None,
                None,
                root.into(),
                catalog,
                readiness,
                Some(&assets),
                &mut world.commands(),
            );
            world.flush();
        };
        publish(&catalog, &readiness);
        assert_eq!(
            snapshots.lock().unwrap().len(),
            1,
            "history-only scopes settle immediately"
        );
        assert!(matches!(
            snapshots.lock().unwrap()[0].assets[0].content,
            JsonAssetContent::PersistedResult
        ));

        catalog.entries.push(make_entry(
            "catalog.json".into(),
            TextAssetContent::Source(source.clone()),
        ));
        publish(&catalog, &readiness);
        assert_eq!(
            snapshots.lock().unwrap().len(),
            1,
            "authored reads must still settle"
        );
        readiness.terminal.insert(source.id(), Ok(()));
        publish(&catalog, &readiness);
        let snapshots = snapshots.lock().unwrap();
        assert_eq!(snapshots.len(), 2);
        assert!(
            matches!(&snapshots[1].assets[1].content, JsonAssetContent::Source(Ok(text)) if text == "authored source")
        );
    }
}
