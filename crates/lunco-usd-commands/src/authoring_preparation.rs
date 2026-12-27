//! Resolver admission for atomic document commands. Workers only read immutable
//! layer snapshots. The command owner validates the exact lease before commit.

use super::*;
use lunco_core::{AppSceneExt, SceneResource, SceneTeardown};
use lunco_core_runtime::{
    AsyncWorkAdmission, AsyncWorkAdmissionPlugin, AsyncWorkKey, AsyncWorkKind, AsyncWorkPriority,
    SimulationProgress, SimulationProgressKey, SimulationProgressOwner,
};
use lunco_usd_compose::recipe::StageRecipe;
use lunco_workspace::PinnedDocumentRuntimeOwner;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

type Commit = Box<dyn FnOnce(&mut World) -> Result<Ack, String> + Send + Sync>;

/// How many times one edit is prepared again because the stage that composes
/// its document changed while the worker ran.
const MAX_STAGE_CHANGES: u32 = 8;

#[derive(Clone, Copy)]
enum OperationLifetime {
    Document,
    Scene(Option<u64>),
}

pub(super) struct DocumentLease {
    lifetime: OperationLifetime,
    owner: PinnedDocumentRuntimeOwner,
    generation: u64,
    revisions: (u64, u64, u64),
    origin: DocumentOrigin,
    stage: Option<bevy::asset::AssetId<UsdStageAsset>>,
    stage_identity: Option<u64>,
    recipe_revision: Option<(u64, u64)>,
}

impl DocumentLease {
    pub(super) fn capture(world: &World, doc: DocumentId) -> Result<Self, String> {
        let host = world
            .resource::<DocumentRegistry<UsdDocument>>()
            .host(doc)
            .ok_or_else(|| format!("USD document {doc} is not open"))?;
        let document = host.document();
        let stage = world
            .get_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
            .and_then(|backed| lunco_usd_bevy_twin::stage_asset_for_document(backed, doc));
        let canonical = lunco_usd_bevy_twin::canonical_stage_for_document(world, doc);
        Ok(Self {
            lifetime: if stage
                .is_some_and(|stage| lunco_usd_bevy_scene::is_mounted_scene_stage(world, stage))
            {
                OperationLifetime::Scene(
                    world
                        .get_resource::<lunco_core::SceneTransitionCoordinator>()
                        .and_then(|scene| scene.lifecycle_generation()),
                )
            } else {
                OperationLifetime::Document
            },
            owner: PinnedDocumentRuntimeOwner::for_document(
                doc,
                world
                    .get_resource::<WorkspaceResource>()
                    .map(|workspace| &workspace.0),
            )?,
            generation: host.generation(),
            revisions: (
                document.base_revision(),
                document.runtime_revision(),
                document.view_revision(),
            ),
            origin: document.origin().clone(),
            stage,
            stage_identity: canonical.map(|stage| stage.identity()),
            recipe_revision: canonical.map(|stage| stage.layer_bytes_revision()),
        })
    }

    pub(super) fn document(&self) -> DocumentId {
        self.owner.document
    }

    pub(super) fn is_scene_owned(&self) -> bool {
        matches!(self.lifetime, OperationLifetime::Scene(_))
    }

    /// Whether the document is the one captured: open, unedited, under the same
    /// origin, owner and scene. The stage that composes it may have changed.
    pub(super) fn holds_document(&self, world: &World) -> bool {
        let Some(host) = world
            .resource::<DocumentRegistry<UsdDocument>>()
            .host(self.owner.document)
        else {
            return false;
        };
        let document = host.document();
        let replication = lunco_core_session::current_replication_owner_in(world);
        let lifetime_current = match self.lifetime {
            OperationLifetime::Document => true,
            OperationLifetime::Scene(generation) => {
                lunco_core::InteractionLifetime::Scene(generation)
                    .validate(world.get_resource::<lunco_core::SceneTransitionCoordinator>())
                    .is_ok()
            }
        };
        lifetime_current
            && self.owner.is_current(
                world
                    .get_resource::<WorkspaceResource>()
                    .map(|workspace| &workspace.0),
                replication.as_ref(),
            )
            && host.generation() == self.generation
            && document.origin() == &self.origin
            && (
                document.base_revision(),
                document.runtime_revision(),
                document.view_revision(),
            ) == self.revisions
    }

