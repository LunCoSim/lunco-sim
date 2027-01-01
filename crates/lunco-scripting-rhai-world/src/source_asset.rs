//! Script source assets as Bevy `Asset`s.
//!
//! Symmetric to `lunco_modelica_runtime::source_asset::ModelicaSource`. Domain
//! code must route `.rhai` reads through `AssetServer::load(...)` rather
//! than `std::fs::read_to_string` — that path doesn't exist on wasm32.
//! See `docs/architecture/40-asset-io.md`.

#[cfg(feature = "rhai")]
use bevy::asset::AssetPath;
#[cfg(feature = "rhai")]
use bevy::asset::{Asset, AssetId, AssetLoader, LoadContext, io::Reader};
#[cfg(feature = "rhai")]
use bevy::prelude::*;
#[cfg(all(feature = "rhai", not(target_arch = "wasm32")))]
use bevy::tasks::AsyncComputeTaskPool;
#[cfg(feature = "rhai")]
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[cfg(feature = "rhai")]
use crate::tool_libs::ScriptSourceRole;

/// Source text and parsed AST of a `.rhai` file — the file-backed twin of
/// [`lunco_core::EmbeddedScenarioSource`] (inline `info:sourceCode`). Lets a scene
/// reference a scenario by `info:sourceAsset` and keep the source as an
/// editable, hot-reloadable `.rhai` file instead of a string baked into USD.
#[cfg(feature = "rhai")]
#[derive(Asset, TypePath, Debug, Clone)]
pub struct RhaiSource {
    /// Raw `.rhai` text. UTF-8.
    pub text: String,
    /// Parsed source, prepared by the asynchronous asset loader.
    pub ast: rhai::AST,
    /// Handles for every literal import in this source. The runtime admits this
    /// explicit graph using each handle's current load state and published AST,
    /// so synchronous Rhai resolution never performs I/O.
    #[dependency]
    pub dependencies: Vec<Handle<RhaiSource>>,
}

#[cfg(feature = "rhai")]
#[derive(Default, TypePath)]
pub struct RhaiSourceLoader;

/// Convert the resolved Bevy path into the stable identity used by Rhai imports.
/// The default Bevy source is the engine `lunco://` library, so it must retain
/// that scheme in the import registry and prepared-AST cache.
#[cfg(feature = "rhai")]
pub fn canonical_asset_id(path: &AssetPath<'_>) -> String {
    lunco_assets_core::engine_asset_uri(&lunco_assets_core::asset_path::anchor_of(path))
}

/// Runtime consumers admit their actual source/import graph through the shared
/// asset requirement owner. Catalog/preload reads never call this function.
#[cfg(feature = "rhai")]
pub fn required_source_data_wait(
    root: &Handle<RhaiSource>,
    assets: &Assets<RhaiSource>,
    server: &AssetServer,
    registry: Option<&lunco_assets_datasets::DatasetRegistry>,
    roots: Option<&lunco_assets_core::TwinRoots>,
    scene: Option<Entity>,
    commands: &mut Commands,
) -> Option<String> {
    let mut wait = None;
    let mut visited = std::collections::HashSet::new();
    let mut stack = vec![root.id()];
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        // Every source of the graph asks for its data, also once one waits.
        let source_wait = lunco_assets_datasets::required_asset_data_wait(
            id, server, registry, roots, scene, commands,
        );
        wait = wait.or(source_wait);
        if let Some(source) = assets.get(id) {
            stack.extend(source.dependencies.iter().map(Handle::id));
        }
    }
    wait
}

/// Schedule boundary for admitting manifest candidates through the authored
/// source-classification policy.
#[cfg(feature = "rhai")]
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RhaiSourceAdmissionSet;

/// Schedule boundary for publishing loaded Rhai source into the synchronous
/// import registry. Consumers that compile file-backed programs from an asset
/// event must run after this set so the dependency graph is visible to the
/// resolver.
#[cfg(feature = "rhai")]
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RhaiSourceAssetSet;

