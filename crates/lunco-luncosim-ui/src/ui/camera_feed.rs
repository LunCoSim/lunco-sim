//! The camera views of a scene: which perspective shows each, whether it is
//! switched on, and their place in the saved workspace. Their windows are in
//! `camera_views`.
use bevy::ecs::message::{MessageCursor, Messages};
use bevy::prelude::*;
use bevy_egui::egui;
use lunco_capture::camera_feed::{
    CameraFeeds, CreateCameraFeed, MAX_CAMERA_FEEDS, RemoveCameraFeed, SetCameraFeed,
    SetCameraFeedResolution,
};
use lunco_command_contracts::{Ack, OpId, Reject};
use lunco_core::{Command, MarkClientLocalExt, on_command, register_commands};
use lunco_core::{GlobalEntityId, SceneResource};
use lunco_ui::RuntimeUiSurface;
use lunco_workbench_core::scene::CurrentScenePath;
use lunco_workbench_core::{PerspectiveId, WorkbenchSnapshot, scene_window_perspective};
use lunco_workbench_state::{
    RuntimeSurfaceLayout, RuntimeSurfaceLayouts, WorkspaceCameraViewState,
    WorkspaceGraphSignalState, WorkspaceGraphViewState, WorkspaceRuntimeViewSnapshot,
    WorkspaceStateViewProvider,
};
use std::collections::{BTreeMap, BTreeSet};

use super::camera_views;

/// Open the image controls of one camera view, or of one scene camera. With
/// neither, they follow the selected main camera.
#[Command(default, window)]
pub struct ShowCameraImageSettings {
    pub source: Option<GlobalEntityId>,
    pub feed: Option<u64>,
}
/// Close the image controls.
#[Command(default, window)]
pub struct CloseCameraImageSettings {}
/// Where the camera view windows, the image controls and the open list of the
/// main camera selector are on screen.
#[Command(default, window)]
pub struct InspectCameraHudWindows {}
/// Open a camera view in the perspective in view. Choose its camera in the
/// view, or with SetCameraFeed.
#[Command(default, window)]
pub struct AddCameraView {}

/// Choose the one perspective that shows a camera view's window. A view with no
/// choice belongs to the View perspective.
#[Command(default, window)]
pub struct SetCameraHudPerspective {
    pub feed: u64,
    pub perspective: String,
}

#[on_command(SetCameraHudPerspective)]
fn set_camera_hud_perspective(
    trigger: On<SetCameraHudPerspective>,
    feeds: Res<CameraFeeds>,
    layout: Res<WorkbenchSnapshot>,
    mut state: ResMut<CameraFeedUiState>,
) -> Result<Ack, Reject> {
    if !feeds.instances.contains_key(&cmd.feed) {
        return Err(Reject::InvalidOp("unknown camera view".into()));
    }
    let perspective = layout
        .registered_perspective(&cmd.perspective)
        .map_err(Reject::InvalidOp)?;
    state.perspectives.insert(cmd.feed, perspective);
    state.bump_revision();
    Ok(Ack::new(OpId::new()))
}

#[on_command(AddCameraView)]
fn add_camera_view(
    _: On<AddCameraView>,
    feeds: Res<CameraFeeds>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    if feeds.instances.len() >= MAX_CAMERA_FEEDS {
        return Err(Reject::InvalidOp(format!(
            "all {MAX_CAMERA_FEEDS} camera views are open; close one first"
        )));
    }
    commands.queue(|world: &mut World| {
        let Some(id) = create_camera_feed(world) else {
            return;
        };
        let Some(perspective) = world
            .get_resource::<WorkbenchSnapshot>()
            .and_then(WorkbenchSnapshot::active_perspective)
        else {
            return;
        };
        let mut state = world.resource_mut::<CameraFeedUiState>();
        state.perspectives.insert(id, perspective);
        state.bump_revision();
    });
    Ok(Ack::new(OpId::new()))
}

/// Create one feed and return its identity, or `None` when the owner rejects it.
fn create_camera_feed(world: &mut World) -> Option<u64> {
    let before: BTreeSet<u64> = world
        .resource::<CameraFeeds>()
        .instances
        .keys()
        .copied()
        .collect();
    world.trigger(CreateCameraFeed {});
    world
        .resource::<CameraFeeds>()
        .instances
        .keys()
        .find(|id| !before.contains(id))
        .copied()
}

