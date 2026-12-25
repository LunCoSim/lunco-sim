//! Twin-scoped asynchronous SysML source-set analysis.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex};

use bevy::asset::{AssetEvent, AssetId, AssetLoadFailedEvent, AssetServer, Assets, Handle};
use bevy::prelude::*;
use lunco_assets_core::{TwinRoots, twin_uri};
use lunco_core_runtime::{AsyncWorkAdmission, AsyncWorkKey, AsyncWorkKind, AsyncWorkPriority};
use lunco_doc_bevy::{DocumentRegistry, DocumentSaved};
use lunco_sysml_ast::SysmlAnalysis;
use lunco_workspace::{TwinClosed, WorkspaceResource};

use crate::{SysmlDocument, SysmlSource};

/// Owner namespace used by scenarios that require a mounted Twin's SysML
/// analysis before their first initialization/start hook.
pub const TWIN_ANALYSIS_DEPENDENCY_OWNER: &str = "sysml.twin-analysis";

fn analysis_dependency_status(
    state: &TwinSysmlAnalysisState,
    operation_id: u64,
) -> lunco_core_runtime::SimulationDependencyStatus {
    match state {
        TwinSysmlAnalysisState::Pending => {
            lunco_core_runtime::SimulationDependencyStatus::Pending { operation_id }
        }
        TwinSysmlAnalysisState::Ready(analysis) => {
            lunco_core_runtime::SimulationDependencyStatus::Ready {
                source_revision: analysis.source_revision(),
            }
        }
        TwinSysmlAnalysisState::Failed(errors) => {
            lunco_core_runtime::SimulationDependencyStatus::Failed {
                operation_id,
                errors: errors.clone(),
            }
        }
    }
}

/// Request the semantic snapshot for the source set selected by Twin policy.
#[lunco_core::Command(default, simulation)]
pub struct PrepareTwinSysmlAnalysis {
    /// Workspace identity of the mounted Twin.
    pub twin_id: u64,
    /// Complete ordered source selection from the Twin loading policy.
    pub relative_paths: Vec<String>,
}

#[derive(Clone)]
struct SourceHandle {
    relative_path: String,
    handle: Handle<SysmlSource>,
}

#[derive(Clone)]
struct TwinAnalysisSourceSet {
    twin_id: lunco_workspace::TwinId,
    root: std::path::PathBuf,
    authority: String,
    source_identity: String,
    display_name: String,
    sources: Vec<SourceHandle>,
}

struct PendingAnalysis {
    twin_id: lunco_workspace::TwinId,
    root: std::path::PathBuf,
    authority: String,
    source_identity: String,
    display_name: String,
    operation: u64,
    sources: Vec<SourceHandle>,
    /// Assets which must emit a reload event before this snapshot may read
    /// their cached contents. This prevents a saved file from being analyzed
    /// against its pre-save `Assets<SysmlSource>` value.
    awaiting_asset_refresh: HashSet<AssetId<SysmlSource>>,
    submitted: bool,
    capacity_revision: Option<u64>,
}

struct AnalysisCompletion {
    twin_id: lunco_workspace::TwinId,
    root: std::path::PathBuf,
    authority: String,
    source_identity: String,
    display_name: String,
    operation: u64,
    result: Result<Arc<SysmlAnalysis>, String>,
}

/// State visible to read-only analysis queries.
#[derive(Clone)]
pub enum TwinSysmlAnalysisState {
    /// No complete source set has been prepared yet.
    Pending,
    /// Immutable source-set snapshot committed by the SysML owner.
    Ready(Arc<SysmlAnalysis>),
    /// Source loading or analysis failed with an owner diagnostic.
    Failed(Vec<String>),
}

/// The analysis of each mounted Twin. A clone shares the snapshots, so another
/// World can hold a copy to read.
#[derive(Resource, Clone, Default)]
pub struct TwinSysmlAnalyses {
    states: BTreeMap<String, TwinSysmlAnalysisState>,
    owners: BTreeMap<String, (u64, std::path::PathBuf, String)>,
}

/// The source sets of the mounted Twins and the analyses being made of them.
#[derive(Resource)]
struct TwinAnalysisWork {
    source_sets: HashMap<u64, TwinAnalysisSourceSet>,
    pending: HashMap<u64, PendingAnalysis>,
    completions: Arc<Mutex<Vec<AnalysisCompletion>>>,
    next_operation: u64,
}

impl Default for TwinAnalysisWork {
    fn default() -> Self {
        Self {
            source_sets: HashMap::new(),
            pending: HashMap::new(),
            completions: Arc::default(),
            next_operation: 1,
        }
    }
}