#[cfg(feature = "rhai")]
impl AssetLoader for RhaiSourceLoader {
    type Asset = RhaiSource;
    type Settings = ();
    type Error = anyhow::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        // The reader doubles its buffer as it fills, and the asset keeps the text.
        bytes.shrink_to_fit();
        let text = String::from_utf8(bytes)?;
        let importer = canonical_asset_id(load_context.path());
        let dependencies = load_import_dependencies(&text, load_context).await?;
        #[cfg(not(target_arch = "wasm32"))]
        let (text, ast) = AsyncComputeTaskPool::get()
            .spawn(async move { compile_rhai_source(text, importer) })
            .await?;
        #[cfg(target_arch = "wasm32")]
        let (text, ast) = compile_rhai_source(text, importer)?;
        Ok(RhaiSource {
            text,
            ast,
            dependencies,
        })
    }

    fn extensions(&self) -> &[&str] {
        &["rhai"]
    }
}

#[cfg(feature = "rhai")]
fn compile_rhai_source(
    text: String,
    importer: String,
) -> Result<(String, rhai::AST), anyhow::Error> {
    let mut engine = lunco_hooks_rhai::new_engine();
    lunco_hooks_rhai::rhai_limits::apply(&mut engine);
    let mut ast = lunco_scripting_rhai_core::compile_with_script_consts(&engine, &text)?;
    ast.set_source(&importer);
    Ok((text, ast))
}

