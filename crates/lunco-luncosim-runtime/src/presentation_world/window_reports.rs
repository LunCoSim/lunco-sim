//! Facts the window owns and simulation scripts read.
//!
//! The window draws the scene view objects and the runtime UI and holds the
//! selection; scripts and the signal owners run in the simulation World. The
//! window reports each on change, and the simulation applies the reports in
//! order: the [`SceneViewRecords`] that answer `InspectSceneViewObject`, a
//! replica of [`SelectedEntities`] by stable identity, the user's
//! [`InputBindingsSettings`], the port readouts and
//! chart series the runtime UI and the guided HUD ask for, the diagnostics of
//! both, of the camera rigs and of the shaders, the
//! first presentation fault of the scene, the Twin setting keys it declares, and the events scripts wait on: scene
//! pointer contexts and viewport image measurements.
//! [`mirror_requested_data`] carries back what the simulation could read.
//!
//! One request goes the other way: [`mirror_viewport_position_requests`] sends
//! the entities whose drawn viewport positions scripts ask for, and the
//! window's camera owner answers with the frame it presents.

use std::collections::{BTreeMap, BTreeSet};

use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender};
use lunco_api::queries::{
    ApiQueryProvider, ApiQueryRegistry, SimulationQueryReadScope, api_param_str, api_param_u64,
};
use lunco_api::registry::ApiEntityRegistry;
use lunco_api::{ApiQueryError, ApiQueryResult};
use lunco_api_core::{ApiErrorCode, ApiQuerySchema, ApiValue};
use lunco_camera_core::{
    CAMERA_RIG_DIAGNOSTIC_PRODUCERS, RequestedViewportPositions, ViewportPositionRequests,
};
use lunco_core::{
    AppSceneExt, GlobalEntityId, PresentationFaults, RuntimeDiagnostic, RuntimeDiagnostics,
    RuntimeFault, SceneTransitionCoordinator,
};
use lunco_core_runtime::{SimulationProgress, SimulationProgressKey, SimulationProgressOwner};
use lunco_exposure_core::{
    ChartFeeds, ChartSeriesRequest, GUIDED_HUD_DIAGNOSTIC_PRODUCER, PortReadoutRequest,
    PortReadouts, RUNTIME_UI_DIAGNOSTIC_PRODUCER,
};
use lunco_input_core::InputBindingsSettings;
use lunco_interaction_core::{SceneViewRecord, SceneViewRecords};
use lunco_scene_selection::SelectedEntities;
use lunco_settings::AppSettingsExt;
use lunco_telemetry_core::{OrderedTelemetryEvent, Severity, TelemetryEvent, TelemetryValue};
use lunco_workspace::open::PendingTwinOpens;
use lunco_workspace::settings_check::TwinSettingDeclarations;

use super::{FeedApply, FeedMessage, PresentationFeed};

#[derive(Resource)]
struct WindowReports(Sender<FeedApply>);

impl WindowReports {
    fn send(&self, apply: impl FnOnce(&mut World) + Send + Sync + 'static) {
        // A closed channel is the simulation stopping, which the feed reports.
        let _ = self.0.send(FeedApply(Box::new(apply)));
    }
}

pub(super) fn install_window_reports(app: &mut App, sender: Sender<FeedApply>) {
    app.insert_resource(WindowReports(sender))
        .add_systems(
            Last,
            (
                report_scene_views.run_if(resource_exists_and_changed::<SceneViewRecords>),
                report_selection.run_if(resource_exists_and_changed::<SelectedEntities>),
                report_input_bindings.run_if(resource_exists_and_changed::<InputBindingsSettings>),
                report_previews.run_if(
                    resource_exists_and_changed::<lunco_usd_bevy_twin::DocBackedTwinScenes>,
                ),
                report_setting_declarations
                    .run_if(resource_exists_and_changed::<TwinSettingDeclarations>),
                report_port_requests.run_if(resource_exists_and_changed::<PortReadouts>),
                report_chart_requests.run_if(resource_exists_and_changed::<ChartFeeds>),
                report_window_findings.run_if(resource_exists_and_changed::<RuntimeDiagnostics>),
            ),
        )
        .add_systems(
            PostUpdate,
            resolve_requested_viewport_positions
                .run_if(resource_exists::<RequestedViewportPositions>),
        )
        .init_resource::<SceneFrameWait>()
        .init_resource::<InterfaceDrawn>()
        .add_systems(
            Last,
            (
                report_scene_frame,
                report_presentation_fault,
                report_interface_drawn.run_if(resource_changed::<InterfaceDrawn>),
            ),
        )
        .add_observer(report_ordered_event)
        .add_observer(report_event);
}

