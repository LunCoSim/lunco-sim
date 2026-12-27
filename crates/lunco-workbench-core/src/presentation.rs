//! Renderer-neutral presentation state shared by workbench UI adapters.

use bevy::prelude::Resource;
use egui::Rect;
use std::collections::HashMap;

use crate::{PanelCtx, PanelId};

/// A window camera for one layer of retained surfaces above the dock shell.
#[derive(bevy::prelude::Component, Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkbenchOverlayCamera {
    /// Overlays of the application and the Twin.
    Interface,
    /// The system layer, above everything a Twin can draw.
    System,
}

impl WorkbenchOverlayCamera {
    pub const ALL: [Self; 2] = [Self::Interface, Self::System];

    /// Window composition order.
    pub fn order(self) -> isize {
        match self {
            Self::Interface => RETAINED_OVERLAY_CAMERA_ORDER,
            Self::System => SYSTEM_LAYER_CAMERA_ORDER,
        }
    }
}

/// Window composition order. The scene camera renders at order 0.
///
/// Scene-overlay labels follow the scene and stay beneath all interface.
pub const SCENE_OVERLAY_CAMERA_ORDER: isize = 1;
/// The workbench chrome's egui host and the Bevy UI it carries.
pub const EGUI_HOST_CAMERA_ORDER: isize = 2;
/// Retained overlays that stack above the dock shell.
pub const RETAINED_OVERLAY_CAMERA_ORDER: isize = 3;
/// The system layer.
pub const SYSTEM_LAYER_CAMERA_ORDER: isize = 4;

/// Smallest and largest operator interface scale. The range keeps every
/// shell control reachable on a laptop panel and every glyph above the
/// rasteriser's legibility floor.
pub const INTERFACE_SCALE_MIN: f32 = 0.5;
/// See [`INTERFACE_SCALE_MIN`].
pub const INTERFACE_SCALE_MAX: f32 = 3.0;

/// The operator's interface scale: one multiplier on the operating-system
/// scale factor, shared by every interface layer.
///
/// `1.0` follows the system. The workbench owns the persisted value
/// (`workbench_appearance.interface_scale`) and writes this resource; the
/// egui chrome applies it as egui's zoom factor and the retained runtime UI
/// as Bevy's `UiScale`. Both layers therefore measure in the same logical
/// points: one point is `window scale factor × interface scale` physical
/// pixels. Hosts without a workbench (offscreen recording) do not insert it
/// and keep the system scale.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct InterfaceScale(pub f32);

impl Default for InterfaceScale {
    fn default() -> Self {
        Self(1.0)
    }
}

impl InterfaceScale {
    /// Whether `value` is an admissible operator scale.
    pub fn is_valid(value: f32) -> bool {
        value.is_finite() && (INTERFACE_SCALE_MIN..=INTERFACE_SCALE_MAX).contains(&value)
    }

    /// Bring a scale produced by another owner (egui's keyboard zoom) into
    /// the admissible range. Non-finite input yields the system scale.
    pub fn clamped(value: f32) -> f32 {
        if value.is_finite() {
            value.clamp(INTERFACE_SCALE_MIN, INTERFACE_SCALE_MAX)
        } else {
            1.0
        }
    }
}

/// Screen-space rectangles of named UI landmarks, refreshed by their renderers.
///
/// Guided overlays and other presentation adapters use these stable keys to
/// point at real widgets without owning or duplicating their layout.
#[derive(Resource, Default, Debug, Clone)]
pub struct HelpAnchors {
    rects: HashMap<String, Rect>,
    static_rects: HashMap<&'static str, Rect>,
    panel_rects: HashMap<&'static str, Rect>,
}

impl HelpAnchors {
    /// Publish a widget's screen rectangle under `key`.
    pub fn set(&mut self, key: impl Into<String>, rect: Rect) {
        self.rects.insert(key.into(), rect);
    }

    /// Publish an anchor with a compile-time key without allocating a key
    /// string on every UI pass.
    pub fn set_static(&mut self, key: &'static str, rect: Rect) {
        self.static_rects.insert(key, rect);
    }

    /// Publish a panel landmark using its stable registered identity.
    pub fn set_panel(&mut self, panel: PanelId, rect: Rect) {
        self.panel_rects.insert(panel.as_str(), rect);
    }

    /// Read the most recent rectangle under `key`, if any.
    pub fn get(&self, key: &str) -> Option<Rect> {
        self.static_rects
            .get(key)
            .or_else(|| self.rects.get(key))
            .copied()
            .or_else(|| {
                key.strip_prefix("panel.")
                    .and_then(|panel| self.panel_rects.get(panel).copied())
            })
    }

    /// The landmarks other than whole panels, by key.
    pub fn landmarks(&self) -> impl Iterator<Item = (&str, Rect)> {
        let fixed = self.static_rects.iter().map(|(key, rect)| (*key, *rect));
        let named = self.rects.iter().map(|(key, rect)| (key.as_str(), *rect));
        fixed.chain(named)
    }

    /// The area that shows the scene and nothing else: the docked viewport
    /// panel, or everything between the menu and the status bar in a
    /// perspective without docked panels.
    pub fn scene_area(&self) -> Option<Rect> {
        self.panel_rects
            .get(crate::viewport::VIEWPORT_PANEL_ID.as_str())
            .copied()
            .or_else(|| self.get("panel.center"))
    }

    /// Drop all recorded rectangles at the start of a new UI frame.
    pub fn clear(&mut self) {
        self.rects.clear();
        self.static_rects.clear();
        self.panel_rects.clear();
    }
}

/// One typed application action shown in the viewport's empty state.
#[derive(Clone)]
pub struct ViewportPlaceholderAction {
    /// Human-readable button label.
    pub label: String,
    /// Short explanation shown alongside the action in the empty state.
    pub description: String,
    /// Whether the action can currently be selected.
    pub enabled: bool,
    /// Whether the action's live endpoint is available to receive input.
    ///
    /// The presentation host evaluates this only while drawing the visible
    /// placeholder, so asynchronously registered actions become available
    /// without polling their owner or accepting a click that cannot dispatch.
    pub is_available: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    /// Whether this is the primary action in the empty state.
    pub primary: bool,
    /// Queue the owning application's typed command after the UI pass.
    pub activate: std::sync::Arc<dyn for<'w> Fn(&mut PanelCtx<'w>) + Send + Sync>,
}

/// Optional empty-state presentation drawn over the viewport region.
#[derive(Resource, Default)]
pub struct ViewportPlaceholder {
    /// Text to show, or `None` to draw nothing.
    pub message: Option<String>,
    /// Supporting guidance displayed below the current empty-state message.
    pub guidance: Option<String>,
    /// Optional typed actions contributed by the host application.
    pub actions: Vec<ViewportPlaceholderAction>,
}
