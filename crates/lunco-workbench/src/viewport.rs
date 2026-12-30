//! `ViewportPanel` and the workbench's 3D-viewport plumbing.
//!
//! ## Architecture (read this if anything here looks weird)
//!
//! The window cameras share Bevy's main texture, with the scene camera
//! rendering the full window behind the active workbench layout:
//!
//! 1. The scene `Camera3d` (order 0), declared by the canonical
//!    [`lunco_render::SceneCamera`] intent. It renders the 3D **full-window** in
//!    both viewport-only and docked perspectives and **clears** the window's
//!    main texture each frame. The dock leaf rect is still measured separately
//!    for egui occlusion and scene-picking geometry; it is not a camera crop.
//! 2. The egui host `Camera2d` (order 1) — [`WorkbenchEguiHost`], carrying
//!    `PrimaryEguiContext`, auto-spawned by [`ensure_egui_host`]. bevy_egui
//!    paints the chrome into the same main texture after the scene pass. With
//!    a scene rendering, its clear stays disabled so transparent areas keep
//!    the scene pixels.
//! 3. The retained overlay camera (order 2) paints authored notices above
//!    the dock shell, with no clear and the same texture key.
//!
//! The host exists as its own camera because scene cameras are transient — USD
//! scenes spawn them, `camera_switch` swaps them, avatars despawn them — while
//! the egui context must be stable for the life of the app.
//!
//! ## The framebuffer contract (the load-bearing invariant)
//!
//! **The window cameras must share one main texture.** Bevy keys a target's main
//! textures by `(target, usages, format, msaa)`. The scene camera clears that
//! texture; egui paints on the cleared scene pixels. The host therefore follows
//! the active scene camera's usages, MSAA and HDR format, and the sync is change-driven
//! across camera replacement, settings changes, resize, and scene teardown.
//! A scene camera with a `CameraPictureScale` draws into a smaller texture of its
//! own; its enlarged picture lands in the shared one. The other cameras only paint
//! over finished colors, so they have no tonemapping: it would be one more pass
//! over every pixel of the window for each of them.
//! A private host texture with `ClearColorConfig::None` is an accumulation
//! buffer: panels removed by a perspective switch remain baked into it.
//!
//! ## Why this is robust *by design*
//!
//! - **Bevy_egui auto-pick can't race.** [`ensure_egui_host`] disables
//!   `EguiGlobalSettings::auto_create_primary_context` and pins the
//!   marker on exactly one camera. Extra Camera2d entities (vello
//!   diagram targets, USD preview tabs, …) are harmless because they
//!   target offscreen Images.
//! - **The camera intent is the ownership boundary.** `SceneCamera` is
//!   authored by USD/avatar projection code and is observed by the render
//!   binder. The Workbench consumes that same component; it does not add a
//!   presentation-only tag after the render pipeline exists.
//! - **Sentinels catch regressions.** [`check_camera_invariants`] warns when a
//!   new window-targeting `Camera3d` has no `SceneCamera` intent. Such a camera
//!   has no owner and must be fixed at its spawn/binding site, not adopted here.
//! - **The texture key is maintained by its owner.** [`sync_egui_host_framebuffer`]
//!   follows the active window scene camera's usages, MSAA and HDR format rather than
//!   relying on a hardcoded presentation setting. This keeps the shared target
//!   valid when the user changes graphics quality or a Twin replaces cameras.
//!
//! ## When NO 3D camera renders the window
//!
//! Design-style perspectives and the Modelica workbench have no active window
//! `Camera3d`. The scene-overlay camera is then the first writer of the shared
//! main texture, so it clears to the workbench backdrop before the label,
//! retained UI and chrome passes. A later camera cannot own that clear: Bevy's
//! automatic MSAA writeback carries the earlier camera's pixels forward and
//! marks the texture cleared, so the old frame would accumulate.
//!
//! ## What goes where
//!
//! - `ensure_egui_host` (Startup) — auto-spawn the egui host.
//! - `sync_egui_host_framebuffer` (PostUpdate) — maintain the shared main-texture key.
//! - `apply_workbench_viewport` (PostUpdate, before `CameraUpdateSystems`)
//!   — publish scene visibility into `SceneViewport`; the camera remains
//!   full-window while the dock leaf rect stays in `PanelRects`/`ScenePickGate`.
//! - `check_camera_invariants` (Update, runs on `Added<Camera3d>`) —
//!   loud failure if a window-targeting Camera3d shows up without its camera intent.
//! - `ViewportPanel::render` — records the panel's screen rect into
//!   `PanelRects` and reserves the space; the 3D camera does the
//!   actual painting.

use bevy::picking::{PickingSystems, backend::ray::RayMap};
use bevy::prelude::*;
// `bevy::camera::*` re-exports work on *both* native and
// `--no-default-features` wasm builds. `bevy::render::camera::*` only
// exists when the `bevy_render` feature is on, which wasm strips.
use crate::{Panel, PanelCtx, PanelId, PanelScrollPolicy, PanelSlot};
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraMainTextureUsages, ClearColorConfig, Hdr, RenderTarget};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy_egui::{EguiGlobalSettings, PrimaryEguiContext, egui};
use lunco_control_core::{IntentState, LocalIntentSurface};
#[cfg(test)]
use lunco_input_core::InputBindingsSettings;
use lunco_render::SceneCamera;
use lunco_status_core::status_bus::{INPUT_SOURCE, StatusBus, StatusLevel};
use lunco_viewport_core::PanelRect;
use lunco_viewport_core::SceneViewport;
use lunco_workbench_core::presentation::{
    EGUI_HOST_CAMERA_ORDER, SCENE_OVERLAY_CAMERA_ORDER, ViewportPlaceholder, WorkbenchOverlayCamera,
};
use lunco_workbench_core::scene_pick::{EguiPointerState, ScenePickGate, SceneTarget};
use lunco_workbench_core::viewport::{PanelRects, VIEWPORT_PANEL_ID};
use lunco_workbench_core::{SceneOverlayContextPass, SceneOverlayEguiContext};

/// Marker component on the egui-owning camera for one window.
///
/// Auto-inserted by [`ensure_egui_host`] alongside `Camera2d` and
/// `PrimaryEguiContext`. The host spawn is a single-site concern, so a plain
/// marker keeps the ownership boundary explicit.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct WorkbenchEguiHost;

#[derive(Resource, Default)]
struct InputBindingsStatus {
    unavailable: bool,
}

/// The chrome backend consumes window coordinates. Only world views supply
/// rays to spatial picking backends, including offscreen preview views.
fn admit_world_view_rays(
    mut rays: ResMut<RayMap>,
    hosts: Query<(), Or<(With<WorkbenchEguiHost>, With<WorkbenchOverlayCamera>)>>,
    viewport: Option<Res<SceneViewport>>,
) {
    rays.map.retain(|id, _| {
        !hosts.contains(id.camera)
            && viewport.as_deref().is_none_or(|viewport| {
                viewport.active_camera != Some(id.camera)
                    || viewport.exposed_camera() == Some(id.camera)
            })
    });
}