#[on_command(InspectCameraHudWindows)]
fn inspect_camera_hud_windows(
    _: On<InspectCameraHudWindows>,
    feeds: Res<CameraFeeds>,
    state: Res<CameraFeedUiState>,
    surfaces: Query<(&RuntimeUiSurface, &Visibility)>,
    anchors: Res<lunco_workbench_core::presentation::HelpAnchors>,
) -> Result<Ack, String> {
    let rect = |surface: &str| {
        surfaces
            .iter()
            .find(|(root, shown)| root.id() == surface && **shown == Visibility::Visible)
            .and_then(|(root, _)| root.placed_rect())
            .map(|r| [r.min.x, r.min.y, r.width(), r.height()])
    };
    let views: Vec<_> = feeds
        .instances
        .keys()
        .map(|id| {
            lunco_api_core::api_value!({
                "feed": *id,
                "enabled": state.visibility_overrides.get(id).copied().unwrap_or(true),
                "perspective": state.perspective_of(*id),
                "rect": rect(&camera_views::surface(*id)),
            })
        })
        .collect();
    Ok(Ack::with_data(
        OpId::new(),
        lunco_api_core::api_value!({
            "views": views,
            "image_controls": rect(camera_views::CONTROLS),
            "selector_popup": anchors
                .get("hud.runtime.dropdown.camera-status::camera-selection")
                .map(|r| [r.min.x, r.min.y, r.width(), r.height()]),
        }),
    ))
}

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    app.mark_client_local::<ShowCameraImageSettings>();
    app.mark_client_local::<CloseCameraImageSettings>();
    app.mark_client_local::<InspectCameraHudWindows>();
    app.mark_client_local::<SetCameraHudPerspective>();
    app.mark_client_local::<AddCameraView>();
    app.init_resource::<PendingRuntimeViewRestore>()
        .init_resource::<SignalDescriptorRestoreCursor>()
        .add_systems(Update, restore_pending_runtime_views)
        .add_observer(set_camera_hud_visibility)
        .add_observer(set_all_camera_hud_visibility)
        .add_observer(request_camera_view_restore_on_identity)
        .add_observer(request_camera_view_restore_on_projection)
        .add_observer(reset_runtime_view_restore_after_transition)
        .add_observer(clear_runtime_view_restore_on_twin_closed);
    lunco_workbench_state::install_workspace_state_view_provider(app, RuntimeViewStateProvider);
}

fn clear_runtime_view_restore_on_twin_closed(
    trigger: On<lunco_workspace::TwinClosed>,
    mut pending: ResMut<PendingRuntimeViewRestore>,
) {
    if trigger.event().was_active {
        pending.0 = None;
    }
}

fn reset_runtime_view_restore_after_transition(
    _: On<lunco_core::SceneTransitionCompleted>,
    mut pending: ResMut<PendingRuntimeViewRestore>,
) {
    if let Some(pending) = pending.0.as_mut() {
        pending.progress_scene_path = None;
        pending.cameras_restored = false;
        pending.camera_retry_requested = true;
        pending.graphs_restored.clear();
        pending.graph_retry_requested = true;
    }
}

fn request_camera_view_restore(pending: &mut PendingRuntimeViews) {
    if !pending.cameras_restored {
        pending.camera_retry_requested = true;
    }
}

fn request_camera_view_restore_on_identity(
    _: On<Insert<GlobalEntityId>>,
    mut pending: ResMut<PendingRuntimeViewRestore>,
) {
    if let Some(pending) = pending.0.as_mut() {
        request_camera_view_restore(pending);
    }
}

fn request_camera_view_restore_on_projection(
    _: On<Insert<Projection>>,
    mut pending: ResMut<PendingRuntimeViewRestore>,
) {
    if let Some(pending) = pending.0.as_mut() {
        request_camera_view_restore(pending);
    }
}

#[derive(Resource, Default)]
struct SignalDescriptorRestoreCursor(MessageCursor<lunco_viz::SignalDescriptorsChanged>);

fn signal_descriptors_changed(world: &mut World) -> bool {
    world.resource_scope(|world, mut cursor: Mut<SignalDescriptorRestoreCursor>| {
        world
            .get_resource::<Messages<lunco_viz::SignalDescriptorsChanged>>()
            .is_some_and(|messages| cursor.0.read(messages).next().is_some())
    })
}

