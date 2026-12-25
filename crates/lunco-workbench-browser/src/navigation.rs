//! Browser navigation uses the existing file inventory and document dispatch.

use crate::{BrowserSections, FILES_SECTION_ID, LIBRARY_SECTION_ID, TWIN_BROWSER_PANEL_ID, view};
use bevy::prelude::*;
use lunco_doc::{Ack, OpId};
use lunco_ui::RuntimeUiForms;
use lunco_workbench_core::commands::{FocusPanel, RevealNavigationSource};
use lunco_workbench_core::navigation::{NavigationEntry, NavigationRegistry};
use lunco_workbench_core::source::OpenSourceView;
use std::sync::Arc;

/// What the Twin panel shows.
#[derive(Resource, Reflect, Clone, Debug)]
#[reflect(Resource)]
pub struct BrowserView {
    /// Id of the view.
    pub section: String,
    /// Key of the row that was asked for with [`RevealNavigationSource`], until
    /// the user does something to a row.
    pub revealed: String,
}

impl Default for BrowserView {
    fn default() -> Self {
        Self {
            section: FILES_SECTION_ID.into(),
            revealed: String::new(),
        }
    }
}

/// Show another view in the Twin panel, without a search. An unknown one is refused.
#[lunco_core::Command(default, window)]
pub struct SetBrowserSection {
    pub id: String,
}

/// Open a file from the active Twin through the same route as its browser row.
#[lunco_core::Command(default, window)]
pub struct OpenBrowserFile {
    pub relative_path: String,
}

#[lunco_core::on_command(SetBrowserSection)]
fn set_section(
    trigger: On<SetBrowserSection>,
    sections: Res<BrowserSections>,
    mut view: ResMut<BrowserView>,
    mut forms: ResMut<RuntimeUiForms>,
) -> Result<Ack, String> {
    if sections.get(&trigger.id).is_none() {
        return Err(format!("Unknown browser view: {}", trigger.id));
    }
    view.section = trigger.id.clone();
    view.revealed.clear();
    view::clear_search(&mut forms);
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(OpenBrowserFile)]
fn open_file(
    trigger: On<OpenBrowserFile>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let twin = workspace
        .active_twin
        .and_then(|id| workspace.twin(id))
        .ok_or("No active Twin")?;
    let path = std::path::Path::new(&trigger.relative_path);
    if !lunco_twin::is_safe_relative_path(path)
        || !twin.files().iter().any(|file| file.relative_path == path)
    {
        return Err("File is not in the current Twin inventory".into());
    }
    let (root, path) = (twin.root.clone(), path.to_owned());
    commands.queue(move |world: &mut World| crate::files::open_file(world, &root, &path, true));
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(RevealNavigationSource)]
fn reveal(
    trigger: On<RevealNavigationSource>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    mut forms: ResMut<RuntimeUiForms>,
    mut view: ResMut<BrowserView>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let uri = &trigger.uri;
    let path = std::path::Path::new(uri);
    if workspace
        .active_twin
        .and_then(|id| workspace.twin(id))
        .is_some_and(|twin| path.starts_with(&twin.root))
    {
        view.section = FILES_SECTION_ID.into();
        view.revealed = crate::files::file_key(path);
    } else if let Some(relative) = lunco_assets_core::parse_lunco_uri(uri) {
        view.section = LIBRARY_SECTION_ID.into();
        view.revealed = crate::library::asset_key(relative);
    } else {
        return Err("This source is outside the active Twin and bundled library; inspect its exact path from the document tab".into());
    }
    view::clear_search(&mut forms);
    commands.trigger(FocusPanel {
        id: TWIN_BROWSER_PANEL_ID.as_str().into(),
    });
    Ok(Ack::new(OpId::new()))
}

lunco_core::register_commands!(set_section, open_file, reveal);

fn twin_entries(world: &World) -> Result<Vec<NavigationEntry>, String> {
    let mut entries = Vec::new();
    if let Some(workspace) = world.get_resource::<lunco_workspace::WorkspaceResource>() {
        if let Some((id, twin)) = workspace
            .active_twin
            .and_then(|id| workspace.twin(id).map(|twin| (id, twin)))
        {
            for file in twin.files() {
                let path = file.relative_path.display().to_string();
                let target = path.clone();
                entries.push(NavigationEntry {
                    id: format!("twin:{}:{path}", id.raw()),
                    label: file
                        .relative_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    detail: format!(
                        "{} / {path}",
                        twin.manifest
                            .as_ref()
                            .map(|manifest| manifest.name.as_str())
                            .unwrap_or("Twin")
                    ),
                    category: "Twin".into(),
                    activate: Arc::new(move |ctx| {
                        ctx.trigger(OpenBrowserFile {
                            relative_path: target.clone(),
                        })
                    }),
                });
            }
        }
    }
    Ok(entries)
}

fn library_entries(world: &World) -> Result<Vec<NavigationEntry>, String> {
    let mut entries = Vec::new();
    let manifest = world
        .get_resource::<lunco_assets_runtime::discovery::AssetManifest>()
        .ok_or("Library inventory unavailable")?;
    if !manifest.ready() {
        return Err("Library inventory is loading".into());
    }
    for asset in lunco_assets_runtime::discovery::list_library_assets(manifest)
        .map_err(|error| error.to_string())?
    {
        let source = asset.source_uri.clone();
        entries.push(NavigationEntry {
            id: format!("library:{source}"),
            label: std::path::Path::new(&asset.rel)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            detail: format!("LunCo Library / {} · read-only", asset.rel),
            category: "Libraries".into(),
            activate: Arc::new(move |ctx| {
                ctx.trigger(OpenSourceView {
                    asset_path: source.clone(),
                })
            }),
        });
    }
    Ok(entries)
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<BrowserView>()
        .register_type::<BrowserView>()
        .init_resource::<NavigationRegistry>();
    app.world_mut()
        .resource_mut::<NavigationRegistry>()
        .register(&["Twin"], twin_entries);
    app.world_mut()
        .resource_mut::<NavigationRegistry>()
        .register(&["Libraries"], library_entries);
    register_all_commands(app);
}
