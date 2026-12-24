//! First complete viewport frame, as a presentation-readiness fact.
//!
//! The windowed viewport has drawn a complete frame of the current scene when
//! no mesh asset is loading, no surface waits for its textures, no visual
//! subsystem reports in-flight work (the
//! recorder's own definition, [`lunco_capture::screenshot::scene_visual_work_pending`]),
//! and the render world has rendered its views with every pipeline compiled,
//! including mesh phase items whenever an active camera sees a mesh. The active
//! Twin's layout must be restored too: until then the workbench shows panels that
//! are about to be replaced. Until all of that holds the `first_frame` item is
//! pending. It is reported once per scene: later streaming does not make a
//! frame that was already complete incomplete. While no 3D camera is active
//! (a diagram or document perspective), no viewport is on screen and nothing
//! is pending.
//!
//! The module also reports when the interface itself has first been drawn
//! ([`InterfaceDrawn`]), which the first Twin commit waits for.

use bevy::camera::visibility::VisibleEntities;
use bevy::prelude::*;
use bevy::render::render_phase::{
    BinnedPhaseItem, BinnedRenderPhase, CachedRenderPipelinePhaseItem, SortedPhaseItem,
    SortedRenderPhase, ViewBinnedRenderPhases, ViewSortedRenderPhases,
};
use bevy::render::render_resource::{CachedRenderPipelineId, PipelineCache};
use bevy::window::PrimaryWindow;
use bevy_egui::render::systems::EguiPipelines;
use lunco_luncosim_runtime::{InterfaceDrawn, SceneFrameWait};
use lunco_readiness::presentation::{PresentationReadiness, kinds::FIRST_FRAME};
use lunco_usd_bevy_camera::camera_switch::CameraContractStatus;
use lunco_viewport_core::SceneViewport;
use std::any::TypeId;

/// Label of the viewport item in presentation readiness.
const VIEWPORT_LABEL: &str = "viewport";

/// Mesh phase items a render view submitted, and whether every pipeline they
/// need is compiled.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ViewPhaseReadiness {
    pub(crate) opaque: usize,
    pub(crate) alpha_mask: usize,
    pub(crate) transmissive: usize,
    pub(crate) transparent: usize,
    pub(crate) pipelines_ready: bool,
}

impl ViewPhaseReadiness {
    pub(crate) fn items(&self) -> usize {
        self.opaque + self.alpha_mask + self.transmissive + self.transparent
    }
}

/// The render-world phases a view's readiness is read from.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ViewPhases<'w> {
    opaque: Option<Res<'w, ViewBinnedRenderPhases<bevy::core_pipeline::core_3d::Opaque3d>>>,
    alpha_mask: Option<Res<'w, ViewBinnedRenderPhases<bevy::core_pipeline::core_3d::AlphaMask3d>>>,
    transparent:
        Option<Res<'w, ViewSortedRenderPhases<bevy::core_pipeline::core_3d::Transparent3d>>>,
    transmissive: Option<Res<'w, ViewSortedRenderPhases<bevy::pbr::Transmissive3d>>>,
    cache: Res<'w, PipelineCache>,
}

impl ViewPhases<'_> {
    /// Phase items of one view; a view with no item has no pipeline to wait on.
    pub(crate) fn readiness(&self, view: &bevy::render::view::ExtractedView) -> ViewPhaseReadiness {
        let key = &view.retained_view_entity;
        let (opaque, opaque_ready) = binned(
            self.opaque.as_deref().and_then(|p| p.0.get(key)),
            |key| key.pipeline,
            &self.cache,
        );
        let (alpha_mask, mask_ready) = binned(
            self.alpha_mask.as_deref().and_then(|p| p.0.get(key)),
            |key| key.pipeline,
            &self.cache,
        );
        let (transparent, transparent_ready) = sorted(
            self.transparent.as_deref().and_then(|p| p.0.get(key)),
            &self.cache,
        );
        let (transmissive, transmissive_ready) = sorted(
            self.transmissive.as_deref().and_then(|p| p.0.get(key)),
            &self.cache,
        );
        ViewPhaseReadiness {
            opaque,
            alpha_mask,
            transmissive,
            transparent,
            pipelines_ready: opaque_ready && mask_ready && transparent_ready && transmissive_ready,
        }
    }
}

