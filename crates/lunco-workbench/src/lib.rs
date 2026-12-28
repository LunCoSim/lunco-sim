//! # lunco-workbench
//!
//! LunCoSim's own workbench shell. Renders the standard engineering-IDE
//! layout documented in `docs/architecture/11-workbench.md`:
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────┐
//! │ menu bar                                                    │
//! ├─────────────────────────────────────────────────────────────┤
//! │ perspective tabs                                            │
//! ├───┬─────────────────────────────────────────────────────────┤
//! │ A │                                                         │
//! │ c │      egui_dock tree                                     │
//! │ t │      (drag-to-rearrange, split, tabs, float)            │
//! │ . │                                                         │
//! ├───┴─────────────────────────────────────────────────────────┤
//! │ status bar                                                  │
//! └─────────────────────────────────────────────────────────────┘
//! ```
//!
//! Powered by [`egui_dock`] under the hood — drag tabs to rearrange,
//! split panels by dragging to the edge, double-click to maximise,
//! float into separate windows. The host app stays decoupled: each
//! panel is just an implementor of [`Panel`].
//!
//! ## What this crate ships today
//!
//! - [`Panel`] trait: minimal render contract (`id`, `title`,
//!   `default_slot`, `render(&mut Ui, &mut PanelCtx)`)
//! - [`WorkbenchLayout`] resource wrapping `egui_dock::DockState`
//! - Perspective presets (slot-assignment DSL) — see [`Perspective`]
//! - Auto-add of `bevy_egui::EguiPlugin` if the host hasn't
//!
//! ## What's persisted across restarts
//!
//! - **Window geometry** (size / position / maximized) — global default
//!   in the OS config directory via `lunco-settings`. See
//!   [`lunco_workbench_window::WindowPersistencePlugin`].
//! - **Per-Twin UI state** (active perspective, open documents, dock trees,
//!   runtime views) — `<twin>/.lunco/workspace.json`. See
//!   [`lunco_workbench_state`].
//!
//! Dock trees and per-perspective instance-center intent are persisted by
//! `lunco-workbench-state`; user rearrangements survive policy reevaluation.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use egui_dock::{DockArea, Style, TabViewer, widgets::tab_viewer::OnCloseResponse};
use lunco_command_contracts::{Ack, OpId, Reject};
use lunco_core::{ActiveCommandId, CommandOutcome, CommandResults, on_command, register_commands};
use lunco_settings::{AppSettingsExt, SettingsSection};
use lunco_workbench_core::commands::{CloseTab, FocusPanel, OpenTab, OpenTabPreserveFocus};
use lunco_workbench_core::presentation::{HelpAnchors, ViewportPlaceholder};
use lunco_workbench_core::scene::{CurrentSceneName, CurrentScenePath};
use lunco_workbench_core::scene_pick::ScenePickGate;
use lunco_workbench_core::tabs::PendingTabCloses;
use lunco_workbench_core::uri::UriRegistry;
use lunco_workbench_core::viewport::{PanelRects, VIEWPORT_PANEL_ID};
use lunco_workbench_core::{
    ApplicationOverlayRenderSet, InstancePanel, MenuCtx, Panel, PanelCtx, PanelId, PanelMenuGroup,
    PanelRenderTarget, PanelScrollPolicy, PanelSlot, PanelSurfaceStyle, Perspective, PerspectiveId,
    TabId, UndoProbeCtx, WorkbenchMenuRegistry, WorkbenchPanelRegistry, WorkbenchRenderSet,
    WorkbenchSnapshot, WorkbenchSnapshotPublishSet,
};
use lunco_workbench_widgets::{UiIcon, icon_button_sized, text_editor};
use std::collections::HashMap;
use std::sync::Arc;

mod accessibility;
mod authored_panels;
mod authored_perspectives;
mod connect_link;
#[cfg(not(target_arch = "wasm32"))]
mod frame_pacing;
mod interface_scale;
mod keybindings;
mod keybindings_panel;
mod layout_render;
mod navigation;
mod recent_events;
mod render;
mod resource_preview;
mod tab_menu;
mod twin_settings;
mod ui_refresh;
mod viewport;

use lunco_workbench_layout::sanitize_dock_fractions;
pub(crate) use lunco_workbench_layout::{WorkbenchLayout, WorkbenchLayoutStateProvider};
pub use render::menu_popup_max_width;
pub(crate) use render::{
    PanelTabViewer, TopMenuMode, dock_group_rects, measured_menu_row_width,
    measured_titlebar_right_width, menu_item, needs_full_backdrop, new_document_menu_label,
    perspective_help_anchor, perspective_switcher_tabs, render_custom_menus, render_edit_menu,
    render_help_menu, render_network_menu, render_perspective_menu, render_settings_menu,
    render_status_bar_inner, render_time_menu, run_menu_callback, scene_camera_is_exposed,
    top_menu_mode, truncate_title_to_width, vacant_leaf_rect,
};
use render::{
    register_graphics_settings_menu, register_workbench_appearance_settings_menu, render_workbench,
};

pub mod control_status;
pub mod perspective_command;
pub mod theme_command;
pub use interface_scale::SetInterfaceScale;
pub use recent_events::PostRecentEvent;
pub use tab_menu::ChooseTabMenuItem;

/// Desired pixel widths for the side / right dock panes. Read each
/// frame by [`WorkbenchLayout::enforce_fixed_widths`] which rewrites
/// the relevant split fractions so the panes stay at a constant
/// absolute size as the window resizes — instead of scaling
/// proportionally, which is egui_dock's default fraction-based
/// behaviour.
///
/// Defaults are sized for "comfortable to read at default zoom" and
/// match common IDE chrome (VS Code's sidebar at 280 px, inspector
/// at 320 px).
#[derive(Resource, Debug, Clone, Copy)]
pub struct DockSizes {
    /// Target width in screen-space pixels for the left-hand side
    /// browser pane.
    pub side_browser_px: f32,
    /// Target width in screen-space pixels for the right-hand
    /// inspector pane.
    pub right_inspector_px: f32,
}