/// Measurement emitted by the transparent viewport panel after it has read
/// its egui geometry. The panel cannot mutate either view-model directly;
/// this typed event keeps the write on the workbench side of the boundary.
#[derive(Event, Debug, Clone, Copy)]
struct ViewportPanelMeasured {
    rect: PanelRect,
    over_scene: bool,
}

/// Workbench-central panel that reserves a rect for the 3D viewport.
///
/// The panel itself paints nothing — its only job is to record its
/// screen-space rect into [`PanelRects`] each frame so the
/// [`apply_workbench_viewport`] system can drive every
/// [`SceneCamera`]-owned camera's `Camera::viewport`.
///
/// Background: transparent by design. The scene camera renders the full window
/// underneath the egui host, while the workbench's occlusion-aware picking gate
/// keeps pointer events over chrome away from the scene. This lets transparent
/// tab content show the live scene instead of exposing the swapchain clear.
pub struct ViewportPanel;

impl Panel for ViewportPanel {
    fn id(&self) -> PanelId {
        VIEWPORT_PANEL_ID
    }

    fn title(&self) -> String {
        // Empty title — there's nothing useful to show in a tab header
        // for "the 3D viewport". egui_dock still draws the bar (we
        // can't hide it per-leaf in 0.18) but the content is blank.
        String::new()
    }

    /// Never listed: it is the centre fixture (empty title, not closable), not
    /// something a user opens.
    fn menu_group(&self) -> lunco_workbench_core::PanelMenuGroup {
        lunco_workbench_core::PanelMenuGroup::Hidden
    }

    fn default_slot(&self) -> PanelSlot {
        PanelSlot::Center
    }

    fn closable(&self) -> bool {
        // If the user closes the viewport tab, the centre region
        // collapses and the side panels reflow oddly. Keep it docked.
        false
    }

    fn scene_target(&self) -> Option<lunco_workbench_core::PanelRenderTarget> {
        // This IS the full-window scene — exempt from the pick gate's chrome-card
        // recording; the 3D camera paints through this transparent leaf.
        Some(lunco_workbench_core::PanelRenderTarget::MainViewport)
    }

    fn transparent_background(&self) -> bool {
        // TRANSPARENT — required by the current render order
        // (Camera3d order 0, scene-overlay labels order 1, then the
        // `WorkbenchEguiHost` Camera2d at `EGUI_HOST_CAMERA_ORDER`).
        // Camera3d paints 3D first; the host then alpha-composites egui chrome.
        // If this panel painted an opaque backdrop, egui would overpaint the
        // 3D pixels in the centre. Bleed safety isn't lost — the camera
        // reconciler makes the scene camera inactive when ViewportPanel isn't
        // in the active layout, so no 3D reaches the presentation target then.
        true
    }

    fn scroll_policy(&self) -> PanelScrollPolicy {
        PanelScrollPolicy::SelfManaged
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        // Record the live viewport rect for the occlusion/picking gate. The
        // scene camera remains full-window so transparent dock content can
        // reveal it; scene-vs-chrome picking is handled by bevy_picking (egui
        // occlusion via bevy_egui's picking backend), so there's no pointer
        // gate to compute here anymore.
        //
        // Measure the rect now (needs `ui`), then emit a typed measurement
        // intent — render has no mutable world access.
        let rect = PanelRects::panel_rect_from_ui(ui);
        // Authoritative scene-vs-chrome signal — egui's own occlusion-aware hit
        // test, measured now (needs `ui`), folded after the paint.
        let over_scene = ScenePickGate::scene_pointer_from_ui(ui);
        ctx.trigger(ViewportPanelMeasured { rect, over_scene });
        // Reserve the panel's space so egui_dock's layout accounts for
        // it; no widgets are drawn — the 3D camera paints here.
        ui.allocate_space(ui.available_size());
    }
}

/// Keep the egui host's main-texture key equal to the active scene camera's.
///
/// Bevy keys a render target's intermediate textures by `(target, usages,
/// format, msaa)`. The host deliberately shares the scene camera's main
/// texture so egui paints directly over the scene pixels that were cleared in
/// the lower-order camera. Texture usages, MSAA and HDR are part of that key and follow
/// the active scene camera rather than being presentation constants.
///
/// This is change-driven and covers every owner transition: camera quality
/// changes, camera replacement/activation, a newly bound scene camera, and
/// scene-camera removal. Without an active scene camera, the host's texture key
/// also determines the overlay keys.
pub(crate) fn sync_egui_host_framebuffer(
    dirty: Query<
        (),
        (
            With<SceneCamera>,
            Without<WorkbenchEguiHost>,
            Or<(
                Changed<Msaa>,
                Changed<Camera>,
                Changed<RenderTarget>,
                Changed<Hdr>,
                Changed<CameraMainTextureUsages>,
                Added<SceneCamera>,
            )>,
        ),
    >,
    mut removed: RemovedComponents<SceneCamera>,
    mut removed_hdr: RemovedComponents<Hdr>,
    mut removed_usages: RemovedComponents<CameraMainTextureUsages>,
    host_added: Query<
        (),
        Or<(
            Added<WorkbenchEguiHost>,
            Added<WorkbenchOverlayCamera>,
            Added<SceneOverlayEguiContext>,
        )>,
    >,
    scene_cams: Query<
        (
            Entity,
            &Camera,
            &Msaa,
            &RenderTarget,
            Has<Hdr>,
            &CameraMainTextureUsages,
        ),
        (With<SceneCamera>, Without<WorkbenchEguiHost>),
    >,
    viewport: Option<Res<SceneViewport>>,
    mut host: Query<
        (
            Entity,
            &mut Msaa,
            Has<Hdr>,
            &mut CameraMainTextureUsages,
            Has<WorkbenchEguiHost>,
        ),
        (
            Or<(
                With<WorkbenchEguiHost>,
                With<WorkbenchOverlayCamera>,
                With<SceneOverlayEguiContext>,
            )>,
            Without<SceneCamera>,
        ),
    >,
    mut commands: Commands,
) {
    let had_removal =
        removed.read().count() + removed_hdr.read().count() + removed_usages.read().count() > 0;
    let binding_changed = viewport
        .as_ref()
        .is_some_and(|viewport| viewport.is_changed());
    if dirty.is_empty() && host_added.is_empty() && !had_removal && !binding_changed {
        return;
    }

    let is_window = |target: &RenderTarget| matches!(target, RenderTarget::Window(_));
    let want = viewport
        .as_deref()
        .and_then(|vp| vp.active_camera)
        .and_then(|entity| scene_cams.get(entity).ok())
        .filter(|(_, camera, _, target, _, _)| camera.is_active && is_window(target))
        .map(|(_, _, msaa, _, hdr, usages)| (*msaa, hdr, *usages));
    let Some((want_msaa, want_hdr, want_usages)) = want.or_else(|| {
        host.iter_mut()
            .find_map(|(_, msaa, hdr, usages, is_primary)| {
                is_primary.then_some((*msaa, hdr, *usages))
            })
    }) else {
        return;
    };

    for (entity, mut msaa, host_hdr, mut usages, _) in &mut host {
        if usages.0 != want_usages.0 {
            *usages = want_usages;
        }
        if *msaa != want_msaa {
            *msaa = want_msaa;
        }
        if want_hdr != host_hdr {
            if want_hdr {
                commands.entity(entity).try_insert(Hdr);
            } else {
                commands.entity(entity).remove::<Hdr>();
            }
        }
    }
}