impl TwinSysmlAnalyses {
    /// Read the current immutable result for one internally owned mount.
    fn state(&self, authority: &str) -> Option<TwinSysmlAnalysisState> {
        self.states.get(authority).cloned()
    }

    /// Read the analysis prepared for a stable Twin source identity.
    ///
    /// The registry keeps mount authorities private. Consumers identify the
    /// Twin through its stable `twin://` source identity and the owning Twin
    /// lifetime; this method resolves that link to the private registry entry.
    pub fn state_for_source_identity(
        &self,
        source_identity: &str,
        twin_id: lunco_workspace::TwinId,
        root: &Path,
    ) -> Option<TwinSysmlAnalysisState> {
        let authority = self.owners.iter().find_map(
            |(authority, (owner_id, owner_root, owner_source_identity))| {
                (*owner_id == twin_id.raw()
                    && owner_root.as_path() == root
                    && owner_source_identity == source_identity)
                    .then_some(authority.as_str())
            },
        )?;
        self.state(authority)
    }
}

fn build_analysis_snapshot(
    source_identity: &str,
    mut source_texts: Vec<(String, Arc<str>)>,
) -> Arc<SysmlAnalysis> {
    source_texts.sort_by(|left, right| left.0.cmp(&right.0));
    let mut revision_input = Vec::new();
    let files: Vec<_> = source_texts
        .into_iter()
        .map(|(path, text)| {
            let logical = twin_uri(source_identity, &path);
            revision_input.extend_from_slice(&(logical.len() as u64).to_le_bytes());
            revision_input.extend_from_slice(logical.as_bytes());
            revision_input.extend_from_slice(&(text.len() as u64).to_le_bytes());
            revision_input.extend_from_slice(text.as_bytes());
            (logical, text.to_string())
        })
        .collect();
    let source_revision = lunco_hash::fnv1a64(&revision_input);
    // An empty optional Twin source set has no project names to resolve. Do
    // not initialize and clone the embedded standard-library workspace on the
    // synchronous Twin lifecycle path; authored source sets resolve against it
    // on the async analysis worker.
    let includes_stdlib = !files.is_empty();
    Arc::new(SysmlAnalysis::build(
        files,
        includes_stdlib,
        source_revision,
    ))
}

fn completion_matches(pending: &PendingAnalysis, completion: &AnalysisCompletion) -> bool {
    pending.twin_id == completion.twin_id
        && pending.operation == completion.operation
        && pending.root == completion.root
        && pending.authority == completion.authority
}

fn pending_work_key(pending: &PendingAnalysis) -> AsyncWorkKey {
    AsyncWorkKey::new(
        AsyncWorkKind::SysmlAnalysis,
        pending.twin_id.raw(),
        u128::from(pending.twin_id.raw()),
        0,
        pending.operation,
    )
}

fn retire_pending_analysis(pending: PendingAnalysis, admission: &mut AsyncWorkAdmission) {
    admission.cancel_queued(pending_work_key(&pending));
}

/// Register the explicit preparation command and async result owner.
pub(crate) fn register(app: &mut App) {
    if !app.is_plugin_added::<lunco_core_runtime::AsyncWorkAdmissionPlugin>() {
        app.add_plugins(lunco_core_runtime::AsyncWorkAdmissionPlugin);
    }
    app.init_resource::<TwinSysmlAnalyses>()
        .init_resource::<TwinAnalysisWork>()
        .init_resource::<lunco_core_runtime::SimulationDependencyStates>()
        .add_systems(Update, prepare_ready_sysml_analyses)
        .add_observer(clear_closed_twin_analysis)
        .add_observer(refresh_saved_twin_sysml_source);
    app.world_mut()
        .resource_mut::<lunco_core_runtime::SimulationDependencyStates>()
        .register_owner(TWIN_ANALYSIS_DEPENDENCY_OWNER)
        .expect("static SysML analysis dependency owner is valid");
    register_all_commands(app);
}

fn twin_analysis_dependency_key(
    source_identity: &str,
) -> Result<lunco_core_runtime::SimulationDependencyKey, String> {
    lunco_core_runtime::SimulationDependencyKey::new(
        TWIN_ANALYSIS_DEPENDENCY_OWNER,
        source_identity.to_owned(),
    )
}