fn restore_pending_runtime_views(world: &mut World) {
    let signal_descriptors_changed = signal_descriptors_changed(world);
    let Some(mut pending) = world.resource_mut::<PendingRuntimeViewRestore>().0.take() else {
        return;
    };
    let mut retry_cameras = pending.take_camera_retry();
    let mut retry_graphs = pending.take_graph_retry(signal_descriptors_changed);
    if world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .is_some_and(|scene| scene.active().is_some() || scene.has_admitted())
    {
        world.resource_mut::<PendingRuntimeViewRestore>().0 = Some(pending);
        return;
    }
    let current_path = world
        .get_resource::<CurrentScenePath>()
        .map(|path| path.0.as_str())
        .unwrap_or_default();
    let Some(snapshot) = pending
        .snapshots
        .iter()
        .find(|snapshot| snapshot.scene_path == current_path)
    else {
        pending.progress_scene_path = None;
        pending.cameras_restored = false;
        pending.camera_retry_requested = false;
        pending.graphs_restored.clear();
        pending.graph_retry_requested = false;
        world.resource_mut::<PendingRuntimeViewRestore>().0 = Some(pending);
        return;
    };
    // Until its preparation ends, a mounted scene is still projecting the
    // prims the saved views name, so a missing one is not yet unavailable.
    let prepared = world
        .get_resource::<lunco_core::SceneMountState>()
        .is_some_and(|mount| mount.active_root().is_some())
        && !world
            .get_resource::<lunco_readiness::SceneLoading>()
            .is_some_and(|loading| loading.loading);
    if !prepared {
        pending.camera_retry_requested = true;
        pending.graph_retry_requested = true;
        world.resource_mut::<PendingRuntimeViewRestore>().0 = Some(pending);
        return;
    }

    if pending.progress_scene_path.as_deref() != Some(current_path) {
        pending.progress_scene_path = Some(current_path.to_owned());
        pending.cameras_restored = false;
        retry_cameras = true;
        pending.graphs_restored.clear();
        retry_graphs = true;
    }

    if retry_cameras && !pending.cameras_restored {
        match camera_view_sources_readiness(world, &snapshot.camera_views) {
            CameraViewSourcesReadiness::Ready => {
                restore_camera_views(world, &snapshot.camera_views);
                pending.cameras_restored = true;
            }
            CameraViewSourcesReadiness::Waiting => {}
            CameraViewSourcesReadiness::Invalid(reason) => {
                warn!(
                    "[workspace-view-state] camera views cannot be restored: {reason}; leaving those views closed"
                );
                pending.cameras_restored = true;
            }
        }
    }

    if retry_graphs {
        for view in &snapshot.graph_views {
            if pending.graphs_restored.contains(&view.id) {
                continue;
            }
            match graph_view_sources_readiness(world, view) {
                GraphViewSourcesReadiness::Ready => {
                    restore_graph_view(world, view);
                    pending.graphs_restored.insert(view.id);
                }
                GraphViewSourcesReadiness::Waiting => {}
                GraphViewSourcesReadiness::Invalid(reason) => {
                    warn!(
                        "[workspace-view-state] graph view {} cannot be restored: {}; leaving that view closed",
                        view.id, reason
                    );
                    pending.graphs_restored.insert(view.id);
                }
            }
        }
    }

    world.resource_mut::<PendingRuntimeViewRestore>().0 = Some(pending);
}

/// The perspective a saved window belongs to. A window whose perspective is no
/// longer registered would never be shown, so it returns to View.
fn saved_perspective(world: &World, saved: Option<&str>) -> Option<PerspectiveId> {
    world
        .resource::<WorkbenchSnapshot>()
        .registered_perspective(saved?)
        .map_err(|error| warn!("[workspace-view-state] {error}; showing that window in View"))
        .ok()
}

/// Take the saved view's place among the feeds the scene opened itself: an
/// unclaimed feed that already shows the saved camera is that view.
fn claim_open_feed(
    feeds: &CameraFeeds,
    open: &mut BTreeSet<u64>,
    source: Option<GlobalEntityId>,
) -> Option<u64> {
    let id = open.iter().copied().find(|id| {
        feeds
            .instances
            .get(id)
            .is_some_and(|feed| feed.source == source)
    })?;
    open.remove(&id);
    Some(id)
}

