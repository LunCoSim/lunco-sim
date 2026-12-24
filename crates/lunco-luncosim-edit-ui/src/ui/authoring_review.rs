//! Generic authoring evidence panel.
//!
//! This is a presentation consumer of existing owners. It does not classify
//! vehicles, interpret Twin policy, or calculate authored geometry. USD/Rhai
//! provide the authored evidence; the scene diagnostics and camera/selection
//! owners provide live state; this panel only makes the identity chain and
//! temporary inspection layers visible together.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use lunco_camera_core::{OrbitCamera, SpringArmCamera};
use lunco_control_core::ControlLink;
use lunco_core::{CatalogEntryId, GlobalEntityId, RuntimeDiagnostic, entity_display_name};
use lunco_core::{RuntimeDiagnostics, RuntimeFaults};
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment, TheLocalEmbodiment};
use lunco_render::SceneCamera;
use lunco_scene_selection::SelectedEntities;
use lunco_ui::property_panel::{Rows, publish_property_panel};
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_viewport_core::SceneViewport;
use lunco_workbench_core::{PanelCtx, PanelId, WorkbenchSnapshot};
use std::collections::HashMap;

use crate::diagnostic_visuals::{
    AcquireDiagnosticVisual, DiagnosticVisualKind, DiagnosticVisualStore, ReleaseDiagnosticVisual,
    SetDiagnosticLayers,
};

/// One live diagnostic copied into a render-ready panel model.
#[derive(Clone, Debug, Default)]
pub struct AuthoringReviewFinding {
    /// Producer-owned stable diagnostic code.
    pub code: String,
    /// Lowercase severity from the shared diagnostic owner.
    pub severity: String,
    /// Owning subsystem label.
    pub producer: String,
    /// Exact authored/runtime subject, when the producer supplied one.
    pub subject: String,
    /// Human-readable owner message.
    pub message: String,
    /// Live entity identity when the subject is currently projected.
    pub target_id: Option<u64>,
}

/// Change-independent read model consumed by [`publish_authoring_review`].
#[derive(Resource, Clone, Debug, Default)]
pub struct AuthoringReviewView {
    /// Current editor/live selection, kept separate from control authority.
    pub selected: Option<Entity>,
    pub selected_label: String,
    pub selected_path: Option<String>,
    /// Vessel/entity controlled by the local avatar, if any.
    pub controlled: Option<Entity>,
    pub controlled_label: String,
    pub controlled_path: Option<String>,
    /// Target of the active scene camera, if the camera follows something.
    pub camera_target: Option<Entity>,
    pub camera_target_label: String,
    pub camera_target_path: Option<String>,
    pub camera_mode: String,
    /// Non-terminal diagnostics retained by the owning subsystem.
    pub findings: Vec<AuthoringReviewFinding>,
    /// First terminal runtime fault, if the scene is faulted.
    pub fault: Option<(String, String, String)>,
}

impl lunco_core::SceneResource for AuthoringReviewView {}

/// Coalesces USD identity lifecycle events for the diagnostic target lookup.
#[derive(Resource)]
pub(crate) struct AuthoringReviewTargetIndexDirty(pub bool);

impl Default for AuthoringReviewTargetIndexDirty {
    fn default() -> Self {
        Self(true)
    }
}

/// Coalesces changes to the evidence consumed by the authoring-review panel.
#[derive(Resource)]
pub(crate) struct AuthoringReviewViewDirty(pub bool);

impl Default for AuthoringReviewViewDirty {
    fn default() -> Self {
        Self(true)
    }
}

