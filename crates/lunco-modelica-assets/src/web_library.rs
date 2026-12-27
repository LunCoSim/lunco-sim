//! The source library of a web page.
//!
//! The page's server holds the library beside the application. The page fetches
//! it when a model needs one of its packages; other models do not wait for it.

use bevy::prelude::*;
use lunco_assets_datasets::AssetCatalog;
use lunco_assets_runtime::library::LibraryLoadState;
use lunco_modelica_library::source_library::LibraryInstallAction;
use lunco_modelica_source_roots::{LibraryInventory, SourceRootRegistry};

use crate::inventory::{provided_packages, requested_library};

const LIBRARY_MANIFEST: &str = "manifests/modelica.toml";
const LIBRARY_ENTRY: &str = "library";

/// Installs the library lifecycle in the World that runs the Modelica engine.
pub struct WebLibraryPlugin;

impl Plugin for WebLibraryPlugin {
    fn build(&self, app: &mut App) {
        let installable = match declared_packages() {
            Ok(packages) => LibraryInventory::Installable(packages),
            Err(error) => {
                error!("[source library] its declaration is unusable: {error}");
                LibraryInventory::Failed(error)
            }
        };
        app.insert_resource(NotRequested(installable))
            .add_systems(Update, publish_library_inventory);
    }
}

/// The inventory of a library that nobody asked for yet.
#[derive(Resource)]
struct NotRequested(LibraryInventory);

fn declared_packages() -> Result<std::collections::BTreeSet<String>, String> {
    let path = lunco_assets_core::assets_dir_abs()
        .map_err(|error| error.to_string())?
        .join(LIBRARY_MANIFEST);
    let text = lunco_storage::read_text_file_sync(&path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let catalog: AssetCatalog =
        toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    catalog
        .assets
        .get(LIBRARY_ENTRY)
        .map(provided_packages)
        .ok_or_else(|| format!("{} declares no `{LIBRARY_ENTRY}`", path.display()))
}

fn publish_library_inventory(
    state: Res<LibraryLoadState>,
    not_requested: Res<NotRequested>,
    roots: Option<ResMut<SourceRootRegistry>>,
    mut commands: Commands,
) {
    let Some(mut roots) = roots else { return };
    let library = requested_library(&state, &roots).unwrap_or_else(|| not_requested.0.clone());
    if *roots.library() != library {
        roots.set_library(library);
    }
    if roots.library_wanted() && matches!(*state, LibraryLoadState::NotStarted) {
        info!("[source library] a model needs the library; fetching it from the server");
        commands.trigger(LibraryInstallAction::Install);
    }
}
