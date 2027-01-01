//! Scene and Twin runtime orchestration for the USD projection stack.
//!
//! Document commands stay in lunco-usd-commands; this module owns scene
//! admission, Twin-backed loading, runtime overlays, and live-stage projection.

use std::path::Path;

use crate::scene::{
    ClearScene, LoadScene, SceneEntities, SceneLoadInFlight, SceneStageAssetOutcome,
    clear_scene_entities, resolve_root_prim, spawn_scene_root_with_stage, spawn_scene_root_world,
    validate_scene_address,
};
use crate::start_values::{
    LaunchStartAttributes, SceneStartAttribute, SceneStartBody, SceneStartParameters,
    SceneStartRequest,
};
use bevy::asset::AssetPath;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::{Document as _, OpenOutcome};
use lunco_doc_bevy::{DocumentChanged, DocumentRegistry};
use lunco_storage::Storage;
use lunco_usd_bevy_scene::{UsdPrimPath, UsdSceneRoot};
use lunco_usd_bevy_stage::{UsdStageAsset, canonical::CanonicalStages, source::UsdSourceBytes};
use lunco_usd_commands::UsdOpenFileSource;
use lunco_usd_core::commands::{EmptyViewportReason, is_usd_path};
use lunco_usd_document::document::{PreparedUsdSource, UsdDocument};
use lunco_workspace::open::{PendingTwinOpens, TwinOpenMode, spawn_twin_scan};
use lunco_workspace::{TwinClosed, WorkspaceResource};

#[derive(Resource, Default)]
pub(crate) struct PendingSceneRestart(Option<PendingSceneRestartWork>);

impl PendingSceneRestart {
    /// Whether the sources of this transaction are being read again.
    pub(crate) fn prepares(&self, id: lunco_core::SceneTransitionId) -> bool {
        self.0.as_ref().is_some_and(|work| work.id == id)
    }
}

struct PendingSceneRestartWork {
    id: lunco_core::SceneTransitionId,
    transition: lunco_core::SceneTransition,
    /// The last committed scene; none while the first scene still loads.
    previous_generation: Option<u64>,
    root: Entity,
    stage: Handle<UsdStageAsset>,
    asset_path: AssetPath<'static>,
    label: String,
    root_prim: String,
    document: Option<RestartDocumentRefresh>,
}

struct RestartDocumentRefresh {
    doc: lunco_doc::DocumentId,
    authority: String,
    relative_path: String,
    path: Option<std::path::PathBuf>,
    generation: u64,
    mount_revision: u64,
    reset_document: bool,
    task: Task<Result<PreparedRestartDocument, String>>,
}

struct RestartDocumentSnapshot {
    doc: lunco_doc::DocumentId,
    authority: String,
    relative_path: String,
    document: UsdDocument,
}

struct PreparedRestartDocument {
    source: Option<PreparedUsdSource>,
    overlays: Vec<PreparedRestartOverlay>,
}

struct PreparedRestartOverlay {
    authority: String,
    relative_path: String,
    doc: lunco_doc::DocumentId,
    source_generation: u64,
    generation: u64,
    authoring_recipe_revision: Option<(u64, u64)>,
    authoring_recipe: lunco_usd_compose::recipe::StageRecipe,
    input: lunco_usd_document::document::DocumentStageInput,
}

/// Telemetry mnemonic for a default Twin scene whose authoritative source did
/// not become available. This is a scene-load failure, not a simulation fault:
/// the viewport remains empty and a later Twin replacement is still admitted.
pub(crate) const TWIN_SCENE_LOAD_FAILED: &str = "TWIN_SCENE_LOAD_FAILED";

/// Telemetry mnemonic for a scene that was not opened because its start values
/// do not fit it. The scene that was running stays.
pub(crate) const SCENE_START_VALUES_REFUSED: &str = "SCENE_START_VALUES_REFUSED";

#[derive(Clone)]
struct FailedTwinSceneRequest {
    doc: lunco_doc::DocumentId,
    path: String,
    root_prim: String,
    generation: u64,
}

/// Retains a failed Twin scene request until a new explicit scene transition.
#[derive(Resource, Default)]
pub(crate) struct FailedTwinSceneRequestState(Option<FailedTwinSceneRequest>);

/// User action available after an accepted source replacement repairs a
/// previously failed scene document.
#[derive(Event, Clone, Debug)]
pub struct SceneSourceRepairReady {
    /// The exact scene address to load after the user chooses to continue.
    pub path: String,
    /// The original root override, preserving the failed request semantics.
    pub root_prim: String,
}

pub(crate) fn remember_failed_twin_scene_request(
    trigger: On<lunco_core::SceneTransitionFailed>,
    registry: Option<Res<DocumentRegistry<UsdDocument>>>,
    backed: Option<Res<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    mut failed: ResMut<FailedTwinSceneRequestState>,
) {
    failed.0 = None;
    if trigger.event().kind != lunco_core::SceneTransitionFailureKind::Error {
        return;
    }
    let lunco_core::SceneTransition::Load { path, root_prim } = &trigger.event().transition else {
        return;
    };
    let Some((name, rel)) = lunco_assets_core::parse_twin_uri(path) else {
        return;
    };
    let (Some(registry), Some(backed)) = (registry, backed) else {
        return;
    };
    let Some(doc) = backed.doc_for(name, rel) else {
        return;
    };
    let Some(generation) = registry.host(doc).map(|host| host.document().generation()) else {
        return;
    };
    failed.0 = Some(FailedTwinSceneRequest {
        doc,
        path: path.clone(),
        root_prim: root_prim.clone(),
        generation,
    });
}

pub(crate) fn clear_failed_twin_scene_request(
    _trigger: On<lunco_core::SceneTransitionStarted>,
    mut failed: ResMut<FailedTwinSceneRequestState>,
) {
    failed.0 = None;
}

/// Announce a validated source replacement without resuming the failed scene.
pub(crate) fn announce_repaired_twin_scene(
    trigger: On<DocumentChanged>,
    registry: Res<DocumentRegistry<UsdDocument>>,
    failed: Res<FailedTwinSceneRequestState>,
    mut commands: Commands,
) {
    let doc = trigger.event().doc;
    let Some(failed) = failed.0.as_ref().filter(|failed| failed.doc == doc) else {
        return;
    };
    let Some(host) = registry.host(doc) else {
        return;
    };
    let document = host.document();
    let generation = document.generation();
    if generation <= failed.generation || document.parse_error().is_some() {
        return;
    }
    let Some(ops) = document.ops_since(failed.generation) else {
        return;
    };
    if !ops.iter().any(|op| {
        matches!(
            op,
            lunco_usd_document::document::UsdOp::ReplaceSource { edit_target, .. }
                if edit_target.is_root()
        )
    }) || document.authoring_recipe().is_none()
    {
        return;
    }
    commands.trigger(SceneSourceRepairReady {
        path: failed.path.clone(),
        root_prim: failed.root_prim.clone(),
    });
}

/// Open one Twin-relative scene, from its authored state or from given start
/// values.
///
/// Start values replace authored model parameters, body poses, body
/// velocities and other authored attributes, by prim path, before the first
/// simulation step. The startup scene also takes the values of the launch
/// option `--set` at every opening; a value given here for the same attribute
/// comes first. They are not
/// edits: the document and its files keep the authored state. `RestartScene`
/// starts from the same values again; opening the scene without start values
/// returns to the authored state. A value that does not fit the scene ends the
/// request with a `SCENE_START_VALUES_REFUSED` runtime error that names it, and
/// the running scene stays.
#[Command(default, simulation)]
pub struct OpenTwinScene {
    /// Workspace identity of the Twin whose source owns the scene.
    pub twin_id: u64,
    /// Indexed path relative to the Twin root.
    pub relative_path: String,
    /// Poses and velocities that rigid bodies start with.
    #[serde(default)]
    #[reflect(default)]
    pub start_bodies: Vec<SceneStartBody>,
    /// Parameter values that Modelica programs start with.
    #[serde(default)]
    #[reflect(default)]
    pub start_parameters: Vec<SceneStartParameters>,
    /// Values that authored attributes start with, by prim path and USD name.
    #[serde(default)]
    #[reflect(default)]
    pub start_attributes: Vec<SceneStartAttribute>,
}

/// Set the explanation displayed while the viewport has no scene.
#[Command(default, window)]
pub struct SetEmptyViewportReason {
    /// Authored reason to show, or an empty string to clear it.
    pub reason: String,
}

/// The scene that is open or loading, for an owner that ends it.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct OpenScene<'w, 's> {
    coordinator: ResMut<'w, lunco_core::SceneTransitionCoordinator>,
    mount_state: Option<ResMut<'w, lunco_core::SceneMountState>>,
    in_flight: Option<Res<'w, SceneLoadInFlight>>,
    prims: Query<'w, 's, &'static UsdPrimPath>,
}