fn restore_camera_views(world: &mut World, views: &[WorkspaceCameraViewState]) {
    let mut open: BTreeSet<u64> = world
        .resource::<CameraFeeds>()
        .instances
        .keys()
        .copied()
        .collect();
    for view in views {
        let source = view.source.map(GlobalEntityId::from_raw);
        if source.is_some_and(|source| {
            !world
                .get_resource::<lunco_api::registry::ApiEntityRegistry>()
                .is_some_and(|registry| registry.resolve(&source).is_some())
        }) {
            warn!(
                "[workspace-view-state] camera view {} references an unavailable camera {}; leaving that view closed",
                view.id,
                source.map_or(0, |source| source.get())
            );
            continue;
        }
        let claimed = claim_open_feed(world.resource::<CameraFeeds>(), &mut open, source);
        let Some(id) = claimed.or_else(|| create_camera_feed(world)) else {
            warn!(
                "[workspace-view-state] camera feed capacity prevented restoring view {}",
                view.id
            );
            continue;
        };
        if let Some(perspective) = saved_perspective(world, view.perspective.as_deref()) {
            world
                .resource_mut::<CameraFeedUiState>()
                .perspectives
                .insert(id, perspective);
        }
        world.trigger(SetCameraFeed {
            feed: Some(id),
            source,
            label: view.label.clone(),
            width: None,
            height: None,
            minimum_scene_items: None,
        });
        if let Some(source) = source {
            if world
                .resource::<CameraFeeds>()
                .instances
                .get(&id)
                .is_none_or(|feed| feed.source != Some(source))
            {
                world.trigger(RemoveCameraFeed { feed: id });
                warn!(
                    "[workspace-view-state] camera view {} could not bind to camera {}",
                    view.id,
                    source.get()
                );
                continue;
            }
        }
        world.trigger(SetCameraFeedResolution {
            feed: id,
            match_window: view.match_window,
            width: Some(view.width),
            height: Some(view.height),
        });
        if let Some([left, top]) = view.position {
            let size = view.size.unwrap_or(camera_views::DEFAULT_SIZE);
            let layout = RuntimeSurfaceLayout {
                left,
                top,
                size: Some(size),
            };
            let [min_width, min_height] = camera_views::MIN_SIZE;
            if !layout.is_finite() || size[0] < min_width || size[1] < min_height {
                warn!(
                    "[workspace-view-state] camera view {} has invalid saved window geometry; using the default layout",
                    view.id
                );
                continue;
            }
            world
                .resource_mut::<RuntimeSurfaceLayouts>()
                .set(camera_views::surface(id), layout);
        }
    }
}

enum GraphViewSourcesReadiness {
    Ready,
    Waiting,
    Invalid(String),
}

enum CameraViewSourcesReadiness {
    Ready,
    Waiting,
    Invalid(String),
}

fn runtime_view_restore_pending(world: &World, scene_path: &str) -> bool {
    let Some(pending) = world
        .get_resource::<PendingRuntimeViewRestore>()
        .and_then(|pending| pending.0.as_ref())
    else {
        return false;
    };
    let Some(snapshot) = pending
        .snapshots
        .iter()
        .find(|snapshot| snapshot.scene_path == scene_path)
    else {
        return false;
    };
    !pending.cameras_restored
        || snapshot
            .graph_views
            .iter()
            .any(|view| !pending.graphs_restored.contains(&view.id))
}

fn camera_view_sources_readiness(
    world: &World,
    views: &[WorkspaceCameraViewState],
) -> CameraViewSourcesReadiness {
    if views.is_empty() {
        return CameraViewSourcesReadiness::Ready;
    }
    let Some(entities) = world.get_resource::<lunco_api::registry::ApiEntityRegistry>() else {
        return CameraViewSourcesReadiness::Waiting;
    };
    let scene_committed = world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .is_some_and(|scene| {
            scene.active().is_none()
                && !scene.has_admitted()
                && scene.completed_generation().is_some()
        });
    for view in views {
        let Some(source) = view.source.map(GlobalEntityId::from_raw) else {
            continue;
        };
        let Some(entity) = entities.resolve(&source) else {
            return if scene_committed {
                CameraViewSourcesReadiness::Invalid(format!(
                    "camera source {} is unavailable",
                    source.get()
                ))
            } else {
                CameraViewSourcesReadiness::Waiting
            };
        };
        if world.get::<Projection>(entity).is_none() {
            return if scene_committed {
                CameraViewSourcesReadiness::Invalid(format!(
                    "source {} has no camera projection",
                    source.get()
                ))
            } else {
                CameraViewSourcesReadiness::Waiting
            };
        }
    }
    CameraViewSourcesReadiness::Ready
}