/// Construct the Bevy camera used by the persistent egui host.
fn egui_host_camera() -> Camera {
    Camera {
        // The scene camera is order 0 and the scene-overlay labels follow it;
        // egui chrome paints into the shared main texture after both.
        order: EGUI_HOST_CAMERA_ORDER,
        clear_color: ClearColorConfig::None,
        ..default()
    }
}

/// Construct the camera carrying the per-frame scene-overlay egui context.
///
/// It is the lowest workbench camera on the window, so the workbench layout
/// enables its clear while presenting a full-window backdrop.
fn scene_overlay_camera() -> Camera {
    Camera {
        order: SCENE_OVERLAY_CAMERA_ORDER,
        clear_color: ClearColorConfig::None,
        ..default()
    }
}

/// Settings for the scene-overlay context: it paints annotations only, so it
/// reads no input and never captures the pointer from the scene or chrome.
fn scene_overlay_context_settings() -> bevy_egui::EguiContextSettings {
    let mut input = bevy_egui::EguiInputSystemSettings::default();
    input.run_write_modifiers_keys_state_system = false;
    input.run_write_window_pointer_moved_messages = false;
    input.run_write_pointer_button_messages = false;
    input.run_write_window_touch_messages_system = false;
    input.run_write_non_window_pointer_moved_messages_system = false;
    input.run_write_mouse_wheel_messages_system = false;
    input.run_write_pinch_gesture_messages_system = false;
    input.run_write_non_window_touch_messages_system = false;
    input.run_write_keyboard_input_messages_system = false;
    input.run_write_ime_messages_system = false;
    input.run_write_file_dnd_messages_system = false;
    #[cfg(target_arch = "wasm32")]
    {
        input.run_write_text_agent_channel_messages_system = false;
    }
    bevy_egui::EguiContextSettings {
        capture_pointer_input: false,
        input_system_settings: input,
        ..default()
    }
}

/// Set the full-window backdrop clear on the lowest workbench camera.
pub(super) fn set_workbench_backdrop(
    world: &mut World,
    backdrop_camera: Option<Entity>,
    backdrop: Option<egui::Color32>,
) {
    let Some(mut camera) = backdrop_camera.and_then(|entity| world.get_mut::<Camera>(entity))
    else {
        return;
    };
    let desired = backdrop.map(|color| Color::srgb_u8(color.r(), color.g(), color.b()));
    match (camera.clear_color, desired) {
        (ClearColorConfig::None, None) => {}
        (ClearColorConfig::Custom(current), Some(next)) if current == next => {}
        (_, Some(color)) => camera.clear_color = ClearColorConfig::Custom(color),
        (_, None) => camera.clear_color = ClearColorConfig::None,
    }
}

/// Reserve the painted overlay geometry in egui so its covered widgets
/// cannot act on a press delivered to Bevy's higher-order UI camera.
pub(super) fn reserve_overlay_pointer(ctx: &egui::Context, regions: &[(Entity, egui::Rect)]) {
    for &(entity, rect) in regions {
        egui::Area::new(egui::Id::unique(("retained-overlay", entity)))
            .order(egui::Order::Tooltip)
            .fixed_pos(rect.min)
            .default_size(rect.size())
            .constrain(false)
            .fade_in(false)
            .sense(egui::Sense::CLICK | egui::Sense::DRAG)
            .show(ctx, |ui| ui.set_min_size(rect.size()));
    }
}

/// Startup system — auto-spawn one [`WorkbenchEguiHost`] if none exists.
///
/// Always disables `EguiGlobalSettings::auto_create_primary_context` so
/// bevy_egui cannot choose a different camera as primary. Idempotent: re-running
/// will not spawn duplicates. Invalid input settings disable the host's input
/// map and are reported through the status bar instead of panicking.
fn ensure_egui_host(
    mut commands: Commands,
    mut egui_global: ResMut<EguiGlobalSettings>,
    existing: Query<(), With<PrimaryEguiContext>>,
    overlays: Query<(), With<SceneOverlayEguiContext>>,
    bindings: Res<lunco_input_core::ActiveInputBindings>,
    mut status: ResMut<StatusBus>,
    mut bindings_status: ResMut<InputBindingsStatus>,
) {
    egui_global.auto_create_primary_context = false;
    if existing.iter().next().is_none() {
        let (input_map, fallback_reason) = bindings.input_map_or_empty();
        if let Some(reason) = fallback_reason {
            warn!(
                "Workbench input bindings are invalid ({reason}); input is disabled until settings are corrected"
            );
            status.push(
                INPUT_SOURCE,
                StatusLevel::Warn,
                format!(
                    "Input bindings are invalid ({reason}); controls are disabled until settings are corrected"
                ),
            );
            bindings_status.unavailable = true;
        }
        commands.spawn((
            Camera2d,
            // `EGUI_HOST_CAMERA_ORDER` places egui chrome strictly after the
            // scene Camera3d and its scene-overlay labels.
            // `egui_host_camera` keeps the UI pass on the scene camera's shared
            // main texture; `sync_egui_host_framebuffer` maintains the texture key.
            egui_host_camera(),
            // The scene's colors are finished when the chrome is painted over them.
            Tonemapping::None,
            //
            // Render NO world layers. This camera exists ONLY to paint egui chrome
            // (a render pass that ignores `RenderLayers`); it must not also run the
            // gizmo pass. A default (layer-0) Camera2d would re-project every 3D
            // world gizmo through its 2D orthographic view onto the UI target.
            // Excluding the world layers keeps gizmos on the scene `Camera3d` only.
            RenderLayers::none(),
            PrimaryEguiContext,
            WorkbenchEguiHost,
            LocalIntentSurface,
            IntentState::default(),
            input_map,
            Name::new("WorkbenchEguiHost"),
        ));
    }
    if overlays.is_empty() {
        commands.spawn((
            Camera2d,
            scene_overlay_camera(),
            Tonemapping::None,
            // Like the chrome host, this camera paints egui only.
            RenderLayers::none(),
            SceneOverlayEguiContext,
            bevy_egui::EguiSchedule::new(SceneOverlayContextPass),
            scene_overlay_context_settings(),
            Name::new("SceneOverlayEguiHost"),
        ));
    }
}

