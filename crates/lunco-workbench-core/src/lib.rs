//! Renderer-independent contracts for the LunCoSim workbench.
//!
//! This crate contains the panel, menu, perspective, and read-model contracts
//! shared by domain UI crates and the concrete workbench shell. It deliberately
//! does not depend on `bevy_egui`, `egui_dock`, a renderer, a window, storage,
//! or application services.

pub mod app_close;
mod authored_panel;
mod default_interface;
mod menu;
pub mod menu_entries;
pub mod navigation;
mod panel;
mod perspective;
mod registration;
pub mod scene;
pub mod scene_pick;
mod snapshot;
pub mod source;
pub mod tabs;
pub mod uri;
pub mod view_model;
pub mod viewport;

pub mod commands;
pub mod presentation;

pub use authored_panel::{AuthoredPanel, AuthoredPanelBody, AuthoredPanels, DockBodyFill};
pub use default_interface::{DefaultInterface, TwinInterface};
pub use menu::{
    CustomMenu, DeferredWorldTriggers, HudMenuGroup, HudVisibility, MenuContribution, MenuCtx,
    MenuIntents, ScriptedMenu, SetAllHudVisibility, UndoProbe, UndoProbeCtx, WorkbenchMenuRegistry,
    trigger_command_with_origin, trigger_or_defer,
};
pub use menu_entries::{MenuEntry, MenuKind, MenuMark, MenuRows, find_menu_entry, menu_id};
pub use panel::{
    InstancePanel, InstancePanelMenuEntry, Panel, PanelCtx, PanelId, PanelIntents, PanelMenuGroup,
    PanelRenderTarget, PanelScrollPolicy, PanelSlot, PanelSurfaceStyle, RequestClosePanel, TabId,
    TabMenuItem,
};
pub use perspective::{
    ExplicitPerspectiveChoice, PanelCorner, Perspective, PerspectiveAdmission,
    PerspectiveFloatingPanel, PerspectiveId, PerspectiveInstanceTab, PerspectiveLayoutPlan,
    PerspectiveSlotPlan,
};
pub use registration::{WorkbenchPanelAppExt, WorkbenchPanelRegistry};
pub use snapshot::{WorkbenchSnapshot, scene_window_perspective};

/// Stable identifier of the main scene View perspective.
pub const VIEW_PERSPECTIVE_ID: &str = "sandbox_view";

/// Ordering boundary for publishing the shell-independent workbench snapshot.
/// Domain renderers that gate panel-owned work can reconcile after the exact
/// active-tab set has been published without depending on the concrete shell.
#[derive(bevy::ecs::schedule::SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorkbenchSnapshotPublishSet;

/// System set occupied by the concrete workbench egui pass.
///
/// Consumers that render an overlay after the shell use this contract label;
/// they do not need to depend on the shell implementation merely to express
/// ordering.
#[derive(bevy::ecs::schedule::SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorkbenchRenderSet;

/// System set for application-owned transient surfaces rendered after the
/// workbench and authored Bevy UI.
#[derive(bevy::ecs::schedule::SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ApplicationOverlayRenderSet;

/// Per-frame egui pass for annotations that follow the 3D scene.
///
/// Labels projected from scene positions move whenever the camera or their
/// subject moves, so they are drawn on every rendered frame. They use their own
/// egui context, composited between the scene and the workbench chrome, so the
/// chrome's pass can stay demand-driven. Systems in this schedule draw into the
/// context marked [`SceneOverlayEguiContext`]; it takes no input.
#[derive(bevy::ecs::schedule::ScheduleLabel, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SceneOverlayContextPass;

/// Marks the egui context that [`SceneOverlayContextPass`] draws into.
#[derive(bevy::prelude::Component, Clone, Copy, Debug, Default)]
pub struct SceneOverlayEguiContext;