    /// Whether the document holds and the same stage content composes it.
    pub(super) fn is_current(&self, world: &World) -> bool {
        let canonical =
            lunco_usd_bevy_twin::canonical_stage_for_document(world, self.owner.document);
        self.holds_document(world)
            && world
                .get_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
                .and_then(|backed| {
                    lunco_usd_bevy_twin::stage_asset_for_document(backed, self.owner.document)
                })
                == self.stage
            && canonical.map(|stage| stage.layer_bytes_revision()) == self.recipe_revision
            && canonical.map(|stage| stage.identity()) == self.stage_identity
    }
}

/// An edit command and the reply it owes. `commit` runs at most once.
struct EditRequest {
    ops: Vec<UsdOp>,
    command_id: Option<u64>,
    correlation_id: Option<u64>,
    /// Preparations already dropped because the composing stage changed.
    stage_changes: u32,
    commit: Commit,
}

struct PendingEdit {
    lease: DocumentLease,
    operation: u64,
    key: AsyncWorkKey,
    request: EditRequest,
    /// Composes an opened document and commits no edit.
    composes_only: bool,
    completion: Arc<Mutex<Option<Result<StageRecipe, String>>>>,
}

#[derive(Default)]
struct Completed {
    ready: AtomicBool,
}

#[derive(Resource, Default)]
struct PendingAuthoring {
    next: u64,
    edits: BTreeMap<u64, PendingEdit>,
    completed: Arc<Completed>,
}

impl SceneResource for PendingAuthoring {
    fn clear_scene(&mut self) {
        self.edits.retain(|_, edit| !edit.lease.is_scene_owned());
        if self.edits.is_empty() {
            self.completed = Arc::default();
        }
        // Operation identity belongs to the application, including workers
        // that may finish after this scene has retired.
    }
}

pub(super) fn install(app: &mut App) {
    if !app.is_plugin_added::<AsyncWorkAdmissionPlugin>() {
        app.add_plugins(AsyncWorkAdmissionPlugin);
    }
    app.init_scene_resource::<PendingAuthoring>()
        .add_systems(Update, drain)
        .add_systems(SceneTeardown, retire)
        .add_observer(close_document)
        .add_observer(close_twin)
        .add_observer(prepare_opened_document)
        .add_observer(prepare_changed_document);
}

/// A USD file opened on its own has no loaded stage to compose it with its
/// sublayers and references: queries then compose its own layer only. On a
/// split host this is the rule, since the preview that loads a stage for an
/// opened layer is in the window. Such a document gets its dependency closure
/// prepared as an edit's is, with no edit, so it composes in this World too.
fn prepare_opened_document(trigger: On<lunco_doc_bevy::DocumentOpened>, mut commands: Commands) {
    let doc = trigger.event().doc;
    commands.queue(move |world: &mut World| prepare_unstaged_document(world, doc));
}

fn prepare_changed_document(trigger: On<lunco_doc_bevy::DocumentChanged>, mut commands: Commands) {
    let doc = trigger.event().doc;
    commands.queue(move |world: &mut World| prepare_unstaged_document(world, doc));
}

