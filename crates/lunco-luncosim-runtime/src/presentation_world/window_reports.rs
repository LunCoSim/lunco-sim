//! Facts the window owns and simulation scripts read.
//!
//! The window draws the scene view objects and holds the selection; scripts
//! run in the simulation World and read both with `query`. The window reports
//! each on change, and the simulation applies the reports in order: the
//! [`SceneViewRecords`] that answer `InspectSceneViewObject`, and a replica of
//! [`SelectedEntities`] by stable identity.

use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender};
use lunco_api::queries::{
    ApiQueryProvider, ApiQueryRegistry, SimulationQueryReadScope, api_param_str, api_param_u64,
};
use lunco_api::registry::ApiEntityRegistry;
use lunco_api::{ApiQueryError, ApiQueryResult};
use lunco_api_core::{ApiErrorCode, ApiQuerySchema, ApiValue};
use lunco_core::GlobalEntityId;
use lunco_interaction_core::{SceneViewRecord, SceneViewRecords};
use lunco_scene_selection::SelectedEntities;
use lunco_telemetry_core::{OrderedTelemetryEvent, Severity, TelemetryEvent, TelemetryValue};

use super::{FeedApply, PresentationFeed};

#[derive(Resource)]
struct WindowReports(Sender<FeedApply>);

impl WindowReports {
    fn send(&self, apply: impl FnOnce(&mut World) + Send + Sync + 'static) {
        // A closed channel is the simulation stopping, which the feed reports.
        let _ = self.0.send(FeedApply(Box::new(apply)));
    }
}

pub(super) fn install_window_reports(app: &mut App, sender: Sender<FeedApply>) {
    app.insert_resource(WindowReports(sender)).add_systems(
        Last,
        (
            report_scene_views.run_if(resource_exists_and_changed::<SceneViewRecords>),
            report_selection.run_if(resource_exists_and_changed::<SelectedEntities>),
        ),
    );
}

fn report_scene_views(records: Res<SceneViewRecords>, reports: Res<WindowReports>) {
    let records = records.clone();
    reports.send(move |world| apply_scene_views(world, records));
}

/// Replace the replica and tell scripts which view objects the window no longer
/// holds: a window that rebuilds an owner drops its views, and only the script
/// that declared one can declare it again.
fn apply_scene_views(world: &mut World, records: SceneViewRecords) {
    let removed: Vec<(u64, String)> = world
        .resource::<SceneViewRecords>()
        .0
        .iter()
        .filter(|old| {
            !records
                .0
                .iter()
                .any(|new| new.owner_id == old.owner_id && new.key == old.key)
        })
        .map(|old| (old.owner_id, old.key.clone()))
        .collect();
    world.insert_resource(records);
    for (owner_id, key) in removed {
        world.trigger(OrderedTelemetryEvent(TelemetryEvent {
            name: "scene_view.removed".to_owned(),
            source: owner_id,
            severity: Severity::Info,
            data: TelemetryValue::String(key),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        }));
    }
}

fn report_selection(
    selected: Res<SelectedEntities>,
    registry: Res<ApiEntityRegistry>,
    reports: Res<WindowReports>,
) {
    let ids: Vec<GlobalEntityId> = selected
        .entities
        .iter()
        .filter_map(|entity| registry.api_id_for(*entity))
        .collect();
    let paths = selected.stable_paths.clone();
    let gizmo = selected.gizmo;
    reports.send(move |world| apply_selection(world, ids, paths, gizmo));
}

fn apply_selection(world: &mut World, ids: Vec<GlobalEntityId>, paths: Vec<String>, gizmo: bool) {
    let registry = world.resource::<ApiEntityRegistry>();
    let entities: Vec<Entity> = ids.iter().filter_map(|id| registry.resolve(id)).collect();
    let mut selected = world.resource_mut::<SelectedEntities>();
    if selected.entities != entities || selected.stable_paths != paths || selected.gizmo != gizmo {
        selected.entities = entities;
        selected.stable_paths = paths;
        selected.gizmo = gizmo;
    }
}

fn admit_window_reports(world: &mut World) {
    let receiver: Receiver<FeedApply> = world.resource::<PresentationFeed>().window_reports.clone();
    for report in receiver.try_iter() {
        (report.0)(world);
    }
}

/// Apply the window's reports to the simulation World and answer scripts'
/// `InspectSceneViewObject` from them. Other callers still reach the window.
pub fn receive_window_reports(app: &mut App) {
    app.init_resource::<SceneViewRecords>()
        .init_resource::<ApiQueryRegistry>()
        .add_systems(First, admit_window_reports);
    app.world_mut()
        .resource_mut::<ApiQueryRegistry>()
        .register(ReportedSceneViewObject);
}

struct ReportedSceneViewObject;

impl ApiQueryProvider for ReportedSceneViewObject {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }
    fn scripts_read_own_world(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "InspectSceneViewObject"
    }
    fn schema(&self) -> ApiQuerySchema {
        ApiQuerySchema {
            name: self.name().into(),
            description: None,
            parameters: None,
            exactly_one_of: vec![],
            response: None,
        }
    }
    fn simulation_read_scope(&self, _: &ApiValue) -> SimulationQueryReadScope {
        SimulationQueryReadScope::EntityTargets
    }
    fn simulation_entity_reads(&self, params: &ApiValue) -> Vec<lunco_core::GlobalEntityId> {
        api_param_u64(params, "owner_id")
            .map(lunco_core::GlobalEntityId::from_raw)
            .into_iter()
            .collect()
    }
    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let invalid =
            |msg: &str| ApiQueryError::new(ApiErrorCode::DeserializationError, msg.to_owned());
        let owner =
            api_param_u64(params, "owner_id").ok_or_else(|| invalid("Expected owner_id"))?;
        let key = api_param_str(params, "key").ok_or_else(|| invalid("Expected key"))?;
        let record = world
            .resource::<SceneViewRecords>()
            .0
            .iter()
            .find(|record| record.owner_id == owner && record.key == key);
        Ok(Some(SceneViewRecord::response(record)))
    }
}