impl Default for DockSizes {
    fn default() -> Self {
        Self {
            side_browser_px: 280.0,
            right_inspector_px: 320.0,
        }
    }
}

/// Name of the binary actually running, for the Help menu's build line.
///
/// This crate is a source library shared by every workbench app (`luncosim`, `lunica`,
/// …), so it cannot know at compile time which one linked it — `CARGO_BIN_NAME`
/// is set for bin targets and would be wrong (or absent) here. The running
/// executable's own file stem is the one answer that is true in every app, so
/// the luncosim stops introducing itself as Lunica.
///
/// Resolved once: the path cannot change while the process lives.
fn running_app_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
                // A stripped/unreadable `/proc/self/exe` is possible; the crate
                // name is a truthful fallback, unlike a hardcoded app name.
                .unwrap_or_else(|| env!("CARGO_PKG_NAME").to_string())
                .replace("luncosim", "LunCoSim")
        }
        // On the web there is no executable path; the bundle name is the
        // closest true answer and is set by the build script per app.
        #[cfg(target_arch = "wasm32")]
        {
            "LunCoSim".to_string()
        }
    })
}

fn registered_instance_kind(layout: &WorkbenchLayout, id: &str) -> Result<PanelId, Reject> {
    layout
        .instance_panels
        .keys()
        .copied()
        .find(|kind| kind.as_str() == id)
        .ok_or_else(|| {
            let message = format!("No workbench instance panel kind `{id}` is registered");
            warn!("{message}");
            Reject::InvalidOp(message)
        })
}

#[on_command(OpenTab)]
fn on_open_tab(
    trigger: On<OpenTab>,
    layout: Option<ResMut<WorkbenchLayout>>,
    mut pending: ResMut<PendingTabRequests>,
    active: Res<ActiveCommandId>,
) -> CommandOutcome {
    let ev = trigger.event().clone();
    if let Some(mut layout) = layout {
        let kind = match registered_instance_kind(&layout, &ev.kind) {
            Ok(kind) => kind,
            Err(reject) => return CommandOutcome::Rejected(reject),
        };
        layout.open_instance(kind, ev.instance);
    } else {
        pending.0.push(TabRequest::Open(ev, active.get()));
        return CommandOutcome::Pending;
    }
    CommandOutcome::Succeeded(Ack::new(OpId::new()))
}

fn on_open_tab_preserve_focus(
    trigger: On<OpenTabPreserveFocus>,
    layout: Option<ResMut<WorkbenchLayout>>,
    mut pending: ResMut<PendingTabRequests>,
) {
    let ev = *trigger.event();
    if let Some(mut layout) = layout {
        layout.open_instance_without_focus(ev.kind, ev.instance, ev.restore);
    } else {
        pending.0.push(TabRequest::OpenPreserveFocus(ev));
    }
}

#[on_command(CloseTab)]
fn on_close_tab(
    trigger: On<CloseTab>,
    layout: Option<ResMut<WorkbenchLayout>>,
    mut pending: ResMut<PendingTabRequests>,
    active: Res<ActiveCommandId>,
) -> CommandOutcome {
    let ev = trigger.event().clone();
    if let Some(mut layout) = layout {
        let kind = match registered_instance_kind(&layout, &ev.kind) {
            Ok(kind) => kind,
            Err(reject) => return CommandOutcome::Rejected(reject),
        };
        layout.close_instance(kind, ev.instance);
    } else {
        pending.0.push(TabRequest::Close(ev, active.get()));
        return CommandOutcome::Pending;
    }
    CommandOutcome::Succeeded(Ack::new(OpId::new()))
}

#[derive(Clone)]
enum TabRequest {
    Open(OpenTab, Option<u64>),
    OpenPreserveFocus(OpenTabPreserveFocus),
    Close(CloseTab, Option<u64>),
}

/// Layout mutations raised by egui controls are committed by `Update`, after
/// the complete egui multipass run. Mutating the dock while egui is replaying
/// a layout pass makes the same rectangle contain a different widget on pass
/// two, which is precisely the `Widget rect changed id between passes` warning
/// and can also make a click run twice.
#[derive(Clone)]
enum LayoutRequest {
    Reset,
    FocusPanel(PanelId),
    RemoveSingleton(PanelId),
    ActivatePerspective(String),
}

#[derive(Resource, Default)]
struct PendingLayoutRequests(Vec<LayoutRequest>);

#[derive(Resource, Default)]
struct PendingTabRequests(Vec<TabRequest>);

fn request_close_panel(
    event: On<lunco_workbench_core::RequestClosePanel>,
    mut pending: ResMut<PendingLayoutRequests>,
) {
    pending.0.push(LayoutRequest::RemoveSingleton(event.0));
}

fn drain_pending_tab_requests(
    layout: Option<ResMut<WorkbenchLayout>>,
    mut pending: ResMut<PendingTabRequests>,
    mut results: ResMut<CommandResults>,
) {
    let Some(mut layout) = layout else {
        return;
    };
    for request in std::mem::take(&mut pending.0) {
        let (id, result) = match request {
            TabRequest::Open(ev, id) => (
                id,
                registered_instance_kind(&layout, &ev.kind).map(|kind| {
                    layout.open_instance(kind, ev.instance);
                    Ack::new(OpId::new())
                }),
            ),
            TabRequest::OpenPreserveFocus(ev) => {
                layout.open_instance_without_focus(ev.kind, ev.instance, ev.restore);
                continue;
            }
            TabRequest::Close(ev, id) => (
                id,
                registered_instance_kind(&layout, &ev.kind).map(|kind| {
                    layout.close_instance(kind, ev.instance);
                    Ack::new(OpId::new())
                }),
            ),
        };
        if let Some(id) = id {
            results.record_handler_result(id, result);
        }
    }
}

