//! The Twin panel: one tree at a time over the Twin's files, the bundled library
//! or what a domain adds.
//!
//! This package owns the choice of the view and the Files and LunCo Library
//! views. A domain UI adds its own with [`BrowserSections::add`]. The rows are
//! drawn, folded and searched by [`lunco_ui::TreePanels`]. Dataset controls come
//! from `lunco-workbench-datasets-ui`, so that a host that only browses does not
//! link the provisioning and processing closure of `lunco-assets`.

#![forbid(unsafe_code)]

use bevy::prelude::*;

mod files;
mod library;
pub mod navigation;
mod path_tree;
mod view;

pub use files::FILES_SECTION_ID;
pub use library::LIBRARY_SECTION_ID;
pub use view::{
    BrowserAction, BrowserActions, BrowserRows, BrowserSection, BrowserSections, LoadedClassView,
    TWIN_BROWSER_PANEL_ID, toggle_row,
};

/// Install the Twin panel with its Files and LunCo Library views.
pub struct TwinBrowserPlugin;

impl Plugin for TwinBrowserPlugin {
    fn build(&self, app: &mut App) {
        view::install(app);
        navigation::install(app);
        let mut sections = app.world_mut().resource_mut::<BrowserSections>();
        sections.add(files::SECTION);
        sections.add(library::SECTION);
    }
}