fn prepare_unstaged_document(world: &mut World, doc: DocumentId) {
    let Some(host) = world
        .get_resource::<DocumentRegistry<UsdDocument>>()
        .and_then(|registry| registry.host(doc))
    else {
        return;
    };
    let document = host.document();
    if document.authoring_recipe().is_some()
        || document.parse_error().is_some()
        || !matches!(document.origin(), DocumentOrigin::File { .. })
    {
        return;
    }
    // A scene or preview document composes through its own stage.
    if world
        .get_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
        .is_some_and(|backed| backed.entries().any(|(tracked, ..)| tracked == doc))
    {
        return;
    }
    if world
        .resource::<PendingAuthoring>()
        .edits
        .values()
        .any(|edit| edit.lease.document() == doc)
    {
        return;
    }
    run(world, doc, &[], None, None, |_| Ok(Ack::default()));
    if let Some(edit) = world
        .resource_mut::<PendingAuthoring>()
        .edits
        .values_mut()
        .find(|edit| edit.lease.document() == doc)
    {
        edit.composes_only = true;
    }
}

fn release(world: &mut World, operation: u64) {
    if let Some(mut progress) = world.get_resource_mut::<SimulationProgress>() {
        progress.release(SimulationProgressKey {
            owner: SimulationProgressOwner::UsdDocumentAuthoring,
            operation_id: operation,
        });
    }
}

fn finish(world: &mut World, edit: PendingEdit, result: Result<Ack, String>) {
    release(world, edit.operation);
    if let Err(error) = &result {
        warn!("[UsdAuthoringPreparation] {error}");
    }
    finish_command_result(
        world,
        edit.request.command_id,
        edit.request.correlation_id,
        result,
        ApiErrorCode::CommandRejected,
    );
}

fn cancel(world: &mut World, edit: PendingEdit, reason: &str) {
    world
        .resource_mut::<AsyncWorkAdmission>()
        .cancel_queued(edit.key);
    world
        .resource::<PendingAuthoring>()
        .completed
        .ready
        .store(true, Ordering::Release);
    finish(world, edit, Err(reason.to_owned()));
}

fn retire(world: &mut World) {
    let operations = world
        .resource::<PendingAuthoring>()
        .edits
        .iter()
        .filter_map(|(operation, edit)| edit.lease.is_scene_owned().then_some(*operation))
        .collect::<Vec<_>>();
    for operation in operations {
        let edit = world
            .resource_mut::<PendingAuthoring>()
            .edits
            .remove(&operation)
            .expect("collected scene edit");
        cancel(world, edit, "USD edit cancelled because its scene retired");
    }
}

fn close_document(trigger: On<DocumentClosed>, mut commands: Commands) {
    let doc = trigger.event().doc;
    commands.queue(move |world: &mut World| retire_document(world, doc));
}

fn close_twin(trigger: On<lunco_workspace::TwinClosed>, mut commands: Commands) {
    let twin = trigger.event().twin;
    commands.queue(move |world: &mut World| {
        let mut documents = world
            .resource::<PendingAuthoring>()
            .edits
            .values()
            .filter_map(|edit| {
                (edit.lease.owner.runtime.local_twin() == Some(twin))
                    .then_some(edit.lease.document())
            })
            .collect::<BTreeSet<_>>();
        documents.extend(
            world
                .resource::<PendingUsdDiscards>()
                .tasks
                .iter()
                .filter_map(|discard| {
                    (discard.lease.owner.runtime.local_twin() == Some(twin))
                        .then_some(discard.lease.document())
                }),
        );
        for doc in documents {
            retire_document(world, doc);
        }
    });
}

fn retire_document(world: &mut World, doc: DocumentId) {
    let operations = world
        .resource::<PendingAuthoring>()
        .edits
        .iter()
        .filter_map(|(operation, edit)| (edit.lease.document() == doc).then_some(*operation))
        .collect::<Vec<_>>();
    for operation in operations {
        let edit = world
            .resource_mut::<PendingAuthoring>()
            .edits
            .remove(&operation)
            .expect("collected pending edit");
        cancel(
            world,
            edit,
            "USD edit cancelled because its document closed",
        );
    }
    retire_pending_usd_discards(world, Some(doc));
}