/// Every occupied bin must have its concrete color pipeline available.
fn binned<P: BinnedPhaseItem>(
    phase: Option<&BinnedRenderPhase<P>>,
    pipeline: impl Fn(&P::BatchSetKey) -> CachedRenderPipelineId,
    cache: &PipelineCache,
) -> (usize, bool) {
    let Some(phase) = phase else { return (0, true) };
    let keys = phase
        .multidrawable_meshes
        .keys()
        .chain(phase.batchable_meshes.keys().map(|(key, _)| key))
        .chain(phase.unbatchable_meshes.keys().map(|(key, _)| key))
        .chain(phase.non_mesh_items.keys().map(|(key, _)| key));
    let mut items = 0;
    let mut ready = true;
    for key in keys {
        items += 1;
        ready &= cache.get_render_pipeline(pipeline(key)).is_some();
    }
    (items, ready)
}

fn sorted<P: SortedPhaseItem + CachedRenderPipelinePhaseItem>(
    phase: Option<&SortedRenderPhase<P>>,
    cache: &PipelineCache,
) -> (usize, bool) {
    phase.map_or((0, true), |phase| {
        (
            phase.items.len(),
            phase
                .items
                .values()
                .all(|item| cache.get_render_pipeline(item.cached_pipeline()).is_some()),
        )
    })
}

/// What the render views submitted in the last render frame. The editor's
/// viewport renders into an image the workbench shows, so every view counts.
#[derive(Resource, Debug, Default, Clone, Copy)]
struct WindowRenderReceipt {
    /// Views rendered in that frame.
    views: usize,
    /// Mesh phase items across those views.
    items: usize,
    /// Every pipeline those items need is compiled.
    pipelines_ready: bool,
    /// A frame has been rendered with the interface's pipeline compiled;
    /// egui draws nothing before that.
    interface_drawn: bool,
}

fn record_window_render_views(
    views: Query<&bevy::render::view::ExtractedView, With<bevy::render::camera::ExtractedCamera>>,
    phases: ViewPhases,
    mut receipt: ResMut<WindowRenderReceipt>,
) {
    let mut next = WindowRenderReceipt {
        pipelines_ready: true,
        interface_drawn: receipt.interface_drawn,
        ..default()
    };
    for view in &views {
        let view = phases.readiness(view);
        next.views += 1;
        next.items += view.items();
        next.pipelines_ready &= view.pipelines_ready;
    }
    *receipt = next;
}

fn record_interface_drawn(
    interface: Option<Res<EguiPipelines>>,
    cache: Res<PipelineCache>,
    mut receipt: ResMut<WindowRenderReceipt>,
) {
    receipt.interface_drawn |= interface.is_some_and(|interface| {
        interface
            .0
            .values()
            .any(|id| cache.get_render_pipeline(*id).is_some())
    });
}

/// A minimized or absent window draws no interface to wait for.
fn report_interface_drawn(
    receipt: Res<WindowRenderReceipt>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut drawn: ResMut<InterfaceDrawn>,
) {
    let on_screen = windows
        .iter()
        .any(|window| window.physical_width() > 0 && window.physical_height() > 0);
    drawn.set_if_neq(InterfaceDrawn(
        drawn.0 || receipt.interface_drawn || !on_screen,
    ));
}

/// One-frame handoff of the render receipt to the main world.
fn copy_window_render_receipt(
    mut main_world: ResMut<bevy::render::MainWorld>,
    receipt: Res<WindowRenderReceipt>,
) {
    if let Some(mut main) = main_world.get_resource_mut::<WindowRenderReceipt>() {
        *main = *receipt;
    }
}

/// Whether the current scene's first complete frame has been drawn.
#[derive(Resource, Default)]
pub(crate) struct FirstFramePresented(pub(crate) bool);
impl lunco_core::SceneResource for FirstFramePresented {}

/// Whether the main view will draw a frame of the scene. A camera is bound to
/// the view some frames after the scene is prepared; the camera contract
/// reports an error when none is coming.
pub(crate) fn expects_frame(viewport: &SceneViewport, contract: &CameraContractStatus) -> bool {
    let camera_is_coming = contract.required
        && !contract
            .findings
            .iter()
            .any(|finding| finding.severity == lunco_core::DiagnosticSeverity::Error);
    viewport.visible && (viewport.active_camera.is_some() || camera_is_coming)
}