fn drain_pending_layout_requests(
    layout: Option<ResMut<WorkbenchLayout>>,
    mut pending: ResMut<PendingLayoutRequests>,
    mut commands: Commands,
    workspace: Option<Res<WorkspaceResource>>,
    mut choice: Option<ResMut<lunco_workbench_core::ExplicitPerspectiveChoice>>,
    admission: Option<Res<lunco_workbench_core::PerspectiveAdmission>>,
) {
    let Some(mut layout) = layout else {
        return;
    };
    if views_composing(&layout, admission.as_deref()) {
        return;
    }

    for request in std::mem::take(&mut pending.0) {
        match request {
            LayoutRequest::Reset => layout.reset_to_default_layout(),
            LayoutRequest::ActivatePerspective(id) => {
                if layout.activate_perspective_by_str(&id) {
                    record_explicit_perspective(
                        &layout,
                        workspace.as_deref(),
                        choice.as_deref_mut(),
                    );
                } else {
                    perspective_command::report_unknown_perspective(&mut commands, &id);
                }
            }
            LayoutRequest::FocusPanel(id) => {
                focus_registered_panel(&mut layout, id.0);
                record_explicit_perspective(&layout, workspace.as_deref(), choice.as_deref_mut());
            }
            LayoutRequest::RemoveSingleton(id) => {
                if layout
                    .panels
                    .get(&id)
                    .is_some_and(|panel| !panel.closable())
                {
                    continue;
                }
                let preserve_empty_center = layout.center.contains(&id);
                layout.side_browser.retain(|panel| *panel != id);
                layout.side_browser_bottom.retain(|panel| *panel != id);
                layout.center.retain(|panel| *panel != id);
                layout.right_inspector.retain(|panel| *panel != id);
                layout.right_inspector_bottom.retain(|panel| *panel != id);
                layout.bottom.retain(|panel| *panel != id);
                layout.remove_panel_from_dock(id, preserve_empty_center);
            }
        }
    }
}

/// Publish the shell's current layout as the renderer-independent read model.
///
/// The dock remains authoritative for concrete rendering and persistence. The
/// snapshot is the only layout fact domain crates should consume, so they do
/// not acquire a dependency on `egui_dock` or the shell's private resource.
pub(crate) fn publish_workbench_snapshot(layout: &WorkbenchLayout) -> WorkbenchSnapshot {
    let tabs: Vec<TabId> = layout
        .dock
        .iter_all_tabs()
        .map(|(_, tab)| *tab)
        .chain(layout.floating_panels.iter().map(|p| p.tab))
        .collect();
    let focused_tab = layout.focused_tab().copied();
    let visible_tabs: Vec<TabId> = layout
        .dock
        .iter_all_nodes()
        .filter_map(|(_, node)| match node {
            egui_dock::Node::Leaf(leaf) => leaf.tabs.get(leaf.active.0),
            _ => None,
        })
        .copied()
        .chain(layout.floating_panels.iter().map(|p| p.tab))
        .collect();
    let visible_panels = visible_tabs
        .iter()
        .map(|tab| match tab {
            TabId::Singleton(id) => *id,
            TabId::Instance { kind, .. } => *kind,
        })
        .collect();
    let registered_perspectives = layout
        .perspectives
        .iter()
        .map(|perspective| perspective.id())
        .collect();
    let mut docked_panels = Vec::new();
    for tab in &tabs {
        let id = match tab {
            TabId::Singleton(id) => *id,
            TabId::Instance { kind, .. } => *kind,
        };
        if !docked_panels.contains(&id) {
            docked_panels.push(id);
        }
    }
    let mut snapshot = WorkbenchSnapshot::default();
    snapshot.replace(
        layout.active_perspective.clone(),
        focused_tab,
        tabs,
        visible_tabs,
        visible_panels,
        registered_perspectives,
        docked_panels,
    );
    snapshot
}

pub(crate) fn snapshot_for_layout_if_changed(
    layout: &WorkbenchLayout,
    current: &WorkbenchSnapshot,
) -> Option<WorkbenchSnapshot> {
    let same = current.matches_layout_projection(
        layout.active_perspective.clone(),
        layout.focused_tab().copied(),
        layout
            .dock
            .iter_all_tabs()
            .map(|(_, tab)| *tab)
            .chain(layout.floating_panels.iter().map(|p| p.tab)),
        layout
            .dock
            .iter_all_nodes()
            .filter_map(|(_, node)| match node {
                egui_dock::Node::Leaf(leaf) => leaf.tabs.get(leaf.active.0).map(|tab| {
                    (
                        *tab,
                        match tab {
                            TabId::Singleton(id) => *id,
                            TabId::Instance { kind, .. } => *kind,
                        },
                    )
                }),
                _ => None,
            })
            .chain(layout.floating_panels.iter().map(|p| {
                (
                    p.tab,
                    match p.tab {
                        TabId::Singleton(id) => id,
                        TabId::Instance { kind, .. } => kind,
                    },
                )
            })),
        layout
            .perspectives
            .iter()
            .map(|perspective| perspective.id()),
    );
    (!same).then(|| publish_workbench_snapshot(layout))
}

fn sync_workbench_snapshot(layout: Res<WorkbenchLayout>, mut snapshot: ResMut<WorkbenchSnapshot>) {
    if let Some(next) = snapshot_for_layout_if_changed(&layout, &snapshot) {
        *snapshot = next;
    }
}