#[lunco_core::on_command(PrepareTwinSysmlAnalysis)]
fn prepare_twin_sysml_analysis(
    trigger: On<PrepareTwinSysmlAnalysis>,
    workspace: Option<Res<WorkspaceResource>>,
    roots: Option<Res<TwinRoots>>,
    asset_server: Option<Res<AssetServer>>,
    assets: Option<Res<Assets<SysmlSource>>>,
    mut analyses: ResMut<TwinSysmlAnalyses>,
    mut work: ResMut<TwinAnalysisWork>,
    mut dependency_states: ResMut<lunco_core_runtime::SimulationDependencyStates>,
    mut admission: ResMut<AsyncWorkAdmission>,
) -> Result<lunco_command_contracts::Ack, String> {
    let request = trigger.event();
    let twin_id = lunco_workspace::TwinId::new(request.twin_id);
    let workspace = workspace.ok_or_else(|| "WorkspaceResource is not installed".to_owned())?;
    let twin = workspace
        .twin(twin_id)
        .ok_or_else(|| format!("workspace Twin {} is unavailable", request.twin_id))?;
    if workspace.active_twin != Some(twin_id) {
        return Err(format!("Twin {} is not active", request.twin_id));
    }
    let roots = roots.ok_or_else(|| "TwinRoots is not installed".to_owned())?;
    let authority = roots
        .authority_for_root(&twin.root)
        .map_err(|_| "Twin asset source is unavailable".to_owned())?
        .ok_or_else(|| "Twin asset source is unavailable".to_owned())?;
    let source_identity = lunco_assets_core::logical_twin_source_identity(twin);
    let mut expected = twin
        .discover_sysml_sources_checked()
        .map_err(|errors| errors.join("; "))?;
    if expected.iter().any(|path| path.to_str().is_none()) {
        return Err("Twin SysML source paths must be valid UTF-8".to_owned());
    }
    expected.sort();
    let requested: Vec<_> = request
        .relative_paths
        .iter()
        .map(std::path::PathBuf::from)
        .collect();
    let mut requested_sorted = requested;
    requested_sorted.sort();
    if expected != requested_sorted {
        return Err(format!(
            "Twin loading policy selected a SysML source set that differs from the checked manifest set (expected {}, received {})",
            expected.len(),
            requested_sorted.len()
        ));
    }

    if analyses
        .owners
        .get(&authority)
        .is_some_and(|(owner_id, owner_root, _)| {
            *owner_id != request.twin_id || owner_root != &twin.root
        })
    {
        return Err(
            "SysML analysis state still belongs to a different Twin; its close cleanup has not completed"
                .to_owned(),
        );
    }

    if expected.is_empty() {
        if let Some(previous) = work.pending.remove(&request.twin_id) {
            retire_pending_analysis(previous, &mut admission);
        }
        work.source_sets.remove(&request.twin_id);
        let analysis = build_analysis_snapshot(&source_identity, Vec::new());
        let source_revision = analysis.source_revision();
        analyses
            .states
            .insert(authority.clone(), TwinSysmlAnalysisState::Ready(analysis));
        analyses.owners.insert(
            authority.clone(),
            (request.twin_id, twin.root.clone(), source_identity.clone()),
        );
        dependency_states.publish(
            twin_analysis_dependency_key(&source_identity)?,
            lunco_core_runtime::SimulationDependencyStatus::Ready { source_revision },
        )?;
        return Ok(lunco_command_contracts::Ack::new(
            lunco_command_contracts::OpId::new(),
        ));
    }
    let asset_server = asset_server.ok_or_else(|| "AssetServer is not installed".to_owned())?;
    if assets.is_none() {
        return Err("SysML source Assets are not installed".to_owned());
    }
    let operation = work.next_operation;
    work.next_operation = operation
        .checked_add(1)
        .ok_or_else(|| "SysML analysis operation id exhausted".to_owned())?;
    let sources: Vec<SourceHandle> = expected
        .into_iter()
        .map(|relative| {
            let uri = twin_uri(&authority, &relative);
            let path = lunco_assets_core::asset_path::load_asset_path(&uri, None, None, None)
                .map_err(|error| format!("invalid SysML source `{uri}`: {error}"))?;
            Ok(SourceHandle {
                relative_path: relative
                    .to_str()
                    .expect("UTF-8 SysML path checked above")
                    .to_owned(),
                handle: asset_server.load::<SysmlSource>(path),
            })
        })
        .collect::<Result<_, String>>()?;
    work.source_sets.insert(
        request.twin_id,
        TwinAnalysisSourceSet {
            twin_id,
            root: twin.root.clone(),
            authority: authority.clone(),
            source_identity: source_identity.clone(),
            display_name: twin.display_name(),
            sources: sources.clone(),
        },
    );
    if let Some(previous) = work.pending.remove(&request.twin_id) {
        retire_pending_analysis(previous, &mut admission);
    }
    work.pending.insert(
        request.twin_id,
        PendingAnalysis {
            twin_id,
            root: twin.root.clone(),
            authority: authority.clone(),
            source_identity: source_identity.clone(),
            display_name: twin.display_name(),
            operation,
            sources,
            awaiting_asset_refresh: HashSet::new(),
            submitted: false,
            capacity_revision: None,
        },
    );
    analyses
        .states
        .insert(authority.clone(), TwinSysmlAnalysisState::Pending);
    analyses.owners.insert(
        authority.clone(),
        (request.twin_id, twin.root.clone(), source_identity.clone()),
    );
    dependency_states.publish(
        twin_analysis_dependency_key(&source_identity)?,
        lunco_core_runtime::SimulationDependencyStatus::Pending {
            operation_id: operation,
        },
    )?;
    Ok(lunco_command_contracts::Ack::new(
        lunco_command_contracts::OpId::new(),
    ))
}