impl OpenScene<'_, '_> {
    /// Whether the scene's source file is below the Twin mount `authority`.
    fn is_read_from(&self, authority: &str) -> bool {
        let reads =
            |uri: &str| lunco_assets_core::parse_twin_uri(uri).is_some_and(|(a, _)| a == authority);
        if let Some(load) = &self.in_flight {
            return reads(&load.path);
        }
        self.mount_state
            .as_ref()
            .and_then(|state| state.active_root())
            .and_then(|root| self.prims.get(root).ok())
            .and_then(|prim| prim.stage_handle.path())
            .is_some_and(|path| reads(&path.to_string()))
    }

    /// Stop the scene's clocks and loads now, and request its teardown.
    fn retire(&mut self, commands: &mut Commands, reason: String) {
        if let Some(state) = self.mount_state.as_deref_mut() {
            state.begin_replacement();
        }
        commands.remove_resource::<SceneLoadInFlight>();
        commands.remove_resource::<lunco_usd_bevy_scene::FailedSceneLoad>();
        if let Some(id) = self.coordinator.lifecycle_id() {
            commands.trigger(lunco_core::SceneOwnerRetired { id });
        }
        if let Some((id, transition)) = self.coordinator.retire_current_owner() {
            commands.trigger(lunco_core::SceneTransitionFailed {
                id,
                transition,
                kind: lunco_core::SceneTransitionFailureKind::OwnerRetired,
                error: reason,
            });
        }
        commands.trigger(ClearScene {});
    }
}

/// Network client: the host's scene ends with the downloaded mount it is read
/// from, when the user leaves, the connection is lost or the host opens another
/// Twin. A scene the user has opened from elsewhere stays.
pub(crate) fn clear_scene_on_replica_retired(
    trigger: On<lunco_core_session::ReplicationOwnerRetired>,
    mut open: OpenScene,
    mut commands: Commands,
) {
    let lunco_core_session::ReplicationOwner::Twin { scene } = &trigger.event().owner else {
        return;
    };
    if !scene.owns_mount || !open.is_read_from(&scene.authority) {
        return;
    }
    if open.in_flight.is_some() {
        open.retire(&mut commands, "the host's scene was withdrawn".into());
        return;
    }
    // The scene's programs keep their scene until its teardown; its files are
    // gone already, so nothing may resolve them for it again.
    if let Some(state) = open.mount_state.as_deref_mut() {
        state.begin_replacement();
    }
    commands.trigger(ClearScene {});
}

/// Closing the active Twin requests mounted-scene teardown through the scene
/// coordinator. Closing an inactive Twin must not clear the active Twin's scene.
pub(crate) fn clear_scene_on_twin_closed(
    trigger: On<TwinClosed>,
    mut pending_twin: ResMut<crate::twin_projection::PendingTwinDocs>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut admission: ResMut<lunco_core_runtime::AsyncWorkAdmission>,
    mut backed: ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    mut registry: ResMut<DocumentRegistry<UsdDocument>>,
    workspace: Option<Res<WorkspaceResource>>,
    mut open: OpenScene,
    mut commands: Commands,
) {
    let twin = trigger.event().twin;
    for key in pending_twin.release_twin(twin) {
        admission.cancel_queued(key);
    }
    pending_twin.sync_scene_progress(&mut progress);
    for doc in backed.release_twin(twin) {
        if workspace.as_deref().is_some_and(|workspace| {
            workspace.document(doc).is_some_and(|entry| {
                entry.runtime_context == lunco_workspace::DocumentRuntimeOwner::LocalTwin(twin)
            })
        }) {
            registry.remove(doc);
        }
    }
    if !trigger.event().was_active {
        return;
    }
    open.retire(
        &mut commands,
        format!("scene owner Twin {} closed", twin.raw()),
    );
}

/// Open one scene selected by the active Twin loading policy. The command
/// owns the typed path checks and the existing document-first USD load; Rhai
/// owns whether this Twin has a scene to open.
#[on_command(OpenTwinScene)]
fn on_open_twin_scene(
    trigger: On<OpenTwinScene>,
    workspace: Res<WorkspaceResource>,
    roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    asset_server: Option<Res<AssetServer>>,
    usd_sources: Option<Res<Assets<UsdSourceBytes>>>,
    mut pending_twin: ResMut<crate::twin_projection::PendingTwinDocs>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut pending_opens: Option<ResMut<lunco_workspace::open::PendingTwinOpens>>,
    backed: Option<Res<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    coordinator: Res<lunco_core::SceneTransitionCoordinator>,
    launch: Option<Res<LaunchStartAttributes>>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let mut start = SceneStartRequest {
        bodies: request.start_bodies.clone(),
        parameters: request.start_parameters.clone(),
        attributes: request.start_attributes.clone(),
        from_launch: false,
    };
    start.check()?;
    // The values of `--set` are for the scene the run was started with.
    let startup_scene = workspace
        .scene_override(lunco_workspace::TwinId::new(request.twin_id))
        .is_some_and(|scene| scene == request.relative_path.replace('\\', "/"));
    if let Some(launch) = launch.as_deref().filter(|_| startup_scene) {
        for attribute in &launch.0 {
            let given = start
                .attributes
                .iter()
                .any(|own| own.path == attribute.path && own.name == attribute.name);
            if !given {
                start.attributes.push(attribute.clone());
                start.from_launch = true;
            }
        }
    }
    let twin_id = lunco_workspace::TwinId::new(request.twin_id);
    let twin = workspace
        .twin(twin_id)
        .ok_or_else(|| format!("Twin {} is not open", request.twin_id))?;
    if workspace.active_twin != Some(twin_id) {
        return Err(format!("Twin {} is not active", request.twin_id));
    }
    let relative = Path::new(&request.relative_path);
    if !lunco_assets_path::is_safe_relative_path(&request.relative_path)
        || relative == Path::new(".")
        || !relative
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
        || !is_usd_path(&request.relative_path)
    {
        return Err(format!(
            "Twin scene path `{}` must be a safe Twin-relative USD file",
            request.relative_path
        ));
    }
    if !twin
        .files()
        .iter()
        .any(|entry| entry.relative_path == relative)
    {
        return Err(format!(
            "Twin scene path `{}` is not indexed",
            request.relative_path
        ));
    }
    let roots = roots
        .as_deref()
        .ok_or_else(|| "TwinRoots is not installed".to_owned())?;
    let identity = lunco_assets_core::logical_twin_source_identity(twin);
    let authority = roots
        .mounted_authority_for_logical(&identity)
        .map_err(|_| "Twin asset source is unavailable".to_owned())?
        .ok_or_else(|| "Twin asset source is unavailable".to_owned())?;
    if !roots
        .root_for(&authority)
        .is_ok_and(|root| root.as_ref() == Some(&twin.root))
    {
        return Err("Twin asset source is unavailable".to_owned());
    }
    let (Some(asset_server), Some(usd_sources)) = (asset_server, usd_sources) else {
        return Err("the USD asset pipeline is not installed".to_owned());
    };

    let internal_scene_uri = lunco_assets_core::twin_uri(&authority, &request.relative_path);
    let scene_uri = lunco_assets_core::twin_uri(&identity, &request.relative_path);
    // Two openings of one scene share its stage, so a second one with another
    // start state has to wait until the first is on screen.
    let opening_start = match pending_twin.preparing_start(&authority, &request.relative_path) {
        Some(preparing) => Some(!preparing.is_empty()),
        None => matches!(
            coordinator.active(),
            Some(lunco_core::SceneTransition::Load { path, .. }) if *path == internal_scene_uri
        )
        .then(|| {
            backed.as_deref().is_some_and(|backed| {
                backed
                    .doc_for(&authority, &request.relative_path)
                    .is_some_and(|doc| backed.start_values(doc).is_some())
            })
        }),
    };
    if opening_start.is_some_and(|has_start| has_start || !start.is_empty()) {
        return Err(format!(
            "Twin scene `{}` is already opening with another start state",
            request.relative_path
        ));
    }
    info!(
        "[twin] doc-backing starting scene `{scene_uri}` (twin `{}`) — mount follows",
        twin.root.display()
    );
    let source_path =
        lunco_assets_core::asset_path::load_asset_path(&internal_scene_uri, None, None, None)
            .map_err(|error| {
                format!(
                    "Twin scene source is unavailable: {}",
                    crate::scene::stable_source_detail(&error.to_string(), Some(roots))
                )
            })?;
    let handle = asset_server.load::<UsdSourceBytes>(source_path);
    let source_ready = usd_sources.get(handle.id()).is_some();
    let source_failed = asset_server
        .get_load_state(handle.id())
        .is_some_and(|state| state.is_failed());
    let source_id = handle.id();
    pending_twin.push(
        handle,
        twin_id,
        source_ready,
        authority,
        request.relative_path.clone(),
        twin.root.join(relative),
        twin.root.clone(),
        start,
    );
    pending_twin.sync_scene_progress(&mut progress);
    if let Some(pending_opens) = pending_opens.as_mut() {
        pending_opens.finish_replacement_for_twin(twin_id);
    }
    if source_failed {
        pending_twin.mark_failed(
            source_id,
            "the source asset had already failed to load".into(),
        );
    }
    Ok(Ack::new(OpId::new()))
}

