//! Data and command of the Spawn panel: the catalog's objects by category.
//!
//! The panel is `assets/ui/spawn.html`; [`publish_spawn`] fills its
//! `spawn_palette` namespace. [`ChooseSpawnable`] picks the object that the next
//! click in the scene places.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_luncosim_edit_core::SpawnState;
use lunco_scene_catalog::catalog::{AssetMetaStore, SpawnCatalog, SpawnSource};
use lunco_ui::{RuntimeUiFolds, RuntimeUiForms};
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

use super::asset_visibility::AssetVisibilitySettings;

/// Panel id, exposure namespace, form id and list name.
const SPAWN: &str = "spawn_palette";

/// Choose the object that the next click in the scene places.
#[Command(default, window)]
pub struct ChooseSpawnable {
    /// Id of the catalog entry. Empty stops placing.
    pub entry: String,
}

#[on_command(ChooseSpawnable)]
fn on_choose_spawnable(
    trigger: On<ChooseSpawnable>,
    catalog: Option<Res<SpawnCatalog>>,
    mut state: ResMut<SpawnState>,
) -> Result<Ack, String> {
    let entry = &trigger.event().entry;
    *state = if entry.is_empty() {
        SpawnState::Idle
    } else if catalog.is_some_and(|catalog| catalog.get(entry).is_some()) {
        SpawnState::Selecting {
            entry_id: entry.clone(),
        }
    } else {
        return Err(format!("the catalog has no object `{entry}`"));
    };
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_choose_spawnable);

fn spawn_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(SPAWN)))
}

#[allow(clippy::too_many_arguments)]
fn publish_spawn(
    mut exposures: ResMut<EngineExposures>,
    mut forms: ResMut<RuntimeUiForms>,
    folds: Res<RuntimeUiFolds>,
    state: Res<SpawnState>,
    catalog: Option<Res<SpawnCatalog>>,
    metadata: Option<Res<AssetMetaStore>>,
    settings: Option<Res<AssetVisibilitySettings>>,
    mut shown: Local<Option<(String, String)>>,
) {
    let forms = forms.bypass_change_detection();
    let search = match forms.application_value(SPAWN, "search") {
        Some(text) => text.trim().to_lowercase(),
        None => {
            forms.publish_application(SPAWN, [("search", String::new())]);
            String::new()
        }
    };
    let chosen = match state.as_ref() {
        SpawnState::Selecting { entry_id } => entry_id.clone(),
        SpawnState::Idle => String::new(),
    };
    let current = Some((search, chosen));
    let changed = catalog.as_ref().is_some_and(Res::is_changed)
        || metadata.as_ref().is_some_and(Res::is_changed)
        || settings.as_ref().is_some_and(Res::is_changed)
        || folds.is_changed();
    if *shown == current && !changed {
        return;
    }
    *shown = current;
    let Some((search, chosen)) = shown.as_ref() else {
        return;
    };

    // Test fixtures stay spawnable by id; the list has them only when the user
    // shows test assets, like the other asset browsers.
    let show_tests = settings.is_some_and(|settings| settings.show_test_assets);
    let mut rows = Vec::new();
    for (category, indices) in catalog.iter().flat_map(|catalog| catalog.category_groups()) {
        let entries: Vec<_> = indices
            .iter()
            .filter_map(|index| catalog.as_ref()?.entry_at(*index))
            .filter(|entry| show_tests || !entry.is_test)
            .filter(|entry| {
                search.is_empty()
                    || format!("{category} {} {}", entry.display_name, entry.id)
                        .to_lowercase()
                        .contains(search)
            })
            .collect();
        if entries.is_empty() {
            continue;
        }
        let key = format!("group/{category}");
        // A search shows everything it finds.
        let open = !search.is_empty() || folds.is_open(SPAWN, &key, false);
        rows.push(ExposureValue::row(
            &key,
            &[
                ("kind", "group"),
                ("list", SPAWN),
                ("title", &format!("{category} ({})", entries.len())),
                ("sign", if open { "−" } else { "+" }),
                ("indent", "0px"),
            ],
        ));
        if !open {
            continue;
        }
        for entry in entries {
            let SpawnSource::UsdFile { load_address, .. } = &entry.source;
            let hint = metadata
                .as_ref()
                .and_then(|store| store.description(load_address))
                .filter(|text| !text.trim().is_empty())
                .unwrap_or("Click, then click in the scene to place it");
            rows.push(ExposureValue::row(
                &entry.id,
                &[
                    ("kind", "entry"),
                    ("title", &entry.display_name),
                    ("text", &entry.origin.label()),
                    ("hint", hint),
                    ("chosen", if entry.id == *chosen { "true" } else { "false" }),
                    ("indent", "12px"),
                ],
            ));
        }
    }

    exposures.retain_across_scenes(SPAWN);
    let mut surface = exposures.writer(SPAWN);
    surface.property(
        "state",
        match (rows.is_empty(), search.is_empty()) {
            (false, _) => "listed",
            (true, true) => "empty",
            (true, false) => "no_match",
        },
    );
    surface.property("placing", !chosen.is_empty());
    surface.property("chosen", chosen.clone());
    surface.property("rows", ExposureValue::Array(rows));
    surface.visible(true);
}

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    app.add_systems(
        Update,
        publish_spawn
            .in_set(lunco_workbench_core::view_model::ViewModelSet)
            .after(lunco_workbench_core::WorkbenchSnapshotPublishSet)
            .run_if(spawn_visible)
            .run_if(super::publication_due()),
    );
}
