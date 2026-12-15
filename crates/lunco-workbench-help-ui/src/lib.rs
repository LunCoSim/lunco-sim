//! Perspective-based help system.
//!
//! Human-authored quick-reference for each [`Perspective`]: title,
//! description, keyboard shortcuts, mouse interactions. Surfaced as a
//! **modal popup** (not a dock panel) so it reads as a transient "what
//! can I do here" overlay rather than another tab to manage.
//!
//! The shell reads the live perspective registry for Help navigation. This
//! package renders its task description and optional owner-authored controls.
//! Escape and the dimmed backdrop close the popup.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use lunco_workbench_core::PerspectiveId;
use lunco_workbench_layout::WorkbenchLayout;
use lunco_workbench_widgets::{UiIcon, icon_button, paint_icon};
use std::collections::HashMap;

/// A single keyboard shortcut entry.
#[derive(Debug, Clone, Default)]
pub struct HelpShortcut {
    /// The key combination (e.g. "Ctrl+S", "F5").
    pub keys: &'static str,
    /// What it does.
    pub description: &'static str,
}

/// A single mouse interaction entry.
#[derive(Debug, Clone, Default)]
pub struct HelpMouse {
    /// The input action (e.g. "Right Drag", "Scroll").
    pub interaction: &'static str,
    /// What it does.
    pub description: &'static str,
}

/// A runtime-produced group of help rows. Domains publish these into the
/// workbench rather than adding a bespoke help panel; for example, control
/// surfaces can show the ports of the entity currently held by this session.
#[derive(Debug, Clone, Default)]
pub struct LiveHelpSection {
    /// Heading shown above this group of rows.
    pub title: String,
    /// `(shortcut-or-port, explanation)` rows in display order.
    pub rows: Vec<(String, String)>,
}

/// Runtime help supplements keyed by perspective.
#[derive(Resource, Default)]
pub struct LiveHelpSections {
    entries: HashMap<PerspectiveId, Vec<LiveHelpSection>>,
}

impl LiveHelpSections {
    /// Replace the live help groups published for one perspective.
    pub fn set(&mut self, id: PerspectiveId, sections: Vec<LiveHelpSection>) {
        self.entries.insert(id, sections);
    }

    /// Read the currently published groups for one perspective.
    pub fn get(&self, id: PerspectiveId) -> &[LiveHelpSection] {
        self.entries.get(&id).map(Vec::as_slice).unwrap_or_default()
    }
}

/// Owner-authored control reference supplementing a perspective's description.
#[derive(Debug, Clone, Default)]
pub struct PerspectiveHelp {
    /// Primary keyboard shortcuts.
    pub shortcuts: Vec<HelpShortcut>,
    /// Primary mouse interactions.
    pub mouse: Vec<HelpMouse>,
}

/// Registry of help content for all perspectives in the app.
#[derive(Resource, Default)]
pub struct PerspectiveHelpRegistry {
    pub(crate) entries: HashMap<PerspectiveId, PerspectiveHelp>,
}

impl PerspectiveHelpRegistry {
    /// Register help for a perspective.
    pub fn register(&mut self, id: PerspectiveId, help: PerspectiveHelp) {
        self.entries.insert(id, help);
    }

    /// Get help for a perspective, if any.
    pub fn get(&self, id: PerspectiveId) -> Option<&PerspectiveHelp> {
        self.entries.get(&id)
    }
}

/// Which perspective's help popup is open, if any.
#[derive(Resource, Default)]
pub struct HelpPopup(pub Option<PerspectiveId>);

/// Open the help popup for the active perspective. Bound to the
/// `workbench.help` shortcut and the View → Perspectives help action.
#[lunco_core::Command(default, window)]
pub struct OpenPerspectiveHelp {}

#[lunco_core::on_command(OpenPerspectiveHelp)]
fn open_perspective_help(
    _trigger: On<OpenPerspectiveHelp>,
    layout: Res<WorkbenchLayout>,
    mut popup: ResMut<HelpPopup>,
) {
    match layout.active_perspective.clone() {
        Some(id) => popup.0 = Some(id),
        None => warn!("[help] No active perspective to explain yet"),
    }
}

lunco_core::register_commands!(open_perspective_help);

/// Plugin that adds the perspective help system, registry, and popup.
pub struct PerspectiveHelpPlugin;

impl Plugin for PerspectiveHelpPlugin {
    fn build(&self, app: &mut App) {
        register_all_commands(app);
        app.init_resource::<PerspectiveHelpRegistry>();
        app.init_resource::<HelpPopup>();
        app.init_resource::<LiveHelpSections>();
        app.add_systems(
            EguiPrimaryContextPass,
            render_help_popup.in_set(lunco_workbench_core::ApplicationOverlayRenderSet),
        );
    }
}

/// Resolve a title from the live perspective registry, including perspectives
/// without a separately registered control reference.
pub fn registered_perspective_title(layout: &WorkbenchLayout, id: PerspectiveId) -> Option<String> {
    layout
        .perspectives
        .iter()
        .find(|perspective| perspective.id() == id)
        .map(|perspective| perspective.title())
}