/// Focus requests emitted while the dock layout is scoped out during egui
/// rendering. Drained on the next `Update`, when `WorkbenchLayout` is present.
#[derive(Resource, Default)]
struct PendingPanelFocus(Vec<String>);

/// No view is composed yet. The first composition replaces the dock, so
/// navigation requested before it waits in the pending queues.
pub(crate) fn views_composing(
    layout: &WorkbenchLayout,
    admission: Option<&lunco_workbench_core::PerspectiveAdmission>,
) -> bool {
    layout.active_perspective().is_none() && admission.is_some_and(|a| a.preparing)
}

#[on_command(FocusPanel)]
fn on_focus_panel(
    trigger: On<FocusPanel>,
    layout: Option<ResMut<WorkbenchLayout>>,
    pending: Option<ResMut<PendingPanelFocus>>,
    workspace: Option<Res<WorkspaceResource>>,
    mut choice: Option<ResMut<lunco_workbench_core::ExplicitPerspectiveChoice>>,
    admission: Option<Res<lunco_workbench_core::PerspectiveAdmission>>,
) {
    // `FocusPanel` is safe to fire at any time (e.g. an asset-browser click
    // before the workbench has finished setting up, or in a host config that
    // doesn't add the full workbench). `WorkbenchLayout` is only present once
    // `WorkbenchPlugin` has run; treat its absence as a no-op rather than
    // panicking — there is no dock to focus into.
    let layout = layout.filter(|layout| !views_composing(layout, admission.as_deref()));
    let Some(mut layout) = layout else {
        if let Some(mut pending) = pending {
            let id = trigger.event().id.clone();
            if !pending.0.contains(&id) {
                pending.0.push(id);
            }
        }
        bevy::log::debug!(
            "[FocusPanel] id={:?} queued until the workbench views are ready",
            trigger.event().id
        );
        return;
    };
    focus_registered_panel(&mut layout, &trigger.event().id);
    record_explicit_perspective(&layout, workspace.as_deref(), choice.as_deref_mut());
}

fn record_explicit_perspective(
    layout: &WorkbenchLayout,
    workspace: Option<&WorkspaceResource>,
    choice: Option<&mut lunco_workbench_core::ExplicitPerspectiveChoice>,
) {
    if let Some(choice) = choice {
        choice.twin_id = workspace.and_then(|w| w.active_twin).map(|id| id.raw());
        choice.id = layout
            .active_perspective
            .as_ref()
            .map(|id| id.as_str().to_owned());
    }
}

fn focus_registered_panel(layout: &mut WorkbenchLayout, want: &str) {
    let preferred_perspective = layout
        .panels
        .iter()
        .find(|(id, _)| id.0 == want)
        .and_then(|(_, panel)| panel.preferred_perspective());
    if let Some(preferred_perspective) = preferred_perspective
        && layout.active_perspective() != Some(preferred_perspective.clone())
        && layout
            .perspectives
            .iter()
            .any(|perspective| perspective.id() == preferred_perspective)
    {
        layout.activate_perspective(preferred_perspective);
    }

    focus_panel_now(layout, want);
}

fn focus_panel_now(layout: &mut WorkbenchLayout, want: &str) {
    // PanelId wraps `&'static str`; we can't construct one from a
    // runtime String, so probe each tab in the dock and match by
    // value.
    let mut hit: Option<PanelId> = None;
    for (_, t) in layout.dock.iter_all_tabs() {
        if let TabId::Singleton(pid) = t {
            if pid.0 == want {
                hit = Some(*pid);
                break;
            }
        }
    }
    if let Some(pid) = hit {
        let ok = layout.focus_singleton(pid);
        bevy::log::info!("[FocusPanel] id={:?} focus_singleton -> {}", want, ok);
    } else {
        // A guided's named anchor is an actionable request, not a promise
        // that the user already opened the panel. Mount the registered panel
        // in its authored default slot, then foreground it. Panels omitted
        // from presets use the side browser when explicitly opened.
        let Some((pid, authored_slot)) = layout
            .panels
            .iter()
            .find(|(pid, _)| pid.0 == want)
            .map(|(pid, panel)| (*pid, panel.default_slot()))
        else {
            bevy::log::warn!("[FocusPanel] id={:?} is not registered", want);
            return;
        };
        let slot = match authored_slot {
            PanelSlot::Hidden => PanelSlot::SideBrowser,
            slot => slot,
        };
        match slot {
            PanelSlot::SideBrowser if !layout.side_browser.contains(&pid) => {
                layout.side_browser.push(pid)
            }
            PanelSlot::Center if !layout.center.contains(&pid) => layout.center.push(pid),
            PanelSlot::RightInspector if !layout.right_inspector.contains(&pid) => {
                layout.right_inspector.push(pid)
            }
            PanelSlot::RightInspectorBottom if !layout.right_inspector_bottom.contains(&pid) => {
                layout.right_inspector_bottom.push(pid)
            }
            PanelSlot::Bottom if !layout.bottom.contains(&pid) => layout.bottom.push(pid),
            PanelSlot::Hidden => unreachable!("hidden panels are normalized above"),
            _ => {}
        }
        let inserted = layout.insert_panel_into_dock(pid, slot);
        let focused = layout.focus_singleton(pid);
        bevy::log::info!(
            "[FocusPanel] id={:?} opened (inserted={inserted}) and focused={focused}",
            want
        );
    }
}