/// Declare each literal import as a source dependency.
///
/// A bare name such as `import "assembly_edit"` is resolved at run time first
/// by the tool registry and then as a file beside the importer. A missing
/// sibling file therefore is not a load failure: the import belongs to the
/// registry, which resolves it or fails the import visibly when it executes.
/// A path or URI import always names a file, so a missing one fails the load.
/// Probing a sibling that exists also records it as a loader dependency, so
/// an edit to it reloads the importer.
#[cfg(feature = "rhai")]
async fn load_import_dependencies(
    source: &str,
    load_context: &mut LoadContext<'_>,
) -> Result<Vec<Handle<RhaiSource>>, anyhow::Error> {
    let mut dependencies = Vec::new();
    for (import, path) in import_dependency_paths(source, load_context.path())? {
        if registry_import_name(&import) {
            match load_context.read_asset_bytes(path.clone()).await {
                Ok(_) => {}
                Err(bevy::asset::ReadAssetBytesError::AssetReaderError(
                    bevy::asset::io::AssetReaderError::NotFound(_),
                )) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        dependencies.push(load_context.load(path));
    }
    Ok(dependencies)
}

/// The imports of a loaded script and of the files it imports that name neither
/// a file beside their script nor a registered library: pairs of the script's
/// canonical id and the imported name.
#[cfg(feature = "rhai")]
pub fn missing_library_imports(
    root: &Handle<RhaiSource>,
    assets: &Assets<RhaiSource>,
    server: &AssetServer,
    tools: &lunco_tools::ToolRegistry,
) -> BTreeSet<(String, String)> {
    let mut missing = BTreeSet::new();
    let mut visited = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(handle) = stack.pop() {
        if !visited.insert(handle.id()) {
            continue;
        }
        let (Some(source), Some(path)) = (assets.get(handle), server.get_path(handle.id())) else {
            continue;
        };
        stack.extend(&source.dependencies);
        // A text whose imports cannot be read does not load.
        let Ok(imports) = import_dependency_paths(&source.text, &path) else {
            continue;
        };
        let files: BTreeSet<String> = source
            .dependencies
            .iter()
            .filter_map(|dependency| server.get_path(dependency.id()))
            .map(|path| canonical_asset_id(&path))
            .collect();
        for (import, file) in imports {
            let name = import.strip_suffix(".rhai").unwrap_or(&import);
            if registry_import_name(&import)
                && !files.contains(&canonical_asset_id(&file))
                && tools.get(name).is_none()
            {
                missing.insert((canonical_asset_id(&path), import));
            }
        }
    }
    missing
}

/// Whether an import string can name a registered tool: no scheme, no folder.
#[cfg(feature = "rhai")]
fn registry_import_name(import: &str) -> bool {
    !import.contains("://") && !import.contains('/') && !import.contains('\\')
}

#[cfg(feature = "rhai")]
fn import_dependency_paths(
    source: &str,
    origin: &AssetPath<'_>,
) -> Result<Vec<(String, AssetPath<'static>)>, anyhow::Error> {
    let importer = canonical_asset_id(origin);
    let paths = lunco_scripting_rhai_core::module_resolver::imported_paths(source)
        .map_err(|error| anyhow::anyhow!("cannot inspect Rhai imports in {importer}: {error}"))?;
    paths
        .into_iter()
        .map(|path| {
            let canonical = lunco_assets_runtime::script_source::ScriptSources::canonical_id(
                &path,
                Some(&importer),
                "rhai",
            );
            // The script owner has already resolved the complete source path,
            // including its root-relative/default-source rule and extension. Hand
            // that reference to the asset owner without applying a second anchor;
            // filenames are paths, while interpreter/cache identities remain keys.
            lunco_assets_core::asset_path::load_asset_path(&canonical, None, None, None)
                .map(|asset| (path, asset))
                .map_err(anyhow::Error::from)
        })
        .collect()
}

/// Handles for application-owned Rhai sources selected by the authored startup
/// classification policy from the runtime asset manifest. Keeping the handles
/// alive makes the Bevy asset graph retain source text, prepared ASTs, and their
/// literal import dependencies. The manifest supplies
/// candidates; the policy decides which sources belong to the startup runtime.
#[cfg(feature = "rhai")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProcessedRhaiSource {
    pub(crate) text: String,
    pub(crate) role: Option<ScriptSourceRole>,
}

#[cfg(feature = "rhai")]
#[derive(Resource, Default)]
pub struct BuiltinRhaiAssets {
    pub(crate) handles: BTreeMap<String, Handle<RhaiSource>>,
    pub(crate) processed: HashMap<String, ProcessedRhaiSource>,
    /// Authored roles selected for the current manifest and policy revision.
    /// Preparation consumes the same decisions instead of invoking the policy
    /// again for every admitted source.
    pub(crate) classified_roles: HashMap<String, Result<ScriptSourceRole, String>>,
    /// Monotonic admission revision. The source policy is evaluated only when
    /// the manifest or its hook implementation changes, not once per update.
    pub(crate) admission_revision: u64,
    pub(crate) prepared_revision: u64,
    pub(crate) prepared_asset_revision: u64,
    manifest_revision: u64,
    /// Committed effective policy revision used for source admission. This is
    /// not the low-level hook registry generation: one policy transaction may
    /// replace many hooks, but it must admit assets only once.
    policy_revision: u64,
    /// A policy-layer handoff can temporarily remove the classifier without
    /// changing the final effective policy revision. Re-admit sources when the
    /// hook returns after a transient empty classification retires tools.
    classifier_present: bool,
}

/// Monotonic asset-event revision consumed by the application-level prelude
/// preparation pass. Publishing remains event-driven; consumers can use this
/// revision as a cheap run condition without each owning another message scan.
#[cfg(feature = "rhai")]
#[derive(Resource, Default)]
pub struct RhaiSourceAssetRevision(pub(crate) u64);

#[cfg(feature = "rhai")]
#[derive(Resource, Default)]
struct RhaiSourceAssetIdentities {
    // `AssetServer::get_path` is unavailable after final handle release, so
    // retain the canonical route captured while the asset is live.
    canonical_by_asset: HashMap<AssetId<RhaiSource>, String>,
    current_asset_by_canonical: HashMap<String, AssetId<RhaiSource>>,
}

#[cfg(feature = "rhai")]
enum SourceAssetRetirement {
    Current(String),
    Superseded,
}

#[cfg(feature = "rhai")]
impl RhaiSourceAssetIdentities {
    fn register(&mut self, id: AssetId<RhaiSource>, canonical: &str) {
        let canonical = canonical.to_owned();
        if let Some(previous) = self.canonical_by_asset.insert(id, canonical.clone()) {
            if previous != canonical && self.current_asset_by_canonical.get(&previous) == Some(&id)
            {
                self.current_asset_by_canonical.remove(&previous);
            }
        }
        self.current_asset_by_canonical.insert(canonical, id);
    }

    fn retire_removed(&mut self, id: AssetId<RhaiSource>) -> Option<SourceAssetRetirement> {
        let canonical = self.canonical_by_asset.remove(&id)?;
        if self.current_asset_by_canonical.get(&canonical) == Some(&id) {
            self.current_asset_by_canonical.remove(&canonical);
            Some(SourceAssetRetirement::Current(canonical))
        } else {
            Some(SourceAssetRetirement::Superseded)
        }
    }
}

/// Discover authored Rhai candidates from the authoritative asset manifest and
/// request only sources that the startup classification policy admits. This
/// also works when the manifest arrives asynchronously on wasm; no directory
/// scan or compiled file list is required. Explicit scenario and scene loads
/// retain their own asset ownership path and are not admitted here implicitly.
#[cfg(feature = "rhai")]
fn request_builtin_rhai_assets(
    manifest: Option<Res<lunco_assets_runtime::discovery::AssetManifest>>,
    asset_server: Option<Res<AssetServer>>,
    policy: Option<Res<crate::policy::ScriptedPolicyRegistry>>,
    mut builtins: ResMut<BuiltinRhaiAssets>,
    hooks: Res<lunco_hooks::HookRegistry>,
    mut commands: Commands,
) {
    let Some(manifest) = manifest else {
        return;
    };
    if !manifest.ready() {
        return;
    }
    let Some(asset_server) = asset_server else {
        warn_once!("[rhai] built-in sources cannot load: AssetServer is not installed");
        return;
    };
    if hooks.get(crate::tool_libs::SOURCE_CLASSIFY_HOOK).is_none() {
        warn_once!(
            "[rhai] built-in source admission is waiting for the required authored classification policy"
        );
        return;
    }

    let policy_revision = policy.as_deref().map_or(0, |policy| policy.revision);
    let manifest_revision = manifest.revision();
    let classifier_present = hooks.get(crate::tool_libs::SOURCE_CLASSIFY_HOOK).is_some();
    if builtins.admission_revision != 0
        && builtins.manifest_revision == manifest_revision
        && builtins.policy_revision == policy_revision
        && builtins.classifier_present == classifier_present
    {
        return;
    }
    builtins.manifest_revision = manifest_revision;
    builtins.policy_revision = policy_revision;
    builtins.classifier_present = classifier_present;
    builtins.admission_revision = builtins.admission_revision.wrapping_add(1);

    // The manifest is only an inventory. The authored policy owns the
    // extension and path decision, so this loop does not grow a Rust-side
    // allow-list as new source classes are authored.
    builtins.classified_roles.clear();
    let mut admitted_ids = BTreeSet::new();
    for rel in manifest.engine_rels() {
        let rel = rel.clone();
        let admitted = match crate::tool_libs::classify_source(&hooks, &rel) {
            Ok(Some(role)) => {
                builtins.classified_roles.insert(rel.clone(), Ok(role));
                true
            }
            Ok(None) => false,
            Err(error) => {
                builtins
                    .classified_roles
                    .insert(rel.clone(), Err(error.clone()));
                // Keep the candidate alive so `prepare_builtin_rhai_assets`
                // reports the typed classification failure and closes the
                // runtime. A malformed policy result must not disappear as
                // if the source had been intentionally ignored.
                warn_once!("[rhai] startup source classification rejected `{rel}`: {error}");
                true
            }
        };
        if !admitted {
            continue;
        }
        admitted_ids.insert(rel.clone());
        let uri = lunco_assets_core::engine_asset_uri(&rel);
        let path = match lunco_assets_core::asset_path::load_asset_path(&uri, None, None, None) {
            Ok(path) => path,
            Err(error) => {
                builtins
                    .classified_roles
                    .insert(rel.clone(), Err(error.to_string()));
                lunco_core::trigger_runtime_error(
                    &mut commands,
                    "rhai-source-address-invalid",
                    format!("{rel}: {error}"),
                );
                continue;
            }
        };
        builtins
            .handles
            .entry(rel.clone())
            .or_insert_with(|| asset_server.load::<RhaiSource>(path));
    }

    // Policy replacement is a real lifecycle change: release built-in handles
    // that the new policy no longer admits. Explicit scenario handles are
    // owned by their requesting entities and are unaffected by this pruning.
    builtins.handles.retain(|rel, _| admitted_ids.contains(rel));
    // Keep processed entries for one preparation pass. That pass owns the
    // standard-tool retirement after it can compare the old role with the new
    // policy result; dropping the record here would leave a retired tool in
    // the visible registry.
}

/// Publish every loaded `.rhai` asset into the registry that backs `import`.
///
/// **Event-driven, not per-tick**: this wakes only when an asset actually appears
/// or changes, so the steady-state cost is nothing. That is also what makes
/// hot-reload fall out for free — `Modified` re-registers the new text, and the
/// resolver's memo (which stores the source it compiled) recompiles on the diff.
///
/// Registration is keyed by the asset's own canonical id
/// (`canonical_asset_id`) — the same identity used by Rhai imports — so a script
/// is importable by exactly the path that names it,
/// through whatever source it came from: `lunco://`, `twin://` for a campaign repo
/// outside the engine tree, or a peer's synced content mounted as a Twin.
///
/// The root scenario handle is owned by the scenario entity's
/// [`crate::commands::ScenarioAssetHandle`], while imported handles are retained
/// by `RhaiSource.dependencies`. When the complete handle graph is dropped,
/// the `Removed` event retires the canonical id from the synchronous registry.
#[cfg(feature = "rhai")]
fn publish_rhai_sources(
    mut events: MessageReader<AssetEvent<RhaiSource>>,
    assets: Res<Assets<RhaiSource>>,
    asset_server: Res<AssetServer>,
    sources: Res<lunco_assets_runtime::script_source::ScriptSources>,
    mut registry: ResMut<lunco_scripting::ScriptRegistry>,
    mut driver: Option<
        ResMut<lunco_scripting::scenario::ScenarioDriver<crate::world_bridge::RhaiScenarioRuntime>>,
    >,
    mut revision: ResMut<RhaiSourceAssetRevision>,
    mut identities: ResMut<RhaiSourceAssetIdentities>,
) {
    let mut changed = false;
    for ev in events.read() {
        match ev {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                changed = true;
                // The root and every dependency are held by real ECS owners. A
                // missing value here is an engine lifecycle violation, not a cache
                // miss to paper over.
                let Some(src) = assets.get(*id) else {
                    warn!(
                        "[rhai] change event for {id:?} but the asset is gone; \
                         it is not importable or hot-reloadable"
                    );
                    continue;
                };
                let Some(path) = asset_server.get_path(*id) else {
                    warn!("[rhai] loaded script {id:?} has no asset path — not importable");
                    continue;
                };
                let canonical = canonical_asset_id(&path);
                identities.register(*id, &canonical);
                debug!("[rhai] script available for import: {canonical}");
                if let Some(driver) = driver.as_deref_mut() {
                    driver.runtime.commit_source_asset(&canonical, src);
                }
                publish_rhai_source(&canonical, &src.text, &sources, &mut registry);
            }
            AssetEvent::Removed { id } => {
                changed = true;
                match identities.retire_removed(*id) {
                    Some(SourceAssetRetirement::Current(canonical)) => {
                        if sources.remove(&canonical) {
                            if let Some(driver) = driver.as_deref_mut() {
                                driver.runtime.retire_source_asset(&canonical);
                            }
                            debug!("[rhai] retired script source: {canonical}");
                        }
                    }
                    Some(SourceAssetRetirement::Superseded) => {
                        debug!("[rhai] ignored stale removal for replaced script asset {id:?}");
                    }
                    None => {
                        warn!(
                            "[rhai] removed script {id:?} has no published source identity; \
                             its registry entry cannot be retired"
                        );
                    }
                }
            }
            AssetEvent::Unused { .. } => {}
            AssetEvent::LoadedWithDependencies { .. } => changed = true,
        }
    }
    if changed {
        revision.0 = revision.0.wrapping_add(1);
    }
}