#[on_command(SetEmptyViewportReason)]
fn on_set_empty_viewport_reason(
    trigger: On<SetEmptyViewportReason>,
    mut reason: ResMut<EmptyViewportReason>,
) {
    let value = trigger.event().reason.trim();
    reason.0 = (!value.is_empty()).then(|| value.to_owned());
}

/// Mount a scene, resolving the requested path to its **document** first.
///
/// A scene that is backed by a registry document must mount that document's
/// composed `base ⊕ runtime` — the runtime layer carries placed waypoints,
/// runtime spawns and moved transforms, and it is published as the overlay on the
/// scene's `twin://` source. Mounting the raw file instead re-reads the base
/// `.usda` from disk and silently drops all of it, so a second `LoadScene` for an
/// already-open scene would wipe every
/// live edit. Asking the registry (rather than pattern-matching the path against
/// twin roots) makes that an authoritative answer: the mount diverts exactly when
/// a document exists to divert to.
///
/// The observer lives HERE, not in `lunco-usd-sim`, because
/// [`DocumentRegistry`] does — `lunco-usd-sim` sits one layer below and owns the
/// mount mechanics this drives ([`validate_scene_address`], [`resolve_root_prim`],
/// [`clear_scene_entities`], [`spawn_scene_root_world`]).
#[on_command(LoadScene)]
fn on_load_scene(
    trigger: On<LoadScene>,
    // Optional so document-only hosts can install the command surface without
    // also installing the asset pipeline. Mounting a scene is meaningless
    // without one, so the request ends at the visible prerequisite boundary.
    asset_server: Option<Res<AssetServer>>,
    stages: Option<Res<Assets<UsdStageAsset>>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mut pending_twin: Option<ResMut<crate::twin_projection::PendingTwinDocs>>,
    mut coordinator: ResMut<lunco_core::SceneTransitionCoordinator>,
    mut backed: Option<ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
) -> Result<Ack, String> {
    let public_path = validate_scene_address(&trigger.event().path).map_err(|error| {
        warn!("{error}");
        error
    })?;
    if asset_server.is_none() || stages.is_none() {
        let error = "LoadScene requires the USD asset pipeline".to_string();
        warn!("[load-scene] {error}");
        return Err(error);
    }
    let path = lunco_assets_core::asset_path::load_source_uri(&public_path, roots.as_deref())
        .map(|path| lunco_assets_core::asset_path::anchor_of(&path))
        .map_err(|error| {
            warn!("[load-scene] source URI could not be admitted: {error}");
            error.to_string()
        })?;
    let root_prim = resolve_root_prim(&path, &trigger.event().root_prim);

    if pending_twin.as_deref_mut().is_some_and(|pending| {
        pending.defer_scene_load(&path, public_path.clone(), root_prim.clone())
    }) {
        info!("[load-scene] queued Twin scene until its document source is ready");
        return Ok(Ack::new(OpId::new()));
    }

    if let Some(backed) = backed.as_deref_mut() {
        let doc = document_of_scene(backed, &path);
        backed.discard_waiting_start_values(doc)?;
    }
    let request = lunco_core::SceneTransitionRequest::load(path.clone(), root_prim);
    match coordinator.admit(request) {
        lunco_core::SceneTransitionAdmission::AlreadyActive => {
            info!("[load-scene] `{public_path}` is already mounting — no-op");
        }
        lunco_core::SceneTransitionAdmission::Queued => {
            info!("[load-scene] queued `{public_path}` behind the active scene transaction");
        }
        lunco_core::SceneTransitionAdmission::Admitted => {
            info!("[load-scene] admitted `{public_path}` for the next scene lifecycle phase");
        }
    }
    Ok(Ack::new(OpId::new()))
}

fn document_of_scene(
    backed: &lunco_usd_bevy_twin::DocBackedTwinScenes,
    path: &str,
) -> Option<lunco_doc::DocumentId> {
    let (name, rel) = lunco_assets_core::parse_twin_uri(path)?;
    backed.doc_for(name, rel)
}

/// Execute the load request that won admission at the scene lifecycle boundary.
/// Public command observers never mutate scene state directly.
pub(crate) fn execute_admitted_load_scene(
    trigger: On<lunco_core::SceneTransitionAdmitted>,
    asset_server: Res<AssetServer>,
    registry: Option<Res<DocumentRegistry<UsdDocument>>>,
    mut backed: Option<ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    mut commands: Commands,
    prims: Res<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    scene_roots: Query<(Entity, &UsdPrimPath), With<UsdSceneRoot>>,
    scene: SceneEntities,
    mut coordinator: ResMut<lunco_core::SceneTransitionCoordinator>,
    // A real scene is mounting — clear any empty-viewport reason recorded by a
    // prior clear/folder-open, so it can't haunt the placeholder once this load
    // despawns/resolves. Done HERE (not in the UI placeholder updater) so a
    // freshly-set reason is not wiped on the same frame by stale `UsdPrimPath`
    // entities from the scene being cleared (their despawn is deferred, so the
    // query would still read non-empty and clobber the reason mid-open).
    mut empty_reason: ResMut<EmptyViewportReason>,
    mut mount_state: Option<ResMut<lunco_core::SceneMountState>>,
) {
    let lunco_core::SceneTransitionRequest::Load { path, root_prim } = &trigger.event().request
    else {
        return;
    };
    let path = path.clone();
    let root_prim = root_prim.clone();
    let display_path = crate::scene::stable_source_address(&path, roots.as_deref())
        .unwrap_or_else(|_| "Twin scene".to_owned());

    let transition = lunco_core::SceneTransition::load(path.clone(), root_prim.clone());
    let transition_id = coordinator.start(transition.clone());
    let asset_path = match lunco_assets_core::asset_path::load_asset_path(&path, None, None, None) {
        Ok(path) => path,
        Err(error) => {
            let error = if lunco_assets_core::parse_twin_uri(&path).is_some() {
                format!(
                    "Twin scene source `{display_path}` is unavailable: {}",
                    crate::scene::stable_source_detail(&error.to_string(), roots.as_deref())
                )
            } else {
                format!("invalid USD scene address `{display_path}`: {error}")
            };
            warn!("{error}");
            commands.trigger(lunco_core::SceneTransitionFailed {
                id: transition_id,
                transition,
                kind: lunco_core::SceneTransitionFailureKind::Error,
                error,
            });
            return;
        }
    };
    let prepared = match backed.as_deref_mut() {
        Some(backed) => {
            let doc = document_of_scene(backed, &path);
            backed.begin_scene(doc).map(|()| doc)
        }
        None => Ok(None),
    }
    .and_then(|doc| {
        refresh_doc_backed_scene_source(
            &path,
            registry.as_deref(),
            backed.as_deref_mut(),
            roots.as_deref(),
            &asset_server,
        )
        .map(|()| doc)
    });
    let doc = match prepared {
        Ok(doc) => doc,
        Err(error) => {
            let error = if lunco_assets_core::parse_twin_uri(&path).is_some() {
                format!(
                    "Twin scene source `{display_path}` could not be prepared: {}",
                    crate::scene::stable_source_detail(&error, roots.as_deref())
                )
            } else {
                error
            };
            warn!("[load-scene] {error}");
            commands.trigger(lunco_core::SceneTransitionFailed {
                id: transition_id,
                transition,
                kind: lunco_core::SceneTransitionFailureKind::Error,
                error,
            });
            return;
        }
    };
    // Admission is the commit point. Only now does this request own scene state;
    // a request queued behind another transaction must not mutate the active
    // transaction's diagnostics or viewport reason.
    commands.remove_resource::<lunco_usd_bevy_scene::FailedSceneLoad>();
    empty_reason.0 = None;

    // Blender-style no-op: same stage, same root prim, already mounted.
    //
    // The identity is the PAIR `(stage asset, root prim)`, but the two halves of
    // the root prim are asked differently because an empty `root_prim` is
    // `resolve_root_prim`'s deferred sentinel, NOT a path:
    //
    // - sentinel (the ordinary load) means "mount the stage's `defaultPrim`". It
    //   cannot be compared as a string: `instantiate_usd_prim` resolves it and
    //   writes the concrete path back onto the scene root, so the mounted root
    //   represents the sentinel semantically rather than as an empty string.
    //   What the sentinel denotes is the stage's default mount, and that mount is
    //   exactly the `UsdSceneRoot`, so ask for that instead.
    // - an explicit override names a real prim path, so compare it as one.
    //
    // Deliberately NOT "any prim from this stage": the active simulation owns
    // one scene root. The editor preview, when present, uses `UsdPreviewOnly`
    // and is outside this simulation mount identity.
    //
    // Another start state is another scene even on the same stage: it is loaded
    // again, as a restart is.
    let new_id = asset_server.load::<UsdStageAsset>(asset_path.clone()).id();
    let start_changed = backed
        .as_deref_mut()
        .zip(doc)
        .is_some_and(|(backed, doc)| backed.take_start_reload(doc));
    let stage_already_loaded = !start_changed && asset_server.load_state(new_id).is_loaded();
    let mount_is_live = |entity: Entity| {
        // A replacement invalidates the old root synchronously, while its
        // deferred despawn is still visible to this query. Never let that
        // stale entity satisfy the idempotent-load guard.
        mount_state
            .as_deref()
            .is_none_or(|state| state.contains_root(entity))
    };
    let already_mounted = if root_prim.is_empty() {
        scene_roots
            .iter()
            .any(|(entity, prim)| prim.stage_handle.id() == new_id && mount_is_live(entity))
    } else {
        prims
            .in_stage(new_id, &root_prim)
            .iter()
            .any(|entity| mount_is_live(*entity))
    };
    if !start_changed && already_mounted {
        info!(
            "[load-scene] `{}` @ `{}` already loaded — no-op",
            display_path, root_prim
        );
        commands.trigger(lunco_core::SceneTransitionCompleted {
            id: transition_id,
            transition,
        });
        return;
    }

    info!(
        "[load-scene] reload path=`{}` root=`{}`",
        display_path, root_prim
    );

    // Invalidate outgoing roots NOW, before Bevy applies the deferred
    // despawns below.  The visual sync system may still query those entities
    // during this boundary frame; the mount state is its authoritative
    // ownership fence.
    if let Some(state) = mount_state.as_deref_mut() {
        state.begin_replacement();
    }

    commands.insert_resource(SceneLoadInFlight {
        transition_id,
        path: path.clone(),
        stage_id: new_id,
        reloads_stage: start_changed,
    });
    commands.trigger(lunco_core::SceneTransitionStarted {
        id: transition_id,
        transition,
    });

    // Despawn the old scene + free worker-side state (shared with `ClearScene`).
    clear_scene_entities(&mut commands, &scene);

    // Spawn via shared helper, deferred so despawns flush first.
    commands.queue(move |world: &mut World| {
        if start_changed {
            if let Some(mut stages) = world.get_non_send_mut::<CanonicalStages>() {
                stages.retire(new_id);
            }
            world.resource::<AssetServer>().reload(asset_path);
        }
        spawn_scene_root_world(world, &path, &root_prim);
        world
            .resource_mut::<lunco_usd_bevy_twin::TwinProjectionWake>()
            .wake();
        if stage_already_loaded {
            world.write_message(SceneStageAssetOutcome::Loaded {
                transition_id,
                stage_id: new_id,
            });
        }
    });
}