fn graph_view_sources_readiness(
    world: &World,
    view: &WorkspaceGraphViewState,
) -> GraphViewSourcesReadiness {
    let Some(entities) = world.get_resource::<lunco_api::registry::ApiEntityRegistry>() else {
        return GraphViewSourcesReadiness::Waiting;
    };
    let Some(signals) = world.get_resource::<lunco_viz::SignalRegistry>() else {
        return GraphViewSourcesReadiness::Waiting;
    };
    for signal in &view.signals {
        let target = GlobalEntityId::from_raw(signal.target);
        let Some(entity) = entities.resolve(&target) else {
            return GraphViewSourcesReadiness::Invalid(format!(
                "owner {} is unavailable",
                target.get()
            ));
        };
        let source = lunco_viz::SignalRef::new(entity, signal.signal.clone());
        match signals.signal_type(&source) {
            None => return GraphViewSourcesReadiness::Waiting,
            // A restarting model's channels publish nothing until its solver
            // is ready.
            Some(lunco_viz::SignalType::Scalar)
                if signals.is_active(&source) && signals.has_scalar_history(&source) => {}
            Some(lunco_viz::SignalType::Scalar) => {
                return GraphViewSourcesReadiness::Waiting;
            }
            Some(_) => {
                return GraphViewSourcesReadiness::Invalid(format!(
                    "channel `{}` is not scalar",
                    signal.signal
                ));
            }
        }
    }
    GraphViewSourcesReadiness::Ready
}

fn restore_graph_view(world: &mut World, view: &WorkspaceGraphViewState) {
    let before = lunco_viz::graph_hud_workspace_ids(world)
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    world.trigger(lunco_viz::CreateGraphHud { here: false });
    let Some(id) = lunco_viz::graph_hud_workspace_ids(world)
        .into_iter()
        .find(|id| !before.contains(id))
    else {
        warn!(
            "[workspace-view-state] graph HUD capacity prevented restoring view {}",
            view.id
        );
        return;
    };
    world.trigger(lunco_viz::SetGraphHud {
        hud: Some(id),
        visible: Some(view.visible),
        signals: Some(
            view.signals
                .iter()
                .map(|signal| lunco_viz::SignalGridEntry {
                    target_gid: GlobalEntityId::from_raw(signal.target),
                    signal: signal.signal.clone(),
                    caption: signal.caption.clone(),
                    units: Vec::new(),
                })
                .collect(),
        ),
        choices: None,
        perspective: saved_perspective(world, view.perspective.as_deref())
            .map(|perspective| perspective.as_str().to_owned()),
        columns: (!view.signals.is_empty()).then_some(view.columns),
        width: Some(view.width),
        height: Some(view.height),
        x: view.position.map(|position| position[0]),
        y: view.position.map(|position| position[1]),
    });
}
#[on_command(ShowCameraImageSettings)]
fn show_image_settings(
    trigger: On<ShowCameraImageSettings>,
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    cameras: Query<&Projection>,
    feeds: Res<CameraFeeds>,
    mut state: ResMut<CameraFeedUiState>,
) -> Result<Ack, Reject> {
    let subject = match (cmd.feed, cmd.source) {
        (Some(_), Some(_)) => {
            return Err(Reject::InvalidOp(
                "name a camera view or a camera source, not both".into(),
            ));
        }
        (Some(feed), None) if !feeds.instances.contains_key(&feed) => {
            return Err(Reject::InvalidOp(format!("no camera view {feed} exists")));
        }
        (Some(feed), None) => ImageSubject::View(feed),
        (None, Some(source))
            if !registry
                .resolve(&source)
                .is_some_and(|entity| cameras.contains(entity)) =>
        {
            return Err(Reject::InvalidOp(
                "Image settings require a live camera source".into(),
            ));
        }
        (None, source) => ImageSubject::Camera(source),
    };
    state.image = Some(subject);
    Ok(Ack::new(OpId::new()))
}

#[on_command(CloseCameraImageSettings)]
fn close_image_settings(
    _: On<CloseCameraImageSettings>,
    mut state: ResMut<CameraFeedUiState>,
) -> Result<Ack, Reject> {
    state.image = None;
    Ok(Ack::new(OpId::new()))
}
register_commands!(
    show_image_settings,
    close_image_settings,
    inspect_camera_hud_windows,
    set_camera_hud_perspective,
    add_camera_view
);

/// What the image controls are about.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum ImageSubject {
    /// One camera view.
    View(u64),
    /// One scene camera; `None` follows the selected main camera.
    Camera(Option<GlobalEntityId>),
}

#[derive(Resource, Default)]
pub(super) struct CameraFeedUiState {
    image: Option<ImageSubject>,
    visibility_overrides: BTreeMap<u64, bool>,
    perspectives: BTreeMap<u64, PerspectiveId>,
    revision: u64,
}
impl SceneResource for CameraFeedUiState {}