fn drain_pending_panel_focus(
    mut pending: ResMut<PendingPanelFocus>,
    mut layout: ResMut<WorkbenchLayout>,
    admission: Option<Res<lunco_workbench_core::PerspectiveAdmission>>,
    workspace: Option<Res<WorkspaceResource>>,
    mut choice: Option<ResMut<lunco_workbench_core::ExplicitPerspectiveChoice>>,
) {
    if pending.0.is_empty() || views_composing(&layout, admission.as_deref()) {
        return;
    }
    for id in std::mem::take(&mut pending.0) {
        focus_registered_panel(&mut layout, &id);
        record_explicit_perspective(&layout, workspace.as_deref(), choice.as_deref_mut());
    }
}

register_commands!(on_focus_panel, on_open_tab, on_close_tab);

// The session binding (WorkspaceResource, WorkspacePlugin, add/close events)
// and recents persistence live in `lunco-workspace`.
#[cfg(not(target_arch = "wasm32"))]
pub use frame_pacing::{FRAME_RATE_CHOICES, FRAME_RATE_RANGE, FramePace, FramePacingSettings};
use lunco_workspace::WorkspaceResource;
pub use ui_refresh::{
    InterfaceRefreshMode, InterfaceRefreshSettings, LIVE_REFRESH_HZ_CHOICES, LIVE_REFRESH_HZ_RANGE,
    UiPassReason, UiPassStats, UiRepaint, WorkbenchUiPassSet,
};
pub use viewport::{ViewportPanel, WorkbenchEguiHost, WorkbenchViewportPlugin};

/// Resolve the one themed surface used behind ordinary workbench panels.
fn panel_surface_fill(theme: &lunco_theme::Theme, translucent_tab_content: bool) -> egui::Color32 {
    if translucent_tab_content {
        theme.tokens.overlay_backdrop
    } else {
        theme.colors.mantle
    }
}

/// Build the shell-supplied appearance contract for panel-owned content.
///
/// The dock body and standalone side-panel frame may use a translucent
/// backdrop, but a panel's standard content frame remains transparent in that
/// mode. This preserves the shell presentation while keeping the style
/// decision outside the renderer-independent panel crate.
fn panel_content_surface_style(
    theme: &lunco_theme::Theme,
    translucent_tab_content: bool,
) -> PanelSurfaceStyle {
    PanelSurfaceStyle {
        fill: if translucent_tab_content {
            egui::Color32::TRANSPARENT
        } else {
            theme.colors.mantle
        },
        inner_margin: theme.spacing.window_padding.into(),
        corner_radius: theme.rounding.window.into(),
    }
}

/// Persisted workbench appearance preferences.
///
/// This is shell-level presentation state rather than a panel preference: the
/// workbench owns the dock body, while `PanelCtx` exposes the same decision to
/// panel-owned content cards. Keeping the decision here prevents one tab from
/// accidentally becoming transparent while another still paints an opaque
/// rectangle over the scene.
#[derive(Resource, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct WorkbenchAppearanceSettings {
    /// Use the theme's translucent surface behind every dock/tab content body.
    /// The default keeps panel chrome readable while allowing the scene to
    /// remain visible behind it.
    #[serde(default = "default_translucent_tab_content")]
    pub translucent_tab_content: bool,
    /// Opt into egui's developer layout overlays in debug builds.
    #[serde(default)]
    pub egui_debug_overlays: bool,
    /// Interface scale as a multiplier on the operating-system scale factor;
    /// `1.0` follows the system. One value scales the egui chrome (as egui's
    /// zoom factor) and the retained runtime HUD (as Bevy's `UiScale`), so
    /// both keep measuring in the same logical points. Egui's keyboard zoom
    /// (Ctrl + / Ctrl -) edits this value. Range
    /// [`lunco_workbench_core::presentation::INTERFACE_SCALE_MIN`] to
    /// [`lunco_workbench_core::presentation::INTERFACE_SCALE_MAX`].
    #[serde(default = "default_interface_scale")]
    pub interface_scale: f32,
}

fn default_translucent_tab_content() -> bool {
    false
}

fn default_interface_scale() -> f32 {
    1.0
}

impl Default for WorkbenchAppearanceSettings {
    fn default() -> Self {
        Self {
            translucent_tab_content: default_translucent_tab_content(),
            egui_debug_overlays: false,
            interface_scale: default_interface_scale(),
        }
    }
}

impl SettingsSection for WorkbenchAppearanceSettings {
    const KEY: &'static str = "workbench_appearance";

    fn validate_section(&self) -> Result<(), String> {
        validate_interface_scale(self.interface_scale)
    }
}

/// Reject an interface scale outside the supported range.
pub fn validate_interface_scale(scale: f32) -> Result<(), String> {
    use lunco_workbench_core::presentation::{
        INTERFACE_SCALE_MAX, INTERFACE_SCALE_MIN, InterfaceScale,
    };
    if InterfaceScale::is_valid(scale) {
        Ok(())
    } else {
        Err(format!(
            "interface_scale must be a finite value from {INTERFACE_SCALE_MIN} to {INTERFACE_SCALE_MAX}, got {scale}"
        ))
    }
}

/// Whether the current panel body leaves the scene unobscured by egui chrome.
///
/// The main scene viewport is always transparent because it is the scene host;
/// ordinary panels use the theme's translucent surface or opaque mantle. A
/// declared panel transparency remains available for standalone panel
/// harnesses that do not install the workbench settings resource.
fn panel_body_is_transparent(
    world: &World,
    declared_transparent: bool,
    is_main_scene: bool,
) -> bool {
    if is_main_scene {
        return true;
    }
    world
        .get_resource::<WorkbenchAppearanceSettings>()
        .map(|_| false)
        .unwrap_or(declared_transparent)
}