/// Publish the current authored document into a Twin stage only after the
/// coordinator admits its scene transition. Queued or duplicate requests do
/// not mutate the source used by a mounted scene.
fn refresh_doc_backed_scene_source(
    path: &str,
    registry: Option<&DocumentRegistry<UsdDocument>>,
    mut backed: Option<&mut lunco_usd_bevy_twin::DocBackedTwinScenes>,
    roots: Option<&lunco_assets_core::twin_source::TwinRoots>,
    asset_server: &AssetServer,
) -> Result<(), String> {
    let Some((name, rel)) = lunco_assets_core::parse_twin_uri(path) else {
        return Ok(());
    };
    let Some(backed) = backed.as_deref_mut() else {
        return Ok(());
    };
    let Some(doc) = backed.doc_for(name, rel) else {
        return Ok(());
    };
    let registry =
        registry.ok_or_else(|| "the doc-backed USD registry is unavailable".to_owned())?;
    let document = registry
        .host(doc)
        .ok_or_else(|| format!("doc-backed USD document {doc} is unavailable"))?
        .document();
    if let Some(reason) = document.parse_error() {
        return Err(format!("USD source for `{path}` is invalid: {reason}"));
    }
    let Some(recipe) = document.authoring_recipe().cloned() else {
        return Ok(());
    };
    if recipe.root_id != path {
        return Err(format!(
            "prepared source recipe `{}` does not match scene `{path}`",
            recipe.root_id
        ));
    }
    let root_bytes = recipe
        .bytes
        .get(path)
        .cloned()
        .ok_or_else(|| format!("prepared source recipe for `{path}` has no root bytes"))?;
    let generation = document.generation();
    let roots = roots
        .ok_or_else(|| "Twin asset roots are unavailable for the doc-backed scene".to_owned())?;
    backed
        .publish_stage_input(
            doc,
            roots,
            asset_server,
            lunco_usd_document::document::DocumentStageInput {
                recipe,
                root_bytes: std::sync::Arc::new(root_bytes.to_vec()),
            },
        )
        .map_err(|error| format!("could not prepare current USD source for `{path}`: {error}"))?;
    backed.mark_overlay_synced(doc, generation);
    Ok(())
}

/// Admit a source reload while keeping the currently committed scene mounted
/// until its authoritative document source has been read and parsed.
pub(crate) fn execute_admitted_restart_scene(
    trigger: On<lunco_core::SceneTransitionAdmitted>,
    asset_server: Res<AssetServer>,
    admission: Res<lunco_core_runtime::AsyncWorkAdmission>,
    registry: Option<Res<DocumentRegistry<UsdDocument>>>,
    backed: Option<Res<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    twins: Option<Res<lunco_assets_core::TwinRoots>>,
    mut coordinator: ResMut<lunco_core::SceneTransitionCoordinator>,
    mut pending: ResMut<PendingSceneRestart>,
    q_scene_roots: Query<&UsdPrimPath, With<UsdSceneRoot>>,
    mount_state: Option<Res<lunco_core::SceneMountState>>,
    role: Option<Res<lunco_core_session::NetworkRole>>,
    mut commands: Commands,
) {
    let lunco_core::SceneTransitionRequest::Restart { reset_document } = &trigger.event().request
    else {
        return;
    };
    if pending.0.is_some() {
        fail_restart_before_start(
            &mut commands,
            "a scene source reload is already being prepared".to_owned(),
        );
        return;
    }
    let Some(previous_generation) = coordinator.completed_generation() else {
        coordinator.finish_noop();
        warn!("[restart-scene] no committed scene is loaded — nothing to reload");
        return;
    };
    let root = mount_state
        .as_deref()
        .and_then(lunco_core::SceneMountState::active_root)
        .and_then(|root| Some((root, q_scene_roots.get(root).ok()?)));
    let Some((root, prim)) = root else {
        coordinator.finish_noop();
        fail_restart_before_start(
            &mut commands,
            "RestartScene requires the committed primary scene root".to_owned(),
        );
        return;
    };

    let stage = prim.stage_handle.clone();
    let root_prim = prim.path.clone();
    let Some(asset_path) = asset_server
        .get_path(stage.id())
        .map(|path| path.into_owned())
    else {
        coordinator.finish_noop();
        fail_restart_before_start(
            &mut commands,
            "RestartScene requires a reloadable asset source; use ResetSceneRuntime for an in-memory stage"
                .to_owned(),
        );
        return;
    };
    let internal_label = asset_path.to_string();
    let label = match crate::scene::stable_source_address(&internal_label, twins.as_deref()) {
        Ok(label) => label,
        Err(error) => {
            coordinator.finish_noop();
            fail_restart_before_start(&mut commands, error);
            return;
        }
    };
    if *reset_document && role.as_deref().is_some_and(|role| !role.is_authoritative()) {
        coordinator.finish_noop();
        fail_restart_before_start(
            &mut commands,
            "full document reset is owned by the authoritative session".to_owned(),
        );
        return;
    }
    let transition = lunco_core::SceneTransition::Restart {
        path: label.clone(),
        root_prim: root_prim.clone(),
        reset_document: *reset_document,
    };
    let id = coordinator.start(transition.clone());

    let document = if role.as_deref().is_some_and(|role| !role.is_authoritative()) {
        Ok(None)
    } else {
        prepare_restart_document_refresh(
            Some(&internal_label),
            *reset_document,
            previous_generation,
            id,
            registry.as_deref(),
            backed.as_deref(),
            twins.as_deref(),
            &asset_server,
            &admission,
        )
    };
    let document = match document {
        Ok(document) => document,
        Err(error) => {
            reject_active_restart(id, &error, &mut coordinator, &mut commands);
            return;
        }
    };

    info!("[restart-scene] preparing source reload for `{label}`");
    pending.0 = Some(PendingSceneRestartWork {
        id,
        transition,
        previous_generation: Some(previous_generation),
        root,
        stage,
        asset_path,
        label,
        root_prim,
        document,
    });
}