fn drain(world: &mut World) {
    let completed = world.resource::<PendingAuthoring>().completed.clone();
    if !completed.ready.swap(false, Ordering::AcqRel) {
        return;
    }
    loop {
        let Some(operation) = world
            .resource::<PendingAuthoring>()
            .edits
            .keys()
            .next()
            .copied()
        else {
            break;
        };
        let completion = world.resource::<PendingAuthoring>().edits[&operation]
            .completion
            .clone();
        let Some(result) = completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            break;
        };
        let edit = world
            .resource_mut::<PendingAuthoring>()
            .edits
            .remove(&operation)
            .expect("front edit exists");
        if !edit.lease.is_current(world) {
            if edit.composes_only {
                // The document changed, or a scene or preview now composes it.
                release(world, edit.operation);
                prepare_unstaged_document(world, edit.lease.document());
                continue;
            }
            if !edit.lease.holds_document(world) {
                finish(
                    world,
                    edit,
                    Err(
                        "USD edit preparation has a retired or changed document/stage lease".into(),
                    ),
                );
                continue;
            }
            if edit.request.stage_changes >= MAX_STAGE_CHANGES {
                let error = format!(
                    "USD document {} was not edited: the stage composing it changed during each of {} preparations",
                    edit.lease.document(),
                    edit.request.stage_changes + 1
                );
                finish(world, edit, Err(error));
                continue;
            }
            // Only the composing stage changed, as when a preview mounts a
            // document that was just opened. The edit is judged against the
            // stage that composes the document now.
            release(world, edit.operation);
            let mut request = edit.request;
            request.stage_changes += 1;
            admit(world, edit.lease.document(), request);
            continue;
        }
        let recipe = match result {
            Ok(recipe) => recipe,
            Err(error) => {
                finish(world, edit, Err(error));
                continue;
            }
        };
        for missing in &recipe.dependency_diagnostics {
            warn!(
                "[UsdAuthoringPreparation] {} edit composes with {missing}",
                edit.lease.document()
            );
        }
        let PendingEdit {
            lease,
            request:
                EditRequest {
                    command_id,
                    correlation_id,
                    commit,
                    ..
                },
            operation,
            ..
        } = edit;
        let mut registry = world.resource_mut::<DocumentRegistry<UsdDocument>>();
        let document = registry
            .host_mut(lease.document())
            .expect("validated document lease")
            .document_mut();
        let previous_revision = document.authoring_recipe_revision();
        let previous_recipe = document.authoring_recipe().cloned();
        document.set_authoring_recipe(lease.recipe_revision, Some(recipe));
        let result = commit(world);
        if result.is_err() {
            if let Some(host) = world
                .resource_mut::<DocumentRegistry<UsdDocument>>()
                .host_mut(lease.document())
            {
                host.document_mut()
                    .set_authoring_recipe(previous_revision, previous_recipe);
            }
        }
        release(world, operation);
        if let Err(error) = &result {
            warn!("[UsdAuthoringPreparation] {error}");
        }
        finish_command_result(
            world,
            command_id,
            correlation_id,
            result,
            ApiErrorCode::CommandRejected,
        );
    }
}

/// Prepare newly introduced composition arcs, then execute the original command
/// once at its owner. An admitted dependency closure can commit immediately.
/// One in-flight edit per document holds its immutable generation lease; the
/// automatic composition of an opened document does not occupy that place.
pub(super) fn run(
    world: &mut World,
    doc: DocumentId,
    ops: &[UsdOp],
    command_id: Option<u64>,
    correlation_id: Option<u64>,
    commit: impl FnOnce(&mut World) -> Result<Ack, String> + Send + Sync + 'static,
) {
    admit(
        world,
        doc,
        EditRequest {
            ops: ops.to_vec(),
            command_id,
            correlation_id,
            stage_changes: 0,
            commit: Box::new(commit),
        },
    );
}