/// Publish one authoritative asset revision to both consumers of Rhai source.
///
/// `ScriptSources` serves synchronous `import` resolution. `ScriptRegistry`
/// serves already-attached scenario programs. They deliberately share the same
/// canonical asset identity: when Bevy reports a changed asset, every live
/// document carrying that identity must advance to those bytes. Advancing the
/// document generation is the normal scenario invalidation mechanism, so the
/// lifecycle driver performs the existing `on_stop -> compile -> on_start`
/// transition and the content-addressed compile cache naturally selects the new
/// program.
#[cfg(feature = "rhai")]
fn publish_rhai_source(
    canonical: &str,
    text: &str,
    sources: &lunco_assets_runtime::script_source::ScriptSources,
    registry: &mut lunco_scripting::ScriptRegistry,
) {
    sources.insert_if_changed(canonical, text);

    let docs: Vec<_> = registry
        .documents
        .iter()
        .filter(|(_, host)| {
            host.document().asset_id.as_deref() == Some(canonical) && host.document().source != text
        })
        .map(|(id, _)| *id)
        .collect();
    let mut replaced = 0usize;
    for doc in docs {
        let before = registry
            .documents
            .get(&doc)
            .map(|host| host.generation())
            .unwrap_or_default();
        // Asset events are the external-source side of the existing document
        // lifecycle. The registry refresh replaces the clean base and advances
        // its generation; it is not an editor mutation and therefore does not
        // mint a second source ownership path or pollute undo history.
        if registry.reload_external_source(doc, text)
            && registry
                .documents
                .get(&doc)
                .is_some_and(|host| host.generation() != before)
        {
            replaced += 1;
        }
    }

    if replaced != 0 {
        info!("[rhai] replaced {replaced} running scenario program(s) from asset {canonical}");
    }
}