/// Read the sources of the loading scene again, because files that it had to
/// leave out are now installed. The load keeps its transaction: the scene is
/// built again before it commits, so nothing runs on the incomplete one.
pub(crate) fn rebuild_loading_scene(
    trigger: On<crate::scene::SceneSourcesArrived>,
    asset_server: Res<AssetServer>,
    admission: Res<lunco_core_runtime::AsyncWorkAdmission>,
    registry: Option<Res<DocumentRegistry<UsdDocument>>>,
    backed: Option<Res<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    twins: Option<Res<lunco_assets_core::TwinRoots>>,
    coordinator: Res<lunco_core::SceneTransitionCoordinator>,
    in_flight: Option<Res<SceneLoadInFlight>>,
    mut pending: ResMut<PendingSceneRestart>,
    q_usd: Query<&UsdPrimPath, With<UsdSceneRoot>>,
    mount_state: Option<Res<lunco_core::SceneMountState>>,
    mut commands: Commands,
) {
    let id = trigger.event().id;
    let Some(load) = in_flight.filter(|load| load.transition_id == id) else {
        return;
    };
    let Some(transition) = coordinator
        .active()
        .filter(|_| coordinator.active_id() == Some(id))
        .cloned()
    else {
        return;
    };
    let prepared = (|| {
        let root = mount_state
            .as_deref()
            .and_then(lunco_core::SceneMountState::active_root)
            .ok_or("the loading scene has no mounted root")?;
        let prim = q_usd
            .get(root)
            .map_err(|_| "the loading scene has no USD root".to_owned())?;
        let asset_path = asset_server
            .get_path(load.stage_id)
            .map(|path| path.into_owned())
            .ok_or("the loading scene has no reloadable source")?;
        let document = prepare_restart_document_refresh(
            Some(&asset_path.to_string()),
            false,
            id.get(),
            id,
            registry.as_deref(),
            backed.as_deref(),
            twins.as_deref(),
            &asset_server,
            &admission,
        )?;
        Ok::<_, String>(PendingSceneRestartWork {
            id,
            transition,
            previous_generation: coordinator.completed_generation(),
            root,
            stage: prim.stage_handle.clone(),
            asset_path,
            label: load.path.clone(),
            root_prim: prim.path.clone(),
            document,
        })
    })();
    match prepared {
        Ok(work) => {
            info!(
                "[load-scene] files of the scene have arrived; building it again: {}",
                trigger.event().names
            );
            pending.0 = Some(work);
        }
        Err(error) => fail_loading_scene(&mut commands, id, error),
    }
}

/// End a load whose sources could not be read again, through the same terminal
/// outcome as a stage that failed to load.
fn fail_loading_scene(commands: &mut Commands, id: lunco_core::SceneTransitionId, error: String) {
    commands.queue(move |world: &mut World| {
        let Some(stage_id) = world
            .get_resource::<SceneLoadInFlight>()
            .filter(|load| load.transition_id == id)
            .map(|load| load.stage_id)
        else {
            return;
        };
        world.write_message(SceneStageAssetOutcome::Failed {
            transition_id: id,
            stage_id,
            error,
        });
    });
}

fn prepare_restart_document_refresh(
    stage_path: Option<&str>,
    reset_document: bool,
    scope_generation: u64,
    transition_id: lunco_core::SceneTransitionId,
    registry: Option<&DocumentRegistry<UsdDocument>>,
    backed: Option<&lunco_usd_bevy_twin::DocBackedTwinScenes>,
    twins: Option<&lunco_assets_core::TwinRoots>,
    asset_server: &AssetServer,
    admission: &lunco_core_runtime::AsyncWorkAdmission,
) -> Result<Option<RestartDocumentRefresh>, String> {
    let Some((authority, relative_path)) = stage_path.and_then(lunco_assets_core::parse_twin_uri)
    else {
        return if reset_document {
            Err("full document reset requires an open Twin-backed USD document".to_owned())
        } else {
            Ok(None)
        };
    };
    let Some(backed) = backed else {
        return if reset_document {
            Err("full document reset requires the active Twin document projection".to_owned())
        } else {
            Ok(None)
        };
    };
    let Some(doc) = backed.doc_for(authority, relative_path) else {
        return if reset_document {
            Err("full document reset requires an open active Twin USD document".to_owned())
        } else {
            Ok(None)
        };
    };
    let registry = registry.ok_or("the active Twin USD document registry is unavailable")?;
    let twins = twins.ok_or("the active Twin asset registry is unavailable")?;
    if twins
        .root_for(authority)
        .map_err(|_| "Twin asset registry is unavailable".to_owned())?
        .is_none()
    {
        return Err("Twin asset source retired during reload admission".to_owned());
    }
    let host = registry
        .host(doc)
        .ok_or_else(|| format!("active Twin USD document {doc} is unavailable"))?;
    let document = host.document();
    if let Some(reason) = document.parse_error() {
        return Err(format!(
            "active Twin USD document `{}` is invalid: {reason}",
            document.origin().display_name()
        ));
    }
    let generation = document.generation();
    let path = document
        .origin()
        .canonical_path()
        .map(std::path::Path::to_owned);
    if reset_document && path.is_none() {
        return Err("full document reset requires a file-backed USD source".to_owned());
    }
    let should_read_source = reset_document || !document.is_dirty();
    let mount_revision = twins.revision().map_err(|error| error.to_string())?;
    let pool =
        AsyncComputeTaskPool::try_get().ok_or("USD reload preparation task pool is unavailable")?;
    let permit = admission
        .admit_external(
            lunco_core_runtime::AsyncWorkPriority::Interactive,
            lunco_core_runtime::AsyncWorkKey::new(
                lunco_core_runtime::AsyncWorkKind::UsdPreparation,
                scope_generation,
                u128::from(doc.raw()),
                generation,
                transition_id.get(),
            ),
        )
        .map_err(|error| format!("USD reload preparation admission rejected: {error:?}"))?;
    let task_path = path.clone();
    let root_id = lunco_assets_core::twin_uri(authority, relative_path);
    let task_authority = authority.to_owned();
    let task_relative_path = relative_path.to_owned();
    let candidate = document.clone();
    let mut referenced_documents = Vec::new();
    for (referenced_doc, referenced_authority, referenced_path, _, _, _) in backed.entries() {
        if referenced_doc == doc {
            continue;
        }
        if let Some(host) = registry.host(referenced_doc) {
            referenced_documents.push(RestartDocumentSnapshot {
                doc: referenced_doc,
                authority: referenced_authority,
                relative_path: referenced_path,
                document: host.document().clone(),
            });
        }
    }
    let source_roots = twins.clone();
    let source_server = asset_server.clone();
    let task = pool.spawn(async move {
        let result = async {
            let source = if should_read_source {
                if let Some(path) = task_path.as_ref() {
                    let storage = lunco_storage::FileStorage::new();
                    let handle = lunco_storage::StorageHandle::File(path.clone());
                    let bytes = storage
                        .read(&handle)
                        .await
                        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
                    Some(PreparedUsdSource::from_bytes(bytes)?)
                } else {
                    None
                }
            } else {
                None
            };
            if reset_document && source.is_none() {
                return Err("full document reset completed without prepared file source".to_owned());
            }

            let mut candidate = candidate;
            if let Some(source) = source.as_ref() {
                let accepted = if reset_document {
                    <UsdDocument as lunco_doc::PreparedFileBacked>::reset_prepared_source(
                        &mut candidate,
                        source.clone(),
                    )
                } else {
                    <UsdDocument as lunco_doc::PreparedFileBacked>::reload_prepared_source(
                        &mut candidate,
                        source.clone(),
                    )
                };
                if !accepted {
                    return Err(
                        "prepared USD source could not be applied to its candidate document"
                            .to_owned(),
                    );
                }
            }

            let initial = candidate
                .capture_stage_input(&root_id, false)
                .map_err(|error| error.to_string())?;
            let seed = restart_source_seed(&initial)?;
            let mut source_overrides = std::collections::HashMap::from([(
                root_id.clone(),
                initial.root_bytes.as_ref().clone(),
            )]);
            let mut referenced_inputs = Vec::new();
            for referenced in referenced_documents {
                let uri =
                    lunco_assets_core::twin_uri(&referenced.authority, &referenced.relative_path);
                let input = referenced
                    .document
                    .capture_stage_input(&uri, false)
                    .map_err(|error| error.to_string());
                if let Ok(input) = &input {
                    source_overrides.insert(uri.clone(), input.root_bytes.as_ref().clone());
                }
                referenced_inputs.push((referenced, uri, input));
            }
            let origin = lunco_assets_core::asset_path::load_asset_path(&root_id, None, None, None)
                .map_err(|error| format!("invalid USD reload source `{root_id}`: {error}"))?;
            let authoring_recipe =
                lunco_usd_bevy_stage::compose::fetch_stage_recipe_from_asset_reader(
                    &source_server,
                    origin,
                    seed,
                    &source_overrides,
                    Some(&source_roots),
                    lunco_usd_compose::recipe::StageClosureLimits::default(),
                )
                .await
                .map_err(|error| format!("could not refresh the USD source closure: {error}"))?;
            // The old canonical stage's layer revision does not identify this
            // freshly fetched closure. Leave the revision unset until the new
            // stage becomes the authoring authority.
            let authoring_recipe_revision = None;
            candidate
                .set_authoring_recipe(authoring_recipe_revision, Some(authoring_recipe.clone()));
            let candidate_input = candidate
                .capture_stage_input(&root_id, false)
                .map_err(|error| error.to_string())?;
            let dependencies: std::collections::HashSet<_> =
                authoring_recipe.bytes.keys().cloned().collect();
            let mut overlays = vec![PreparedRestartOverlay {
                authority: task_authority.clone(),
                relative_path: task_relative_path.clone(),
                doc,
                source_generation: generation,
                generation: candidate.generation(),
                authoring_recipe_revision,
                authoring_recipe: authoring_recipe.clone(),
                input: candidate_input,
            }];
            for (mut referenced, uri, input) in referenced_inputs {
                if !dependencies.contains(&uri) {
                    continue;
                }
                let input = input.map_err(|error| {
                    format!(
                        "dependent USD document {} cannot be prepared for `{uri}`: {error}",
                        referenced.doc
                    )
                })?;
                let seed = restart_source_seed(&input)?;
                let origin = lunco_assets_core::asset_path::load_asset_path(&uri, None, None, None)
                    .map_err(|error| format!("invalid dependent USD source `{uri}`: {error}"))?;
                let authoring_recipe =
                    lunco_usd_bevy_stage::compose::fetch_stage_recipe_from_asset_reader(
                        &source_server,
                        origin,
                        seed,
                        &source_overrides,
                        Some(&source_roots),
                        lunco_usd_compose::recipe::StageClosureLimits::default(),
                    )
                    .await
                    .map_err(|error| {
                        format!("could not refresh dependent USD source `{uri}`: {error}")
                    })?;
                let authoring_recipe_revision = None;
                referenced.document.set_authoring_recipe(
                    authoring_recipe_revision,
                    Some(authoring_recipe.clone()),
                );
                let generation = referenced.document.generation();
                let input = referenced
                    .document
                    .capture_stage_input(&uri, false)
                    .map_err(|error| error.to_string())?;
                overlays.push(PreparedRestartOverlay {
                    authority: referenced.authority,
                    relative_path: referenced.relative_path,
                    doc: referenced.doc,
                    source_generation: generation,
                    generation,
                    authoring_recipe_revision,
                    authoring_recipe,
                    input,
                });
            }
            overlays.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
            Ok(PreparedRestartDocument { source, overlays })
        }
        .await;
        drop(permit);
        result
    });
    Ok(Some(RestartDocumentRefresh {
        doc,
        authority: authority.to_owned(),
        relative_path: relative_path.to_owned(),
        path,
        generation,
        mount_revision,
        reset_document,
        task,
    }))
}