/// Commit the request now when its dependencies are at hand, otherwise hand it
/// to the preparation worker.
fn admit(world: &mut World, doc: DocumentId, request: EditRequest) {
    let (command_id, correlation_id) = (request.command_id, request.correlation_id);
    let result = match capture(world, doc, &request.ops) {
        Ok(Some((document, root_id, missing))) => {
            match submit(world, doc, document, root_id, missing, request) {
                Ok(()) => return,
                Err(error) => Err(error),
            }
        }
        Ok(None) => (request.commit)(world),
        Err(error) => Err(error),
    };
    if let Err(error) = &result {
        warn!("[UsdAuthoringPreparation] {error}");
    }
    finish_command_result(
        world,
        command_id,
        correlation_id,
        result,
        ApiErrorCode::CommandRejected,
    );
}

fn capture(
    world: &mut World,
    doc: DocumentId,
    ops: &[UsdOp],
) -> Result<Option<(UsdDocument, String, BTreeSet<String>)>, String> {
    if world
        .resource::<PendingAuthoring>()
        .edits
        .values()
        .any(|edit| edit.lease.document() == doc && !edit.composes_only)
    {
        return Err(format!(
            "USD document {doc} already has an edit awaiting dependency preparation"
        ));
    }
    if let [UsdOp::ReplaceSource { edit_target, text }] = ops
        && edit_target.is_root()
    {
        let mut candidate = world
            .resource::<DocumentRegistry<UsdDocument>>()
            .host(doc)
            .ok_or_else(|| format!("USD document {doc} is not open"))?
            .document()
            .clone();
        candidate
            .apply(ops[0].clone())
            .map_err(|error| format!("replacement USD source is invalid: {error}"))?;
        let (root_id, _, _) = match candidate.origin() {
            DocumentOrigin::File { path, .. } => document_composition_context(world, doc, path)?,
            _ => {
                let root_id = if let Some(recipe) = candidate.authoring_recipe() {
                    recipe.root_id.clone()
                } else {
                    lunco_usd_authoring::author::document_stage_recipe(
                        candidate.data(),
                        candidate.runtime_data(),
                        candidate.view_data(),
                        None,
                    )
                    .map_err(|error| format!("cannot identify replacement USD source: {error}"))?
                    .root_id
                };
                (root_id, None, None)
            }
        };
        let dependencies = lunco_usd_compose::child_layer_ids(&root_id, text.as_bytes())
            .map_err(|error| format!("replacement USD dependency scan failed: {error}"))?;
        let recipe = candidate.authoring_recipe();
        let missing = dependencies
            .into_iter()
            .filter(|id| recipe.is_none_or(|recipe| !recipe.bytes.contains_key(id)))
            .collect();
        return Ok(Some((candidate, root_id, missing)));
    }
    refresh_authoring_recipe(world, doc)?;
    let document = world
        .resource::<DocumentRegistry<UsdDocument>>()
        .host(doc)
        .ok_or_else(|| format!("USD document {doc} is not open"))?
        .document();
    let recipe = document.authoring_recipe();
    let (root_id, needs_closure) = match document.origin() {
        _ if document.authoring_recipe_revision().is_some() => {
            let recipe = recipe.ok_or("mounted USD authoring revision has no dependency recipe")?;
            (recipe.root_id.clone(), false)
        }
        DocumentOrigin::File { path, .. } => {
            let (root_id, _, _) = document_composition_context(world, doc, path)?;
            let needs_closure = if let Some(recipe) = recipe {
                recipe.root_id != root_id
            } else {
                let mut has_layers = false;
                for layer in [
                    document.data(),
                    document.runtime_data(),
                    document.view_data(),
                ] {
                    let paths = lunco_usd_compose::layer_dependency_paths(layer)
                        .map_err(|error| error.to_string())?;
                    has_layers |= paths
                        .iter()
                        .any(|path| lunco_usd_compose::is_usd_layer(Path::new(path)));
                }
                has_layers
            };
            (root_id, needs_closure)
        }
        _ => {
            let root_id = if let Some(recipe) = recipe {
                recipe.root_id.clone()
            } else {
                lunco_usd_authoring::author::document_stage_recipe(
                    document.data(),
                    document.runtime_data(),
                    document.view_data(),
                    None,
                )
                .map_err(|error| error.to_string())?
                .root_id
            };
            (root_id, false)
        }
    };
    let mut missing = BTreeSet::new();
    for op in ops {
        for id in op
            .composition_dependencies(&root_id)
            .map_err(|error| error.to_string())?
        {
            if recipe.is_none_or(|recipe| !recipe.bytes.contains_key(&id)) {
                missing.insert(id);
            }
        }
    }
    if missing.is_empty() && !needs_closure {
        Ok(None)
    } else {
        Ok(Some((document.clone(), root_id, missing)))
    }
}

