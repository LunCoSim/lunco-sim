//! What a host tells the source-root registry about the installable library.

use lunco_assets_datasets::AssetEntry;
use lunco_assets_runtime::library::LibraryLoadState;
use lunco_modelica_source_roots::{LIBRARY_ROOT_ID, LibraryInventory, SourceRootRegistry};

/// Manifest key that lists the top-level packages a library dataset installs.
const PROVIDED_PACKAGES_KEY: &str = "provides";

/// The inventory of a library that is installed, on its way or failed; `None`
/// for one that nobody asked for yet.
pub(crate) fn requested_library(
    state: &LibraryLoadState,
    roots: &SourceRootRegistry,
) -> Option<LibraryInventory> {
    match state {
        LibraryLoadState::NotStarted => None,
        LibraryLoadState::Failed(error) => Some(LibraryInventory::Failed(error.clone())),
        LibraryLoadState::Ready { .. } if roots.roots.contains_key(LIBRARY_ROOT_ID) => {
            Some(LibraryInventory::Settled)
        }
        LibraryLoadState::Ready { .. } | LibraryLoadState::Loading { .. } => {
            Some(LibraryInventory::Pending)
        }
    }
}

pub(crate) fn provided_packages(spec: &AssetEntry) -> std::collections::BTreeSet<String> {
    spec.extra
        .get(PROVIDED_PACKAGES_KEY)
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect()
}