/// Whether the window has drawn its interface, or has none to draw. The host
/// that draws it sets this once; the simulation commits no Twin before it, so
/// a scene load finds a window that can show its progress.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceDrawn(pub bool);

fn report_interface_drawn(drawn: Res<InterfaceDrawn>, reports: Res<WindowReports>) {
    if drawn.0 {
        reports.send(|world| world.resource_mut::<PendingTwinOpens>().release_commits());
    }
}

/// What the window still waits for before it shows the followed scene whole;
/// `None` once it does, or when it has no frame to draw. The host that draws
/// the view sets it; the simulation starts the scene's clock on it.
#[derive(Resource, Debug, Clone, PartialEq, Eq)]
pub struct SceneFrameWait(pub Option<String>);

impl Default for SceneFrameWait {
    fn default() -> Self {
        Self(Some("the window".to_owned()))
    }
}

fn report_scene_frame(
    wait: Res<SceneFrameWait>,
    mirror: Res<super::SnapshotMirror>,
    mut reported: Local<Option<(u64, SceneFrameWait)>>,
    reports: Res<WindowReports>,
) {
    let Some(generation) = mirror.followed else {
        return;
    };
    if reported
        .as_ref()
        .is_some_and(|(sent, state)| *sent == generation && *state == *wait)
    {
        return;
    }
    *reported = Some((generation, wait.clone()));
    let wait = wait.0.clone();
    reports.send(move |world| {
        let mut progress = world.resource_mut::<SimulationProgress>();
        apply_scene_frame(&mut progress, generation, wait.as_deref());
    });
}

fn apply_scene_frame(progress: &mut SimulationProgress, generation: u64, waits_for: Option<&str>) {
    let Some(detail) = waits_for else {
        progress.release_scene_presentation(generation);
        return;
    };
    let held = progress.blockers().map(|blocker| blocker.key).find(|key| {
        key.owner == SimulationProgressOwner::ScenePresentation && key.operation_id == generation
    });
    if let Some(key) = held {
        progress.update_reason(key, format!("Drawing the scene: {detail}"));
    }
}

/// Report the followed scene's first presentation fault once, so readiness and
/// scripts answer with it while the scene keeps running.
fn report_presentation_fault(
    faults: Res<PresentationFaults>,
    mirror: Res<super::SnapshotMirror>,
    mut reported: Local<Option<u64>>,
    reports: Res<WindowReports>,
) {
    let (Some(fault), Some(generation)) = (faults.first.as_ref(), mirror.followed) else {
        return;
    };
    if *reported == Some(generation) {
        return;
    }
    *reported = Some(generation);
    let fault = RuntimeFault {
        // The window's entity names nothing in the simulation World.
        entity: None,
        ..fault.clone()
    };
    reports.send(move |world| apply_presentation_fault(world, generation, fault));
}

/// Record the window's fault unless its scene is already being replaced or the
/// simulation recorded an earlier one. The window has logged it.
fn apply_presentation_fault(world: &mut World, generation: u64, fault: RuntimeFault) {
    let current = world
        .resource::<SceneTransitionCoordinator>()
        .lifecycle_generation();
    if current == Some(generation) {
        world
            .resource_mut::<PresentationFaults>()
            .first
            .get_or_insert(fault);
    }
}

/// Hold a new scene's clock until the window has drawn its first complete
/// frame, so physics and models do not run while meshes and textures load.
fn hold_until_presented(
    started: On<lunco_core::SceneTransitionStarted>,
    mut progress: ResMut<SimulationProgress>,
) {
    progress.acquire(
        SimulationProgressKey::scene_presentation(started.id),
        "Waiting for the window to draw the scene",
    );
}

fn release_failed_scene(
    failed: On<lunco_core::SceneTransitionFailed>,
    mut progress: ResMut<SimulationProgress>,
) {
    progress.release(SimulationProgressKey::scene_presentation(failed.id));
}

/// Window facts that simulation scripts handle as events.
const WINDOW_EVENTS: [&str; 3] = [
    "scene.pointer",
    "viewport.image.measured",
    "viewport.image.failed",
];