/// Plugin that installs the workbench shell into a Bevy app.
///
/// Auto-adds [`bevy_egui::EguiPlugin`] if the host hasn't (so apps
/// migrating from `bevy_workbench` don't have to remember to add it).
pub struct WorkbenchPlugin;

/// Presentation policy for the offline recorder.
///
/// Headless/offscreen film capture leaves the workbench chrome out of the
/// render target. A native `--windowed-ui` capture explicitly opts into the
/// composed application surface so authored schema and telemetry shots record
/// the same panels a user sees.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct OfflineRecordingPresentation {
    /// Keep the title bar, dock, and workbench panels in a native UI capture.
    pub retain_workbench_chrome: bool,
}

/// Apply the shared HUD stacking once per egui pass. HUD owners register their
/// layers through `lunco_theme::HudTier`; a layer registered by a later system
/// is stacked on the next pass.
fn stack_hud_layers(mut contexts: bevy_egui::EguiContexts) {
    if let Ok(ctx) = contexts.ctx_mut() {
        lunco_theme::stack_hud_layers(ctx);
    }
}

impl Plugin for WorkbenchPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<lunco_workbench_core::DefaultInterface>();
        #[cfg(feature = "api")]
        app.init_resource::<lunco_capture::presentation::CaptureUiPresentation>();
        // Source browsing can read browser-served assets, so the shared
        // transport policy must exist even when the workbench is composed
        // without the dataset or updater plugins.
        lunco_settings::ensure_download_settings(app);
        // Survive transient GPU validation errors (e.g. the Windows
        // window-resize depth/color size mismatch) instead of panicking the
        // render thread. No-op when there's no RenderApp (headless/API-only).
        // The render-health systems install only after the host has selected
        // its explicit adapter/backend settings at `DefaultPlugins` build
        // time.
        lunco_render_recovery::install_wgpu_error_handler(app);

        // Screenshot backend. Its ABSENCE (a headless server, which links no workbench) is
        // what makes `CaptureScreenshot` reject cleanly there instead of deferring a
        // response that nothing would ever send.
        #[cfg(feature = "api")]
        {
            app.add_plugins(lunco_capture::screenshot::ScreenshotPlugin);
            if !app.is_plugin_added::<lunco_workspace_api::WorkspaceApiQueriesPlugin>() {
                app.add_plugins(lunco_workspace_api::WorkspaceApiQueriesPlugin);
            }
        }
        accessibility::install(app);
        // The workbench owns the primary egui pass and runs it on demand.
        ui_refresh::install(app);
        app.add_systems(Startup, ui_refresh::register_settings_submenu);
        // A page draws when its browser asks for a frame.
        #[cfg(not(target_arch = "wasm32"))]
        {
            frame_pacing::install(app);
            app.add_systems(
                Startup,
                frame_pacing::register_settings_submenu
                    .before(ui_refresh::register_settings_submenu),
            );
        }
        if !app.is_plugin_added::<bevy_egui::EguiPlugin>() {
            app.add_plugins(bevy_egui::EguiPlugin {
                // egui owns the workbench chrome and its transient surfaces:
                // menus, status history, dialogs, and tooltips. Runtime-authored
                // HUI is the scene HUD and must remain underneath those surfaces;
                // otherwise a HUD can paint over an egui popup even when the
                // popup is in egui's Foreground layer. The scene viewport remains
                // below both UI systems, so this changes only UI-vs-UI ordering.
                ui_render_order: bevy_egui::UiRenderOrder::EguiAboveBevyUi,
                ..Default::default()
            });
        }
        // `bevy_egui` may auto-create its primary context in `PreStartup`,
        // before the viewport plugin's `Startup` host setup runs. Disable that
        // creation now so the workbench owns the one primary camera and can
        // install its shared scene-target composition contract.
        app.world_mut()
            .resource_mut::<bevy_egui::EguiGlobalSettings>()
            .auto_create_primary_context = false;
        app.add_systems(
            EguiPrimaryContextPass,
            stack_hud_layers.after(ApplicationOverlayRenderSet),
        );
        app.configure_sets(
            EguiPrimaryContextPass,
            (
                WorkbenchRenderSet.after(lunco_theme::ThemeApplySet),
                ApplicationOverlayRenderSet.after(WorkbenchRenderSet),
            ),
        );
        // Egui host + viewport-geometry sync + invariant sentinels.
        // See `viewport.rs` doc-comment for the layered full-window scene
        // architecture. Auto-added so hosts don't have to
        // remember to wire it up.
        if !app.is_plugin_added::<viewport::WorkbenchViewportPlugin>() {
            app.add_plugins(viewport::WorkbenchViewportPlugin);
        }
        if !app.is_plugin_added::<lunco_theme::ThemePlugin>() {
            app.add_plugins(lunco_theme::ThemePlugin);
        }
        resource_preview::install(app);
        connect_link::install(app);
        app.register_settings_section::<WorkbenchAppearanceSettings>();
        interface_scale::install(app);
        #[cfg(debug_assertions)]
        app.add_systems(
            PreUpdate,
            render::sync_egui_debug_overlays
                .after(bevy_egui::EguiPreUpdateSet::InitContexts)
                .before(bevy_egui::EguiPreUpdateSet::BeginPass),
        );
        app.register_settings_section::<lunco_render::CommunicationLineSettings>();
        // The mission-time spine (doc 19): `TimeTransport` is the single
        // play/pause + rate authority and `WorldTime` the derived view. Guarded so
        // contexts that also add it via `CelestialPlugin` / `UsdAnimationPlugin` are
        // fine. Adding it on the workbench shell makes the transport present
        // wherever the toolbar Pause button lives — including modelica-only
        // `lunica`, which has no celestial/USD plugins — so the button drives the
        // same authority as the avatar hotkey.
        if !app.is_plugin_added::<lunco_time::TimePlugin>() {
            app.add_plugins(lunco_time::TimePlugin);
        }
        // Workspace (editor session) resource + event observers. Lives in
        // `lunco-workspace` (bevy ECS substrate, no UI) so headless tests /
        // API-only servers that don't want the full dock shell can install
        // it directly. Recents persistence is not part of the shell: the
        // composition adds `RecentsPersistencePlugin` to the World that owns
        // the workspace.
        if !app.is_plugin_added::<lunco_workspace::WorkspacePlugin>() {
            app.add_plugins(lunco_workspace::WorkspacePlugin);
        }
        // Cross-cutting status bus. Subsystems publish events here;
        // renderers (status bar, console fan-out, diagnostics fan-out)
        // are added separately by their owning plugins.
        if !app.is_plugin_added::<lunco_status_core::status_bus::StatusBusPlugin>() {
            app.add_plugins(lunco_status_core::status_bus::StatusBusPlugin);
        }
        // Perf HUD (FPS / frame ms / optional physics ms) wired into
        // the right end of the status bar. Off by default; flip via
        // the `TogglePerfHud` typed command.
        // The blackout badge — "commands are not reaching this vessel". Reads the
        // same `ControlPathRegistry` the authorization gate refuses on, so the
        // indicator and the refusal can never disagree. Draws nothing until a
        // mission declares a blackout.
        if !app.is_plugin_added::<control_status::ControlStatusPlugin>() {
            app.add_plugins(control_status::ControlStatusPlugin);
        }
        // Guided presentation is an optional host-level plugin. The workbench
        // only publishes the generic render-set and anchor contracts it uses.
        if !app.is_plugin_added::<lunco_workbench_perf_ui::PerfHudPlugin>() {
            app.add_plugins(lunco_workbench_perf_ui::PerfHudPlugin);
        }
        // Input overlay visualizer for video recording & AI observation.
        if !app
            .world()
            .contains_resource::<lunco_input_ui::InputOverlaySettings>()
        {
            lunco_input_ui::build_input_overlay(app);
        } else {
            // A host may install the render-free command substrate before the
            // workbench. Preserve the command surface even when its egui panel
            // is already owned by that host.
            lunco_input_ui::register_input_overlay_commands(app);
        }
        if !app.is_plugin_added::<theme_command::ThemeCommandPlugin>() {
            app.add_plugins(theme_command::ThemeCommandPlugin);
        }
        if !app.is_plugin_added::<lunco_workbench_window::WindowCommandPlugin>() {
            app.add_plugins(lunco_workbench_window::WindowCommandPlugin);
        }
        if !app.is_plugin_added::<perspective_command::PerspectiveCommandPlugin>() {
            app.add_plugins(perspective_command::PerspectiveCommandPlugin);
        }
        // Persist & restore primary-window geometry (size / position /
        // maximized) via `lunco-settings`. Native-only; no-op on wasm.
        if !app.is_plugin_added::<lunco_workbench_window::WindowPersistencePlugin>() {
            app.add_plugins(lunco_workbench_window::WindowPersistencePlugin);
        }
        // Per-Twin volatile UI state. Persistence is a reusable capability;
        // this adapter is the concrete-shell bridge for dock capture and
        // restore.
        if !app.is_plugin_added::<lunco_workbench_state::WorkspaceStatePlugin>() {
            app.add_plugins(lunco_workbench_state::WorkspaceStatePlugin::new(
                WorkbenchLayoutStateProvider,
            ));
        }
        // Plugin-driven registry of document kinds. Domain crates
        // (modelica, future julia/usd/sysml/...) register their kinds
        // here; consumers iterate the registry rather than matching
        // a fixed enum. Idempotent — domain plugins can also call
        // `init_resource::<DocumentKindRegistry>()` themselves.
        if !app.is_plugin_added::<lunco_twin::DocumentKindRegistryPlugin>() {
            app.add_plugins(lunco_twin::DocumentKindRegistryPlugin);
        }
        // Shell-level picker/file-workflow commands (`ShowOpenFilePicker`,
        // `OpenFolder`, `OpenTwin`, `SaveAll`, `SaveAsTwin`) + the
        // picker→command routing observer. `OpenFile` is the shared document
        // command; domain crates contribute their own
        // observers for verbs that need domain-specific handling
        // (e.g. modelica's `on_open_file` reads `.mo` content).
        if !app.is_plugin_added::<lunco_workbench_file_ops::FileOpsPlugin>() {
            app.add_plugins(lunco_workbench_file_ops::FileOpsPlugin);
        }
        if !app.is_plugin_added::<lunco_workbench_text_editor::TextEditorPlugin>() {
            app.add_plugins(lunco_workbench_text_editor::TextEditorPlugin);
        }
        if !app.is_plugin_added::<lunco_workbench_help_ui::PerspectiveHelpPlugin>() {
            app.add_plugins(lunco_workbench_help_ui::PerspectiveHelpPlugin);
        }
        app.init_resource::<CommandResults>()
            .init_resource::<ActiveCommandId>()
            .init_resource::<WorkbenchLayout>()
            .init_resource::<WorkbenchMenuRegistry>()
            .init_resource::<WorkbenchSnapshot>()
            .init_resource::<lunco_interaction_core::SceneInteractionMode>()
            .init_resource::<OfflineRecordingPresentation>()
            .init_resource::<PendingTabRequests>()
            .init_resource::<PendingLayoutRequests>()
            .add_plugins(tab_menu::install)
            .init_resource::<PendingPanelFocus>()
            .init_resource::<authored_panels::AuthoredPanelHosts>()
            .init_resource::<HelpAnchors>()
            .init_resource::<DockSizes>()
            .init_resource::<PendingTabCloses>()
            // Cross-domain URI registry. Starts empty; each domain
            // plugin (lunco-modelica-core, a future USD command domain, …) pushes
            // its own handler on build. See `uri.rs` for the trait.
            .init_resource::<UriRegistry>()
            .init_resource::<CurrentSceneName>()
            .init_resource::<CurrentScenePath>()
            .add_observer(on_open_tab_preserve_focus)
            .add_observer(request_close_panel)
            .add_systems(
                Update,
                // A navigation gesture may request both a perspective and a
                // tab while the layout is extracted for egui rendering. Apply
                // the layout first so the tab lands in the requested
                // perspective, not the outgoing one.
                (
                    drain_registered_panels,
                    authored_panels::publish_body_fill,
                    authored_panels::reconcile,
                    drain_pending_layout_requests,
                    drain_pending_tab_requests,
                    sync_workbench_snapshot.in_set(WorkbenchSnapshotPublishSet),
                )
                    .chain(),
            )
            .add_systems(First, lunco_workbench_layout::sync_scene_interaction_mode);
        authored_perspectives::install(app);
        navigation::install(app);
        keybindings::install(app);
        recent_events::install(app);
        register_all_commands(app);
        twin_settings::install(app);
        drain_registered_panels(app.world_mut());
        app.add_systems(
            EguiPrimaryContextPass,
            render_workbench
                .in_set(WorkbenchRenderSet)
                .in_set(lunco_core::RuntimeCycleSet::Ui),
        )
        // Scene picking is handled by bevy_picking (egui occlusion via
        // bevy_egui's picking backend) — no scene-pointer resource, no gate.
        .add_systems(
            bevy::prelude::Update,
            (maintain_dock_widths, drain_pending_panel_focus),
        )
        .add_systems(
            Startup,
            (
                register_graphics_settings_menu,
                register_workbench_appearance_settings_menu,
            ),
        );
    }
}

