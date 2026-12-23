//! Native source-library provisioning lifecycle.
//!
//! The World that runs the Modelica engine installs
//! [`NativeLibraryIndexerPlugin`]: it follows the library dataset, installs
//! the source roots, builds the editor index in the background and publishes
//! `LibraryLoadState`. A workbench asks for a rebuild with
//! [`RebuildModelicaLibraryIndex`].

use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use lunco_assets_datasets::{
    DatasetProvisioningActive, DatasetRegistry, DatasetScope, DatasetState, RequestDataset,
};
use lunco_assets_runtime::library::{LibraryLoadPhase, LibraryLoadState};
use lunco_core::{Command, on_command, register_commands};
use lunco_modelica_index::visual_diagram::LIBRARY_INDEX_FILE_NAME;
use lunco_modelica_library::source_library::PARSED_LIBRARY_BUNDLE_FILE_NAME;
use lunco_modelica_source_roots::{
    LIBRARY_ROOT_ID, LibraryInventory, NativeLibraryIndexLoad, SourceRootRegistry,
};

const NATIVE_LIBRARY_DATASET_ID: &str = "engine/modelica/library";
/// Manifest key that lists the top-level packages a library dataset installs.
const PROVIDED_PACKAGES_KEY: &str = "provides";

/// Whether both artifacts of the indexer are present in their current layout.
fn library_is_indexed(root: &std::path::Path) -> bool {
    [LIBRARY_INDEX_FILE_NAME, PARSED_LIBRARY_BUNDLE_FILE_NAME]
        .iter()
        .all(|name| root.join(name).is_file())
}

type NativeInstallSlot = Arc<Mutex<NativeInstallSlotInner>>;

#[derive(Default)]
struct NativeInstallSlotInner {
    pending_state: Option<LibraryLoadState>,
}

#[derive(Resource)]
struct NativeLibraryInstallSlot {
    state: NativeInstallSlot,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

/// Re-scan the configured source root after a failed library load.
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
        app.init_resource::<NativeLibraryIndexLoad>();
        if !library_is_indexed(&root) {
            info!(
                "[source library] source root is present but its generated index is missing; indexing in the background"
            );
            app.insert_resource(LibraryLoadState::Loading {
                phase: LibraryLoadPhase::Parsing,
                bytes_done: 0,
                bytes_total: 0,
            });
            app.insert_resource(start_native_index(root, true));
        }
    }
}

fn start_native_index(root: std::path::PathBuf, rebuild: bool) -> NativeLibraryInstallSlot {
    let slot: NativeInstallSlot = Arc::new(Mutex::new(NativeInstallSlotInner::default()));
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    spawn_native_index(slot.clone(), root, cancel.clone(), rebuild);
    NativeLibraryInstallSlot {
        state: slot,
        cancel,
    }
}

fn spawn_native_index(
    slot: NativeInstallSlot,
    root: std::path::PathBuf,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    rebuild: bool,
) {
    bevy::tasks::AsyncComputeTaskPool::get()
        .spawn(async move {
            info!(
                "[source library] indexing editor metadata for {}…",
                root.display()
            );
            let completed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Ok(());
                }
                lunco_modelica_library::source_library::install_native_source_roots(Some(
                    root.clone(),
                ))
                .map_err(|error| error.to_string())?;
                if !rebuild && library_is_indexed(&root) {
                    return Ok(());
                }
                crate::indexer::run_with_cancel(
                    crate::indexer::Options::for_source_root(root.clone()),
                    Some(cancel.clone()),
                )
            }));

            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }

            let outcome = completed
                .map_err(|_| "source library indexer panicked".to_owned())
                .and_then(|result| result);
            if let Err(error) = outcome {
                set_install_state(&slot, LibraryLoadState::Failed(error));
                return;
            }
            if !library_is_indexed(&root) {
                set_install_state(
                    &slot,
                    LibraryLoadState::Failed(format!(
                        "source library index was not generated in {}",
                        root.display()
                    )),
                );
                return;
            }

            set_install_state(
                &slot,
                LibraryLoadState::Ready {
                    file_count: lunco_modelica_library::source_library::source_file_count(),
                    compressed_bytes: 0,
                    uncompressed_bytes: 0,
                },
            );
        })
        .detach();
}

fn set_install_state(slot: &NativeInstallSlot, state: LibraryLoadState) {
    if let Ok(mut inner) = slot.lock() {
        inner.pending_state = Some(state);
    }
}

fn drain_native_library_install(
    slot: Option<Res<NativeLibraryInstallSlot>>,
    mut state: ResMut<LibraryLoadState>,
) {
    let Some(slot) = slot else { return };
    let Ok(mut inner) = slot.state.lock() else {
        return;
    };
    if let Some(new_state) = inner.pending_state.take() {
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

#[on_command(RebuildModelicaLibraryIndex)]
fn on_rebuild_modelica_library_index(
    trigger: On<RebuildModelicaLibraryIndex>,
    state: Res<LibraryLoadState>,
    settings: Res<lunco_modelica_library::LibrarySettings>,
    existing: Option<Res<NativeLibraryInstallSlot>>,
    mut commands: Commands,
) {
    let _ = cmd;
    if !matches!(*state, LibraryLoadState::Failed(_)) {
        return;
    }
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
        existing
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    commands.insert_resource(LibraryLoadState::Loading {
        phase: LibraryLoadPhase::Parsing,
        bytes_done: 0,
        bytes_total: 0,
    });
    commands.insert_resource(NativeLibraryIndexLoad::new());
    commands.insert_resource(start_native_index(root, true));
}

fn drive_native_library_dataset(
    registry: Option<Res<DatasetRegistry>>,
    slot: Option<Res<NativeLibraryInstallSlot>>,
    index_load: Option<Res<NativeLibraryIndexLoad>>,
    mut state: ResMut<LibraryLoadState>,
    settings: Res<lunco_modelica_library::LibrarySettings>,
    mut commands: Commands,
) {
    if settings.local_root_override.is_some() {
        return;
    }
    let Some(registry) = registry else { return };
    // A configured source root is already owned by the Modelica lifecycle
    // below. The generic dataset state must not overwrite its ready/indexing
    // state when a user supplied a local root or the cache was discovered
    // before dataset manifests were scanned.
    if slot.is_some() || index_load.is_some() {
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
            commands.insert_resource(NativeLibraryIndexLoad::new());
            commands.insert_resource(start_native_index(root, false));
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
    let library = match &*state {
        LibraryLoadState::Failed(error) => LibraryInventory::Failed(error.clone()),
        LibraryLoadState::Ready { .. } if roots.roots.contains_key(LIBRARY_ROOT_ID) => {
            LibraryInventory::Settled
        }
        LibraryLoadState::Ready { .. } | LibraryLoadState::Loading { .. } => {
            LibraryInventory::Pending
        }
        LibraryLoadState::NotStarted => match (&registry, dataset) {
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
                LibraryInventory::Installable(provided_packages(entry))
            }
            // Its declaration or its new state arrives in a later update.
            _ => LibraryInventory::Pending,
        },
    };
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

fn provided_packages(
    entry: &lunco_assets_datasets::DatasetEntry,
) -> std::collections::BTreeSet<String> {
    entry
        .spec
        .extra
        .get(PROVIDED_PACKAGES_KEY)
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect()
}

register_commands!(on_rebuild_modelica_library_index);