#[derive(Event)]
struct SetCameraHudVisibility {
    id: u64,
    enabled: Option<bool>,
}

fn set_camera_hud_visibility(
    event: On<SetCameraHudVisibility>,
    feeds: Res<CameraFeeds>,
    mut state: ResMut<CameraFeedUiState>,
) {
    if !feeds.instances.contains_key(&event.id) {
        return;
    }
    if let Some(enabled) = event.enabled {
        state.visibility_overrides.insert(event.id, enabled);
    } else {
        state.visibility_overrides.remove(&event.id);
    }
}

fn set_all_camera_hud_visibility(
    event: On<lunco_workbench_core::SetAllHudVisibility>,
    feeds: Res<CameraFeeds>,
    mut state: ResMut<CameraFeedUiState>,
) {
    state.visibility_overrides = feeds.instances.keys().map(|id| (*id, event.0)).collect();
}

/// List existing camera HUDs without closing or reallocating their render feeds.
pub(super) fn camera_hud_menu_ui(
    ui: &mut egui::Ui,
    ctx: &mut lunco_workbench_core::MenuCtx<'_>,
    available: bool,
) {
    let Some(feeds) = ctx.resource::<CameraFeeds>() else {
        return;
    };
    let Some(state) = ctx.resource::<CameraFeedUiState>() else {
        return;
    };
    let layout = ctx.resource::<WorkbenchSnapshot>();
    let rows: Vec<_> = feeds
        .instances
        .iter()
        .map(|(id, feed)| {
            let title = if feed.source.is_none() {
                format!("Camera view {id}")
            } else {
                feed.label.clone()
            };
            (
                *id,
                title,
                state.visibility_overrides.get(id).copied(),
                state.shown_in(*id, layout),
            )
        })
        .collect();
    for (id, title, preference, in_perspective) in rows {
        if let Some(enabled) = ui
            .push_id(("camera_hud", id), |ui| {
                lunco_workbench_core::HudVisibility {
                    enabled: preference.unwrap_or(true),
                    available: available && in_perspective,
                }
                .menu_row(ui, title, preference)
                .choice
            })
            .inner
        {
            ctx.trigger(SetCameraHudVisibility { id, enabled });
        }
    }
}

impl CameraFeedUiState {
    pub(super) fn image_subject(&self) -> Option<ImageSubject> {
        self.image
    }

    pub(super) fn close_image(&mut self) {
        self.image = None;
    }