/// Transfer renderer-neutral registrations into the concrete shell once its
/// layout exists. Registrations made before the shell are retained by the
/// contract registry until this boundary; registrations made after the shell
/// are picked up on the next update.
fn drain_registered_panels(world: &mut World) {
    if !world.contains_resource::<WorkbenchLayout>() {
        return;
    }
    let (panels, instance_panels) = {
        let Some(mut registry) = world.get_resource_mut::<WorkbenchPanelRegistry>() else {
            return;
        };
        (registry.take_panels(), registry.take_instance_panels())
    };
    let mut layout = world.resource_mut::<WorkbenchLayout>();
    for panel in panels {
        layout.register_boxed(panel);
    }
    for panel in instance_panels {
        layout.register_instance_panel_boxed(panel);
    }
}

/// Extension trait on [`App`] for ergonomic panel + perspective registration.
pub trait WorkbenchAppExt {
    /// Register a perspective. The first perspective registered becomes
    /// active and its layout plan seeds the initial slot assignments.
    fn register_perspective<W: Perspective + 'static>(&mut self, perspective: W) -> &mut Self;

    /// Register help content for a perspective.
    fn register_perspective_help(
        &mut self,
        id: PerspectiveId,
        help: lunco_workbench_help_ui::PerspectiveHelp,
    ) -> &mut Self;
}