lunco_core::register_commands!(prepare_twin_sysml_analysis);

fn queue_twin_sysml_analysis(
    raw_id: u64,
    awaiting_asset_refresh: HashSet<AssetId<SysmlSource>>,
    analyses: &mut TwinSysmlAnalyses,
    work: &mut TwinAnalysisWork,
    dependency_states: &mut lunco_core_runtime::SimulationDependencyStates,
    admission: &mut AsyncWorkAdmission,
) {
    let Some(source_set) = work.source_sets.get(&raw_id).cloned() else {
        return;
    };
    let TwinAnalysisSourceSet {
        twin_id,
        root,
        authority,
        source_identity,
        display_name,
        sources,
    } = source_set;
    let operation = work.next_operation;
    let Some(next_operation) = operation.checked_add(1) else {
        if let Some(previous) = work.pending.remove(&raw_id) {
            retire_pending_analysis(previous, admission);
        }
        let state = TwinSysmlAnalysisState::Failed(vec![format!(
            "Twin `{display_name}` SysML analysis operation id exhausted"
        )]);
        analyses.states.insert(authority.clone(), state.clone());
        if let Ok(key) = twin_analysis_dependency_key(&source_identity)
            && let Err(error) =
                dependency_states.publish(key, analysis_dependency_status(&state, operation))
        {
            bevy::log::error!("[sysml-analysis] {error}");
        }
        return;
    };
    work.next_operation = next_operation;
    if let Some(previous) = work.pending.remove(&raw_id) {
        retire_pending_analysis(previous, admission);
    }
    work.pending.insert(
        raw_id,
        PendingAnalysis {
            twin_id,
            root,
            authority: authority.clone(),
            source_identity: source_identity.clone(),
            display_name,
            operation,
            sources,
            awaiting_asset_refresh,
            submitted: false,
            capacity_revision: None,
        },
    );
    analyses
        .states
        .insert(authority.clone(), TwinSysmlAnalysisState::Pending);
    if let Ok(key) = twin_analysis_dependency_key(&source_identity)
        && let Err(error) = dependency_states.publish(
            key,
            lunco_core_runtime::SimulationDependencyStatus::Pending {
                operation_id: operation,
            },
        )
    {
        bevy::log::error!("[sysml-analysis] {error}");
    }
}

fn fail_pending_twin_sysml_analysis(
    raw_id: u64,
    detail: String,
    analyses: &mut TwinSysmlAnalyses,
    work: &mut TwinAnalysisWork,
    dependency_states: &mut lunco_core_runtime::SimulationDependencyStates,
    admission: &mut AsyncWorkAdmission,
) {
    let Some(pending) = work.pending.remove(&raw_id) else {
        return;
    };
    let authority = pending.authority.clone();
    let source_identity = pending.source_identity.clone();
    let operation = pending.operation;
    retire_pending_analysis(pending, admission);
    let state = TwinSysmlAnalysisState::Failed(vec![detail]);
    if let Ok(key) = twin_analysis_dependency_key(&source_identity)
        && let Err(error) =
            dependency_states.publish(key, analysis_dependency_status(&state, operation))
    {
        bevy::log::error!("[sysml-analysis] {error}");
    }
    analyses.states.insert(authority, state);
}

fn saved_path_matches_twin_source(root: &Path, relative_path: &str, saved_path: &Path) -> bool {
    lunco_doc::same_file(&root.join(relative_path), saved_path)
}