fn report_input_bindings_status(
    bindings: Res<lunco_input_core::ActiveInputBindings>,
    mut status: ResMut<StatusBus>,
    mut bindings_status: ResMut<InputBindingsStatus>,
) {
    if !bindings.is_changed() {
        return;
    }
    let valid = bindings.input_map().is_ok();
    if valid && bindings_status.unavailable {
        status.push(
            INPUT_SOURCE,
            StatusLevel::Info,
            "Input bindings loaded; controls are available",
        );
        bindings_status.unavailable = false;
    } else if !valid && !bindings_status.unavailable {
        let reason = bindings
            .input_map()
            .expect_err("invalid input bindings must have a diagnostic");
        status.push(
            INPUT_SOURCE,
            StatusLevel::Warn,
            format!(
                "Input bindings are invalid ({reason}); controls are disabled until settings are corrected"
            ),
        );
        bindings_status.unavailable = true;
    }
}

/// Push the workbench's scene visibility into [`SceneViewport`](lunco_viewport_core::SceneViewport).
/// The scene camera remains full-window; the measured dock leaf is independent
/// geometry consumed by the occlusion/picking gate. This system deliberately
/// does NOT touch `Camera::is_active` or `Camera::viewport` so the workbench and
/// the camera switch stop fighting over them.
pub(crate) fn apply_workbench_viewport(
    layout: Option<Res<crate::WorkbenchLayout>>,
    vp: Option<ResMut<lunco_viewport_core::SceneViewport>>,
) {
    // The workbench contributes data only; `lunco-usd-bevy` remains the single
    // authority that actuates `Camera::is_active` and `Camera::viewport`.
    let (visible, rect) = resolve_scene_viewport_layout(layout.as_deref());
    let Some(mut vp) = vp else { return };
    if vp.visible != visible {
        vp.visible = visible;
    }
    if vp.rect != rect {
        vp.rect = rect;
    }
}

/// Resolve the workbench's contribution to the scene viewport without touching
/// ECS state. A scene-hosting layout keeps the scene camera full-window so
/// transparent dock content can reveal it. The viewport leaf remains a UI
/// measurement for `PanelRects` and `ScenePickGate`, not a render crop.
fn resolve_scene_viewport_layout(
    layout: Option<&crate::WorkbenchLayout>,
) -> (bool, Option<(UVec2, UVec2)>) {
    let (layout_empty, layout_has_viewport, scene_visible_when_docked) = match layout {
        None => (true, false, false),
        Some(l) => (
            layout_is_empty(l),
            layout_contains_panel(l, VIEWPORT_PANEL_ID),
            l.active_perspective_scene_visible_when_docked(),
        ),
    };
    if layout_empty || scene_visible_when_docked {
        return (true, None);
    }
    if !layout_has_viewport {
        return (false, None);
    }
    (true, None)
}

/// True iff `panel` appears in the active layout — either as a tab in
/// the dock or in one of the four slot Vecs the perspectives populate.
///
/// `dock.iter_all_tabs()` alone isn't enough: a perspective plan writes
/// to the slot Vecs first; the dock is *rebuilt from those slots* by
/// `rebuild_dock`. In steady state both contain the same panels, but
/// pinning the camera-active decision to layout membership (rather than
/// `PanelRects` which keeps stale rects on purpose) is what makes the
/// "is the viewport even part of this perspective?" question
/// authoritative.
/// True iff every slot Vec is empty AND the dock has no *singleton panel*
/// tabs — a View-style perspective that wants the entire window for the
/// 3D scene with no chrome painted on top.
///
/// Parked *instance* tabs (open documents/models) are deliberately
/// ignored: a hybrid app (the rover luncosim embeds the Modelica
/// workbench) can have documents open while a viewport-only perspective
/// is active. `rebuild_dock` parks those instance tabs in the dock so
/// they survive and re-attach on switch, and `render_layout` keeps the
/// workbench in 3D mode (it gates on the centre intent, not the dock).
/// They never paint chrome here, so the camera must stay full-window —
/// counting them as "non-empty" would wrongly flip the camera inactive
/// (the Design-style "panels but no viewport" branch) and blank the 3D.
pub(crate) fn layout_is_empty(layout: &crate::WorkbenchLayout) -> bool {
    layout.side_browser.is_empty()
        && layout.side_browser_bottom.is_empty()
        && !layout.has_central_content()
        && layout.right_inspector.is_empty()
        && layout.right_inspector_bottom.is_empty()
        && layout.bottom.is_empty()
        && !layout
            .dock
            .iter_all_tabs()
            .any(|(_, t)| matches!(t, lunco_workbench_core::TabId::Singleton(_)))
}

pub(crate) fn layout_contains_panel(layout: &crate::WorkbenchLayout, panel: PanelId) -> bool {
    if layout.side_browser.contains(&panel)
        || layout.side_browser_bottom.contains(&panel)
        || layout.center.contains(&panel)
        || layout.right_inspector.contains(&panel)
        || layout.right_inspector_bottom.contains(&panel)
        || layout.bottom.contains(&panel)
    {
        return true;
    }
    layout
        .dock
        .iter_all_tabs()
        .any(|(_, t)| matches!(t, lunco_workbench_core::TabId::Singleton(id) if *id == panel))
}

/// Sentinel — runs each frame on newly-added Camera3d entities and
/// warns when one targets the window without the canonical [`SceneCamera`]
/// intent.
///
/// Catches the entire regression class at the ownership boundary: any future
/// code path that constructs a concrete window `Camera3d` without first
/// declaring a render-free `SceneCamera` is incomplete. The Workbench does not
/// infer or adopt that camera, because doing so would hide the missing owner
/// from every other camera consumer.
///
/// The check is per-`Added<Camera3d>` rather than a periodic sweep so
/// USD/avatar-spawned cameras (which can land many frames after
/// startup) are still validated, and so deleting + respawning the host
/// during teardown doesn't yield false negatives.
pub(crate) fn check_camera_invariants(
    new_cams: Query<(Entity, Option<&RenderTarget>), (Added<Camera3d>, Without<SceneCamera>)>,
) {
    for (entity, target) in &new_cams {
        let targets_window = matches!(target, None | Some(RenderTarget::Window(_)));
        if targets_window {
            // Warn loudly but don't panic: a concrete window camera without
            // the intent has no declared owner. If a tooling binary really
            // wants a full-window camera, it should still declare SceneCamera;
            // that is the shared contract for render, switching and viewport
            // ownership.
            warn!(
                "WorkbenchPlugin: Camera3d {entity:?} targets the window without \
                 `lunco_render::SceneCamera`; declare the camera intent at its \
                 spawn/translation site instead of relying on Workbench inference."
            );
        }
    }
}