#[derive(Default)]
pub(crate) struct AuthoringReviewResourceSnapshot {
    selected: Option<Option<Entity>>,
    controlled: Option<Option<Entity>>,
    camera: Option<(Option<Entity>, &'static str)>,
    diagnostics: Option<Vec<RuntimeDiagnostic>>,
    fault: Option<Option<(&'static str, String, String)>>,
}

pub(crate) fn mark_target_index_dirty_on_insert<T: Component>(
    _trigger: On<Insert<T>>,
    mut dirty: ResMut<AuthoringReviewTargetIndexDirty>,
    mut view_dirty: ResMut<AuthoringReviewViewDirty>,
) {
    dirty.0 = true;
    view_dirty.0 = true;
}

pub(crate) fn mark_target_index_dirty_on_remove<T: Component>(
    _trigger: On<Remove<T>>,
    mut dirty: ResMut<AuthoringReviewTargetIndexDirty>,
    mut view_dirty: ResMut<AuthoringReviewViewDirty>,
) {
    dirty.0 = true;
    view_dirty.0 = true;
}

#[derive(SystemParam)]
pub(crate) struct ReviewTargetQueries<'w, 's> {
    links: Query<'w, 's, &'static ControlLink>,
    spring: Query<'w, 's, &'static SpringArmCamera>,
    orbit: Query<'w, 's, &'static OrbitCamera>,
    scene_cameras: Query<'w, 's, (), With<SceneCamera>>,
}

fn is_review_target(
    entity: Entity,
    selected: &SelectedEntities,
    local_avatar: &TheLocalEmbodiment,
    viewport: Option<&SceneViewport>,
    q: &ReviewTargetQueries,
) -> bool {
    if selected.primary() == Some(entity) || local_avatar.0 == Some(entity) {
        return true;
    }
    let controlled = local_avatar
        .0
        .and_then(|avatar| q.links.get(avatar).ok())
        .map(|link| link.target);
    if controlled == Some(entity) {
        return true;
    }
    let Some(camera) = viewport.and_then(|viewport| viewport.active_camera) else {
        return false;
    };
    if camera == entity {
        return true;
    }
    q.spring.get(camera).is_ok_and(|arm| arm.target == entity)
        || q.orbit
            .get(camera)
            .is_ok_and(|orbit| orbit.target == entity)
}

fn mark_authoring_review_view_dirty_on_insert<T: Component>(
    trigger: On<Insert<T>>,
    selected: Res<SelectedEntities>,
    local_avatar: Res<TheLocalEmbodiment>,
    viewport: Option<Res<SceneViewport>>,
    targets: ReviewTargetQueries,
    mut dirty: ResMut<AuthoringReviewViewDirty>,
) {
    if is_review_target(
        trigger.entity,
        &selected,
        &local_avatar,
        viewport.as_deref(),
        &targets,
    ) {
        dirty.0 = true;
    }
}

fn mark_authoring_review_view_dirty_on_remove<T: Component>(
    trigger: On<Remove<T>>,
    selected: Res<SelectedEntities>,
    local_avatar: Res<TheLocalEmbodiment>,
    viewport: Option<Res<SceneViewport>>,
    targets: ReviewTargetQueries,
    mut dirty: ResMut<AuthoringReviewViewDirty>,
) {
    if is_review_target(
        trigger.entity,
        &selected,
        &local_avatar,
        viewport.as_deref(),
        &targets,
    ) {
        dirty.0 = true;
    }
}

pub(crate) fn authoring_review_view_due(
    dirty: Res<AuthoringReviewViewDirty>,
    target_index_dirty: Res<AuthoringReviewTargetIndexDirty>,
    selected: Res<SelectedEntities>,
    local_avatar: Res<TheLocalEmbodiment>,
    viewport: Option<Res<SceneViewport>>,
    targets: ReviewTargetQueries,
    diagnostics: Res<RuntimeDiagnostics>,
    faults: Res<RuntimeFaults>,
    mut observed: Local<AuthoringReviewResourceSnapshot>,
) -> bool {
    // Several diagnostic producers hold `ResMut` and may republish identical
    // facts on a cadence. Compare semantic content so those no-op writes do not
    // keep this presentation view awake.
    let diagnostics_changed =
        observed.diagnostics.as_deref() != Some(diagnostics.findings.as_slice());
    if diagnostics_changed {
        observed.diagnostics = Some(diagnostics.findings.clone());
    }
    let fault_changed = match (observed.fault.as_ref(), faults.first.as_ref()) {
        (None, _) => true,
        (Some(None), None) => false,
        (Some(Some((kind, subject, detail))), Some(fault)) => {
            *kind != fault.kind || subject != &fault.subject || detail != &fault.detail
        }
        (Some(Some(_)), None) | (Some(None), Some(_)) => true,
    };
    if fault_changed {
        observed.fault = Some(
            faults
                .first
                .as_ref()
                .map(|fault| (fault.kind, fault.subject.clone(), fault.detail.clone())),
        );
    }

    let selected_entity = selected.primary();
    let selected_changed = observed.selected != Some(selected_entity);
    if selected_changed {
        observed.selected = Some(selected_entity);
    }

    let controlled = local_avatar
        .0
        .and_then(|avatar| targets.links.get(avatar).ok().map(|link| link.target));
    let controlled_changed = observed.controlled != Some(controlled);
    if controlled_changed {
        observed.controlled = Some(controlled);
    }

    // SceneViewport is mutably borrowed by camera reconciliation every frame.
    // Compare only the camera facts this view displays, including a followed
    // target that may change in place on the camera component.
    let camera = viewport
        .as_deref()
        .and_then(|viewport| viewport.active_camera)
        .filter(|camera| targets.scene_cameras.get(*camera).is_ok())
        .map(|camera| target_for_camera(camera, &targets.spring, &targets.orbit))
        .unwrap_or((None, "not bound"));
    let camera_changed = observed.camera != Some(camera);
    if camera_changed {
        observed.camera = Some(camera);
    }

    dirty.0
        || target_index_dirty.0
        || selected_changed
        || controlled_changed
        || camera_changed
        || diagnostics_changed
        || fault_changed
}

impl lunco_core::SceneResource for AuthoringReviewTargetIndexDirty {}
impl lunco_core::SceneResource for AuthoringReviewViewDirty {}

pub(crate) fn install_view_model_tracking(app: &mut App) {
    use lunco_core::AppSceneExt;
    app.init_scene_resource::<AuthoringReviewTargetIndexDirty>()
        .init_scene_resource::<AuthoringReviewViewDirty>()
        .add_observer(mark_target_index_dirty_on_insert::<UsdPrimPath>)
        .add_observer(mark_target_index_dirty_on_remove::<UsdPrimPath>)
        .add_observer(mark_target_index_dirty_on_insert::<GlobalEntityId>)
        .add_observer(mark_target_index_dirty_on_remove::<GlobalEntityId>)
        .add_observer(mark_authoring_review_view_dirty_on_insert::<Name>)
        .add_observer(mark_authoring_review_view_dirty_on_remove::<Name>)
        .add_observer(mark_authoring_review_view_dirty_on_insert::<lunco_core::markers::Callsign>)
        .add_observer(mark_authoring_review_view_dirty_on_remove::<lunco_core::markers::Callsign>)
        .add_observer(mark_authoring_review_view_dirty_on_insert::<CatalogEntryId>)
        .add_observer(mark_authoring_review_view_dirty_on_remove::<CatalogEntryId>)
        .add_observer(mark_authoring_review_view_dirty_on_insert::<ControlLink>)
        .add_observer(mark_authoring_review_view_dirty_on_remove::<ControlLink>)
        .add_observer(mark_authoring_review_view_dirty_on_insert::<SpringArmCamera>)
        .add_observer(mark_authoring_review_view_dirty_on_remove::<SpringArmCamera>)
        .add_observer(mark_authoring_review_view_dirty_on_insert::<OrbitCamera>)
        .add_observer(mark_authoring_review_view_dirty_on_remove::<OrbitCamera>)
        .add_observer(mark_authoring_review_view_dirty_on_insert::<SceneCamera>)
        .add_observer(mark_authoring_review_view_dirty_on_remove::<SceneCamera>);
}

fn index_target_ids_by_path<'a>(
    entities: impl IntoIterator<Item = (&'a str, Option<u64>)>,
) -> HashMap<&'a str, Option<u64>> {
    let mut index: HashMap<&'a str, Option<u64>> = HashMap::new();
    for (path, target_id) in entities {
        index
            .entry(path)
            .and_modify(|existing| *existing = None)
            .or_insert(target_id);
    }
    index
}

fn label(
    entity: Entity,
    q_name: &Query<&Name>,
    q_callsign: &Query<&lunco_core::markers::Callsign>,
    q_catalog_id: &Query<&CatalogEntryId>,
    q_gid: &Query<&GlobalEntityId>,
) -> String {
    let value = entity_display_name(
        q_name.get(entity).ok(),
        q_callsign.get(entity).ok(),
        q_catalog_id.get(entity).ok(),
    );
    if value.is_empty() {
        q_gid
            .get(entity)
            .map(|id| format!("entity #{}", id.get()))
            .unwrap_or_else(|_| format!("{:?}", entity))
    } else {
        value
    }
}

fn path(entity: Entity, q_paths: &Query<&UsdPrimPath>) -> Option<String> {
    q_paths.get(entity).ok().map(|path| path.path.clone())
}

fn target_for_camera(
    camera: Entity,
    q_spring: &Query<&SpringArmCamera>,
    q_orbit: &Query<&OrbitCamera>,
) -> (Option<Entity>, &'static str) {
    if let Ok(follow) = q_spring.get(camera) {
        return (Some(follow.target), "follow");
    }
    if let Ok(orbit) = q_orbit.get(camera) {
        return (Some(orbit.target), "orbit");
    }
    (None, "free flight")
}

#[derive(SystemParam)]
pub(crate) struct AuthoringReviewQueries<'w, 's> {
    avatar: Query<'w, 's, (), (With<Embodiment>, With<LocalEmbodiment>)>,
    links: Query<'w, 's, &'static ControlLink>,
    spring: Query<'w, 's, &'static SpringArmCamera>,
    orbit: Query<'w, 's, &'static OrbitCamera>,
    paths: Query<'w, 's, &'static UsdPrimPath>,
    entities: Query<
        'w,
        's,
        (
            Entity,
            &'static UsdPrimPath,
            Option<&'static GlobalEntityId>,
        ),
    >,
    scene_cameras: Query<'w, 's, (), With<SceneCamera>>,
    names: Query<'w, 's, &'static Name>,
    callsigns: Query<'w, 's, &'static lunco_core::markers::Callsign>,
    catalog_ids: Query<'w, 's, &'static CatalogEntryId>,
    gids: Query<'w, 's, &'static GlobalEntityId>,
}

/// Produce the compact evidence model. The live target chain is O(1); the
/// path-to-entity lookup only scans projected USD paths while a diagnostic
/// resource is changing, and is reused by the panel for one-click selection.
pub(crate) fn populate_authoring_review_view(
    mut view: ResMut<AuthoringReviewView>,
    selected: Res<SelectedEntities>,
    local_avatar: Res<TheLocalEmbodiment>,
    viewport: Option<Res<SceneViewport>>,
    diagnostics: Res<RuntimeDiagnostics>,
    faults: Res<RuntimeFaults>,
    mut target_index_dirty: ResMut<AuthoringReviewTargetIndexDirty>,
    mut view_dirty: ResMut<AuthoringReviewViewDirty>,
    q: AuthoringReviewQueries,
) {
    view_dirty.0 = false;
    let selected_entity = selected.primary();
    view.selected = selected_entity;
    view.selected_label = selected_entity
        .map(|entity| label(entity, &q.names, &q.callsigns, &q.catalog_ids, &q.gids))
        .unwrap_or_default();
    view.selected_path = selected_entity.and_then(|entity| path(entity, &q.paths));

    let controlled = local_avatar
        .0
        .filter(|avatar| q.avatar.get(*avatar).is_ok())
        .and_then(|avatar| q.links.get(avatar).ok().map(|link| link.target));
    view.controlled = controlled;
    view.controlled_label = controlled
        .map(|entity| label(entity, &q.names, &q.callsigns, &q.catalog_ids, &q.gids))
        .unwrap_or_else(|| "free flight".into());
    view.controlled_path = controlled.and_then(|entity| path(entity, &q.paths));

    let camera = viewport.as_deref().and_then(|state| state.active_camera);
    if let Some(camera) = camera.filter(|entity| q.scene_cameras.get(*entity).is_ok()) {
        let (target, mode) = target_for_camera(camera, &q.spring, &q.orbit);
        view.camera_target = target;
        view.camera_mode = mode.into();
        view.camera_target_label = target
            .map(|entity| label(entity, &q.names, &q.callsigns, &q.catalog_ids, &q.gids))
            .unwrap_or_else(|| "none".into());
        view.camera_target_path = target.and_then(|entity| path(entity, &q.paths));
    } else {
        view.camera_target = None;
        view.camera_mode = "not bound".into();
        view.camera_target_label.clear();
        view.camera_target_path = None;
    }

    if diagnostics.is_changed() || target_index_dirty.0 {
        target_index_dirty.0 = false;
        let target_ids_by_path = index_target_ids_by_path(
            q.entities
                .iter()
                .map(|(_, path, id)| (path.path.as_str(), id.map(GlobalEntityId::get))),
        );
        view.findings = diagnostics
            .findings
            .iter()
            .map(|finding| {
                let target_id = target_ids_by_path
                    .get(finding.subject.as_str())
                    .copied()
                    .flatten();
                AuthoringReviewFinding {
                    code: finding.code.clone(),
                    severity: finding.severity.as_str().into(),
                    producer: finding.producer.clone(),
                    subject: finding.subject.clone(),
                    message: finding.message.clone(),
                    target_id,
                }
            })
            .collect();
    }

    view.fault = faults.first.as_ref().map(|fault| {
        (
            fault.kind.into(),
            fault.subject.clone(),
            fault.detail.clone(),
        )
    });
}

/// Panel id, exposure namespace and form id.
const REVIEW: &str = "authoring_review";

fn review_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(REVIEW)))
}

