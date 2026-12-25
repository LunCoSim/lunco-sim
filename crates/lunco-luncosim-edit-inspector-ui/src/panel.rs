//! Publishes the Inspector as a property panel.
//!
//! [`inspector_rows`] describes the selection; [`lunco_ui::property_panel`] shows
//! the rows and brings their edits back.

use bevy::prelude::*;
use lunco_core::SceneResource;
use lunco_scene_selection::SelectedEntities;
use lunco_ui::property_panel::publish_property_panel;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

use crate::inspector::{EditablePartsCache, inspector_rows};

/// Panel id, exposure namespace and form id.
const INSPECTOR: &str = "sandbox_inspector";

#[derive(Resource, Default)]
struct InspectorParts(EditablePartsCache);

impl SceneResource for InspectorParts {}

fn inspector_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(INSPECTOR)))
}

fn publish_inspector(world: &mut World) {
    let subject = world
        .get_resource::<SelectedEntities>()
        .and_then(SelectedEntities::primary)
        .map_or("none".to_owned(), |entity| entity.to_bits().to_string());
    world.resource_scope(|world, mut parts: Mut<InspectorParts>| {
        publish_property_panel(world, INSPECTOR, subject, |rows, ctx| {
            inspector_rows(&mut parts.0, rows, ctx);
        });
    });
}

pub(crate) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    app.init_scene_resource::<InspectorParts>();
    let period = std::time::Duration::from_secs_f32(1.0 / lunco_exposure_core::EXPOSURE_UPDATE_HZ);
    app.add_systems(
        Update,
        publish_inspector
            .in_set(lunco_workbench_core::view_model::ViewModelSet)
            .after(lunco_workbench_core::WorkbenchSnapshotPublishSet)
            .run_if(inspector_visible)
            .run_if(bevy::time::common_conditions::on_real_timer(period)),
    );
}