/// Sentinel — runs once a couple of seconds after startup and verifies
/// there's exactly one `PrimaryEguiContext` in the world.
///
/// The grace period covers binaries that spawn the host asynchronously —
/// they'll have done so by the time this
/// fires. After that, anything other than 1 is a bug worth panicking
/// over in debug builds.
pub(crate) fn check_host_invariant_once(
    hosts: Query<(), With<PrimaryEguiContext>>,
    time: Res<Time>,
    mut done: Local<bool>,
) {
    if *done || time.elapsed_secs() < 1.0 {
        return;
    }
    *done = true;
    let n = hosts.iter().count();
    if n != 1 {
        warn!(
            "WorkbenchPlugin: expected exactly 1 `PrimaryEguiContext`, found {n}. \
             Was a stray (Camera2d, PrimaryEguiContext) spawned outside \
             `ensure_egui_host`? See `lunco-workbench/src/viewport.rs`."
        );
    }
}

/// Turn OFF bevy_egui's built-in pointer-capture backend on the primary egui
/// context. Its `capture_pointer_input_system` emits a top-priority
/// `bevy_picking` hit over the WHOLE egui context viewport whenever egui
/// `wants_pointer_input()` — and in egui-dock "Build" mode the central
/// `ViewportPanel` leaf makes egui want the pointer over the 3D region, so that
/// blanket capture suppressed every scene pick (clicks never reached the 3D).
/// We replace it with [`egui_viewport_aware_picking`], which captures only over
/// real chrome and never over the live viewport rect. Idempotent; the change
/// guard keeps it from dirtying the component every frame.
pub(crate) fn disable_egui_pointer_capture(
    mut q: Query<&mut bevy_egui::EguiContextSettings, With<PrimaryEguiContext>>,
) {
    for mut s in q.iter_mut() {
        if s.capture_pointer_input {
            s.capture_pointer_input = false;
        }
    }
}

/// Clear the pick gate's per-frame inputs. Runs in `First`, **unconditionally**,
/// so the reset happens on every frame — including frames where the egui pass is
/// skipped (window occluded / minimized, or a host that doesn't call
/// `render_workbench`). That is what makes the gate's input lifetime honest:
/// `rendered == false` then tells [`resolve_scene_pointer`] to hold its previous
/// answer rather than resolve against empty inputs.
pub(crate) fn reset_scene_pick_gate(mut gate: ResMut<ScenePickGate>) {
    gate.begin_frame();
}

/// Collapse egui's own geometry + this frame's dock/panel rects into the single
/// resolved [`SceneTarget`] that [`track_egui_focus`] (→ `EguiFocus.wants_pointer`)
/// and [`egui_viewport_aware_picking`] read. Runs in PostUpdate after the egui pass,
/// ordered BEFORE both consumers.
///
/// The decision and press-latch live in the pure
/// `lunco_workbench_core::scene_pick` contract. This system's only job is to
/// read egui's `Context` and hand that contract the inputs.
pub(crate) fn resolve_scene_pointer(
    mut gate: ResMut<ScenePickGate>,
    mut q: Query<&mut bevy_egui::EguiContext, With<PrimaryEguiContext>>,
    viewport: Option<Res<SceneViewport>>,
) {
    let mut state = EguiPointerState {
        main_scene_blocked: viewport
            .as_deref()
            .and_then(SceneViewport::exposed_camera)
            .is_none(),
        ..Default::default()
    };
    for mut ctx in q.iter_mut() {
        let c = ctx.get_mut();
        state.over_egui |= c.is_pointer_over_egui();
        state.over_egui_overlay |= c
            .pointer_hover_pos()
            .and_then(|pos| c.layer_id_at(pos))
            .is_some_and(|layer| layer.order != egui::Order::Background);
        state.using_pointer |= c.egui_is_using_pointer();
        // `pointer_hover_pos()` — NOT `pointer_interact_pos()`, which egui keeps
        // alive after `PointerGone` and would have the gate resolving against a
        // cursor that has left the window entirely.
        state.hover_pos = state.hover_pos.or_else(|| c.pointer_hover_pos());
        state.any_down |= c.input(|i| i.pointer.any_down());
    }
    let scene_press = gate.resolve(state);
    if scene_press {
        // A scene click is the explicit handoff from an egui editor/control to
        // the interactive simulation. egui retains the last focused TextEdit
        // even after its panel is hidden by a perspective switch; surrendering
        // that focus at the scene press keeps the shared keyboard map live for
        // possession and vessel control without weakening text-field capture.
        for mut ctx in q.iter_mut() {
            ctx.get_mut().memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
        }
    }
}

/// Scene-vs-chrome-aware egui picking backend — the replacement for bevy_egui's
/// blanket capture (disabled by [`disable_egui_pointer_capture`]).
///
/// Emits a high-order `bevy_picking` hit for the egui context entity ONLY when the
/// pointer is over chrome, i.e. NOT over the main 3D scene. It reads the single
/// resolved [`ScenePickGate::over_main_scene`] computed by [`resolve_scene_pointer`]
/// (which runs just before this), so:
///   • over chrome → egui hit wins → the 3D pick is suppressed;
///   • over an offscreen preview panel (USD) → still a capture hit: that panel owns
///     its own input and mesh hits must not fire *behind* its image. That hit
///     sits just above the live scene and its overlay layer, beneath every
///     preview camera, so preview-owned tools such as the transform gizmo
///     keep their hits through it;
///   • over the main scene (viewport leaf, full-window View centre) → no egui hit →
///     bevy_picking's mesh hit reaches the scene observers.
/// Mirrors bevy_egui's own `capture_pointer_input_system` (PostUpdate, hit with no
/// world position so consumers can tell chrome from a real mesh pick). Unlike the
/// stock capture it does NOT gate on `egui_wants_pointer_input()` (button-masked —
/// see [`resolve_scene_pointer`]); the resolved signal is unconditional.
pub(crate) fn egui_viewport_aware_picking(
    pointers: Query<(
        &bevy::picking::pointer::PointerId,
        &bevy::picking::pointer::PointerLocation,
    )>,
    egui_q: Query<(Entity, &Camera), With<PrimaryEguiContext>>,
    gate: Res<ScenePickGate>,
    picking_order: Option<Res<bevy_egui::EguiPickingOrder>>,
    mut out: MessageWriter<bevy::picking::backend::PointerHits>,
) {
    use bevy::camera::NormalizedRenderTarget;
    use bevy::picking::backend::{HitData, PointerHits};

    let extra = picking_order.map(|o| o.0).unwrap_or(0.6);
    for (id, loc) in pointers
        .iter()
        .filter_map(|(i, p)| p.location.as_ref().map(|l| (i, l)))
    {
        let NormalizedRenderTarget::Window(_) = loc.target else {
            continue;
        };
        for (entity, camera) in egui_q.iter() {
            // Pointer must be inside the egui camera's viewport (full window).
            let Some(vp) = camera.physical_viewport_rect() else {
                continue;
            };
            if !vp.as_rect().contains(loc.position) {
                continue;
            }
            // `resolve_scene_pointer` (runs just before this) has already collapsed
            // scene/native-UI/egui ownership into one latched decision. Let the
            // native scene or UI backend deliver its own hit. Otherwise emit a capture hit
            // UNCONDITIONALLY. We must NOT gate on `egui_wants_pointer_input()`
            // here: its `&& !any_down()` clause returns false at the instant of a
            // press over a panel background/label, which let the gizmo/hover pick
            // leak through chrome on click.
            if gate.over_main_scene() || gate.over_native_ui() {
                continue;
            }
            let base_order = if matches!(gate.resolved(), Some(SceneTarget::Offscreen(_))) {
                SCENE_OVERLAY_CAMERA_ORDER
            } else {
                camera.order
            };
            out.write(PointerHits::new(
                *id,
                vec![(entity, HitData::new(entity, 0.0, None, None))],
                base_order as f32 + extra,
            ));
        }
    }
}