/// Show the evidence as property rows in the `authoring_review` namespace.
fn publish_authoring_review(world: &mut World) {
    let view = world.resource::<AuthoringReviewView>().clone();
    let subject = view
        .selected
        .map_or("none".to_owned(), |entity| entity.to_bits().to_string());
    publish_property_panel(world, REVIEW, subject, |rows, ctx| {
        if rows.section("targets", "Active target chain", true) {
            target_rows(rows, &view);
        }
        if rows.section("layers", "Inspection layers", true) {
            layer_rows(rows, ctx, view.selected);
        }
        let title = format!("Runtime diagnostics ({})", view.findings.len());
        if rows.section("diagnostics", &title, true) {
            finding_rows(rows, &view);
        }
    });
}

fn target_rows(rows: &mut Rows, view: &AuthoringReviewView) {
    let mut target = |name: &str, title: &str, label: &str, path: &Option<String>| {
        rows.hint(path.as_deref().unwrap_or_default())
            .value(name, title, label);
    };
    let selected = if view.selected.is_some() {
        view.selected_label.as_str()
    } else {
        "nothing"
    };
    target("selected", "Selected", selected, &view.selected_path);
    target(
        "controlled",
        "Controlled",
        &view.controlled_label,
        &view.controlled_path,
    );
    let camera = if view.camera_target.is_some() {
        format!("{} → {}", view.camera_mode, view.camera_target_label)
    } else {
        view.camera_mode.clone()
    };
    target("camera", "Camera", &camera, &view.camera_target_path);
    rows.note("Selecting something neither controls it nor points the camera at it.");
}

