//! Publishes the Inspector (`assets/ui/inspector.html`) and applies its edits.
//!
//! [`inspector_rows`] describes the selection as [`Rows`]. The list, the choices
//! of its dropdowns and the form values are published under `sandbox_inspector`
//! while the panel is visible; the edits stay here. The `runtime_ui` action policy
//! answers a changed row with [`EditInspectorRow`].

use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, SceneResource, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_scene_selection::SelectedEntities;
use lunco_ui::RuntimeUiForms;
use lunco_workbench_core::{PanelCtx, PanelId, WorkbenchSnapshot};

use crate::inspector::{EditablePartsCache, inspector_rows};
use crate::rows::{EditableRow, Rows};

/// Panel id, exposure namespace and form id.
const INSPECTOR: &str = "sandbox_inspector";

/// What the shown rows do, and which sections the user opened or closed.
#[derive(Resource, Default)]
pub(crate) struct InspectorPanel {
    pub(crate) open: HashMap<&'static str, bool>,
    edits: HashMap<String, EditableRow>,
    parts: EditablePartsCache,
}

impl SceneResource for InspectorPanel {}

fn inspector_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(INSPECTOR)))
}

fn publish_inspector(world: &mut World) {
    let subject = world
        .get_resource::<SelectedEntities>()
        .and_then(SelectedEntities::primary)
        .map_or("none".to_owned(), |entity| entity.to_bits().to_string());
    let mut panel = std::mem::take(&mut *world.resource_mut::<InspectorPanel>());
    let mut rows = Rows::new(subject, &panel.open);
    let mut ctx = PanelCtx::new(world);
    inspector_rows(&mut panel.parts, &mut rows, &mut ctx);
    let intents = ctx.take_intents();
    let Rows {
        rows,
        choices,
        fields,
        edits,
        ..
    } = rows;
    panel.edits = edits;
    *world.resource_mut::<InspectorPanel>() = panel;
    intents.apply(world);

    world.resource_scope(|world, mut exposures: Mut<EngineExposures>| {
        exposures.retain_across_scenes(INSPECTOR);
        let mut surface = exposures.writer(INSPECTOR);
        surface.property("rows", ExposureValue::Array(rows));
        surface.property("choices", ExposureValue::Array(choices));
        surface.visible(true);
        let mut forms = world.resource_mut::<RuntimeUiForms>();
        let shown: HashSet<&str> = fields.iter().map(|(key, _)| key.as_str()).collect();
        forms.retain_application_fields(INSPECTOR, |field| shown.contains(field));
        forms.follow_application(
            INSPECTOR,
            fields
                .iter()
                .map(|(key, value)| (key.as_str(), value.clone())),
        );
    });
}

/// Change one row of the Inspector, or press it. The row's section turns the value
/// into its own command, such as a USD edit. A row that is not shown, or a value
/// the row cannot hold, is refused.
#[Command(default, window)]
pub struct EditInspectorRow {
    /// Key of the row, as published in `rows`.
    pub row: String,
    /// The new value as text; empty for a button.
    pub value: String,
}

#[on_command(EditInspectorRow)]
fn on_edit_inspector_row(
    trigger: On<EditInspectorRow>,
    panel: Res<InspectorPanel>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let key = trigger.row.clone();
    let value = panel
        .edits
        .get(&key)
        .ok_or_else(|| format!("the Inspector shows no editable row `{key}`"))?
        .read(&trigger.value)?;
    commands.queue(move |world: &mut World| {
        let Some(row) = world.resource_mut::<InspectorPanel>().edits.remove(&key) else {
            return;
        };
        let mut ctx = PanelCtx::new(world);
        (row.edit)(&mut ctx, &value);
        ctx.take_intents().apply(world);
        world
            .resource_mut::<InspectorPanel>()
            .edits
            .insert(key, row);
    });
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_edit_inspector_row);

pub(crate) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    register_all_commands(app);
    app.init_scene_resource::<InspectorPanel>();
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
