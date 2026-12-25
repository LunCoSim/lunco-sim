//! The downloadable resources that the active Twin declares.
//!
//! The rows show the shared [`DatasetRegistry`]; the menu of a row sends the
//! request that Settings also sends.

use bevy::prelude::*;
use lunco_assets_core::TwinRoots;
use lunco_assets_datasets::{
    CancelDataset, DatasetRegistry, DatasetScope, DatasetState, RequestDataset,
};
use lunco_ui::{TreeAct, TreeMenuItem, TreeRow, TreeText};
use lunco_workbench_browser::{BrowserRows, BrowserSection};
use lunco_workspace::WorkspaceResource;

const DATASET: &str = "dataset:";

pub(crate) const SECTION: BrowserSection = BrowserSection {
    id: "lunco.assets.twin_datasets",
    title: "Twin resources",
    order: 150,
    menus: &[
        TreeMenuItem {
            list: "missing",
            key: "request",
            label: "Download",
        },
        TreeMenuItem {
            list: "stopped",
            key: "request",
            label: "Try again",
        },
        TreeMenuItem {
            list: "busy",
            key: "cancel",
            label: "Cancel",
        },
    ],
    changed: |world| {
        world.is_resource_changed::<DatasetRegistry>()
            || world.is_resource_changed::<WorkspaceResource>()
            || world.is_resource_changed::<TwinRoots>()
    },
    rows: |world, _| match rows(world) {
        Ok(found) => found,
        Err(text) => BrowserRows { text, ..default() },
    },
    act,
};

fn note(note: &str) -> TreeText {
    TreeText {
        note: note.to_owned(),
        ..default()
    }
}

/// What the panel says instead when there are no rows to show.
fn rows(world: &World) -> Result<BrowserRows, TreeText> {
    let root = world
        .get_resource::<WorkspaceResource>()
        .and_then(|workspace| workspace.twin(workspace.active_twin?))
        .map(|twin| twin.root.as_path());
    let Some(root) = root else {
        return Err(TreeText {
            empty_title: "No Twin open".to_owned(),
            empty_note: "Open a Twin to see its downloadable resources.".to_owned(),
            empty_action: Some(("Open Twin…", "twin.choose")),
            ..default()
        });
    };
    let (Some(roots), Some(registry)) = (
        world.get_resource::<TwinRoots>(),
        world.get_resource::<DatasetRegistry>(),
    ) else {
        return Err(note("This application does not download resources."));
    };
    let authority = match roots.authority_for_root(root) {
        Ok(Some(authority)) => authority,
        Ok(None) => return Err(note("Reading the resources of this Twin…")),
        Err(error) => {
            return Err(TreeText {
                problem: format!("The resources of this Twin cannot be read: {error}"),
                ..default()
            });
        }
    };
    let of_twin = |scope: &DatasetScope| {
        matches!(scope, DatasetScope::Twin { authority: of, .. }
            if of.as_deref() == Some(authority.as_str()))
    };
    if !registry.scanned_scopes().iter().any(of_twin) {
        return Err(note("Reading the resources of this Twin…"));
    }
    let mut entries: Vec<_> = registry
        .entries()
        .iter()
        .filter(|entry| of_twin(&entry.scope))
        .collect();
    if entries.is_empty() {
        return Err(note("This Twin declares no downloadable resources."));
    }
    entries.sort_by(|a, b| (&a.name, &a.key).cmp(&(&b.name, &b.key)));
    let ready = entries.iter().filter(|entry| entry.available()).count();
    let rows = entries
        .iter()
        .map(|entry| {
            let megabytes = |bytes: u64| bytes as f64 / 1_048_576.0;
            let (state, menu) = match &entry.state {
                DatasetState::Installed => ("ready".to_owned(), ""),
                DatasetState::Queued => ("queued".to_owned(), "busy"),
                DatasetState::Missing => ("missing".to_owned(), "missing"),
                DatasetState::Downloading {
                    bytes_done,
                    bytes_total: 0,
                    ..
                } => (format!("{:.0} MB", megabytes(*bytes_done)), "busy"),
                DatasetState::Downloading {
                    bytes_done,
                    bytes_total,
                    ..
                } => (
                    format!(
                        "{:.0} / {:.0} MB",
                        megabytes(*bytes_done),
                        megabytes(*bytes_total)
                    ),
                    "busy",
                ),
                DatasetState::Processing { .. } => ("preparing".to_owned(), ""),
                DatasetState::Cancelling => ("stopping".to_owned(), ""),
                DatasetState::Cancelled => ("cancelled".to_owned(), "stopped"),
                DatasetState::Failed(_) => ("failed".to_owned(), "stopped"),
            };
            let (hint, class) = match &entry.state {
                DatasetState::Failed(error) => (error.clone(), "problem"),
                DatasetState::Processing { kind } => (format!("Preparing locally: {kind}"), ""),
                _ => (format!("{} · {}", entry.key, entry.group), ""),
            };
            TreeRow {
                note: state,
                hint,
                class,
                menu,
                search: entry.key.clone(),
                ..TreeRow::leaf(format!("{DATASET}{}", entry.id), 0, &entry.name)
            }
        })
        .collect();
    Ok(BrowserRows {
        rows,
        text: note(&format!(
            "{ready} of {} ready. Double-click a missing one to download it.",
            entries.len()
        )),
        ..default()
    })
}

fn act(world: &mut World, key: &str, act: TreeAct) {
    let Some(id) = key.strip_prefix(DATASET).map(str::to_owned) else {
        return;
    };
    match act {
        TreeAct::Menu(item) if item == "cancel" => world.trigger(CancelDataset { id }),
        TreeAct::Menu(_) => world.trigger(RequestDataset { id }),
        TreeAct::Open => {
            let wanted = world
                .resource::<DatasetRegistry>()
                .entries()
                .iter()
                .any(|entry| {
                    entry.id == id
                        && matches!(
                            entry.state,
                            DatasetState::Missing
                                | DatasetState::Cancelled
                                | DatasetState::Failed(_)
                        )
                });
            if wanted {
                world.trigger(RequestDataset { id });
            }
        }
        _ => {}
    }
}