fn refresh_saved_twin_sysml_source(
    trigger: On<DocumentSaved>,
    registry: Res<DocumentRegistry<SysmlDocument>>,
    asset_server: Option<Res<AssetServer>>,
    mut analyses: ResMut<TwinSysmlAnalyses>,
    mut work: ResMut<TwinAnalysisWork>,
    mut dependency_states: ResMut<lunco_core_runtime::SimulationDependencyStates>,
    mut admission: ResMut<AsyncWorkAdmission>,
) {
    let Some(saved_path) = registry
        .host(trigger.event().doc)
        .and_then(|host| host.document().origin().canonical_path())
    else {
        return;
    };

    let refreshes: Vec<_> = work
        .source_sets
        .iter()
        .filter_map(|(raw_id, source_set)| {
            source_set
                .sources
                .iter()
                .find(|source| {
                    saved_path_matches_twin_source(
                        &source_set.root,
                        &source.relative_path,
                        saved_path,
                    )
                })
                .map(|source| {
                    (
                        *raw_id,
                        source_set.authority.clone(),
                        source_set.display_name.clone(),
                        source.relative_path.clone(),
                        source.handle.id(),
                    )
                })
        })
        .collect();

    for (raw_id, authority, display_name, relative_path, asset_id) in refreshes {
        queue_twin_sysml_analysis(
            raw_id,
            HashSet::from([asset_id]),
            &mut analyses,
            &mut work,
            &mut dependency_states,
            &mut admission,
        );
        if let Some(asset_server) = asset_server.as_deref() {
            asset_server.reload(twin_uri(&authority, &relative_path));
        } else {
            let message = format!(
                "Twin `{display_name}` saved SysML source `{relative_path}` but the asset server is unavailable for refresh"
            );
            bevy::log::error!("[sysml-analysis] {message}");
            fail_pending_twin_sysml_analysis(
                raw_id,
                message,
                &mut analyses,
                &mut work,
                &mut dependency_states,
                &mut admission,
            );
        }
    }
}

fn remaining_asset_refreshes(
    previous: Option<&HashSet<AssetId<SysmlSource>>>,
    changed_assets: &HashSet<AssetId<SysmlSource>>,
    removed_assets: &HashSet<AssetId<SysmlSource>>,
) -> HashSet<AssetId<SysmlSource>> {
    let mut awaiting = previous.cloned().unwrap_or_default();
    awaiting.retain(|asset| !changed_assets.contains(asset) && !removed_assets.contains(asset));
    awaiting
}

