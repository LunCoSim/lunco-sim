//! Native source-library provisioning lifecycle.
//!
//! The World that runs the Modelica engine installs
//! [`NativeLibraryIndexerPlugin`]: it follows the library dataset, installs
//! the source roots and prepares what is missing in the background. The sources
//! are parsed first and handed over in memory; with them `LibraryLoadState` is
//! ready and models compile. Then the parsed bundle and the editor index are
//! written, in that order, under `LibraryEditorIndexState`, so their failure
//! leaves the library usable. A start that finds either file missing prepares
//! it again. A workbench asks for a rebuild with
//! [`RebuildModelicaLibraryIndex`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use lunco_assets_datasets::{
    DatasetProvisioningActive, DatasetRegistry, DatasetScope, DatasetState, RequestDataset,
};
use lunco_assets_runtime::library::{LibraryLoadPhase, LibraryLoadState};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_modelica_index::visual_diagram::LIBRARY_INDEX_FILE_NAME;
use lunco_modelica_library::source_library::PARSED_LIBRARY_BUNDLE_FILE_NAME;
use lunco_modelica_source_roots::{LibraryEditorIndexState, LibraryInventory, SourceRootRegistry};

use crate::indexer::PreparedSources;
use crate::inventory::{provided_packages, requested_library};

const NATIVE_LIBRARY_DATASET_ID: &str = "engine/modelica/library";

/// Whether the parsed sources, which the compiler reads, are present in their
/// current layout.
fn has_parsed_sources(root: &std::path::Path) -> bool {
    root.join(PARSED_LIBRARY_BUNDLE_FILE_NAME).is_file()
}

/// Whether the editor index is present in its current layout.
fn has_editor_index(root: &std::path::Path) -> bool {
    root.join(LIBRARY_INDEX_FILE_NAME).is_file()
}

/// What a preparation generates again although it is present.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rebuild {
    Nothing,
    EditorIndex,
    Everything,
}

type NativeInstallSlot = Arc<Mutex<NativeInstallSlotInner>>;

#[derive(Default)]
struct NativeInstallSlotInner {
    pending_state: Option<LibraryLoadState>,
    pending_index_state: Option<LibraryEditorIndexState>,
}

#[derive(Resource)]
struct NativeLibraryInstallSlot {
    state: NativeInstallSlot,
    cancel: Arc<AtomicBool>,
}

/// Prepare the configured source root again after its load or its editor index
/// failed.
#[Command(default, simulation)]
pub struct RebuildModelicaLibraryIndex {}

/// Installs the native source-library lifecycle in the World that runs the
/// Modelica engine.
pub struct NativeLibraryIndexerPlugin;

impl Plugin for NativeLibraryIndexerPlugin {
    fn build(&self, app: &mut App) {
        register_all_commands(app);
        app.add_systems(
            Update,
            (
                drain_native_library_install,
                drive_native_library_dataset,
                publish_library_inventory,
            )
                .chain(),
        );
        let Some(root) = lunco_assets_runtime::library::primary_filesystem_library_root()
            .map(std::path::Path::to_path_buf)
        else {
            return;
        };
        let parsed = has_parsed_sources(&root);
        if parsed && has_editor_index(&root) {
            return;
        }
        info!(
            "[source library] source root is present but a generated part is missing; preparing it in the background"
        );
        if !parsed {
            app.insert_resource(LibraryLoadState::Loading {
                phase: LibraryLoadPhase::Parsing,
                bytes_done: 0,
                bytes_total: 0,
            });
        }
        app.insert_resource(LibraryEditorIndexState::Building);
        app.insert_resource(start_native_index(root, Rebuild::Nothing));
    }
}