/// Plugin that registers the `.rhai` asset loader. Pulled in by
/// [`crate::LunCoScriptingRhaiRuntimePlugin`].
#[cfg(feature = "rhai")]
pub struct RhaiSourceAssetPlugin;

#[cfg(feature = "rhai")]
impl Plugin for RhaiSourceAssetPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<RhaiSource>()
            .init_asset_loader::<RhaiSourceLoader>()
            .init_resource::<BuiltinRhaiAssets>()
            .init_resource::<RhaiSourceAssetRevision>()
            .init_resource::<RhaiSourceAssetIdentities>()
            .configure_sets(Update, (RhaiSourceAdmissionSet, RhaiSourceAssetSet).chain())
            .add_systems(
                Update,
                request_builtin_rhai_assets.in_set(RhaiSourceAdmissionSet),
            )
            .add_systems(
                Update,
                (publish_rhai_sources,)
                    .in_set(RhaiSourceAssetSet)
                    .run_if(resource_exists::<lunco_assets_runtime::script_source::ScriptSources>),
            )
            .add_systems(
                Update,
                report_rhai_source_load_failures
                    .run_if(on_message::<bevy::asset::AssetLoadFailedEvent<RhaiSource>>),
            );
    }
}

/// Raise each failed script load, such as a syntax error after an edit, as a
/// warning in Recent Events. The file is named by its Twin and path, never by
/// the Twin's mount identity.
#[cfg(feature = "rhai")]
fn report_rhai_source_load_failures(
    mut failures: MessageReader<bevy::asset::AssetLoadFailedEvent<RhaiSource>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mut commands: Commands,
) {
    let roots = roots.as_deref();
    // Bevy can report one failed reload more than once in a frame.
    let mut reported = BTreeSet::new();
    for failure in failures.read() {
        let source = canonical_asset_id(&failure.path);
        if !reported.insert(source.clone()) {
            continue;
        }
        let file = lunco_assets_core::asset_path::display_source_path(&source, roots);
        let reason = match &failure.error {
            bevy::asset::AssetLoadError::AssetLoaderError(error) => error.error().to_string(),
            error => error.to_string(),
        };
        let reason = lunco_assets_core::asset_path::display_source_text(&reason, roots);
        commands.trigger(lunco_telemetry_core::TelemetryEvent {
            name: "script.load-failed".to_owned(),
            source: 0,
            severity: lunco_telemetry_core::Severity::Warning,
            data: lunco_telemetry_core::TelemetryValue::String(format!(
                "Script {file} failed to load: {reason}"
            )),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        });
    }
}