fn prepare_ready_sysml_analyses(
    assets: Option<Res<Assets<SysmlSource>>>,
    mut failures: MessageReader<AssetLoadFailedEvent<SysmlSource>>,
    mut asset_events: MessageReader<AssetEvent<SysmlSource>>,
    mut analyses: ResMut<TwinSysmlAnalyses>,
    mut work: ResMut<TwinAnalysisWork>,
    mut dependency_states: ResMut<lunco_core_runtime::SimulationDependencyStates>,
    mut admission: ResMut<AsyncWorkAdmission>,
) {
    let failed_assets: HashMap<_, _> = failures
        .read()
        .map(|failure| (failure.id, failure.error.to_string()))
        .collect();
    let (changed_assets, removed_assets): (HashSet<_>, HashSet<_>) = asset_events.read().fold(
        (HashSet::new(), HashSet::new()),
        |(mut changed, mut removed), event| {
            match event {
                AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                    changed.insert(*id);
                }
                AssetEvent::Removed { id } => {
                    removed.insert(*id);
                }
                _ => {}
            }
            (changed, removed)
        },
    );

    let mut changed_twins: Vec<_> = work
        .source_sets
        .iter()
        .filter(|(_, source_set)| {
            source_set.sources.iter().any(|source| {
                changed_assets.contains(&source.handle.id())
                    || removed_assets.contains(&source.handle.id())
            })
        })
        .map(|(raw_id, _)| *raw_id)
        .collect();
    changed_twins.sort_unstable();
    for raw_id in changed_twins {
        let awaiting_asset_refresh = remaining_asset_refreshes(
            work.pending
                .get(&raw_id)
                .map(|pending| &pending.awaiting_asset_refresh),
            &changed_assets,
            &removed_assets,
        );
        queue_twin_sysml_analysis(
            raw_id,
            awaiting_asset_refresh,
            &mut analyses,
            &mut work,
            &mut dependency_states,
            &mut admission,
        );
    }

    let completion_sender = Arc::clone(&work.completions);
    let mut pending_ids: Vec<_> = work.pending.keys().copied().collect();
    pending_ids.sort_unstable();
    let mut state_updates = Vec::new();
    let mut terminal_pending_ids = Vec::new();
    for raw_id in pending_ids {
        let Some(pending) = work.pending.get_mut(&raw_id) else {
            continue;
        };
        if pending.submitted {
            continue;
        }
        if let Some((source, error)) = pending.sources.iter().find_map(|source| {
            failed_assets
                .get(&source.handle.id())
                .map(|error| (source.relative_path.clone(), error.clone()))
        }) {
            let message = format!(
                "Twin `{}` SysML source `{source}` failed to load: {error}",
                pending.display_name
            );
            state_updates.push((
                pending.authority.clone(),
                pending.source_identity.clone(),
                pending.operation,
                TwinSysmlAnalysisState::Failed(vec![message]),
            ));
            terminal_pending_ids.push(raw_id);
            continue;
        }
        if !pending.awaiting_asset_refresh.is_empty() {
            continue;
        }
        if pending
            .sources
            .iter()
            .any(|source| changed_assets.contains(&source.handle.id()))
        {
            continue;
        }
        let Some(assets) = assets.as_deref() else {
            state_updates.push((
                pending.authority.clone(),
                pending.source_identity.clone(),
                pending.operation,
                TwinSysmlAnalysisState::Failed(vec![format!(
                    "Twin `{}` SysML source asset storage was removed during analysis",
                    pending.display_name
                )]),
            ));
            terminal_pending_ids.push(raw_id);
            continue;
        };
        if let Some(source) = pending.sources.iter().find(|source| {
            removed_assets.contains(&source.handle.id()) && assets.get(&source.handle).is_none()
        }) {
            state_updates.push((
                pending.authority.clone(),
                pending.source_identity.clone(),
                pending.operation,
                TwinSysmlAnalysisState::Failed(vec![format!(
                    "Twin `{}` SysML source `{}` failed to load: the loaded source asset was removed",
                    pending.display_name, source.relative_path
                )]),
            ));
            terminal_pending_ids.push(raw_id);
            continue;
        }
        let Some(source_texts) = pending
            .sources
            .iter()
            .map(|source| {
                assets
                    .get(&source.handle)
                    .map(|asset| (source.relative_path.clone(), Arc::clone(&asset.text)))
            })
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };

        let capacity_revision = admission.capacity_revision();
        if pending.capacity_revision == Some(capacity_revision) {
            continue;
        }
        let key = pending_work_key(pending);
        let sender = Arc::clone(&completion_sender);
        let twin_id = pending.twin_id;
        let root = pending.root.clone();
        let authority = pending.authority.clone();
        let source_identity = pending.source_identity.clone();
        let display_name = pending.display_name.clone();
        let operation = pending.operation;
        let job = move || {
            let result = catch_unwind(AssertUnwindSafe(|| {
                build_analysis_snapshot(&source_identity, source_texts)
            }))
            .map_err(|_| "SysML analysis worker panicked".to_owned());
            let mut queued = sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queued.push(AnalysisCompletion {
                twin_id,
                root,
                authority,
                source_identity,
                display_name,
                operation,
                result,
            });
        };
        match admission.submit(AsyncWorkPriority::Interactive, key, job) {
            Ok(()) | Err(lunco_core_runtime::AsyncWorkRejection::DuplicateKey) => {
                pending.submitted = true;
            }
            Err(lunco_core_runtime::AsyncWorkRejection::QueueFull) => {
                pending.capacity_revision = Some(capacity_revision);
            }
            Err(lunco_core_runtime::AsyncWorkRejection::NativeDispatcherUnavailable) => {
                state_updates.push((
                    pending.authority.clone(),
                    pending.source_identity.clone(),
                    pending.operation,
                    TwinSysmlAnalysisState::Failed(vec![
                        format!("Twin `{}` SysML analysis requires a native worker; this host has no Web Worker transport", pending.display_name),
                    ]),
                ));
                terminal_pending_ids.push(raw_id);
            }
        }
    }
    for (authority, source_identity, operation, state) in state_updates {
        if let Ok(key) = twin_analysis_dependency_key(&source_identity) {
            if let Err(error) =
                dependency_states.publish(key, analysis_dependency_status(&state, operation))
            {
                bevy::log::error!("[sysml-analysis] {error}");
            }
        }
        analyses.states.insert(authority, state);
    }
    terminal_pending_ids.sort_unstable();
    terminal_pending_ids.dedup();
    for raw_id in terminal_pending_ids {
        if let Some(pending) = work.pending.remove(&raw_id) {
            retire_pending_analysis(pending, &mut admission);
        }
    }

    let completions = {
        let mut queue = work
            .completions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ready = std::mem::take(&mut *queue);
        ready.sort_by_key(|completion| (completion.twin_id.raw(), completion.operation));
        ready
    };
    for completion in completions {
        let Some(pending) = work.pending.get(&completion.twin_id.raw()) else {
            continue;
        };
        if !completion_matches(pending, &completion) {
            continue;
        }
        let state = match completion.result {
            Ok(analysis) => TwinSysmlAnalysisState::Ready(analysis),
            Err(error) => TwinSysmlAnalysisState::Failed(vec![format!(
                "Twin `{}` SysML source analysis failed: {error}",
                completion.display_name
            )]),
        };
        if let Ok(key) = twin_analysis_dependency_key(&completion.source_identity) {
            if let Err(error) = dependency_states.publish(
                key,
                analysis_dependency_status(&state, completion.operation),
            ) {
                bevy::log::error!("[sysml-analysis] {error}");
            }
        }
        analyses.states.insert(completion.authority.clone(), state);
        if let Some(pending) = work.pending.remove(&completion.twin_id.raw()) {
            retire_pending_analysis(pending, &mut admission);
        }
    }
}