fn report_ordered_event(event: On<OrderedTelemetryEvent>, reports: Res<WindowReports>) {
    let event = &event.event().0;
    if WINDOW_EVENTS.contains(&event.name.as_str()) {
        let event = event.clone();
        reports.send(move |world| {
            world.trigger(OrderedTelemetryEvent(event));
        });
    }
}

fn report_event(event: On<TelemetryEvent>, reports: Res<WindowReports>) {
    if WINDOW_EVENTS.contains(&event.event().name.as_str()) {
        let event = event.event().clone();
        reports.send(move |world| {
            world.trigger(event);
        });
    }
}

/// The documents this window previews. The World that owns the scene holds a
/// matching lease, so edits to a previewed component reach the live scene.
type PreviewedDocuments = BTreeMap<lunco_doc::DocumentId, (String, String)>;

#[derive(Resource, Default)]
struct WindowPreviews(PreviewedDocuments);

fn report_previews(
    backed: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    mut sent: Local<PreviewedDocuments>,
    reports: Res<WindowReports>,
) {
    let previews: PreviewedDocuments = backed
        .previewed()
        .map(|(doc, name, rel)| (doc, (name.to_owned(), rel.to_owned())))
        .collect();
    if *sent == previews {
        return;
    }
    sent.clone_from(&previews);
    reports.send(move |world| apply_previews(world, previews));
}

fn apply_previews(world: &mut World, previews: PreviewedDocuments) {
    let held = std::mem::replace(
        &mut world.get_resource_or_init::<WindowPreviews>().0,
        previews.clone(),
    );
    // The window may still preview a document this World has just closed.
    let open: BTreeSet<lunco_doc::DocumentId> = world
        .get_resource::<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>()
        .map(|registry| registry.ids().collect())
        .unwrap_or_default();
    let Some(mut backed) = world.get_resource_mut::<lunco_usd_bevy_twin::DocBackedTwinScenes>()
    else {
        return;
    };
    for doc in held.keys().filter(|doc| !previews.contains_key(doc)) {
        // No private mount is admitted here, so none is returned to unmount.
        backed.release_preview(*doc);
    }
    for (doc, (name, rel)) in previews {
        if held.contains_key(&doc) || !open.contains(&doc) {
            continue;
        }
        if backed.coords_of(doc).is_none() {
            backed.track_preview(doc, name, rel);
        }
        backed.acquire_preview(doc);
    }
    if let Err(error) = lunco_usd_bevy_twin::wake_twin_projection(world) {
        warn!("[window] previewed documents are not projected: {error}");
    }
}

fn report_setting_declarations(
    declarations: Res<TwinSettingDeclarations>,
    reports: Res<WindowReports>,
) {
    let declarations = declarations.clone();
    reports.send(move |world| {
        world
            .get_resource_or_init::<TwinSettingDeclarations>()
            .adopt(&declarations);
    });
}

/// The window edits and saves the user's bindings. The simulation composes its
/// own effective bindings from them, for scripts and collision events.
fn report_input_bindings(settings: Res<InputBindingsSettings>, reports: Res<WindowReports>) {
    let settings = settings.clone();
    reports.send(move |world| {
        world
            .get_resource_or_init::<InputBindingsSettings>()
            .set_if_neq(settings);
    });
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

fn report_port_requests(
    readouts: Res<PortReadouts>,
    mut sent: Local<BTreeSet<PortReadoutRequest>>,
    reports: Res<WindowReports>,
) {
    if *sent == *readouts.requests() {
        return;
    }
    sent.clone_from(readouts.requests());
    let requests = sent.clone();
    reports.send(move |world| {
        world
            .get_resource_or_init::<PortReadouts>()
            .set_requests(requests);
    });
}

type ChartRequests = (BTreeSet<ChartSeriesRequest>, BTreeSet<String>);

fn report_chart_requests(
    feeds: Res<ChartFeeds>,
    mut sent: Local<ChartRequests>,
    reports: Res<WindowReports>,
) {
    if sent.0 == *feeds.requests() && sent.1 == *feeds.marker_names() {
        return;
    }
    *sent = (feeds.requests().clone(), feeds.marker_names().clone());
    let (requests, markers) = sent.clone();
    reports.send(move |world| {
        world
            .get_resource_or_init::<ChartFeeds>()
            .set_requests("window", requests, markers);
    });
}

/// Send the simulation the findings of the producers that run only in the
/// window. Producers that run in both Worlds report for themselves.
fn report_window_findings(
    diagnostics: Res<RuntimeDiagnostics>,
    mut sent: Local<Vec<RuntimeDiagnostic>>,
    reports: Res<WindowReports>,
) {
    let current = diagnostics
        .findings
        .iter()
        .filter(|finding| window_producers().any(|producer| finding.producer == producer));
    if current.clone().eq(sent.iter()) {
        return;
    }
    *sent = current.cloned().collect();
    let findings = sent.clone();
    reports.send(move |world| {
        let mut diagnostics = world.get_resource_or_init::<RuntimeDiagnostics>();
        for producer in window_producers() {
            diagnostics.replace_producer(producer, findings.iter().cloned());
        }
    });
}

fn window_producers() -> impl Iterator<Item = &'static str> {
    [
        RUNTIME_UI_DIAGNOSTIC_PRODUCER,
        GUIDED_HUD_DIAGNOSTIC_PRODUCER,
        lunco_materials::SHADER_DIAGNOSTIC_PRODUCER,
        lunco_render::RENDER_RECOVERY_DIAGNOSTIC_PRODUCER,
    ]
    .into_iter()
    .chain(CAMERA_RIG_DIAGNOSTIC_PRODUCERS.iter().copied())
}