fn layer_rows(rows: &mut Rows, ctx: &PanelCtx, selected: Option<Entity>) {
    let Some(store) = ctx.resource::<DiagnosticVisualStore>() else {
        return;
    };
    for (kind, label) in [
        (DiagnosticVisualKind::Joints, "Joints"),
        (DiagnosticVisualKind::PhysicsFrames, "Physics frames"),
        (DiagnosticVisualKind::PhysicsMass, "Mass and inertia"),
        (DiagnosticVisualKind::PhysicsForces, "Forces"),
        (DiagnosticVisualKind::WheelForces, "Wheel forces"),
    ] {
        let layer = kind.as_str();
        rows.flag(layer, label, store.builtin_enabled(kind), move |ctx, on| {
            ctx.trigger(SetDiagnosticLayers {
                enabled: on,
                layers: vec![layer.to_owned()],
            });
        });
    }
    let Some(target) = selected else {
        rows.note("Select a body in the scene to see its collision geometry.");
        return;
    };
    let kind = DiagnosticVisualKind::Collider;
    let lease = store.targeted_lease(target, kind);
    rows.flag(
        kind.as_str(),
        "Collision geometry",
        store.targeted_enabled(target, kind),
        move |ctx, on| match (on, lease) {
            (true, _) => ctx.trigger(AcquireDiagnosticVisual {
                target,
                kind: DiagnosticVisualKind::Collider.as_str().into(),
                policy: "default".into(),
            }),
            (false, Some(lease)) => ctx.trigger(ReleaseDiagnosticVisual { lease }),
            (false, None) => {}
        },
    );
}