fn clear_closed_twin_analysis(
    trigger: On<TwinClosed>,
    mut analyses: ResMut<TwinSysmlAnalyses>,
    mut work: ResMut<TwinAnalysisWork>,
    mut dependency_states: ResMut<lunco_core_runtime::SimulationDependencyStates>,
    mut admission: ResMut<AsyncWorkAdmission>,
) {
    let twin_id = trigger.event().twin;
    if let Some(pending) = work.pending.remove(&twin_id.raw()) {
        retire_pending_analysis(pending, &mut admission);
    }
    let removed: Vec<_> = analyses
        .owners
        .iter()
        .filter(|(_, (owner_id, _, _))| *owner_id == twin_id.raw())
        .map(|(authority, (_, _, source_identity))| (authority.clone(), source_identity.clone()))
        .collect();
    for (authority, source_identity) in removed {
        analyses.owners.remove(&authority);
        analyses.states.remove(&authority);
        if let Ok(key) = twin_analysis_dependency_key(&source_identity) {
            dependency_states.retire(&key);
        }
    }
    work.source_sets.remove(&twin_id.raw());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twin_analysis_registers_its_scenario_readiness_owner() {
        let mut app = App::new();
        register(&mut app);
        assert!(
            app.world()
                .resource::<lunco_core_runtime::SimulationDependencyStates>()
                .owner_is_registered(TWIN_ANALYSIS_DEPENDENCY_OWNER)
        );

        let snapshot = build_analysis_snapshot(
            "analysis-fixture",
            vec![("a.sysml".into(), Arc::from("package A { part def Rover; }"))],
        );
        assert_eq!(
            analysis_dependency_status(&TwinSysmlAnalysisState::Ready(snapshot.clone()), 7),
            lunco_core_runtime::SimulationDependencyStatus::Ready {
                source_revision: snapshot.source_revision(),
            }
        );
        assert_eq!(
            analysis_dependency_status(
                &TwinSysmlAnalysisState::Failed(vec!["source failed".to_owned()]),
                8,
            ),
            lunco_core_runtime::SimulationDependencyStatus::Failed {
                operation_id: 8,
                errors: vec!["source failed".to_owned()],
            }
        );
    }

    #[test]
    fn source_set_analysis_is_content_revisioned_and_order_independent() {
        let empty = build_analysis_snapshot("analysis-fixture", Vec::new());
        assert!(empty.files().is_empty());
        assert!(!empty.includes_stdlib());

        let first = build_analysis_snapshot(
            "analysis-fixture",
            vec![
                ("b.kerml".into(), Arc::from("package B { part def Body; }")),
                ("a.sysml".into(), Arc::from("package A { part def Rover; }")),
            ],
        );
        let reordered = build_analysis_snapshot(
            "analysis-fixture",
            vec![
                ("a.sysml".into(), Arc::from("package A { part def Rover; }")),
                ("b.kerml".into(), Arc::from("package B { part def Body; }")),
            ],
        );
        let edited = build_analysis_snapshot(
            "analysis-fixture",
            vec![
                (
                    "a.sysml".into(),
                    Arc::from("package A { part def Lander; }"),
                ),
                ("b.kerml".into(), Arc::from("package B { part def Body; }")),
            ],
        );

        assert_eq!(*first, *reordered);
        assert_eq!(first.source_revision(), reordered.source_revision());
        assert_ne!(first.source_revision(), edited.source_revision());
    }

    #[test]
    fn saved_source_match_is_scoped_to_the_prepared_twin_source_set() {
        let root = Path::new("/fixture/twin");

        assert!(saved_path_matches_twin_source(
            root,
            "requirements/lander.sysml",
            Path::new("/fixture/twin/requirements/lander.sysml"),
        ));
        assert!(!saved_path_matches_twin_source(
            root,
            "requirements/lander.sysml",
            Path::new("/fixture/other/requirements/lander.sysml"),
        ));
    }

    #[test]
    fn a_pending_twin_analysis_waits_for_each_saved_source_asset_reload() {
        let first = AssetId::<SysmlSource>::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(1),
        };
        let second = AssetId::<SysmlSource>::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(2),
        };
        let awaiting = HashSet::from([first, second]);
        let none_changed = HashSet::new();
        let first_reloaded = HashSet::from([first]);

        assert_eq!(
            remaining_asset_refreshes(Some(&awaiting), &none_changed, &none_changed),
            awaiting,
        );
        assert_eq!(
            remaining_asset_refreshes(Some(&awaiting), &first_reloaded, &none_changed),
            HashSet::from([second]),
        );
        assert!(remaining_asset_refreshes(Some(&awaiting), &none_changed, &awaiting,).is_empty());
    }

    #[test]
    fn worker_result_is_accepted_only_for_its_exact_twin_operation() {
        let twin_id = lunco_workspace::TwinId::new(7);
        let root = std::path::PathBuf::from("/fixture/twin");
        let pending = PendingAnalysis {
            twin_id,
            root: root.clone(),
            authority: "analysis-fixture".into(),
            source_identity: "analysis-fixture".into(),
            display_name: "Analysis fixture".into(),
            operation: 12,
            sources: Vec::new(),
            awaiting_asset_refresh: HashSet::new(),
            submitted: true,
            capacity_revision: None,
        };
        let result = || {
            Arc::new(SysmlAnalysis::build(
                std::iter::empty::<(String, String)>(),
                false,
                0,
            ))
        };
        let current = AnalysisCompletion {
            twin_id,
            root: root.clone(),
            authority: "analysis-fixture".into(),
            source_identity: "analysis-fixture".into(),
            display_name: "Analysis fixture".into(),
            operation: 12,
            result: Ok(result()),
        };
        let stale = AnalysisCompletion {
            twin_id,
            root,
            authority: "analysis-fixture".into(),
            source_identity: "analysis-fixture".into(),
            display_name: "Analysis fixture".into(),
            operation: 11,
            result: Ok(result()),
        };

        assert!(completion_matches(&pending, &current));
        assert!(!completion_matches(&pending, &stale));
    }

    #[test]
    fn analysis_snapshot_lookup_requires_source_identity_and_current_lease() {
        let twin_id = lunco_workspace::TwinId::new(7);
        let root = std::path::PathBuf::from("/fixture/twin");
        let mut analyses = TwinSysmlAnalyses::default();
        analyses.owners.insert(
            "private-analysis-mount".into(),
            (twin_id.raw(), root.clone(), "analysis-fixture".into()),
        );
        analyses.states.insert(
            "private-analysis-mount".into(),
            TwinSysmlAnalysisState::Ready(build_analysis_snapshot("analysis-fixture", Vec::new())),
        );

        assert!(
            analyses
                .state_for_source_identity("private-analysis-mount", twin_id, &root)
                .is_none()
        );
        assert!(
            analyses
                .state_for_source_identity("analysis-fixture", twin_id, &root)
                .is_some()
        );
        assert!(
            analyses
                .state_for_source_identity(
                    "analysis-fixture",
                    lunco_workspace::TwinId::new(8),
                    &root
                )
                .is_none()
        );
        assert!(
            analyses
                .state_for_source_identity("analysis-fixture", twin_id, Path::new("/fixture/other"))
                .is_none()
        );
    }

    #[test]
    fn retiring_analysis_cancels_only_its_queued_work() {
        let twin_id = lunco_workspace::TwinId::new(7);
        let pending = PendingAnalysis {
            twin_id,
            root: std::path::PathBuf::from("/fixture/twin"),
            authority: "analysis-fixture".into(),
            source_identity: "analysis-fixture".into(),
            display_name: "Analysis fixture".into(),
            operation: 12,
            sources: Vec::new(),
            awaiting_asset_refresh: HashSet::new(),
            submitted: false,
            capacity_revision: None,
        };
        let mut admission = AsyncWorkAdmission::default();
        admission
            .submit(
                AsyncWorkPriority::Interactive,
                pending_work_key(&pending),
                || {},
            )
            .expect("queued analysis is admitted");
        retire_pending_analysis(pending, &mut admission);

        assert_eq!(admission.snapshot().cancelled, 1);
        assert_eq!(admission.snapshot().queued, [0, 0, 0]);
    }
}