fn restart_source_seed(
    input: &lunco_usd_document::document::DocumentStageInput,
) -> Result<lunco_usd_compose::recipe::StageRecipe, String> {
    let root_id = input.recipe.root_id.clone();
    let root_bytes = input
        .recipe
        .bytes
        .get(&root_id)
        .cloned()
        .ok_or_else(|| format!("candidate source recipe has no root bytes for {root_id}"))?;
    let mut seed = lunco_usd_compose::recipe::StageRecipe {
        bytes: std::collections::HashMap::from([(root_id.clone(), root_bytes)]),
        root_id,
        session_layer: input.recipe.session_layer.clone(),
        dependency_diagnostics: Vec::new(),
    };
    if let Some(session) = seed.session_layer.as_ref() {
        let bytes = input.recipe.bytes.get(session).cloned().ok_or_else(|| {
            format!("candidate source recipe has no session-layer bytes for {session}")
        })?;
        seed.bytes.insert(session.clone(), bytes);
    }
    Ok(seed)
}

/// Commit a prepared source reload at the lifecycle boundary. Every identity
/// and source lease is checked again before document or mount state changes.
pub(crate) fn drain_pending_scene_restart(
    mut pending: ResMut<PendingSceneRestart>,
    mut coordinator: ResMut<lunco_core::SceneTransitionCoordinator>,
    asset_server: Res<AssetServer>,
    mut registry: Option<ResMut<DocumentRegistry<UsdDocument>>>,
    mut backed: Option<ResMut<lunco_usd_bevy_twin::DocBackedTwinScenes>>,
    twins: Option<Res<lunco_assets_core::TwinRoots>>,
    mut canonical: Option<NonSendMut<CanonicalStages>>,
    q_scene_roots: Query<&UsdPrimPath, With<UsdSceneRoot>>,
    scene: SceneEntities,
    mut mount_state: Option<ResMut<lunco_core::SceneMountState>>,
    mut commands: Commands,
) {
    let polled = match pending.0.as_mut().and_then(|work| work.document.as_mut()) {
        Some(document) => bevy::tasks::block_on(bevy::tasks::futures_lite::future::poll_once(
            &mut document.task,
        ))
        .map(|result| result.map(Some)),
        None => Some(Ok(None)),
    };
    let Some(prepared) = polled else {
        return;
    };
    let Some(work) = pending.0.take() else {
        return;
    };
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            reject_active_restart(work.id, &error, &mut coordinator, &mut commands);
            return;
        }
    };
    if coordinator.active_id() != Some(work.id)
        || coordinator.active() != Some(&work.transition)
        || coordinator.completed_generation() != work.previous_generation
        || mount_state
            .as_deref()
            .and_then(lunco_core::SceneMountState::active_root)
            != Some(work.root)
        || !q_scene_roots.get(work.root).is_ok_and(|prim| {
            prim.stage_handle.id() == work.stage.id() && prim.path == work.root_prim
        })
    {
        reject_active_restart(
            work.id,
            "the mounted scene changed while its source reload was preparing",
            &mut coordinator,
            &mut commands,
        );
        return;
    }

    if let Some(refresh) = work.document.as_ref() {
        let Some(twins) = twins.as_deref() else {
            reject_active_restart(
                work.id,
                "the active Twin asset registry retired during reload preparation",
                &mut coordinator,
                &mut commands,
            );
            return;
        };
        let (Some(registry_ref), Some(backed_ref)) = (registry.as_deref(), backed.as_deref())
        else {
            reject_active_restart(
                work.id,
                "the active Twin document projection retired during reload preparation",
                &mut coordinator,
                &mut commands,
            );
            return;
        };
        if twins.revision().ok() != Some(refresh.mount_revision)
            || twins.root_for(&refresh.authority).ok().flatten().is_none()
            || backed_ref.doc_for(&refresh.authority, &refresh.relative_path) != Some(refresh.doc)
            || registry_ref
                .host(refresh.doc)
                .is_none_or(|host| host.document().generation() != refresh.generation)
        {
            reject_active_restart(
                work.id,
                "the active Twin document or mount changed while its source reload was preparing",
                &mut coordinator,
                &mut commands,
            );
            return;
        }

        let Some(prepared_document) = prepared else {
            reject_active_restart(
                work.id,
                "USD reload preparation completed without its document candidate",
                &mut coordinator,
                &mut commands,
            );
            return;
        };
        let Some(active_overlay) = prepared_document
            .overlays
            .iter()
            .find(|overlay| overlay.doc == refresh.doc)
        else {
            reject_active_restart(
                work.id,
                format!(
                    "active USD document {} has no prepared source input",
                    refresh.doc
                ),
                &mut coordinator,
                &mut commands,
            );
            return;
        };
        let dependencies: std::collections::HashSet<_> = active_overlay
            .authoring_recipe
            .bytes
            .keys()
            .cloned()
            .collect();
        let mut prepared_docs = std::collections::HashSet::new();
        for overlay in &prepared_document.overlays {
            if !prepared_docs.insert(overlay.doc)
                || twins.root_for(&overlay.authority).ok().flatten().is_none()
                || backed_ref.doc_for(&overlay.authority, &overlay.relative_path)
                    != Some(overlay.doc)
                || backed_ref.coords_of(overlay.doc)
                    != Some((overlay.authority.clone(), overlay.relative_path.clone()))
                || registry_ref
                    .host(overlay.doc)
                    .is_none_or(|host| host.document().generation() != overlay.source_generation)
            {
                reject_active_restart(
                    work.id,
                    format!(
                        "Twin document {} changed or retired while its source reload was preparing",
                        overlay.doc
                    ),
                    &mut coordinator,
                    &mut commands,
                );
                return;
            }
        }
        for (doc, authority, relative_path, _, _, _) in backed_ref.entries() {
            if dependencies.contains(&lunco_assets_core::twin_uri(&authority, &relative_path))
                && !prepared_docs.contains(&doc)
            {
                reject_active_restart(
                    work.id,
                    format!(
                        "dependent Twin document {doc} opened while its source reload was preparing"
                    ),
                    &mut coordinator,
                    &mut commands,
                );
                return;
            }
        }

        if let Some(prepared_source) = prepared_document.source {
            let Some(registry) = registry.as_deref_mut() else {
                reject_active_restart(
                    work.id,
                    "the active Twin USD document registry retired during reload preparation",
                    &mut coordinator,
                    &mut commands,
                );
                return;
            };
            let Some(path) = refresh.path.as_ref() else {
                reject_active_restart(
                    work.id,
                    "prepared USD source has no file identity",
                    &mut coordinator,
                    &mut commands,
                );
                return;
            };
            let (doc, outcome) = if refresh.reset_document {
                registry.reset_prepared_file(path.clone(), prepared_source)
            } else {
                registry.open_prepared_file(path.clone(), prepared_source, true)
            };
            if doc != refresh.doc || outcome != OpenOutcome::Refreshed {
                reject_active_restart(
                    work.id,
                    format!("USD source refresh was rejected: {outcome:?}"),
                    &mut coordinator,
                    &mut commands,
                );
                return;
            }
        }
        let Some(registry) = registry.as_deref_mut() else {
            reject_active_restart(
                work.id,
                "the active Twin USD document registry retired during reload preparation",
                &mut coordinator,
                &mut commands,
            );
            return;
        };
        for overlay in &prepared_document.overlays {
            if registry
                .host(overlay.doc)
                .is_none_or(|host| host.document().generation() != overlay.generation)
            {
                reject_active_restart(
                    work.id,
                    format!(
                        "committed Twin document {} does not match its prepared stage input",
                        overlay.doc
                    ),
                    &mut coordinator,
                    &mut commands,
                );
                return;
            }
        }
        for overlay in &prepared_document.overlays {
            let Some(host) = registry.host_mut(overlay.doc) else {
                reject_active_restart(
                    work.id,
                    format!(
                        "prepared Twin document {} retired before overlay commit",
                        overlay.doc
                    ),
                    &mut coordinator,
                    &mut commands,
                );
                return;
            };
            host.document_mut().set_authoring_recipe(
                overlay.authoring_recipe_revision,
                Some(overlay.authoring_recipe.clone()),
            );
        }
        let Some(backed) = backed.as_deref_mut() else {
            reject_active_restart(
                work.id,
                "the active Twin document projection retired during reload preparation",
                &mut coordinator,
                &mut commands,
            );
            return;
        };
        if let Err(error) = publish_restart_document_overlays(
            backed,
            twins,
            &asset_server,
            prepared_document.overlays,
        ) {
            reject_active_restart(work.id, error, &mut coordinator, &mut commands);
            return;
        }
    }

    if let Some(stages) = canonical.as_deref_mut() {
        stages.retire(work.stage.id());
    }
    info!("[restart-scene] reloading `{}` from its source", work.label);
    if let Some(state) = mount_state.as_deref_mut() {
        state.begin_replacement();
    }
    commands.remove_resource::<SceneLoadInFlight>();
    commands.remove_resource::<lunco_usd_bevy_scene::FailedSceneLoad>();
    commands.insert_resource(SceneLoadInFlight {
        transition_id: work.id,
        path: work.label.clone(),
        stage_id: work.stage.id(),
        reloads_stage: true,
    });
    commands.trigger(lunco_core::SceneTransitionStarted {
        id: work.id,
        transition: work.transition.clone(),
    });
    clear_scene_entities(&mut commands, &scene);
    let PendingSceneRestartWork {
        stage,
        asset_path,
        label,
        root_prim,
        ..
    } = work;
    commands.queue(move |world: &mut World| {
        world.resource::<AssetServer>().reload(asset_path);
        spawn_scene_root_with_stage(world, &label, &root_prim, stage.clone());
    });
}