impl WorkbenchAppExt for App {
    fn register_perspective<W: Perspective + 'static>(&mut self, perspective: W) -> &mut Self {
        if !self.world().contains_resource::<WorkbenchLayout>() {
            self.init_resource::<WorkbenchLayout>();
        }
        drain_registered_panels(self.world_mut());
        let id = perspective.id();
        self.world_mut()
            .resource_mut::<WorkbenchLayout>()
            .register_perspective(perspective);
        if !self.world().contains_resource::<WorkbenchSnapshot>() {
            self.init_resource::<WorkbenchSnapshot>();
        }
        self.world_mut()
            .resource_mut::<WorkbenchSnapshot>()
            .register_perspective(id);
        self
    }

    fn register_perspective_help(
        &mut self,
        id: PerspectiveId,
        help: lunco_workbench_help_ui::PerspectiveHelp,
    ) -> &mut Self {
        if !self
            .world()
            .contains_resource::<lunco_workbench_help_ui::PerspectiveHelpRegistry>()
        {
            self.init_resource::<lunco_workbench_help_ui::PerspectiveHelpRegistry>();
        }
        self.world_mut()
            .resource_mut::<lunco_workbench_help_ui::PerspectiveHelpRegistry>()
            .register(id, help);
        self
    }
}

// ─────────────────────────────────────────────────────────────────────
// Renderer
// ─────────────────────────────────────────────────────────────────────

/// React to window resize events (and the very first frame) by
/// rewriting the side / right dock fractions so the panes stay at
/// their configured absolute pixel widths. Avoids a per-frame
/// pre-render adjustment — this only runs when the window
/// actually resizes.
fn maintain_dock_widths(
    mut resize_events: bevy::prelude::MessageReader<bevy::window::WindowResized>,
    mut layout: ResMut<WorkbenchLayout>,
    sizes: Res<DockSizes>,
    windows: Query<&bevy::window::Window, bevy::prelude::With<bevy::window::PrimaryWindow>>,
    mut applied_once: bevy::prelude::Local<bool>,
) {
    // Latest event wins — multiple events in one frame collapse.
    let resized_w = resize_events.read().last().map(|ev| ev.width);
    let initial_w = if !*applied_once {
        windows.single().ok().map(|w| w.width())
    } else {
        None
    };
    let Some(w) = resized_w.or(initial_w) else {
        return;
    };
    layout.enforce_widths(w, sizes.side_browser_px, sizes.right_inspector_px);
    *applied_once = true;
}