fn submit(
    world: &mut World,
    doc: DocumentId,
    document: UsdDocument,
    root_id: String,
    missing: BTreeSet<String>,
    request: EditRequest,
) -> Result<(), String> {
    let (assets_root, twin_root) = match document.origin() {
        DocumentOrigin::File { path, .. } => {
            let (_, assets, twin) = document_composition_context(world, doc, path)?;
            (assets, twin)
        }
        _ => (
            Some(lunco_assets_core::assets_dir_abs().map_err(|error| error.to_string())?),
            None,
        ),
    };
    let lease = DocumentLease::capture(world, doc)?;
    let generation = lease.generation;
    let authoritative = lease
        .stage
        .is_some_and(|stage| lunco_usd_bevy_scene::is_authoritative_scene_stage(world, stage));
    let priority = if authoritative {
        AsyncWorkPriority::SimulationRequired
    } else {
        AsyncWorkPriority::Interactive
    };
    let mut pending = world.resource_mut::<PendingAuthoring>();
    let operation = pending
        .next
        .checked_add(1)
        .ok_or("USD preparation operation identity exhausted")?;
    pending.next = operation;
    let completed = Arc::downgrade(&pending.completed);
    let completion = Arc::new(Mutex::new(None));
    let result_slot = Arc::downgrade(&completion);
    let key = AsyncWorkKey::new(
        AsyncWorkKind::UsdDocumentAuthoring,
        0,
        u128::from(doc.raw()),
        generation,
        operation,
    );
    world
        .resource_mut::<AsyncWorkAdmission>()
        .submit_ordered(priority, key, operation, move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let recipe = document
                    .stage_recipe(&root_id, true)
                    .map_err(|error| error.to_string())?;
                prepare(recipe, missing, assets_root.as_deref(), twin_root.as_ref())
            }))
            .unwrap_or_else(|_| {
                Err("USD edit dependency preparation panicked; the document was not changed".into())
            });
            if let Some(slot) = result_slot.upgrade() {
                *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
                if let Some(completed) = completed.upgrade() {
                    completed.ready.store(true, Ordering::Release);
                }
            }
        })
        .map_err(|error| format!("USD edit dependency preparation rejected: {error:?}"))?;
    world.resource_mut::<PendingAuthoring>().edits.insert(
        operation,
        PendingEdit {
            lease,
            operation,
            key,
            request,
            composes_only: false,
            completion,
        },
    );
    if authoritative {
        if let Some(mut progress) = world.get_resource_mut::<SimulationProgress>() {
            progress.acquire(
                SimulationProgressKey {
                    owner: SimulationProgressOwner::UsdDocumentAuthoring,
                    operation_id: operation,
                },
                format!("Preparing USD edit dependencies for {doc}"),
            );
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare(
    mut recipe: StageRecipe,
    missing: BTreeSet<String>,
    assets_root: Option<&Path>,
    twin_root: Option<&lunco_assets_core::TwinReadScope>,
) -> Result<StageRecipe, String> {
    let limits = lunco_usd_compose::recipe::StageClosureLimits::default();
    if missing.len() > limits.max_dependencies_per_layer {
        return Err("USD edit dependency count exceeds the composition budget".into());
    }
    let mut retained = recipe
        .bytes
        .values()
        .try_fold(0usize, |total, bytes| total.checked_add(bytes.len()))
        .ok_or("USD edit dependency byte count overflowed")?;
    for id in missing {
        if recipe.bytes.len() >= limits.max_layers {
            return Err("USD edit dependency layer budget exceeded".into());
        }
        // An arc to an absent layer is valid USD: composition drops only that
        // arc. The closure fetch below records it as a dependency diagnostic,
        // exactly as scene loading does; any other read failure rejects.
        let bytes = match lunco_assets_core::read_asset_bytes_in_scope(
            &id,
            assets_root,
            twin_root,
            limits.max_bytes.saturating_sub(retained),
        ) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("USD edit dependency {id}: {error}")),
        };
        retained = retained
            .checked_add(bytes.len())
            .ok_or("USD edit dependency byte count overflowed")?;
        recipe.bytes.insert(id, bytes.into());
    }
    let recipe = lunco_usd_compose::fetch_recipe_with_roots(recipe, assets_root, twin_root, limits)
        .map_err(|error| error.to_string())?;
    Ok(recipe)
}

