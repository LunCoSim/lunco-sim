//! The engine's bundled source library, which is read-only.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, egui};
use lunco_assets_core::engine_asset_uri;
use lunco_assets_runtime::discovery::{AssetManifest, list_library_assets};
use lunco_ui::{TreeAct, TreeRow};
use lunco_workbench_core::scene::CurrentScenePath;
use lunco_workbench_core::source::{OpenSourceView, SourceDragPayload};

use crate::{BrowserRows, BrowserSection, path_tree, toggle_row};

pub const LIBRARY_SECTION_ID: &str = "lunco.workbench.library";

const ASSET: &str = "asset:";

pub(crate) const SECTION: BrowserSection = BrowserSection {
    id: LIBRARY_SECTION_ID,
    title: "LunCo Library",
    order: 150,
    menus: &[],
    changed: |world| {
        world.is_resource_changed::<AssetManifest>()
            || world.is_resource_changed::<CurrentScenePath>()
    },
    rows,
    act,
};

/// The key of the row of a library file, by its path in the library.
pub(crate) fn asset_key(path: &str) -> String {
    format!("{ASSET}{}", engine_asset_uri(path))
}

fn rows(world: &mut World, _search: &str) -> BrowserRows {
    let mut found = BrowserRows::default();
    let manifest = world
        .get_resource::<AssetManifest>()
        .filter(|manifest| manifest.ready());
    let Some(manifest) = manifest else {
        found.text.note = "Loading the library…".to_owned();
        return found;
    };
    let assets = match list_library_assets(manifest) {
        Ok(assets) => assets,
        Err(error) => {
            found.text.problem = format!("The library cannot be listed: {error}");
            return found;
        }
    };
    let loaded = world
        .get_resource::<CurrentScenePath>()
        .filter(|scene| !scene.0.is_empty())
        .map(|scene| engine_asset_uri(&scene.0));
    path_tree::push_rows(
        &mut found.rows,
        0,
        assets.into_iter().map(|asset| (asset.rel.clone(), asset)),
        |path, depth, name| TreeRow {
            branch: Some(false),
            ..TreeRow::branch(format!("library:{path}"), depth, name)
        },
        |asset, depth, name| TreeRow {
            note: if loaded.as_deref() == Some(&engine_asset_uri(&asset.source_uri)) {
                "loaded"
            } else {
                ""
            }
            .to_owned(),
            drag: true,
            search: asset.rel.clone(),
            ..TreeRow::leaf(asset_key(&asset.source_uri), depth, name)
        },
    );
    if found.rows.is_empty() {
        found.text.note = "The library has no items.".to_owned();
    }
    found
}

fn act(world: &mut World, key: &str, act: TreeAct) {
    let Some(uri) = key.strip_prefix(ASSET) else {
        if act == TreeAct::Press {
            toggle_row(world, key);
        }
        return;
    };
    match act {
        TreeAct::Press => world.trigger(OpenSourceView {
            asset_path: uri.to_owned(),
        }),
        TreeAct::Drag => drag_source(world, SourceDragPayload::Registered(uri.to_owned())),
        _ => {}
    }
}

/// Let the pointer carry a source to where it is dropped.
pub(crate) fn drag_source(world: &mut World, payload: SourceDragPayload) {
    let carried = world.run_system_cached_with(
        |In(payload): In<SourceDragPayload>, mut contexts: EguiContexts| {
            // Without the window's egui context there is nothing to drop it on.
            if let Ok(context) = contexts.ctx_mut() {
                egui::DragAndDrop::set_payload(context, payload);
            }
        },
        payload,
    );
    if let Err(error) = carried {
        warn!("the source cannot be dragged: {error}");
    }
}