/// Relay egui's input-capture flags into the ECS as [`lunco_control_core::EguiFocus`].
///
/// egui reads its own copy of the winit events and never removes anything from
/// Bevy's `ButtonInput`, so raw scene-input systems (keyboard driving, camera
/// orbit, scroll-zoom) would otherwise fire even while an egui text field is
/// focused or the pointer is over a panel. This publishes `wants_keyboard` (from
/// egui's `wants_keyboard_input()`) and `wants_pointer` (the negation of the
/// resolved [`ScenePickGate::over_main_scene`] — see [`resolve_scene_pointer`],
/// NOT the button-masked `egui_wants_pointer_input()`) so those systems can gate
/// on `EguiFocus` without depending on `bevy_egui`.
///
/// Runs in `PostUpdate` after `EguiPostUpdateSet::ProcessOutput` (same slot as
/// the picking backend) so the flags are this-frame-fresh; consumers in `Update`
/// read them one frame later, which is imperceptible for held input.
pub(crate) fn track_egui_focus(
    mut focus: ResMut<lunco_control_core::EguiFocus>,
    mut q: Query<&mut bevy_egui::EguiContext, With<PrimaryEguiContext>>,
    gate: Res<ScenePickGate>,
) {
    // Pointer gate: egui owns the pointer whenever it is NOT over the main 3D
    // scene. The gate has already resolved that (this-frame, mode-aware,
    // occlusion-aware) AND latched ownership on press, so a drag that started on an
    // egui widget keeps the pointer for its whole duration even as the cursor
    // travels over the viewport — and vice versa. We do NOT use
    // `egui_wants_pointer_input()`: its `&& !any_down()` clause drops to false at
    // the instant of a press over a panel background/label, which leaked scene picks
    // / camera-orbit through chrome on click.
    let ptr = !gate.over_main_scene();

    // Keyboard still comes straight from egui focus (a focused text field).
    let mut kb = false;
    for mut ctx in q.iter_mut() {
        kb |= ctx.get_mut().egui_wants_keyboard_input();
    }

    // Change-guarded so the resource isn't dirtied every frame.
    if focus.wants_keyboard != kb || focus.wants_pointer != ptr {
        focus.wants_keyboard = kb;
        focus.wants_pointer = ptr;
    }
}

/// Sub-plugin auto-added by `WorkbenchPlugin`. Wires the egui host,
/// the panel-rect tracking, the `Camera::viewport` sync, and the
/// invariant sentinels.
fn filter_context_action_events(
    input: &mut egui::RawInput,
    keys: &[egui::Key],
    route_to_scene: bool,
) {
    if route_to_scene {
        input.events.retain(|event| {
            !matches!(event,
            egui::Event::Key { key, physical_key, .. }
                if keys.contains(&physical_key.unwrap_or(*key)))
        });
    }
}

/// Route authored context-action keys to the possessed scene before egui can
/// use the same key for focus traversal. Bevy's physical input remains intact;
/// an actual focused UI editor retains its complete keyboard stream.
fn reserve_scene_context_actions(
    settings: Res<lunco_input_core::ActiveInputBindings>,
    controllers: Query<
        (),
        (
            With<lunco_control_core::ControlLink>,
            With<lunco_control_core::IntentState>,
        ),
    >,
    mut contexts: Query<
        (&mut bevy_egui::EguiInput, &mut bevy_egui::EguiContext),
        With<PrimaryEguiContext>,
    >,
) {
    if controllers.is_empty() {
        return;
    }
    // The existing input-bindings status owner reports invalid settings. An
    // invalid map has no scene actions to reserve from the UI.
    let Ok(bindings) = settings.key_bindings() else {
        return;
    };
    let keys = bindings
        .iter()
        .filter(|(intent, _)| lunco_control_core::UserIntent::CONTEXT_ACTIONS.contains(intent))
        .flat_map(|(_, keys)| keys.iter())
        .filter_map(bevy_egui::helpers::bevy_to_egui_physical_key)
        .collect::<Vec<_>>();
    for (mut input, mut context) in &mut contexts {
        let route = !context.get_mut().egui_wants_keyboard_input();
        filter_context_action_events(&mut input.0, &keys, route);
    }
}

pub struct WorkbenchViewportPlugin;

fn apply_viewport_panel_measurement(
    trigger: On<ViewportPanelMeasured>,
    mut rects: ResMut<PanelRects>,
    mut gate: ResMut<ScenePickGate>,
) {
    rects.record(VIEWPORT_PANEL_ID, trigger.rect);
    gate.record_scene_leaf(SceneTarget::MainViewport, trigger.over_scene);
}