/// A page holds the layers of its open stages, but cannot read another file at
/// the moment an edit names it.
#[cfg(target_arch = "wasm32")]
fn prepare(
    _recipe: StageRecipe,
    missing: BTreeSet<String>,
    _assets_root: Option<&Path>,
    _twin_root: Option<&lunco_assets_core::TwinReadScope>,
) -> Result<StageRecipe, String> {
    let missing = missing.into_iter().collect::<Vec<_>>().join(", ");
    Err(format!(
        "an edit that brings in {missing} needs the desktop app"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_stage_keeps_the_document_and_a_changed_document_does_not() {
        let mut app = App::new();
        app.init_resource::<DocumentRegistry<UsdDocument>>();
        let doc = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .allocate(
                "#usda 1.0\ndef Xform \"Scratch\" {}\n".into(),
                lunco_doc::PathlessOrigin::untitled("scratch.usda"),
            );
        let mut lease = DocumentLease::capture(app.world(), doc).unwrap();
        assert!(lease.holds_document(app.world()) && lease.is_current(app.world()));
        lease.stage_identity = Some(1);
        lease.recipe_revision = Some((1, 1));
        assert!(lease.holds_document(app.world()) && !lease.is_current(app.world()));

        let mut lease = DocumentLease::capture(app.world(), doc).unwrap();
        lease.generation += 1;
        assert!(!lease.holds_document(app.world()) && !lease.is_current(app.world()));
    }

    #[test]
    fn independent_document_work_keeps_its_completion_across_scene_teardown() {
        let mut app = App::new();
        app.init_resource::<AsyncWorkAdmission>()
            .init_resource::<CommandResults>()
            .init_resource::<DocumentRegistry<UsdDocument>>()
            .init_scene_resource::<PendingAuthoring>()
            .add_systems(SceneTeardown, retire);
        let doc = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .allocate(
                "#usda 1.0\ndef Xform \"Scratch\" {}\n".into(),
                lunco_doc::PathlessOrigin::untitled("scratch.usda"),
            );
        let lease = DocumentLease::capture(app.world(), doc).unwrap();
        assert!(!lease.is_scene_owned());
        let committed = Arc::new(AtomicBool::new(false));
        let committed_result = committed.clone();
        let completion = Arc::new(Mutex::new(None));
        let destination = Arc::downgrade(&completion);
        let mut pending = app.world_mut().resource_mut::<PendingAuthoring>();
        let wake = Arc::downgrade(&pending.completed);
        pending.next = 1;
        pending.edits.insert(
            1,
            PendingEdit {
                lease,
                operation: 1,
                key: AsyncWorkKey::new(
                    AsyncWorkKind::UsdDocumentAuthoring,
                    0,
                    u128::from(doc.raw()),
                    0,
                    1,
                ),
                request: EditRequest {
                    ops: Vec::new(),
                    command_id: Some(31),
                    correlation_id: None,
                    stage_changes: 0,
                    commit: Box::new(move |_| {
                        committed_result.store(true, Ordering::Release);
                        Ok(Ack::new(OpId::new()))
                    }),
                },
                completion,
                composes_only: false,
            },
        );
        lunco_core::run_scene_teardown(app.world_mut());
        *destination
            .upgrade()
            .expect("document still owns its result slot")
            .lock()
            .unwrap() = Some(Ok(StageRecipe::new(
            "mem://scratch/root.usda",
            Default::default(),
        )));
        wake.upgrade()
            .expect("retained document work keeps its wake channel")
            .ready
            .store(true, Ordering::Release);
        drain(app.world_mut());
        assert!(committed.load(Ordering::Acquire));
        assert!(destination.upgrade().is_none());
        assert!(matches!(
            app.world().resource::<CommandResults>().get(31),
            Some(lunco_core::CommandOutcome::Succeeded(_))
        ));
    }

    #[test]
    fn teardown_rejects_pending_edits_and_releases_their_owned_values() {
        let mut app = App::new();
        app.init_resource::<AsyncWorkAdmission>()
            .init_resource::<CommandResults>()
            .init_resource::<SimulationProgress>()
            .init_scene_resource::<PendingAuthoring>()
            .add_systems(SceneTeardown, retire);
        let captured = Arc::new(());
        let captured_weak = Arc::downgrade(&captured);
        let completion = Arc::new(Mutex::new(None));
        let completion_weak = Arc::downgrade(&completion);
        let doc = DocumentId::new(17);
        let operation = 9;
        let key = AsyncWorkKey::new(
            AsyncWorkKind::UsdDocumentAuthoring,
            0,
            u128::from(doc.raw()),
            0,
            operation,
        );
        app.world_mut()
            .resource_mut::<SimulationProgress>()
            .acquire(
                SimulationProgressKey {
                    owner: SimulationProgressOwner::UsdDocumentAuthoring,
                    operation_id: operation,
                },
                "pending edit",
            );
        let mut pending = app.world_mut().resource_mut::<PendingAuthoring>();
        pending.next = operation;
        pending.edits.insert(
            operation,
            PendingEdit {
                lease: DocumentLease {
                    lifetime: OperationLifetime::Scene(None),
                    owner: PinnedDocumentRuntimeOwner {
                        document: doc,
                        runtime: DocumentRuntimeOwner::Application,
                    },
                    generation: 0,
                    revisions: (0, 0, 0),
                    origin: DocumentOrigin::Untitled {
                        name: "edit".into(),
                    },
                    stage: None,
                    stage_identity: None,
                    recipe_revision: None,
                },
                operation,
                key,
                request: EditRequest {
                    ops: Vec::new(),
                    command_id: Some(23),
                    correlation_id: None,
                    stage_changes: 0,
                    commit: Box::new(move |_| {
                        drop(captured);
                        panic!("retired edit must never commit")
                    }),
                },
                completion,
                composes_only: false,
            },
        );
        lunco_core::run_scene_teardown(app.world_mut());
        assert!(
            captured_weak.upgrade().is_none(),
            "teardown must release captured command resources"
        );
        assert!(
            completion_weak.upgrade().is_none(),
            "late workers cannot retain a publication destination"
        );
        assert!(matches!(
            app.world().resource::<CommandResults>().get(23),
            Some(lunco_core::CommandOutcome::Rejected(_))
        ));
        assert_eq!(
            app.world()
                .resource::<SimulationProgress>()
                .blockers()
                .count(),
            0
        );
        let pending = app.world().resource::<PendingAuthoring>();
        assert!(pending.edits.is_empty());
        assert_eq!(
            pending.next, operation,
            "operation identities must survive scene replacement"
        );
    }
}