#[allow(clippy::too_many_arguments)]
fn report_first_frame(
    mount: Res<lunco_core::SceneMountState>,
    cameras: Query<(&Camera, &VisibleEntities), With<Camera3d>>,
    meshes: Query<&bevy::mesh::Mesh3d>,
    pending_looks: Query<(), With<lunco_render::PendingPbrLook>>,
    asset_server: Res<AssetServer>,
    bus: Option<Res<lunco_status_core::status_bus::StatusBus>>,
    receipt: Res<WindowRenderReceipt>,
    mut presented: ResMut<FirstFramePresented>,
    mut frame_wait: ResMut<SceneFrameWait>,
    loading: Res<lunco_readiness::SceneLoading>,
    viewport: Res<SceneViewport>,
    contract: Res<CameraContractStatus>,
    readiness: Option<ResMut<PresentationReadiness>>,
    hooks: Res<lunco_hooks::HookRegistry>,
    layout: lunco_workbench_state::WorkspaceRestoreProgress,
) {
    const LAYOUT_WAIT: &str = "waiting for the Twin's workbench layout";
    let Some(mut readiness) = readiness else {
        return;
    };
    let viewport_shown = cameras.iter().any(|(camera, _)| camera.is_active);
    if presented.0 || mount.active_root().is_none() || !viewport_shown {
        if readiness.is_pending(FIRST_FRAME, VIEWPORT_LABEL) {
            readiness.resolve(FIRST_FRAME, VIEWPORT_LABEL);
        }
        // The simulation starts the scene's clock on this.
        let wait = if loading.loading {
            Some("waiting for its preparation")
        } else if presented.0 || mount.active_root().is_none() {
            None
        } else if layout.is_pending() {
            // The restored layout decides whether a view is shown.
            Some(LAYOUT_WAIT)
        } else if !expects_frame(&viewport, &contract) {
            None
        } else {
            Some("waiting for its camera")
        };
        frame_wait.set_if_neq(SceneFrameWait(wait.map(str::to_owned)));
        return;
    }
    // `ViewVisibility` also counts a mesh that only a light's shadow view sees.
    let mesh_in_view = cameras.iter().any(|(camera, visible)| {
        camera.is_active && !visible.get(TypeId::of::<bevy::mesh::Mesh3d>()).is_empty()
    });
    let blocker = lunco_capture::screenshot::scene_visual_work_pending(
        &meshes,
        &pending_looks,
        &asset_server,
        bus.as_deref(),
    )
    .or_else(|| {
        if receipt.views == 0 {
            Some("the viewport has not rendered a view yet".to_owned())
        } else if mesh_in_view && receipt.items == 0 {
            // A camera that sees no mesh draws none; only a visible mesh
            // must reach the frame.
            Some("the viewport has not drawn the scene's meshes yet".to_owned())
        } else if !receipt.pipelines_ready {
            Some("render pipelines are still compiling".to_owned())
        } else if layout.is_pending() {
            Some(LAYOUT_WAIT.to_owned())
        } else {
            None
        }
    });
    frame_wait.set_if_neq(SceneFrameWait(blocker.clone()));
    match blocker {
        Some(detail) => readiness.report(&hooks, FIRST_FRAME, VIEWPORT_LABEL, &detail),
        None => {
            presented.0 = true;
            readiness.resolve(FIRST_FRAME, VIEWPORT_LABEL);
            info!("[readiness] the viewport drew its first complete frame of the scene");
        }
    }
}

/// Install first-frame readiness for the windowed application.
pub(crate) fn install(app: &mut App) {
    use lunco_core::AppSceneExt;
    app.init_resource::<WindowRenderReceipt>()
        .init_scene_resource::<FirstFramePresented>()
        .add_systems(PostUpdate, (report_first_frame, report_interface_drawn));
    if let Some(render_app) = app.get_sub_app_mut(bevy::render::RenderApp) {
        render_app
            .init_resource::<WindowRenderReceipt>()
            .add_systems(bevy::render::ExtractSchedule, copy_window_render_receipt)
            .add_systems(
                bevy::render::Render,
                (
                    record_window_render_views.in_set(bevy::render::RenderSystems::Prepare),
                    record_interface_drawn.in_set(bevy::render::RenderSystems::Cleanup),
                ),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_usd_bevy_camera::camera_switch::CameraContractFinding;

    #[test]
    fn a_scene_waits_for_its_camera_and_a_view_without_one_does_not() {
        let mut viewport = SceneViewport::default();
        let mut contract = CameraContractStatus::default();
        assert!(!expects_frame(&viewport, &contract), "no view is required");
        contract.required = true;
        assert!(
            expects_frame(&viewport, &contract),
            "the camera is not bound yet, but will be"
        );
        contract.findings.push(CameraContractFinding {
            severity: lunco_core::DiagnosticSeverity::Error,
            subject: "window-presentation".to_owned(),
            message: "no camera".to_owned(),
        });
        assert!(!expects_frame(&viewport, &contract));
        viewport.active_camera = Some(Entity::PLACEHOLDER);
        assert!(expects_frame(&viewport, &contract));
        viewport.visible = false;
        assert!(!expects_frame(&viewport, &contract), "a hidden view");
    }
}
