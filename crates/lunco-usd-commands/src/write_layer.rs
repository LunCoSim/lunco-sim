//! `WriteUsdLayer`: check a whole USD text layer and write it to its file.
//!
//! A worker parses the text and composes it from the place it will have on
//! disk, so relative references resolve before the file exists. The owner
//! thread then writes the file and refreshes the document that has it open.
//! One request is in work at a time: the next is checked against the files the
//! previous one wrote.

use bevy::prelude::*;
use lunco_core::{ActiveCommandId, CommandResults, on_command, register_commands};
use lunco_usd_core::commands::WriteUsdLayer;

pub(crate) fn install(app: &mut App) {
    #[cfg(not(target_arch = "wasm32"))]
    app.init_resource::<native::LayerWrites>()
        .add_systems(Update, native::advance.run_if(native::has_work));
    register_all_commands(app);
}

register_commands!(on_write_usd_layer);

#[cfg(target_arch = "wasm32")]
#[on_command(WriteUsdLayer)]
fn on_write_usd_layer(_: On<WriteUsdLayer>) -> Result<lunco_command_contracts::Ack, String> {
    Err("local USD file saving is unavailable on wasm".into())
}

#[cfg(not(target_arch = "wasm32"))]
#[on_command(WriteUsdLayer)]
fn on_write_usd_layer(
    trigger: On<WriteUsdLayer>,
    active: Res<ActiveCommandId>,
    mut results: ResMut<CommandResults>,
    mut writes: ResMut<native::LayerWrites>,
) {
    if let Some(id) = active.get() {
        results.insert(id, lunco_core::CommandOutcome::Pending);
    }
    writes.push(trigger.event().clone(), active.get());
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::collections::{BTreeSet, VecDeque};
    use std::path::{Path, PathBuf};

    use bevy::prelude::*;
    use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
    use lunco_command_contracts::{Ack, OpId, Reject};
    use lunco_core::{CommandOutcome, CommandResults};
    use lunco_doc::{DocumentId, DocumentOrigin};
    use lunco_doc_bevy::DocumentRegistry;
    use lunco_storage::Storage as _;
    use lunco_usd_compose::canonicalize_at;
    use lunco_usd_document::document::{PreparedUsdSource, UsdDocument};
    use lunco_workspace::WorkspaceResource;
    use openusd::pcp::CompositionDiagnostic;

    use super::WriteUsdLayer;

    #[derive(Resource, Default)]
    pub(super) struct LayerWrites {
        waiting: VecDeque<(WriteUsdLayer, Option<u64>)>,
        checking: Option<Checking>,
    }

    impl LayerWrites {
        pub(super) fn push(&mut self, request: WriteUsdLayer, command: Option<u64>) {
            self.waiting.push_back((request, command));
        }
    }

    struct Checking {
        command: Option<u64>,
        path: PathBuf,
        task: Task<Result<CheckedLayer, String>>,
    }

    struct CheckedLayer {
        source: PreparedUsdSource,
        warnings: Vec<String>,
    }

    pub(super) fn has_work(writes: Res<LayerWrites>) -> bool {
        writes.checking.is_some() || !writes.waiting.is_empty()
    }

    /// Finish the checked request, then start the next one.
    pub(super) fn advance(world: &mut World) {
        if let Some(mut checking) = world.resource_mut::<LayerWrites>().checking.take() {
            let Some(checked) = block_on(future::poll_once(&mut checking.task)) else {
                world.resource_mut::<LayerWrites>().checking = Some(checking);
                return;
            };
            let result = checked
                .map_err(refused)
                .and_then(|layer| commit(world, &checking.path, layer));
            finish(world, checking.command, &checking.path, result);
        }
        while let Some((request, command)) = world.resource_mut::<LayerWrites>().waiting.pop_front()
        {
            let named = PathBuf::from(&request.path);
            match start(world, request, command) {
                Ok(checking) => {
                    world.resource_mut::<LayerWrites>().checking = Some(checking);
                    return;
                }
                Err(error) => finish(world, command, &named, Err(refused(error))),
            }
        }
    }

    /// The request cannot be carried out as it was asked.
    fn refused(reason: String) -> CommandOutcome {
        CommandOutcome::Rejected(Reject::InvalidOp(reason))
    }

    fn finish(
        world: &mut World,
        command: Option<u64>,
        path: &Path,
        result: Result<Ack, CommandOutcome>,
    ) {
        let outcome = match result {
            Ok(ack) => {
                info!("[WriteUsdLayer] wrote {}", path.display());
                CommandOutcome::Succeeded(ack)
            }
            Err(outcome) => {
                warn!("[WriteUsdLayer] {}: {outcome:?}", path.display());
                outcome
            }
        };
        if let Some(id) = command {
            world.resource_mut::<CommandResults>().insert(id, outcome);
        }
    }

    fn start(
        world: &World,
        request: WriteUsdLayer,
        command: Option<u64>,
    ) -> Result<Checking, String> {
        let path = target_file(world, &request.path)?;
        crate::refuse_dependency_file(world.get_resource::<lunco_assets_core::TwinRoots>(), &path)?;
        refuse_protected_document(world, &path)?;
        let twin = world
            .get_resource::<WorkspaceResource>()
            .and_then(|workspace| {
                // A new file belongs to the Twin of the folder it is made in.
                let existing = path
                    .ancestors()
                    .find(|path| lunco_storage::canonicalize_file_path(path).is_ok())?;
                let handle = lunco_storage::StorageHandle::File(existing.to_path_buf());
                workspace
                    .twins()
                    .find_map(|(_, twin)| twin.find_owning(&handle))
            });
        let (root_id, assets, scope) = crate::file_composition_context(world, twin, path.clone())?;
        let roots = world
            .get_resource::<lunco_assets_core::TwinRoots>()
            .cloned();
        let text = request.text;
        let task = AsyncComputeTaskPool::get().spawn(async move {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check(
                    &root_id,
                    text,
                    assets.as_deref(),
                    scope.as_ref(),
                    roots.as_ref(),
                )
            }))
            .unwrap_or_else(|_| Err("checking the layer panicked".to_owned()))
        });
        Ok(Checking {
            command,
            path,
            task,
        })
    }

    /// The canonical file `address` names. The file and its last folders may
    /// not exist yet.
    fn target_file(world: &World, address: &str) -> Result<PathBuf, String> {
        let path = if let Some(path) =
            lunco_storage::file_uri_to_path(address).map_err(|error| error.to_string())?
        {
            path
        } else if lunco_assets_core::has_scheme(address) {
            if lunco_assets_core::parse_twin_uri(address).is_some() {
                twin_file(world, address)?
            } else {
                world
                    .get_resource::<lunco_assets_core::SchemeRegistry>()
                    .ok_or("the asset scheme registry is not installed")?
                    .local_path(address)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| {
                        format!(
                            "`{address}` names no existing file; name a new one by its absolute path or `twin://` address"
                        )
                    })?
            }
        } else {
            PathBuf::from(address)
        };
        let extension = path.extension().and_then(|extension| extension.to_str());
        if !extension.is_some_and(|name| {
            ["usda", "usd"]
                .iter()
                .any(|usd| name.eq_ignore_ascii_case(usd))
        }) {
            return Err("a text layer needs a `.usda` or `.usd` file name".to_owned());
        }
        if !path.is_absolute() {
            return Err(
                "the path must be absolute, a `file://` URI, or an asset address".to_owned(),
            );
        }
        if path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        {
            return Err("the path must not contain `..`".to_owned());
        }
        canonical_target(&path)
    }

    /// Canonicalize what exists of `path`; a new file keeps its new folder names.
    fn canonical_target(path: &Path) -> Result<PathBuf, String> {
        for existing in path.ancestors() {
            match lunco_storage::canonicalize_file_path(existing) {
                Ok(canonical) => {
                    let new = path
                        .strip_prefix(existing)
                        .expect("an ancestor is a prefix of its path");
                    // Joining an empty path would add a trailing separator.
                    return Ok(if new.as_os_str().is_empty() {
                        canonical
                    } else {
                        canonical.join(new)
                    });
                }
                Err(lunco_storage::StorageError::Io(error))
                    if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!("cannot resolve {}: {error}", existing.display()));
                }
            }
        }
        Err(format!("cannot resolve {}", path.display()))
    }

    /// The file a `twin://` address names. A new file belongs beneath the Twin's
    /// root; one a dataset owns is delivered by that dataset.
    fn twin_file(world: &World, address: &str) -> Result<PathBuf, String> {
        let roots = world
            .get_resource::<lunco_assets_core::TwinRoots>()
            .ok_or("no Twin is open")?;
        let load = lunco_assets_core::asset_path::anchor_of(
            &lunco_assets_core::asset_path::load_source_uri(address, Some(roots))
                .map_err(|error| error.to_string())?,
        );
        let (authority, relative) = lunco_assets_core::parse_twin_uri(&load)
            .ok_or_else(|| format!("`{address}` names no file in a Twin"))?;
        let relative = Path::new(relative);
        if let Some(existing) = roots
            .resolve_file(authority, relative)
            .map_err(|error| error.to_string())?
        {
            return Ok(existing);
        }
        if roots
            .has_asset_route(authority, relative)
            .map_err(|error| error.to_string())?
        {
            return Err(format!("`{address}` belongs to a dataset of the Twin"));
        }
        let root = roots
            .root_for(authority)
            .map_err(|error| error.to_string())?
            .ok_or("the Twin is no longer open")?;
        let file = canonical_target(&root.join(relative))?;
        if !file.starts_with(&root) {
            return Err(format!("`{address}` leads out of the Twin"));
        }
        Ok(file)
    }

    /// The open document of `path`, unless writing the file would lose its
    /// edits or change a read-only source.
    fn refuse_protected_document(world: &World, path: &Path) -> Result<Option<DocumentId>, String> {
        let registry = world.resource::<DocumentRegistry<UsdDocument>>();
        let Some(doc) = registry.doc_for_file(path) else {
            return Ok(None);
        };
        let document = registry
            .host(doc)
            .expect("the registry lists open documents")
            .document();
        if matches!(
            document.origin(),
            DocumentOrigin::File {
                writable: false,
                ..
            }
        ) {
            return Err(format!(
                "document {} has this file open read-only",
                doc.raw()
            ));
        }
        if document.is_dirty() {
            return Err(format!(
                "document {} has this file open with unsaved edits; save or discard them first",
                doc.raw()
            ));
        }
        Ok(Some(doc))
    }

    /// Parse and compose the layer as the file `root_id` will hold it.
    fn check(
        root_id: &str,
        text: String,
        assets: Option<&Path>,
        scope: Option<&lunco_assets_core::TwinReadScope>,
        roots: Option<&lunco_assets_core::TwinRoots>,
    ) -> Result<CheckedLayer, String> {
        let data = lunco_usd_compose::parse_usda(&text).map_err(|error| error.to_string())?;
        let references =
            lunco_usd_compose::layer_dependency_paths(&data).map_err(|error| error.to_string())?;
        crate::validate_portable_references(&references, roots)?;
        let source = PreparedUsdSource::from_bytes(text.clone().into_bytes())?;
        let recipe = lunco_usd_compose::recipe_from_bytes_with_roots(
            root_id,
            text.clone().into_bytes(),
            assets,
            scope,
            Default::default(),
        )
        .map_err(|error| error.to_string())?;
        // The recipe names the root layer by its canonical identity.
        let root_id = recipe.root_id.clone();
        let anchor = openusd::ar::ResolvedPath::new(&root_id);
        let spelling = |layer: &str| {
            references
                .iter()
                .find(|written| canonicalize_at(written, Some(&anchor)).is_ok_and(|id| id == layer))
                .map(|written| format!("@{written}@"))
        };
        let mut errors = BTreeSet::new();
        let mut warnings = BTreeSet::new();
        for missing in &recipe.dependency_diagnostics {
            if missing.referring_layer == root_id {
                let written = spelling(&missing.dependency)
                    .unwrap_or_else(|| format!("@{}@", missing.dependency));
                errors.insert(at_line(
                    &text,
                    &written,
                    format!("the referenced layer {written} was not found"),
                ));
            } else {
                warnings.insert(missing.to_string());
            }
        }
        let (stage, _) =
            lunco_usd_compose::open_recipe(recipe, lunco_usd_authoring::schema::native_registry())
                .map_err(|error| error.to_string())?;
        // Composition reports a prim's broken arcs once the prim is visited.
        stage
            .traverse(openusd::usd::PrimPredicate::ALL, |_| {})
            .map_err(|error| error.to_string())?;
        for diagnostic in stage.composition_errors() {
            match &diagnostic {
                // The dependency scan above already reported missing layers.
                CompositionDiagnostic::UnresolvedLayer { .. } => {}
                CompositionDiagnostic::UnresolvedPrimPath {
                    target_layer,
                    prim_path,
                    introduced_by,
                    site_path,
                    ..
                } if *introduced_by == root_id => {
                    let layer = spelling(target_layer).unwrap_or_default();
                    let written = format!("{layer}<{prim_path}>");
                    errors.insert(at_line(
                        &text,
                        &written,
                        format!("{written}, referenced by {site_path}, has no such prim"),
                    ));
                }
                CompositionDiagnostic::UnresolvedDefaultPrim {
                    layer_id,
                    site_path,
                    ..
                } if data.spec(site_path).is_some() && spelling(layer_id).is_some() => {
                    let written = spelling(layer_id).unwrap_or_default();
                    errors.insert(at_line(
                        &text,
                        &written,
                        format!(
                            "{written}, referenced by {site_path}, has no default prim; \
                             name a prim, as in {written}</Name>"
                        ),
                    ));
                }
                other => {
                    warnings.insert(other.to_string());
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors.into_iter().collect::<Vec<_>>().join("; "));
        }
        let warnings = warnings
            .into_iter()
            .map(|warning| match roots {
                Some(roots) => roots
                    .stable_source_text(&warning)
                    .map_err(|error| error.to_string()),
                None => Ok(warning),
            })
            .collect::<Result<_, _>>()?;
        Ok(CheckedLayer { source, warnings })
    }

    /// Prefix `message` with the first line of `text` that writes `needle`
    /// outside a comment line.
    pub(super) fn at_line(text: &str, needle: &str, message: String) -> String {
        let line = text
            .lines()
            .position(|line| !line.trim_start().starts_with('#') && line.contains(needle));
        match line {
            Some(index) => format!("line {}: {message}", index + 1),
            None => message,
        }
    }

    /// Write the checked layer and hand it to the document that has it open.
    fn commit(world: &mut World, path: &Path, layer: CheckedLayer) -> Result<Ack, CommandOutcome> {
        // The document may have changed while the worker was checking.
        let open = refuse_protected_document(world, path).map_err(refused)?;
        let CheckedLayer { source, warnings } = layer;
        let bytes = source.source_bytes().to_vec();
        let created = !path.exists();
        lunco_storage::FileStorage::new()
            .write_sync(
                &lunco_storage::StorageHandle::File(path.to_path_buf()),
                &bytes,
            )
            .map_err(|error| {
                CommandOutcome::Failed(format!("write {}: {error}", path.display()))
            })?;
        if created && let Some(mut workspace) = world.get_resource_mut::<WorkspaceResource>() {
            let owners: Vec<_> = workspace
                .twins()
                .filter(|(_, twin)| path.starts_with(&twin.root))
                .map(|(id, _)| id)
                .collect();
            for id in owners {
                if let Some(twin) = workspace.twin_mut(id) {
                    twin.index_file(path);
                }
            }
        }
        let mut answer = vec![
            (
                "path".to_owned(),
                lunco_api_core::ApiValue::Str(path.display().to_string()),
            ),
            (
                "created".to_owned(),
                lunco_api_core::ApiValue::Bool(created),
            ),
            (
                "warnings".to_owned(),
                lunco_api_core::ApiValue::Array(
                    warnings
                        .into_iter()
                        .map(lunco_api_core::ApiValue::Str)
                        .collect(),
                ),
            ),
        ];
        if let Some(doc) = open {
            let mut registry = world.resource_mut::<DocumentRegistry<UsdDocument>>();
            registry.open_prepared_file(path.to_path_buf(), source, true);
            registry.note_saved(doc);
            crate::publish_saved_twin_source(
                doc,
                path,
                bytes,
                world.get_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>(),
                world.get_resource::<lunco_assets_core::TwinRoots>(),
            )
            .map_err(CommandOutcome::Failed)?;
            world.trigger(lunco_doc_bevy::DocumentSaved::local(doc));
            answer.push((
                "doc_id".to_owned(),
                lunco_api_core::ApiValue::UInt(doc.raw()),
            ));
        }
        Ok(Ack::with_data(
            OpId::new(),
            lunco_api_core::ApiValue::Map(answer),
        ))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #[test]
    fn an_error_names_the_line_that_writes_the_reference() {
        let text = "#usda 1.0\n# @./a.usda@ is described here\ndef \"A\" (\n    references = @./a.usda@\n) {}\n";
        assert_eq!(
            super::native::at_line(text, "@./a.usda@", "missing".into()),
            "line 4: missing"
        );
        assert_eq!(
            super::native::at_line(text, "@./b.usda@", "missing".into()),
            "missing"
        );
    }
}