fn start_native_index(root: std::path::PathBuf, rebuild: Rebuild) -> NativeLibraryInstallSlot {
    let slot: NativeInstallSlot = Arc::new(Mutex::new(NativeInstallSlotInner::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let (task_slot, task_cancel) = (slot.clone(), cancel.clone());
    bevy::tasks::AsyncComputeTaskPool::get()
        .spawn(async move {
            info!("[source library] preparing {}…", root.display());
            let installed = run_step(|| {
                lunco_modelica_library::source_library::install_native_source_roots(Some(
                    root.clone(),
                ))
                .map_err(|error| error.to_string())
            });
            match installed {
                Ok(()) => prepare_library(&task_slot, &root, &task_cancel, rebuild),
                Err(error) => fail_library(&task_slot, error),
            }
        })
        .detach();
    NativeLibraryInstallSlot {
        state: slot,
        cancel,
    }
}

/// Generate the missing parts of the library at `root`, publishing each part
/// as soon as it is usable.
fn prepare_library(
    slot: &NativeInstallSlot,
    root: &std::path::Path,
    cancel: &AtomicBool,
    rebuild: Rebuild,
) {
    if let Some(sources) = prepare_sources(slot, root, cancel, rebuild) {
        write_generated_files(slot, &sources, cancel);
    }
}

/// Make the library usable. Returns its parsed sources when generated files
/// are still to be written.
fn prepare_sources(
    slot: &NativeInstallSlot,
    root: &std::path::Path,
    cancel: &AtomicBool,
    rebuild: Rebuild,
) -> Option<PreparedSources> {
    let parsed = rebuild != Rebuild::Everything && has_parsed_sources(root);
    if parsed {
        set_install_state(slot, library_ready());
        if rebuild == Rebuild::Nothing && has_editor_index(root) {
            set_index_state(slot, LibraryEditorIndexState::Loading);
            return None;
        }
    }
    set_index_state(slot, LibraryEditorIndexState::Building);

    let options = crate::indexer::Options::for_source_root(root.to_path_buf());
    let prepared = run_step(|| crate::indexer::prepare_sources(&options, Some(cancel)));
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    match prepared {
        Ok(sources) => {
            if !parsed {
                lunco_modelica_library::source_library::share_parsed_sources(sources.documents());
                set_install_state(slot, library_ready());
            }
            Some(sources)
        }
        Err(error) if parsed => {
            fail_index(slot, error);
            None
        }
        Err(error) => {
            fail_library(slot, error);
            None
        }
    }
}

/// Write the parsed bundle and then the editor index.
fn write_generated_files(slot: &NativeInstallSlot, sources: &PreparedSources, cancel: &AtomicBool) {
    let written = run_step(|| {
        crate::indexer::publish_parsed_sources(sources)?;
        crate::indexer::build_editor_index(sources, Some(cancel))
    });
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    match written {
        Ok(()) => set_index_state(slot, LibraryEditorIndexState::Loading),
        Err(error) => fail_index(slot, error),
    }
}

/// Run one step of the preparation, reporting a panic as its error.
fn run_step<T>(step: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(step))
        .unwrap_or_else(|_| Err("source library indexer panicked".to_owned()))
}

fn library_ready() -> LibraryLoadState {
    LibraryLoadState::Ready {
        file_count: lunco_modelica_library::source_library::source_file_count(),
        compressed_bytes: 0,
        uncompressed_bytes: 0,
    }
}

fn fail_index(slot: &NativeInstallSlot, error: String) {
    error!("[source library] editor index build failed: {error}");
    set_index_state(slot, LibraryEditorIndexState::Failed(error));
}

/// Without its sources the library has no editor index either.
fn fail_library(slot: &NativeInstallSlot, error: String) {
    set_install_state(slot, LibraryLoadState::Failed(error));
    set_index_state(slot, LibraryEditorIndexState::NotStarted);
}

fn set_install_state(slot: &NativeInstallSlot, state: LibraryLoadState) {
    if let Ok(mut inner) = slot.lock() {
        inner.pending_state = Some(state);
    }
}

fn set_index_state(slot: &NativeInstallSlot, state: LibraryEditorIndexState) {
    if let Ok(mut inner) = slot.lock() {
        inner.pending_index_state = Some(state);
    }
}

fn drain_native_library_install(
    slot: Option<Res<NativeLibraryInstallSlot>>,
    mut state: ResMut<LibraryLoadState>,
    mut index_state: ResMut<LibraryEditorIndexState>,
) {
    let Some(slot) = slot else { return };
    let Ok(mut inner) = slot.state.lock() else {
        return;
    };
    if let Some(new_index_state) = inner.pending_index_state.take() {
        index_state.set_if_neq(new_index_state);
    }
    if let Some(new_state) = inner.pending_state.take() {
        // A library that was usable from the start stays as it is.
        if state.is_ready() && new_state.is_ready() {
            return;
        }
        match (&*state, &new_state) {
            (
                LibraryLoadState::Loading { phase: a, .. },
                LibraryLoadState::Loading { phase: b, .. },
            ) if a == b => {}
            _ => lunco_modelica_library::source_library::log_library_state_transition(&new_state),
        }
        *state = new_state;
    }
}

/// Use a source library of the user from the next start on. The path is that of
/// its folder; an empty one returns to the downloaded library.
#[Command(default, simulation)]
pub struct SetModelicaLibraryFolder {
    /// The absolute path of a folder that exists, or nothing.
    pub path: String,
}

#[on_command(SetModelicaLibraryFolder)]
fn on_set_modelica_library_folder(
    trigger: On<SetModelicaLibraryFolder>,
    mut settings: ResMut<lunco_modelica_library::LibrarySettings>,
) -> Result<Ack, String> {
    let path = trigger.event().path.trim();
    let folder = if path.is_empty() {
        None
    } else {
        lunco_assets_core::canonical_directory_root(std::path::Path::new(path))
            .map_err(|error| format!("`{path}` cannot hold the library: {error}"))?;
        Some(std::path::PathBuf::from(path))
    };
    if settings.local_root_override != folder {
        settings.local_root_override = folder;
    }
    Ok(Ack::new(OpId::new()))
}

#[on_command(RebuildModelicaLibraryIndex)]
fn on_rebuild_modelica_library_index(
    trigger: On<RebuildModelicaLibraryIndex>,
    state: Res<LibraryLoadState>,
    index_state: Res<LibraryEditorIndexState>,
    settings: Res<lunco_modelica_library::LibrarySettings>,
    existing: Option<Res<NativeLibraryInstallSlot>>,
    mut commands: Commands,
) {
    let _ = cmd;
    let rebuild = if matches!(*state, LibraryLoadState::Failed(_)) {
        Rebuild::Everything
    } else if matches!(*index_state, LibraryEditorIndexState::Failed(_)) {
        Rebuild::EditorIndex
    } else {
        return;
    };
    let root =
        match lunco_modelica_library::source_library::configured_native_library_root(&settings) {
            Ok(Some(root)) => root,
            Ok(None) => {
                commands.insert_resource(LibraryLoadState::Failed(
                    "no configured source library is installed".into(),
                ));
                return;
            }
            Err(error) => {
                commands.insert_resource(LibraryLoadState::Failed(error.to_string()));
                return;
            }
        };
    if let Some(existing) = existing {
        existing.cancel.store(true, Ordering::Relaxed);
    }
    if rebuild == Rebuild::Everything {
        commands.insert_resource(LibraryLoadState::Loading {
            phase: LibraryLoadPhase::Parsing,
            bytes_done: 0,
            bytes_total: 0,
        });
    }
    commands.insert_resource(LibraryEditorIndexState::Building);
    commands.insert_resource(start_native_index(root, rebuild));
}

fn drive_native_library_dataset(
    registry: Option<Res<DatasetRegistry>>,
    slot: Option<Res<NativeLibraryInstallSlot>>,
    mut state: ResMut<LibraryLoadState>,
    settings: Res<lunco_modelica_library::LibrarySettings>,
    mut commands: Commands,
) {
    if settings.local_root_override.is_some() {
        return;
    }
    let Some(registry) = registry else { return };
    // An installed source root is already owned by the Modelica lifecycle. The
    // generic dataset state must not overwrite its state when the cache was
    // discovered before dataset manifests were scanned.
    if slot.is_some() || lunco_assets_runtime::library::primary_filesystem_library_root().is_some()
    {
        return;
    }
    let Some(dataset) = registry
        .entries()
        .iter()
        .find(|entry| entry.id == NATIVE_LIBRARY_DATASET_ID)
    else {
        return;
    };

    match &dataset.state {
        DatasetState::Queued => {
            *state = LibraryLoadState::Loading {
                phase: LibraryLoadPhase::FetchingBundle,
                bytes_done: 0,
                bytes_total: 0,
            }
        }
        DatasetState::Missing => *state = LibraryLoadState::NotStarted,
        DatasetState::Downloading {
            bytes_done,
            bytes_total,
            ..
        } => {
            *state = LibraryLoadState::Loading {
                phase: LibraryLoadPhase::FetchingBundle,
                bytes_done: *bytes_done,
                bytes_total: *bytes_total,
            };
        }
        DatasetState::Processing { .. } => {
            *state = LibraryLoadState::Loading {
                phase: LibraryLoadPhase::Parsing,
                bytes_done: 0,
                bytes_total: 0,
            };
        }
        DatasetState::Cancelling => {
            *state = LibraryLoadState::Loading {
                phase: LibraryLoadPhase::FetchingBundle,
                bytes_done: 0,
                bytes_total: 0,
            };
        }
        DatasetState::Cancelled => *state = LibraryLoadState::NotStarted,
        DatasetState::Failed(error) => *state = LibraryLoadState::Failed(error.clone()),
        DatasetState::Installed => {
            let root = match lunco_modelica_library::source_library::source_library_root_path() {
                Ok(Some(root)) => root,
                Ok(None) => {
                    *state = LibraryLoadState::Failed(
                        "dataset is installed but no source tree exists".into(),
                    );
                    return;
                }
                Err(error) => {
                    *state = LibraryLoadState::Failed(error.to_string());
                    return;
                }
            };
            *state = LibraryLoadState::Loading {
                phase: LibraryLoadPhase::Parsing,
                bytes_done: 0,
                bytes_total: 0,
            };
            commands.insert_resource(start_native_index(root, Rebuild::Nothing));
        }
    }
}

/// Tell the source-root registry what the library can still provide, and
/// download it when a model needs one of its packages. A download without a
/// user request needs a pinned file, like every dataset that fetches itself.
/// A host without dataset provisioning cannot download, so there a missing
/// library is a final answer.
fn publish_library_inventory(
    registry: Option<Res<DatasetRegistry>>,
    provisioning: Option<Res<DatasetProvisioningActive>>,
    state: Res<LibraryLoadState>,
    roots: Option<ResMut<SourceRootRegistry>>,
    mut commands: Commands,
) {
    let Some(mut roots) = roots else { return };
    let dataset = registry
        .as_ref()
        .and_then(|registry| registry.entry(NATIVE_LIBRARY_DATASET_ID));
    let library = requested_library(&state, &roots).unwrap_or_else(|| match (&registry, dataset) {
        (None, _) => LibraryInventory::Settled,
        (Some(registry), None) if registry.is_scope_scanned(&DatasetScope::Engine) => {
            LibraryInventory::Settled
        }
        (_, Some(entry)) if matches!(entry.state, DatasetState::Cancelled) => {
            LibraryInventory::Failed("its download was cancelled".to_owned())
        }
        (_, Some(entry))
            if matches!(entry.state, DatasetState::Missing) && provisioning.is_none() =>
        {
            LibraryInventory::Failed(
                "it is not on this computer and this run may not download it; \
                 add --datasets to allow that"
                    .to_owned(),
            )
        }
        (_, Some(entry)) if matches!(entry.state, DatasetState::Missing) => {
            LibraryInventory::Installable(provided_packages(&entry.spec))
        }
        // Its declaration or its new state arrives in a later update.
        _ => LibraryInventory::Pending,
    });
    if *roots.library() != library {
        roots.set_library(library);
    }
    if roots.library_wanted()
        && let Some(entry) = dataset
    {
        if entry.spec.is_pinned() {
            info!(
                "[source library] a model needs '{}'; downloading it",
                entry.spec.name
            );
            commands.trigger(RequestDataset {
                id: entry.id.clone(),
            });
        } else {
            roots.set_library(LibraryInventory::Failed(
                "its download has no checksum, so it must be started by hand".to_owned(),
            ));
        }
    }
}

register_commands!(
    on_rebuild_modelica_library_index,
    on_set_modelica_library_folder
);

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(
        root: &std::path::Path,
        rebuild: Rebuild,
    ) -> (Option<LibraryLoadState>, Option<LibraryEditorIndexState>) {
        let slot = NativeInstallSlot::default();
        let cancel = AtomicBool::new(false);
        prepare_library(&slot, root, &cancel, rebuild);
        let mut inner = slot.lock().unwrap();
        (inner.pending_state.take(), inner.pending_index_state.take())
    }

    fn library(source: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let package = folder.path().join("Pack");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("package.mo"), source).unwrap();
        folder
    }

    #[test]
    fn the_library_is_ready_before_its_files_are_written() {
        let folder = library("package Pack model M Real x = 1; end M; end Pack;");
        let root = folder.path();
        let slot = NativeInstallSlot::default();
        let cancel = AtomicBool::new(false);
        let sources = prepare_sources(&slot, root, &cancel, Rebuild::Nothing).unwrap();
        {
            let mut inner = slot.lock().unwrap();
            assert!(
                inner
                    .pending_state
                    .take()
                    .is_some_and(|state| state.is_ready())
            );
            assert_eq!(
                inner.pending_index_state.take(),
                Some(LibraryEditorIndexState::Building)
            );
        }
        assert!(!has_parsed_sources(root) && !has_editor_index(root));
        assert!(lunco_modelica_library::source_library::global_parsed_source_bundle().is_some());

        write_generated_files(&slot, &sources, &cancel);
        let inner = slot.lock().unwrap();
        assert!(inner.pending_state.is_none());
        assert_eq!(
            inner.pending_index_state,
            Some(LibraryEditorIndexState::Loading)
        );
        assert!(has_parsed_sources(root) && has_editor_index(root));
    }

    #[test]
    fn an_interrupted_preparation_is_done_again() {
        let folder = library("package Pack model M Real x = 1; end M; end Pack;");
        let root = folder.path();
        let index = root.join(LIBRARY_INDEX_FILE_NAME);
        std::fs::write(&index, "earlier sources").unwrap();

        // Interrupted before the parsed bundle is written.
        let slot = NativeInstallSlot::default();
        let cancel = AtomicBool::new(false);
        let sources = prepare_sources(&slot, root, &cancel, Rebuild::Nothing).unwrap();
        assert!(!has_parsed_sources(root));

        // Interrupted between the parsed bundle and the index.
        crate::indexer::publish_parsed_sources(&sources).unwrap();
        assert!(has_parsed_sources(root) && !has_editor_index(root));

        let (state, index_state) = prepare(root, Rebuild::Nothing);
        assert!(state.is_some_and(|state| state.is_ready()));
        assert_eq!(index_state, Some(LibraryEditorIndexState::Loading));
        assert!(std::fs::read_to_string(&index).unwrap().contains("Pack.M"));

        // A complete cache is used as it is.
        assert!(prepare_sources(&slot, root, &cancel, Rebuild::Nothing).is_none());
    }

    #[test]
    fn a_failed_editor_index_leaves_the_library_usable() {
        let folder = library("package Pack model M Real x = 1; end M; end Pack;");
        // A folder in place of the index makes its publication fail.
        let index = folder.path().join(LIBRARY_INDEX_FILE_NAME);
        std::fs::create_dir(&index).unwrap();
        let (state, index_state) = prepare(folder.path(), Rebuild::Nothing);
        assert!(state.is_some_and(|state| state.is_ready()));
        assert!(matches!(
            index_state,
            Some(LibraryEditorIndexState::Failed(_))
        ));
        assert!(has_parsed_sources(folder.path()));

        // The index alone is built again, over the sources that are parsed.
        std::fs::remove_dir(&index).unwrap();
        let (state, index_state) = prepare(folder.path(), Rebuild::EditorIndex);
        assert!(state.is_some_and(|state| state.is_ready()));
        assert_eq!(index_state, Some(LibraryEditorIndexState::Loading));
        assert!(has_editor_index(folder.path()));
    }

    #[test]
    fn sources_that_do_not_parse_fail_the_library() {
        let folder = library("package Pack model M Real x = ; end M; end Pack;");
        let (state, index_state) = prepare(folder.path(), Rebuild::Nothing);
        assert!(matches!(state, Some(LibraryLoadState::Failed(_))));
        assert_eq!(index_state, Some(LibraryEditorIndexState::NotStarted));
        assert!(!has_parsed_sources(folder.path()));
    }
}