fn finding_rows(rows: &mut Rows, view: &AuthoringReviewView) {
    if let Some((kind, subject, detail)) = &view.fault {
        rows.problem(format!("Fault: {kind}, {subject}. {detail}"));
    }
    if view.findings.is_empty() {
        rows.note("No active runtime diagnostics");
    }
    for (index, finding) in view.findings.iter().enumerate() {
        rows.heading(format!("{}: {}", finding.severity, finding.code));
        if finding.severity == "error" {
            rows.problem(&finding.message);
        } else {
            rows.note(&finding.message);
        }
        rows.value(
            &format!("producer-{index}"),
            "Reported by",
            &finding.producer,
        );
        if !finding.subject.is_empty() {
            rows.value(&format!("subject-{index}"), "Subject", &finding.subject);
        }
        if let Some(entity_id) = finding.target_id {
            rows.action(&format!("select-{index}"), "Select subject", move |ctx| {
                ctx.trigger(lunco_scene_commands::commands::SelectEntities {
                    entity_ids: vec![entity_id],
                    intent: lunco_scene_selection::SelectionIntent::Replace,
                    gizmo: true,
                });
            });
        }
    }
}

pub(super) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    app.init_scene_resource::<AuthoringReviewView>();
    install_view_model_tracking(app);
    app.add_systems(
        Update,
        (
            // The gate ignores repeated writes that leave the facts unchanged.
            populate_authoring_review_view.run_if(authoring_review_view_due),
            publish_authoring_review
                .run_if(review_visible)
                .run_if(super::publication_due()),
        )
            .chain()
            .in_set(lunco_workbench_core::view_model::ViewModelSet)
            .after(lunco_workbench_core::WorkbenchSnapshotPublishSet),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource, Default)]
    struct ViewModelRuns(u32);

    fn republish_empty_diagnostics(mut diagnostics: ResMut<RuntimeDiagnostics>) {
        diagnostics.replace_producer("stable", std::iter::empty());
    }

    fn touch_scene_viewport(mut viewport: ResMut<SceneViewport>) {
        let active_camera = viewport.active_camera;
        viewport.active_camera = active_camera;
    }

    fn record_view_model_run(
        mut runs: ResMut<ViewModelRuns>,
        mut dirty: ResMut<AuthoringReviewViewDirty>,
        mut target_index_dirty: ResMut<AuthoringReviewTargetIndexDirty>,
    ) {
        runs.0 += 1;
        dirty.0 = false;
        target_index_dirty.0 = false;
    }

    #[test]
    fn authoring_review_view_gate_sleeps_until_an_owner_or_identity_changes() {
        let mut app = App::new();
        app.init_resource::<SelectedEntities>()
            .init_resource::<TheLocalEmbodiment>()
            .init_resource::<SceneViewport>()
            .init_resource::<RuntimeDiagnostics>()
            .init_resource::<RuntimeFaults>()
            .init_resource::<ViewModelRuns>();
        install_view_model_tracking(&mut app);
        app.add_systems(
            Update,
            (
                republish_empty_diagnostics,
                touch_scene_viewport,
                record_view_model_run.run_if(authoring_review_view_due),
            )
                .chain(),
        );

        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 1);
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 1);

        let selected = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<SelectedEntities>()
            .entities
            .push(selected);
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 2);

        app.world_mut()
            .entity_mut(selected)
            .insert(Name::new("renamed target"));
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 3);

        app.world_mut()
            .spawn(Name::new("unrelated streamed entity"));
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 3);

        app.world_mut()
            .resource_mut::<RuntimeDiagnostics>()
            .replace_producer(
                "test",
                [RuntimeDiagnostic {
                    code: "test-finding".into(),
                    severity: lunco_core::DiagnosticSeverity::Warning,
                    producer: "test".into(),
                    subject: "/Target".into(),
                    message: "changed".into(),
                }],
            );
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 4);
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 4);

        app.world_mut().resource_mut::<RuntimeFaults>().raise(
            "test-fault",
            Some(selected),
            "/Target",
            "changed",
        );
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 5);
    }

    #[test]
    fn authoring_review_view_gate_tracks_camera_target_not_camera_or_viewport_writes() {
        let mut app = App::new();
        app.init_resource::<SelectedEntities>()
            .init_resource::<TheLocalEmbodiment>()
            .init_resource::<SceneViewport>()
            .init_resource::<RuntimeDiagnostics>()
            .init_resource::<RuntimeFaults>()
            .init_resource::<ViewModelRuns>();
        install_view_model_tracking(&mut app);
        app.add_systems(
            Update,
            (
                touch_scene_viewport,
                record_view_model_run.run_if(authoring_review_view_due),
            )
                .chain(),
        );

        let first_target = app.world_mut().spawn_empty().id();
        let next_target = app.world_mut().spawn_empty().id();
        let camera = app
            .world_mut()
            .spawn((
                SceneCamera::default(),
                SpringArmCamera {
                    target: first_target,
                    distance: 20.0,
                    yaw: 0.0,
                    pitch: 0.0,
                    damping: None,
                    vertical_offset: 0.0,
                    track_heading: false,
                    attitude: Default::default(),
                    zoom_range_m: lunco_camera_core::DEFAULT_FOLLOW_ZOOM_RANGE_M,
                },
            ))
            .id();
        app.world_mut()
            .resource_mut::<SceneViewport>()
            .active_camera = Some(camera);

        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 1);
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 1);

        app.world_mut()
            .get_mut::<SpringArmCamera>(camera)
            .unwrap()
            .yaw = 0.5;
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 1);

        app.world_mut()
            .get_mut::<SpringArmCamera>(camera)
            .unwrap()
            .target = next_target;
        app.update();
        assert_eq!(app.world().resource::<ViewModelRuns>().0, 2);
    }

    #[test]
    fn diagnostic_targets_use_one_path_index_and_leave_duplicate_instances_ambiguous() {
        let index = index_target_ids_by_path([
            ("/Scene/Unique", Some(12)),
            ("/Scene/Pending", None),
            ("/Scene/Repeated", Some(34)),
            ("/Scene/Repeated", Some(56)),
        ]);

        assert_eq!(index.get("/Scene/Unique"), Some(&Some(12)));
        assert_eq!(index.get("/Scene/Pending"), Some(&None));
        assert_eq!(index.get("/Scene/Repeated"), Some(&None));
        assert_eq!(index.get("/Scene/Missing"), None);
    }
}