impl Plugin for WorkbenchViewportPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<lunco_control_core::LunCoControlPlugin>() {
            app.add_plugins(lunco_control_core::LunCoControlPlugin);
        }
        if !app.is_plugin_added::<lunco_input_core::InputBindingsPlugin>() {
            app.add_plugins(lunco_input_core::InputBindingsPlugin);
        }
        if !app.is_plugin_added::<lunco_status_core::status_bus::StatusBusPlugin>() {
            app.add_plugins(lunco_status_core::status_bus::StatusBusPlugin);
        }
        app.init_resource::<PanelRects>()
            .init_resource::<ScenePickGate>()
            .init_resource::<ViewportPlaceholder>()
            .init_resource::<InputBindingsStatus>()
            .add_observer(apply_viewport_panel_measurement)
            // The host spawns the scene-overlay context with this pass, so the
            // pass exists even in a workbench whose plugins draw no overlay.
            .init_schedule(SceneOverlayContextPass)
            .add_systems(Startup, ensure_egui_host)
            .add_systems(
                PreUpdate,
                admit_world_view_rays
                    .after(RayMap::repopulate)
                    .in_set(PickingSystems::ProcessInput)
                    .run_if(resource_exists::<RayMap>),
            )
            .add_systems(
                PreUpdate,
                reserve_scene_context_actions
                    .after(bevy_egui::EguiInputSet::WriteEguiEvents)
                    .before(bevy_egui::EguiPreUpdateSet::BeginPass),
            )
            .add_systems(Update, report_input_bindings_status)
            // Clear the pick gate's per-frame inputs. `First` — NOT the egui pass —
            // because this must happen even on frames where the egui pass is
            // skipped; that's what lets `resolve_scene_pointer` tell "no inputs"
            // from "stale inputs" and hold instead of resolving against garbage.
            // (`PanelRects` is deliberately NOT cleared here: its consumers run in
            // `Update`, before the egui pass writes it. It is cleared at the top of
            // `render_workbench` instead.)
            .add_systems(First, reset_scene_pick_gate)
            .add_systems(Update, (check_camera_invariants, check_host_invariant_once))
            // Keep bevy_egui's blanket pointer-capture OFF; we provide our own
            // viewport-aware backend instead (so the egui-dock ViewportPanel leaf
            // doesn't suppress 3D picking over the scene).
            .add_systems(Update, disable_egui_pointer_capture)
            .add_systems(
                PostUpdate,
                sync_egui_host_framebuffer
                    .after(lunco_render::RenderCameraBindingSet)
                    .after(lunco_viewport_core::SceneViewportSet::Reconcile),
            )
            // Resolve the per-frame scene-vs-chrome signal from the render fold +
            // egui geometry. PostUpdate after the egui pass, BEFORE the two
            // consumers below (which read the resolved `pointer_over_scene`).
            .add_systems(
                PostUpdate,
                resolve_scene_pointer
                    .after(bevy_egui::EguiPostUpdateSet::ProcessOutput)
                    .after(lunco_viewport_core::SceneViewportSet::Reconcile)
                    .before(egui_viewport_aware_picking)
                    .before(track_egui_focus),
            )
            // Custom egui picking backend. PostUpdate after the egui pass so the
            // resolved scene-vs-chrome signal is this-frame fresh (mirrors
            // bevy_egui's own capture system's schedule).
            .add_systems(
                PostUpdate,
                egui_viewport_aware_picking.after(bevy_egui::EguiPostUpdateSet::ProcessOutput),
            )
            // Publish the pointer/keyboard gate into `EguiFocus` (same post-egui
            // slot) so raw scene-input systems can gate on it. See `track_egui_focus`.
            .add_systems(
                PostUpdate,
                track_egui_focus.after(bevy_egui::EguiPostUpdateSet::ProcessOutput),
            )
            .add_systems(
                PostUpdate,
                apply_workbench_viewport.in_set(lunco_viewport_core::SceneViewportSet::Publish),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::CameraOutputMode;

    #[test]
    fn standalone_pointer_resolution_does_not_require_scene_viewport() {
        let mut app = App::new();
        app.init_resource::<ScenePickGate>()
            .add_systems(Update, resolve_scene_pointer);
        app.update();
        assert!(!app.world().resource::<ScenePickGate>().over_main_scene());
    }

    #[test]
    fn context_action_keys_do_not_move_ui_focus_while_driving() {
        let event = |key| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut input = egui::RawInput {
            events: vec![event(egui::Key::Tab), event(egui::Key::Space)],
            ..Default::default()
        };
        let mut editing = input.clone();
        filter_context_action_events(&mut editing, &[egui::Key::Tab], false);
        assert_eq!(
            editing.events.len(),
            2,
            "text entry keeps normal keyboard traversal"
        );
        filter_context_action_events(&mut input, &[egui::Key::Tab], true);
        assert_eq!(
            input.events.len(),
            1,
            "a viewport action must not also navigate UI focus"
        );
        assert!(matches!(
            input.events[0],
            egui::Event::Key {
                key: egui::Key::Space,
                ..
            }
        ));
    }

    #[test]
    fn scene_overlay_context_reads_no_input() {
        let settings = scene_overlay_context_settings();
        let input = &settings.input_system_settings;
        assert!(!settings.capture_pointer_input);
        assert!(
            !settings.run_manually,
            "bevy_egui runs the overlay every frame"
        );
        for enabled in [
            input.run_write_modifiers_keys_state_system,
            input.run_write_window_pointer_moved_messages,
            input.run_write_pointer_button_messages,
            input.run_write_window_touch_messages_system,
            input.run_write_non_window_pointer_moved_messages_system,
            input.run_write_mouse_wheel_messages_system,
            input.run_write_pinch_gesture_messages_system,
            input.run_write_non_window_touch_messages_system,
            input.run_write_keyboard_input_messages_system,
            input.run_write_ime_messages_system,
            input.run_write_file_dnd_messages_system,
        ] {
            assert!(!enabled);
        }
    }

    #[test]
    fn egui_host_camera_uses_the_shared_scene_target_contract() {
        let camera = egui_host_camera();
        let overlay = scene_overlay_camera();

        // Scene (0), then its labels, then the chrome; both egui cameras
        // composite into the shared scene target without clearing it.
        assert!(0 < overlay.order && overlay.order < camera.order);
        assert_eq!(overlay.order, SCENE_OVERLAY_CAMERA_ORDER);
        assert_eq!(camera.order, EGUI_HOST_CAMERA_ORDER);
        assert!(matches!(overlay.clear_color, ClearColorConfig::None));
        assert!(matches!(camera.clear_color, ClearColorConfig::None));
        assert!(matches!(
            camera.output_mode,
            CameraOutputMode::Write {
                blend_state: None,
                clear_color: ClearColorConfig::Default,
            }
        ));
    }

    #[test]
    fn egui_framebuffer_follows_binding_replacement_and_backend_changes() {
        use bevy::render::render_resource::TextureUsages;

        let mut app = App::new();
        app.init_resource::<SceneViewport>()
            .add_systems(PostUpdate, sync_egui_host_framebuffer);
        let raster_usages = CameraMainTextureUsages::default();
        let ray_usages = raster_usages.with(TextureUsages::STORAGE_BINDING);
        let host = app
            .world_mut()
            .spawn((Camera2d, WorkbenchEguiHost, Msaa::Sample4))
            .id();
        let raster = app
            .world_mut()
            .spawn((Camera3d::default(), SceneCamera::default(), Msaa::Sample2))
            .id();
        let ray = app
            .world_mut()
            .spawn((
                Camera3d::default(),
                SceneCamera::default(),
                Msaa::Off,
                Hdr,
                ray_usages,
            ))
            .id();
        app.world_mut()
            .resource_mut::<SceneViewport>()
            .active_camera = Some(ray);
        app.update();
        assert_eq!(
            app.world().get::<CameraMainTextureUsages>(host).unwrap().0,
            ray_usages.0
        );
        assert_eq!(*app.world().get::<Msaa>(host).unwrap(), Msaa::Off);
        assert!(app.world().get::<Hdr>(host).is_some());

        // Neither camera changes: selection of an existing camera must wake
        // synchronization itself, including when simulation is paused.
        app.update();
        app.world_mut()
            .resource_mut::<SceneViewport>()
            .active_camera = Some(raster);
        app.update();
        assert_eq!(
            app.world().get::<CameraMainTextureUsages>(host).unwrap().0,
            raster_usages.0
        );
        assert_eq!(*app.world().get::<Msaa>(host).unwrap(), Msaa::Sample2);
        assert!(app.world().get::<Hdr>(host).is_none());

        // A same-camera backend change and HDR removal must also replace the
        // shared key, rather than leave a persistent load-preserving UI texture.
        app.world_mut()
            .entity_mut(raster)
            .insert((ray_usages, Hdr, Msaa::Off));
        app.update();
        assert_eq!(
            app.world().get::<CameraMainTextureUsages>(host).unwrap().0,
            ray_usages.0
        );
        assert!(app.world().get::<Hdr>(host).is_some());
        app.world_mut().entity_mut(raster).remove::<Hdr>();
        app.update();
        assert!(app.world().get::<Hdr>(host).is_none());

        // Scene reload retires the previous camera before its replacement exists.
        app.world_mut().despawn(raster);
        app.world_mut()
            .resource_mut::<SceneViewport>()
            .active_camera = None;
        app.update();
        let replacement = app
            .world_mut()
            .spawn((Camera3d::default(), SceneCamera::default(), Msaa::Sample4))
            .id();
        app.world_mut()
            .resource_mut::<SceneViewport>()
            .active_camera = Some(replacement);
        app.update();
        assert_eq!(
            app.world().get::<CameraMainTextureUsages>(host).unwrap().0,
            raster_usages.0
        );
        assert_eq!(*app.world().get::<Msaa>(host).unwrap(), Msaa::Sample4);
        assert!(app.world().get::<Hdr>(host).is_none());
    }

    #[test]
    fn invalid_input_settings_do_not_panic_egui_host_startup() {
        let mut app = App::new();
        app.init_resource::<EguiGlobalSettings>()
            .insert_resource(lunco_input_core::ActiveInputBindings(
                InputBindingsSettings {
                    look_button: Some(String::new()),
                    ..Default::default()
                },
            ))
            .add_plugins(lunco_status_core::status_bus::StatusBusPlugin)
            .init_resource::<InputBindingsStatus>()
            .add_systems(Startup, ensure_egui_host);

        app.update();

        let mut hosts = app.world_mut().query::<&WorkbenchEguiHost>();
        let host_count = hosts.iter(app.world()).count();
        assert_eq!(host_count, 1);

        let bus = app.world().resource::<StatusBus>();
        assert!(bus.history().any(|event| {
            event.source == INPUT_SOURCE
                && event.level == StatusLevel::Warn
                && event.message.contains("settings are corrected")
        }));
    }

    #[test]
    fn input_status_warning_clears_after_settings_are_corrected() {
        let mut app = App::new();
        app.add_plugins(lunco_status_core::status_bus::StatusBusPlugin)
            .insert_resource(lunco_input_core::ActiveInputBindings(
                InputBindingsSettings {
                    look_button: Some(String::new()),
                    ..Default::default()
                },
            ))
            .init_resource::<InputBindingsStatus>()
            .add_systems(Update, report_input_bindings_status);

        app.update();
        assert!(app.world().resource::<InputBindingsStatus>().unavailable);

        app.world_mut()
            .resource_mut::<lunco_input_core::ActiveInputBindings>()
            .look_button = Some("Right".to_string());
        app.update();

        assert!(!app.world().resource::<InputBindingsStatus>().unavailable);
        let bus = app.world().resource::<StatusBus>();
        assert!(bus.history().any(|event| {
            event.source == INPUT_SOURCE
                && event.level == StatusLevel::Info
                && event.message.contains("controls are available")
        }));
    }

    // ── SceneViewport layout contribution ──────────────────────────────────

    #[test]
    fn docked_viewport_keeps_scene_full_window() {
        let mut layout = crate::WorkbenchLayout::default();
        layout.center.push(VIEWPORT_PANEL_ID);

        let (visible, rect) = resolve_scene_viewport_layout(Some(&layout));

        assert!(visible);
        assert_eq!(rect, None);
    }

    #[test]
    fn docked_viewport_does_not_wait_for_leaf_measurement() {
        let mut layout = crate::WorkbenchLayout::default();
        layout.center.push(VIEWPORT_PANEL_ID);

        let (visible, rect) = resolve_scene_viewport_layout(Some(&layout));

        assert!(visible);
        assert_eq!(rect, None);
    }

    #[test]
    fn design_layout_never_paints_scene() {
        struct DesignPanel;
        impl Panel for DesignPanel {
            fn id(&self) -> PanelId {
                PanelId("design-fixture")
            }
            fn title(&self) -> String {
                "Design fixture".into()
            }
            fn default_slot(&self) -> PanelSlot {
                PanelSlot::Center
            }
            fn render(&mut self, _ui: &mut egui::Ui, _ctx: &mut PanelCtx) {}
        }
        let mut layout = crate::WorkbenchLayout::default();
        // Register the real panel and materialize its dock, rather than only
        // declaring an unavailable slot with no central content.
        layout.register(DesignPanel);

        let (visible, rect) = resolve_scene_viewport_layout(Some(&layout));

        assert!(!visible);
        assert_eq!(rect, None);
    }

    struct SceneBackedPerspective;

    impl lunco_workbench_core::Perspective for SceneBackedPerspective {
        fn id(&self) -> lunco_workbench_core::PerspectiveId {
            lunco_workbench_core::PerspectiveId::new("scene_backed")
        }

        fn title(&self) -> String {
            "Scene backed".into()
        }

        fn scene_visible_when_docked(&self) -> bool {
            true
        }

        fn layout(&self) -> lunco_workbench_core::PerspectiveLayoutPlan {
            lunco_workbench_core::PerspectiveLayoutPlan::new()
        }
    }

    #[test]
    fn scene_backed_perspective_keeps_scene_with_transient_panel() {
        let mut layout = crate::WorkbenchLayout::default();
        layout.register_perspective(SceneBackedPerspective);
        layout.right_inspector.push(PanelId("command_deck"));

        let (visible, rect) = resolve_scene_viewport_layout(Some(&layout));

        assert!(visible);
        assert_eq!(rect, None);
    }
}