/// Send the window the port readouts it asked for that have no source, and the
/// chart series, once the simulation has read them.
pub(super) fn mirror_requested_data(
    readouts: Option<Res<PortReadouts>>,
    feeds: Option<Res<ChartFeeds>>,
    mut sent_missing: Local<BTreeMap<PortReadoutRequest, String>>,
    mut sent_chart_revision: Local<u64>,
    mut feed: ResMut<PresentationFeed>,
) {
    if let Some(readouts) = readouts
        && *sent_missing != readouts.missing
    {
        sent_missing.clone_from(&readouts.missing);
        let missing = sent_missing.clone();
        feed.send(FeedMessage::Apply(FeedApply(Box::new(
            move |world: &mut World| {
                if let Some(mut readouts) = world.get_resource_mut::<PortReadouts>() {
                    readouts.missing = missing;
                }
            },
        ))));
    }
    if let Some(feeds) = feeds
        && *sent_chart_revision != feeds.data_revision
    {
        *sent_chart_revision = feeds.data_revision;
        let (series, missing, markers) = (
            feeds.series.clone(),
            feeds.missing.clone(),
            feeds.markers.clone(),
        );
        feed.send(FeedMessage::Apply(FeedApply(Box::new(
            move |world: &mut World| {
                if let Some(mut feeds) = world.get_resource_mut::<ChartFeeds>() {
                    feeds.series = series;
                    feeds.missing = missing;
                    feeds.markers = markers;
                    feeds.data_revision = feeds.data_revision.wrapping_add(1);
                }
            },
        ))));
    }
}

/// Send the window the entities whose drawn viewport positions scripts ask
/// for, whenever the set changes, and retire the requests no script renews.
fn mirror_viewport_position_requests(
    mut requests: ResMut<ViewportPositionRequests>,
    mut sent_revision: Local<u64>,
    mut feed: ResMut<PresentationFeed>,
) {
    if !requests.is_empty() {
        requests.retire_idle();
    }
    let revision = requests.revision();
    if *sent_revision == revision {
        return;
    }
    *sent_revision = revision;
    let ids: Vec<GlobalEntityId> = requests.ids().collect();
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| {
            world.insert_resource(RequestedViewportPositions {
                revision,
                ids,
                entities: Vec::new(),
            });
        },
    ))));
}

