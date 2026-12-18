//! The window's scene view objects, reported to the simulation.
//!
//! View objects exist in the World that draws them. Scripts run in the
//! simulation World and read a view object's identity and preview subject
//! with `query("InspectSceneViewObject")`, so the window reports its
//! [`SceneViewRecords`] whenever they change and the simulation answers from
//! that report.

use std::sync::Arc;

use bevy::prelude::*;
use crossbeam_queue::ArrayQueue;
use lunco_api::queries::{
    ApiQueryProvider, ApiQueryRegistry, SimulationQueryReadScope, api_param_str, api_param_u64,
};
use lunco_api::{ApiQueryError, ApiQueryResult};
use lunco_api_core::{ApiErrorCode, ApiQuerySchema, ApiValue};
use lunco_interaction_core::{SceneViewRecord, SceneViewRecords};

use super::PresentationFeed;

/// The newest report wins.
pub(super) type SceneViewCell = Arc<ArrayQueue<SceneViewRecords>>;

pub(super) fn scene_view_cell() -> SceneViewCell {
    Arc::new(ArrayQueue::new(1))
}

#[derive(Resource)]
struct SceneViewReport(SceneViewCell);

pub(super) fn install_scene_view_report(app: &mut App, cell: SceneViewCell) {
    app.insert_resource(SceneViewReport(cell)).add_systems(
        Last,
        report_scene_views.run_if(resource_exists_and_changed::<SceneViewRecords>),
    );
}

fn report_scene_views(records: Res<SceneViewRecords>, report: Res<SceneViewReport>) {
    report.0.force_push(records.clone());
}

fn admit_scene_views(mut records: ResMut<SceneViewRecords>, feed: Res<PresentationFeed>) {
    if let Some(reported) = feed.scene_views.pop() {
        *records = reported;
    }
}

/// Take the window's scene view reports and answer scripts'
/// `InspectSceneViewObject` from them. Other callers still reach the window.
pub fn receive_presentation_scene_views(app: &mut App) {
    app.init_resource::<SceneViewRecords>()
        .init_resource::<ApiQueryRegistry>()
        .add_systems(First, admit_scene_views);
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
