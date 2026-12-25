//! The view of a Twin's downloadable resources in the Twin panel.
//!
//! The browser itself does not depend on dataset provisioning. A host that
//! installs [`TwinDatasetsPlugin`] gets the view, and chooses separately whether
//! to install the native provisioning runtime.

use bevy::prelude::*;
use lunco_workbench_browser::{BrowserSections, TwinBrowserPlugin};

mod twin_datasets;

/// Add the Twin resources view, and the Twin panel when it is not there yet.
pub struct TwinDatasetsPlugin;

impl Plugin for TwinDatasetsPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<TwinBrowserPlugin>() {
            app.add_plugins(TwinBrowserPlugin);
        }
        app.world_mut()
            .resource_mut::<BrowserSections>()
            .add(twin_datasets::SECTION);
    }
}