fn reject_active_restart(
    id: lunco_core::SceneTransitionId,
    error: impl Into<String>,
    coordinator: &mut lunco_core::SceneTransitionCoordinator,
    commands: &mut Commands,
) {
    let error = error.into();
    // A load has no committed scene to keep, so it ends as a failed load.
    if matches!(
        coordinator.active(),
        Some(lunco_core::SceneTransition::Load { .. })
    ) {
        fail_loading_scene(commands, id, error);
        return;
    }
    if coordinator.fail(id) {
        warn!("[restart-scene] source reload stopped before teardown: {error}");
        lunco_core::trigger_runtime_error(commands, "scene-reload-preparation-failed", error);
    }
}

fn fail_restart_before_start(commands: &mut Commands, error: String) {
    warn!("[restart-scene] {error}");
    lunco_core::trigger_runtime_error(commands, "scene-reload-rejected", error);
}

fn publish_restart_document_overlays(
    backed: &mut lunco_usd_bevy_twin::DocBackedTwinScenes,
    twins: &lunco_assets_core::twin_source::TwinRoots,
    server: &AssetServer,
    overlays: Vec<PreparedRestartOverlay>,
) -> Result<(), String> {
    for overlay in overlays {
        if backed.coords_of(overlay.doc)
            != Some((overlay.authority.clone(), overlay.relative_path.clone()))
        {
            return Err(format!(
                "document {} projection lease changed while its source reload was preparing",
                overlay.doc
            ));
        }
        backed.publish_stage_input(overlay.doc, twins, server, overlay.input)?;
        backed.mark_overlay_synced(overlay.doc, overlay.generation);
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────
// OpenFile — gated on USD extensions
// ─────────────────────────────────────────────────────────────────────

/// `OpenFile` commands whose scene file replaces the workspace. Each waits for
/// the document of its file, which opens after the folder scan and the mount.
#[derive(Resource, Default)]
pub(crate) struct SceneFileOpens(Vec<SceneFileOpen>);

struct SceneFileOpen {
    command: u64,
    path: std::path::PathBuf,
    admission: lunco_workspace::FileDocumentAdmission,
    /// The workspace replacement this open started.
    generation: u64,
}

/// Route a USD file-open through its existing document or scene owner.
pub(crate) fn open_file(world: &mut World, source: UsdOpenFileSource, command: Option<u64>) {
    let (path, admission) = match source {
        UsdOpenFileSource::File { path, admission } => (path, admission),
        UsdOpenFileSource::Asset(path) => {
            // The scene mount answers for a scene address.
            let mut active = lunco_core::ActiveCommandId::default();
            active.set(command);
            lunco_api::executor::trigger_command_with_context(
                world,
                LoadScene {
                    path,
                    root_prim: String::new(),
                },
                active,
                None,
            );
            return;
        }
    };
    if let Err(error) = open_native_file(world, &path, admission, command) {
        warn!("[OpenFile] {error}");
        lunco_usd_commands::record_usd_open_error(world, command, error);
    }
}

fn open_native_file(
    world: &mut World,
    path: &Path,
    admission: lunco_workspace::FileDocumentAdmission,
    command: Option<u64>,
) -> Result<(), String> {
    let not_installed = || {
        format!(
            "cannot open USD filesystem scene `{}`: WorkspacePlugin is not installed",
            path.display()
        )
    };
    let abs = lunco_storage::canonicalize_file_path(path).map_err(|error| {
        format!(
            "cannot resolve USD filesystem scene `{}`: {error}",
            path.display()
        )
    })?;
    // A USD file already inside an open Twin is an additive document open;
    // the Twin browser uses this to inspect reusable layers without replacing
    // the running world. External scenes replace the workspace at the root.
    if world
        .get_resource::<WorkspaceResource>()
        .ok_or_else(not_installed)?
        .twins()
        .any(|(_, twin)| abs.starts_with(&twin.root))
    {
        lunco_usd_commands::spawn_usd_load(world, abs, admission, command);
        return Ok(());
    }
    let mut pending = world
        .get_resource_mut::<PendingTwinOpens>()
        .ok_or_else(not_installed)?;
    let root = lunco_twin::root_for_file(&abs);
    let relative = abs.strip_prefix(&root).map_err(|_| {
        format!(
            "{} is outside its Twin root {}",
            abs.display(),
            root.display()
        )
    })?;
    spawn_twin_scan(
        &root,
        &mut pending,
        "OpenFile",
        Some(lunco_assets_path::slashed(relative)),
        TwinOpenMode::Replace,
    );
    let generation = pending.replacement_generation();
    if let Some(command) = command {
        world
            .resource_mut::<SceneFileOpens>()
            .0
            .push(SceneFileOpen {
                command,
                path: abs,
                admission,
                generation,
            });
    }
    Ok(())
}

pub(crate) fn scene_file_opens_waiting(opens: Res<SceneFileOpens>) -> bool {
    !opens.0.is_empty()
}

/// Answer each waiting [`SceneFileOpen`] once its file has a document, or once
/// a newer request replaced it.
pub(crate) fn settle_scene_file_opens(world: &mut World) {
    let opens = std::mem::take(&mut world.resource_mut::<SceneFileOpens>().0);
    let mut waiting = Vec::new();
    for open in opens {
        let pending = world.resource::<PendingTwinOpens>();
        if pending.replacement_generation() != open.generation {
            let error = format!(
                "a newer open request replaced the opening of {}",
                open.path.display()
            );
            lunco_usd_commands::record_usd_open_error(world, Some(open.command), error);
            continue;
        }
        if pending.is_replacement_pending()
            || world
                .resource::<crate::twin_projection::PendingTwinDocs>()
                .is_preparing_file(&open.path)
        {
            waiting.push(open);
            continue;
        }
        let doc = world
            .resource::<DocumentRegistry<UsdDocument>>()
            .doc_for_file(&open.path);
        match doc {
            Some(doc) => lunco_usd_commands::record_usd_opened(world, Some(open.command), doc),
            // The Twin opened without mounting this scene, as its settings can
            // ask. The file is inside an open Twin now, so it opens as one.
            None => lunco_usd_commands::spawn_usd_load(
                world,
                open.path,
                open.admission,
                Some(open.command),
            ),
        }
    }
    world.resource_mut::<SceneFileOpens>().0 = waiting;
}

/// The folder scan of a waiting [`SceneFileOpen`] failed.
pub(crate) fn fail_scene_file_opens_on_scan(
    trigger: On<lunco_telemetry_core::TelemetryEvent>,
    mut commands: Commands,
) {
    let event = trigger.event();
    if event.name == lunco_workspace::open::TWIN_OPEN_FAILED
        && let lunco_telemetry_core::TelemetryValue::String(detail) = &event.data
    {
        let detail = detail.clone();
        commands.queue(move |world: &mut World| fail_scene_file_opens(world, detail));
    }
}

/// The scene of a waiting [`SceneFileOpen`] could not be read or prepared.
pub(crate) fn fail_scene_file_opens_on_scene(
    trigger: On<lunco_core::RuntimeError>,
    mut commands: Commands,
) {
    let event = trigger.event();
    if event.name == TWIN_SCENE_LOAD_FAILED {
        let detail = event.message.clone();
        commands.queue(move |world: &mut World| fail_scene_file_opens(world, detail));
    }
}

fn fail_scene_file_opens(world: &mut World, error: String) {
    if world.resource::<SceneFileOpens>().0.is_empty() {
        return;
    }
    let generation = world
        .resource::<PendingTwinOpens>()
        .replacement_generation();
    let (failed, others): (Vec<_>, Vec<_>) =
        std::mem::take(&mut world.resource_mut::<SceneFileOpens>().0)
            .into_iter()
            .partition(|open| open.generation == generation);
    world.resource_mut::<SceneFileOpens>().0 = others;
    let failed: Vec<u64> = failed.into_iter().map(|open| open.command).collect();
    lunco_usd_commands::record_usd_open_error(world, failed, error);
}

register_commands!(
    on_load_scene,
    on_open_twin_scene,
    on_set_empty_viewport_reason
);

#[cfg(test)]
mod restart_overlay_tests {
    use super::*;

    #[test]
    fn a_twin_scene_that_cannot_be_prepared_names_the_cause() {
        let reason = lunco_usd_authoring::author::usda_to_data("not a USD layer")
            .expect_err("the text is not USDA")
            .to_string();
        #[derive(Resource, Default)]
        struct Failures(Vec<String>);
        let mut app = App::new();
        app.init_resource::<lunco_usd_bevy_scene::prim_index::UsdPrimIndex>();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_resource::<DocumentRegistry<UsdDocument>>()
            .init_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
            .init_resource::<lunco_core::SceneTransitionCoordinator>()
            .init_resource::<EmptyViewportReason>()
            .init_resource::<Failures>()
            .add_observer(execute_admitted_load_scene)
            .add_observer(
                |failed: On<lunco_core::SceneTransitionFailed>, mut failures: ResMut<Failures>| {
                    failures.0.push(failed.event().error.clone());
                },
            );
        let (doc, _) = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .open_file("/twins/broken/scene.usda", "not a USD layer".to_owned());
        app.world_mut()
            .resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
            .track(
                doc,
                lunco_workspace::TwinId::new(1),
                "broken".to_owned(),
                "scene.usda".to_owned(),
            );

        app.world_mut()
            .trigger(lunco_core::SceneTransitionAdmitted {
                request: lunco_core::SceneTransitionRequest::load("twin://broken/scene.usda", ""),
            });
        app.world_mut().flush();

        let failures = &app.world().resource::<Failures>().0;
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(
            failures[0].contains("could not be prepared: USD source for")
                && failures[0].contains(&format!("is invalid: {reason}")),
            "{failures:?}"
        );
    }

    #[test]
    fn a_withdrawn_host_mount_closes_only_the_scene_read_from_it() {
        for (authority, owns_mount, closes) in [
            ("host", true, true),
            ("other", true, false),
            ("host", false, false),
        ] {
            let mut app = App::new();
            app.init_resource::<lunco_core::SceneTransitionCoordinator>()
                .init_resource::<lunco_core::SceneMountState>()
                .init_resource::<lunco_core::RuntimeFaults>()
                .add_observer(clear_scene_on_replica_retired)
                .add_observer(crate::scene::on_scene_transition_failed)
                .add_observer(
                    |_: On<ClearScene>,
                     mut state: ResMut<lunco_core::SceneTransitionCoordinator>| {
                        state.admit(lunco_core::SceneTransitionRequest::Clear);
                    },
                );
            let id = app
                .world_mut()
                .resource_mut::<lunco_core::SceneTransitionCoordinator>()
                .start(lunco_core::SceneTransition::load(
                    "twin://host/scene.usda",
                    "/World",
                ));
            app.insert_resource(SceneLoadInFlight {
                transition_id: id,
                path: "twin://host/scene.usda".into(),
                stage_id: Handle::<UsdStageAsset>::default().id(),
                reloads_stage: false,
            });
            app.world_mut()
                .trigger(lunco_core_session::ReplicationOwnerRetired {
                    owner: lunco_core_session::ReplicationOwner::Twin {
                        scene: lunco_core_session::ReplicatedSceneOwner {
                            connection: Entity::PLACEHOLDER,
                            host_twin: lunco_workspace::TwinId::new(1),
                            authority: authority.into(),
                            root: "cache".into(),
                            owns_mount,
                        },
                    },
                });
            app.world_mut().flush();
            let state = app
                .world()
                .resource::<lunco_core::SceneTransitionCoordinator>();
            assert_eq!(state.active_id().is_none(), closes, "{authority}");
            assert_eq!(state.has_admitted(), closes, "{authority}");
        }
    }

    #[test]
    fn twin_close_retires_only_the_active_scene_owner() {
        for was_active in [false, true] {
            let mut app = App::new();
            app.init_resource::<crate::twin_projection::PendingTwinDocs>()
                .init_resource::<lunco_core_runtime::SimulationProgress>()
                .init_resource::<lunco_core_runtime::AsyncWorkAdmission>()
                .init_resource::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
                .init_resource::<DocumentRegistry<UsdDocument>>()
                .init_resource::<lunco_core::SceneTransitionCoordinator>()
                .init_resource::<lunco_core::RuntimeFaults>()
                .init_resource::<lunco_core::SceneMountState>()
                .add_observer(clear_scene_on_twin_closed)
                .add_observer(crate::scene::on_scene_transition_failed)
                .add_observer(|_: On<ClearScene>, mut state: ResMut<lunco_core::SceneTransitionCoordinator>| {
                    state.admit(lunco_core::SceneTransitionRequest::clear());
                });
            let id = app
                .world_mut()
                .resource_mut::<lunco_core::SceneTransitionCoordinator>()
                .start(lunco_core::SceneTransition::load(
                    "twin://old/scene.usda",
                    "/World",
                ));
            app.world_mut()
                .resource_mut::<lunco_core::SceneTransitionCoordinator>()
                .admit(lunco_core::SceneTransitionRequest::load(
                    "twin://old/queued.usda",
                    "/World",
                ));
            let root = app.world_mut().spawn_empty().id();
            app.world_mut()
                .resource_mut::<lunco_core::SceneMountState>()
                .register_root(root, true);
            app.insert_resource(SceneLoadInFlight {
                transition_id: id,
                path: "twin://old/scene.usda".into(),
                stage_id: Handle::<UsdStageAsset>::default().id(),
                reloads_stage: false,
            });
            app.world_mut().trigger(TwinClosed {
                twin: lunco_workspace::TwinId::new(1),
                root: std::path::PathBuf::from("owner"),
                was_active,
            });
            app.world_mut().flush();
            let state = app
                .world()
                .resource::<lunco_core::SceneTransitionCoordinator>();
            if was_active {
                assert!(state.active_id().is_none());
                assert!(!app.world().contains_resource::<SceneLoadInFlight>());
                assert!(
                    app.world()
                        .resource::<lunco_core::SceneMountState>()
                        .active_root()
                        .is_none()
                );
                assert_eq!(
                    app.world_mut()
                        .resource_mut::<lunco_core::SceneTransitionCoordinator>()
                        .take_admitted(),
                    Some(lunco_core::SceneTransitionRequest::clear())
                );
            } else {
                assert_eq!(state.active_id(), Some(id));
                assert!(app.world().contains_resource::<SceneLoadInFlight>());
                assert_eq!(
                    app.world()
                        .resource::<lunco_core::SceneMountState>()
                        .active_root(),
                    Some(root)
                );
            }
        }
    }
}