#[cfg(all(test, feature = "rhai"))]
mod tests {
    use super::*;

    #[test]
    fn stale_asset_removal_cannot_retire_a_replacement_source() {
        let mut identities = RhaiSourceAssetIdentities::default();
        let first = AssetId::<RhaiSource>::from(bevy::asset::AssetIndex::from_bits(1));
        let second = AssetId::<RhaiSource>::from(bevy::asset::AssetIndex::from_bits(2));
        let canonical = "twin://tests/shared.rhai";

        identities.register(first, canonical);
        identities.register(second, canonical);

        assert!(matches!(
            identities.retire_removed(first),
            Some(SourceAssetRetirement::Superseded)
        ));
        assert!(matches!(
            identities.retire_removed(second),
            Some(SourceAssetRetirement::Current(id)) if id == canonical
        ));
    }

    #[test]
    fn canonical_asset_id_qualifies_the_default_engine_source() {
        let path = AssetPath::parse("scripting/tools/assembly_edit.rhai").into_owned();
        assert_eq!(
            canonical_asset_id(&path),
            "lunco://scripting/tools/assembly_edit.rhai"
        );
    }

    #[test]
    fn canonical_asset_id_preserves_twin_source_identity() {
        let path = AssetPath::parse("twin://mission/tools/editor.rhai").into_owned();
        assert_eq!(
            canonical_asset_id(&path),
            "twin://mission/tools/editor.rhai"
        );
    }