    /// The views this state says something about.
    pub(super) fn views(&self) -> impl Iterator<Item = u64> + '_ {
        self.visibility_overrides
            .keys()
            .chain(self.perspectives.keys())
            .copied()
    }

    /// Forget the views `keep` refuses.
    pub(super) fn retain_views(&mut self, keep: impl Fn(&u64) -> bool) {
        self.visibility_overrides.retain(|view, _| keep(view));
        self.perspectives.retain(|view, _| keep(view));
    }

    /// Whether the view is switched on and belongs to the perspective in view.
    pub(super) fn is_shown(&self, id: u64, layout: &WorkbenchSnapshot) -> bool {
        self.visibility_overrides.get(&id) != Some(&false) && self.shown_in(id, Some(layout))
    }

    fn perspective_of(&self, id: u64) -> &str {
        scene_window_perspective(self.perspectives.get(&id))
    }

    fn shown_in(&self, id: u64, layout: Option<&WorkbenchSnapshot>) -> bool {
        layout.is_some_and(|layout| layout.shows_scene_window(self.perspectives.get(&id)))
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

#[derive(Resource, Default)]
struct PendingRuntimeViewRestore(Option<PendingRuntimeViews>);

struct PendingRuntimeViews {
    snapshots: Vec<WorkspaceRuntimeViewSnapshot>,
    progress_scene_path: Option<String>,
    cameras_restored: bool,
    camera_retry_requested: bool,
    graphs_restored: std::collections::BTreeSet<u64>,
    graph_retry_requested: bool,
}

impl PendingRuntimeViews {
    fn take_camera_retry(&mut self) -> bool {
        let retry = self.camera_retry_requested;
        self.camera_retry_requested = false;
        retry
    }

    fn take_graph_retry(&mut self, signal_descriptors_changed: bool) -> bool {
        let retry = self.graph_retry_requested || signal_descriptors_changed;
        self.graph_retry_requested = false;
        retry
    }
}

struct RuntimeViewStateProvider;

impl WorkspaceStateViewProvider for RuntimeViewStateProvider {
    fn revision(&self, world: &World) -> u64 {
        if !lunco_workspace::view_layout_saving_enabled(world) {
            return 0;
        }
        let mut revision = 0xcbf2_9ce4_8422_2325u64;
        if let Some(path) = world.get_resource::<CurrentScenePath>() {
            hash_bytes(&mut revision, path.0.as_bytes());
        }
        if let Some(feeds) = world.get_resource::<CameraFeeds>() {
            revision = revision
                .wrapping_mul(0x100_0000_01b3)
                .wrapping_add(feeds.allocation_revision);
            for (id, feed) in &feeds.instances {
                hash_u64(&mut revision, *id);
                hash_u64(&mut revision, feed.source.map_or(0, |source| source.get()));
                hash_bytes(&mut revision, feed.label.as_bytes());
                hash_u64(&mut revision, u64::from(feed.width));
                hash_u64(&mut revision, u64::from(feed.height));
                hash_u64(&mut revision, u64::from(feed.match_window));
            }
        }
        if let Some(state) = world.get_resource::<CameraFeedUiState>() {
            hash_u64(&mut revision, state.revision);
        }
        if let Some(layouts) = world.get_resource::<RuntimeSurfaceLayouts>() {
            hash_u64(&mut revision, layouts.revision());
        }
        hash_u64(
            &mut revision,
            lunco_viz::graph_hud_workspace_revision(world),
        );
        revision
    }

    fn capture(&self, world: &World) -> Option<WorkspaceRuntimeViewSnapshot> {
        if !lunco_workspace::view_layout_saving_enabled(world) {
            return None;
        }
        if world
            .get_resource::<lunco_core::SceneTransitionCoordinator>()
            .is_some_and(|scene| scene.active().is_some() || scene.has_admitted())
        {
            return None;
        }
        let scene_path = world
            .get_resource::<CurrentScenePath>()
            .map(|path| path.0.clone())
            .filter(|path| !path.is_empty())?;
        if runtime_view_restore_pending(world, &scene_path) {
            return None;
        }
        let camera_views = world
            .get_resource::<CameraFeeds>()
            .map(|feeds| {
                feeds
                    .instances
                    .iter()
                    .map(|(id, feed)| {
                        let layout = world
                            .get_resource::<RuntimeSurfaceLayouts>()
                            .and_then(|layouts| layouts.get(&camera_views::surface(*id)));
                        WorkspaceCameraViewState {
                            id: *id,
                            source: feed.source.map(|source| source.get()),
                            label: feed.label.clone(),
                            width: feed.width,
                            height: feed.height,
                            match_window: feed.match_window,
                            perspective: world
                                .get_resource::<CameraFeedUiState>()
                                .and_then(|state| state.perspectives.get(id))
                                .map(|perspective| perspective.as_str().to_owned()),
                            position: layout.map(|layout| [layout.left, layout.top]),
                            size: layout.and_then(|layout| layout.size),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let graph_views = lunco_viz::graph_hud_workspace_snapshots(world)
            .into_iter()
            .map(|hud| WorkspaceGraphViewState {
                id: hud.id,
                visible: hud.visible,
                columns: hud.columns,
                signals: hud
                    .signals
                    .into_iter()
                    .map(|signal| WorkspaceGraphSignalState {
                        target: signal.target_gid.get(),
                        signal: signal.signal,
                        caption: signal.caption,
                    })
                    .collect(),
                width: hud.width,
                height: hud.height,
                perspective: hud.perspective,
                position: hud.position,
            })
            .collect();
        Some(WorkspaceRuntimeViewSnapshot {
            scene_path,
            camera_views,
            graph_views,
        })
    }

    fn restore(&self, world: &mut World, snapshots: Vec<WorkspaceRuntimeViewSnapshot>) {
        let snapshots = if lunco_workspace::view_layout_saving_enabled(world) {
            snapshots
        } else {
            Vec::new()
        };
        world.resource_mut::<PendingRuntimeViewRestore>().0 =
            (!snapshots.is_empty()).then_some(PendingRuntimeViews {
                snapshots,
                progress_scene_path: None,
                cameras_restored: false,
                camera_retry_requested: true,
                graphs_restored: std::collections::BTreeSet::new(),
                graph_retry_requested: true,
            });
    }

    fn reset(&self, world: &mut World) {
        let camera_feeds = world
            .get_resource::<CameraFeeds>()
            .map(|feeds| feeds.instances.keys().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        for feed in camera_feeds {
            world.trigger(RemoveCameraFeed { feed });
        }
        let graph_huds = lunco_viz::graph_hud_workspace_ids(world);
        for hud in graph_huds {
            world.trigger(lunco_viz::RemoveGraphHud { hud });
        }
        if let Some(mut state) = world.get_resource_mut::<CameraFeedUiState>() {
            state.perspectives.clear();
            state.bump_revision();
        }
        if let Some(mut pending) = world.get_resource_mut::<PendingRuntimeViewRestore>() {
            pending.0 = None;
        }
    }
}

fn hash_u64(hash: &mut u64, value: u64) {
    for byte in value.to_le_bytes() {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn hash_bytes(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph_view(target: u64, signal: &str) -> WorkspaceGraphViewState {
        WorkspaceGraphViewState {
            id: 9,
            visible: true,
            perspective: None,
            columns: 1,
            signals: vec![WorkspaceGraphSignalState {
                target,
                signal: signal.into(),
                caption: signal.into(),
            }],
            width: 480.0,
            height: 320.0,
            position: Some([24.0, 32.0]),
        }
    }

    #[test]
    fn a_saved_view_takes_the_feed_its_scene_already_opened() {
        let camera = Some(GlobalEntityId::from_raw(7));
        let mut feeds = CameraFeeds::default();
        for (id, source) in [(1, Some(GlobalEntityId::from_raw(3))), (2, camera)] {
            let mut feed = lunco_capture::camera_feed::CameraFeed::default();
            feed.source = source;
            feeds.instances.insert(id, feed);
        }
        let mut open: BTreeSet<u64> = feeds.instances.keys().copied().collect();
        assert_eq!(claim_open_feed(&feeds, &mut open, camera), Some(2));
        assert_eq!(
            claim_open_feed(&feeds, &mut open, camera),
            None,
            "a second saved view of the camera opens its own feed"
        );
    }

    #[test]
    fn graph_restore_accepts_an_admitted_empty_scalar_and_waits_while_it_is_inactive() {
        let mut world = World::new();
        let owner = world.spawn_empty().id();
        let owner_gid = GlobalEntityId::from_raw(42);
        let signal = lunco_viz::SignalRef::new(owner, "late_sensor");
        let mut entities = lunco_api::registry::ApiEntityRegistry::default();
        entities.assign(owner, owner_gid);
        let mut signals = lunco_viz::SignalRegistry::default();
        signals.admit_scalar(&signal, 8, 1).unwrap();
        assert_eq!(signals.scalar_history(&signal).unwrap().len(), 0);
        world.insert_resource(entities);
        world.insert_resource(signals);

        assert!(matches!(
            graph_view_sources_readiness(&world, &graph_view(42, "late_sensor")),
            GraphViewSourcesReadiness::Ready
        ));

        world
            .resource_mut::<lunco_viz::SignalRegistry>()
            .deactivate_signal(&signal);
        assert!(matches!(
            graph_view_sources_readiness(&world, &graph_view(42, "late_sensor")),
            GraphViewSourcesReadiness::Waiting
        ));
    }

    #[test]
    fn graph_restore_waits_for_unpublished_signals_and_reports_missing_owners() {
        let mut world = World::new();
        let owner = world.spawn_empty().id();
        let owner_gid = GlobalEntityId::from_raw(42);
        let mut entities = lunco_api::registry::ApiEntityRegistry::default();
        entities.assign(owner, owner_gid);
        world.insert_resource(entities);
        world.insert_resource(lunco_viz::SignalRegistry::default());

        assert!(matches!(
            graph_view_sources_readiness(&world, &graph_view(42, "late_sensor")),
            GraphViewSourcesReadiness::Waiting
        ));
        assert!(matches!(
            graph_view_sources_readiness(&world, &graph_view(404, "late_sensor")),
            GraphViewSourcesReadiness::Invalid(_)
        ));
    }

    #[test]
    fn graph_restore_retries_only_after_a_request_or_signal_descriptor_change() {
        let mut pending = PendingRuntimeViews {
            snapshots: Vec::new(),
            progress_scene_path: None,
            cameras_restored: false,
            camera_retry_requested: true,
            graphs_restored: Default::default(),
            graph_retry_requested: true,
        };

        assert!(pending.take_camera_retry());
        assert!(!pending.take_camera_retry());
        assert!(pending.take_graph_retry(false));
        assert!(!pending.take_graph_retry(false));
        assert!(pending.take_graph_retry(true));
        assert!(!pending.take_graph_retry(false));
        pending.graph_retry_requested = true;
        assert!(pending.take_graph_retry(false));
    }
}