fn help_row(ui: &mut egui::Ui, left: egui::RichText, right: &str, right_color: egui::Color32) {
    const KEY_COL_W: f32 = 150.0;
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(KEY_COL_W, 0.0),
            egui::Layout::left_to_right(egui::Align::Min),
            |ui| {
                ui.label(left);
            },
        );
        ui.add(egui::Label::new(egui::RichText::new(right).color(right_color)).wrap());
    });
    ui.add_space(5.0);
}

fn render_help_popup(
    mut egui_ctx: EguiContexts,
    mut popup: ResMut<HelpPopup>,
    registry: Res<PerspectiveHelpRegistry>,
    layout: Res<WorkbenchLayout>,
    live_sections: Res<LiveHelpSections>,
    theme: Option<Res<lunco_theme::Theme>>,
) {
    let Some(id) = popup.0.clone() else {
        return;
    };
    let Ok(ctx) = egui_ctx.ctx_mut() else {
        return;
    };
    let empty = PerspectiveHelp::default();
    let help = registry.get(id.clone()).unwrap_or(&empty);
    let description = layout
        .perspectives
        .iter()
        .find(|p| p.id() == id)
        .map(|p| p.description())
        .unwrap_or_default();
    let Some(title) = registered_perspective_title(&layout, id.clone()) else {
        popup.0 = None;
        return;
    };

    let theme = theme
        .map(|t| t.clone())
        .unwrap_or_else(lunco_theme::Theme::default);
    let accent = theme.tokens.accent;
    let muted = theme.tokens.text_subdued;
    let text = theme.colors.text;
    let surface_raised = theme.tokens.surface_raised;

    let viewport = ctx.content_rect();
    let mut close = false;

    // ── Dimmed backdrop — click anywhere outside the card to close ──
    egui::Area::new(egui::Id::new("perspective_help_scrim"))
        .order(egui::Order::Foreground)
        .fixed_pos(viewport.min)
        .interactable(true)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(viewport.size(), egui::Sense::click());
            ui.painter().rect_filled(rect, 0.0, theme.tokens.scrim);
            if resp.clicked() {
                close = true;
            }
        });

    // ── Card ────────────────────────────────────────────────────────
    // Wide card so the description column has room to breathe; scales
    // with the window but capped so it never spans an ultrawide display.
    let card_w = (viewport.width() * 0.9).clamp(440.0, 720.0);
    let card_fill = {
        let [r, g, b, _] = surface_raised.to_array();
        egui::Color32::from_rgba_unmultiplied(r, g, b, 252)
    };

    egui::Area::new(egui::Id::new("perspective_help_card"))
        .order(egui::Order::Tooltip)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .interactable(true)
        .show(ctx, |ui| {
            ui.set_width(card_w);
            egui::Frame::new()
                .fill(card_fill)
                .corner_radius(14.0)
                .inner_margin(egui::Margin::symmetric(20, 18))
                .stroke(egui::Stroke::new(1.5, accent))
                .show(ui, |ui| {
                    // Header — title + close button on the same row.
                    ui.horizontal(|ui| {
                        ui.heading(egui::RichText::new(title.as_str()).color(text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, UiIcon::Close, "Close (Esc)").clicked() {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(2.0);
                    ui.label(egui::RichText::new(description).color(muted));
                    ui.add_space(14.0);

                    egui::ScrollArea::vertical()
                        .max_height(viewport.height() * 0.66)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if !help.shortcuts.is_empty() {
                                ui.horizontal(|ui| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(18.0, 18.0),
                                        egui::Sense::hover(),
                                    );
                                    paint_icon(ui.painter(), UiIcon::Keyboard, rect, text);
                                    ui.strong("Keyboard Shortcuts");
                                });
                                ui.add_space(6.0);
                                for s in &help.shortcuts {
                                    help_row(
                                        ui,
                                        egui::RichText::new(s.keys).code().strong(),
                                        s.description,
                                        text,
                                    );
                                }
                                ui.add_space(12.0);
                            }

                            if !help.mouse.is_empty() {
                                ui.strong("Mouse Controls");
                                ui.add_space(6.0);
                                for m in &help.mouse {
                                    help_row(
                                        ui,
                                        egui::RichText::new(m.interaction).italics(),
                                        m.description,
                                        text,
                                    );
                                }
                            }

                            for section in live_sections.get(id) {
                                ui.add_space(12.0);
                                ui.strong(&section.title);
                                ui.add_space(6.0);
                                for (left, right) in &section.rows {
                                    help_row(
                                        ui,
                                        egui::RichText::new(left).code().strong(),
                                        right,
                                        text,
                                    );
                                }
                            }

                            if help.shortcuts.is_empty() && help.mouse.is_empty() {
                                ui.label(egui::RichText::new("No shortcuts listed.").weak());
                            }
                        });
                });
        });

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close = true;
    }
    if close {
        popup.0 = None;
    }
}