    #[test]
    fn imported_assets_use_the_importers_canonical_source() {
        assert_eq!(
            import_dependency_paths(
                r#"import "helpers" as helpers; import "/scripting/lib/shots" as shots;"#,
                &AssetPath::parse("twin://mission/main.rhai"),
            )
            .unwrap(),
            [
                (
                    "helpers".to_owned(),
                    AssetPath::parse("twin://mission/helpers.rhai")
                ),
                (
                    "/scripting/lib/shots".to_owned(),
                    AssetPath::parse("scripting/lib/shots.rhai")
                )
            ]
        );
    }

    #[test]
    fn only_a_bare_import_can_name_a_registered_tool() {
        assert!(registry_import_name("assembly_edit"));
        assert!(registry_import_name("assembly_edit.rhai"));
        assert!(!registry_import_name("./driver_setup"));
        assert!(!registry_import_name("../tools/wheel_state"));
        assert!(!registry_import_name(
            "lunco://scripting/tools/modelica_editor"
        ));
    }
    #[test]
    fn imported_assets_preserve_source_parent_and_filename_characters() {
        let origin =
            AssetPath::from_path_buf(std::path::PathBuf::from("mission/# 100% 月/main.rhai"))
                .with_source(lunco_assets_core::TWIN_SCHEME);
        let paths: Vec<_> = import_dependency_paths(r##"import "helpers#%" as helpers;"##, &origin)
            .expect("literal import")
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].source(), origin.source());
        assert_eq!(
            paths[0].path(),
            std::path::Path::new("mission/# 100% 月/helpers#%.rhai")
        );
        assert_eq!(paths[0].label(), None);
        assert_eq!(
            canonical_asset_id(&paths[0]),
            "twin://mission/# 100% 月/helpers#%.rhai"
        );
    }
}