/// Name this World's entity for each requested identity it holds. The camera
/// owner projects them after this frame's transform propagation.
fn resolve_requested_viewport_positions(
    mut requested: ResMut<RequestedViewportPositions>,
    registry: Res<ApiEntityRegistry>,
) {
    let requested = &mut *requested;
    requested.entities.clear();
    requested.entities.extend(
        requested
            .ids
            .iter()
            .filter_map(|id| registry.resolve(id).map(|entity| (*id, entity))),
    );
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
        .init_scene_resource::<ViewportPositionRequests>()
        .add_systems(First, admit_window_reports)
        .add_systems(
            Last,
            mirror_viewport_position_requests.before(super::publish_presentation_feed),
        )
        .add_observer(hold_until_presented)
        .add_observer(release_failed_scene)
        .follow_settings_section::<InputBindingsSettings>();
    app.world_mut()
        .get_resource_or_init::<PendingTwinOpens>()
        .hold_commits();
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

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_core::{
        SceneTransition, SceneTransitionFailed, SceneTransitionFailureKind, SceneTransitionId,
        SceneTransitionStarted,
    };

    fn start(app: &mut App) -> SceneTransitionId {
        let mut scenes = app.world_mut().resource_mut::<SceneTransitionCoordinator>();
        let id = scenes.start(SceneTransition::Clear);
        scenes.complete(id);
        app.world_mut().trigger(SceneTransitionStarted {
            id,
            transition: SceneTransition::Clear,
        });
        id
    }

    #[test]
    fn a_scene_waits_for_its_own_first_frame_and_not_for_a_failed_one() {
        let mut app = App::new();
        app.init_resource::<SimulationProgress>()
            .init_resource::<SceneTransitionCoordinator>()
            .add_observer(hold_until_presented)
            .add_observer(release_failed_scene);
        let earlier = start(&mut app).get();
        let later = start(&mut app).get();
        let mut progress = app.world_mut().resource_mut::<SimulationProgress>();
        assert!(
            progress.is_held() && !progress.is_preparing(),
            "the clock waits, and the window may draw"
        );
        apply_scene_frame(&mut progress, earlier, None);
        assert!(
            progress.is_held(),
            "an earlier scene's frame does not start a later scene"
        );
        apply_scene_frame(&mut progress, later, Some("its textures"));
        assert!(
            progress
                .blockers()
                .any(|blocker| blocker.reason.contains("its textures")),
            "the hold says what the window waits for"
        );
        apply_scene_frame(&mut progress, later, None);
        assert!(!progress.is_held());

        let id = start(&mut app);
        app.world_mut().trigger(SceneTransitionFailed {
            id,
            transition: SceneTransition::Clear,
            kind: SceneTransitionFailureKind::Error,
            error: String::new(),
        });
        assert!(!app.world().resource::<SimulationProgress>().is_held());
    }

    #[test]
    fn a_camera_rig_finding_reaches_the_simulation_and_leaves_with_its_repair() {
        let finding = |producer: &str| RuntimeDiagnostic {
            code: producer.into(),
            severity: lunco_core::DiagnosticSeverity::Error,
            producer: producer.into(),
            subject: String::new(),
            message: String::new(),
        };
        let (sender, receiver) = crossbeam_channel::unbounded();
        let mut window = App::new();
        window
            .insert_resource(WindowReports(sender))
            .insert_resource(RuntimeDiagnostics {
                findings: vec![finding("camera-follow"), finding("environment-sun")],
            })
            .add_systems(Update, report_window_findings);
        let mut simulation = World::new();
        simulation.insert_resource(RuntimeDiagnostics {
            findings: vec![finding("physics")],
        });
        let mut producers = |window: &mut App| {
            window.update();
            while let Ok(report) = receiver.try_recv() {
                (report.0)(&mut simulation);
            }
            simulation
                .resource::<RuntimeDiagnostics>()
                .findings
                .iter()
                .map(|finding| finding.producer.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(producers(&mut window), ["physics", "camera-follow"]);
        window
            .world_mut()
            .resource_mut::<RuntimeDiagnostics>()
            .clear();
        assert_eq!(producers(&mut window), ["physics"]);
    }

    #[test]
    fn a_presentation_fault_reaches_only_the_scene_that_raised_it() {
        let fault = |kind| RuntimeFault {
            kind,
            entity: None,
            subject: "/World/Light".to_owned(),
            detail: String::new(),
        };
        let mut app = App::new();
        app.init_resource::<PresentationFaults>()
            .init_resource::<SceneTransitionCoordinator>();
        let earlier = start(&mut app).get();
        let later = start(&mut app).get();

        apply_presentation_fault(app.world_mut(), earlier, fault("retired-scene"));
        assert!(!app.world().resource::<PresentationFaults>().active());

        apply_presentation_fault(app.world_mut(), later, fault("first"));
        apply_presentation_fault(app.world_mut(), later, fault("second"));
        let faults = app.world().resource::<PresentationFaults>();
        assert_eq!(faults.first.as_ref().map(|fault| fault.kind), Some("first"));
    }
}
