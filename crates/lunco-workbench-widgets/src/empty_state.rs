//! Shared empty-panel state and start-surface actions.
//!
//! An empty panel is a state, not an error. It names what the panel is for,
//! says why it has nothing to show, and offers the next step as real actions.
//! Every panel uses [`empty_state`] so the wording, icon, colors and layout
//! match across the workbench; start surfaces use [`action_row`] directly for
//! their primary actions.

use crate::icons::{UiIcon, paint_icon};
use lunco_theme::TypographyRole;

/// Width and height of one empty-state or start-surface action button.
pub const ACTION_SIZE: [f32; 2] = [272.0, 44.0];
const ICON_SIZE: f32 = 28.0;
const MAX_WIDTH: f32 = 560.0;

/// One next step an empty panel offers: its button label and tooltip.
#[derive(Clone, Copy, Debug)]
pub struct EmptyAction<'a> {
    /// Button text, phrased as the action ("Open Twin…").
    pub label: &'a str,
    /// One-line tooltip that says what the action does.
    pub hint: &'a str,
}

impl<'a> EmptyAction<'a> {
    /// Describe one empty-state action.
    pub const fn new(label: &'a str, hint: &'a str) -> Self {
        Self { label, hint }
    }
}

/// Render the shared empty-panel state, centered at the top of the panel.
///
/// `title` names the state ("No entity selected"); `guidance` is one line on
/// how to fill the panel. Offer up to three `actions`; the returned index is
/// the action clicked this frame. The buttons are ordinary egui buttons, so
/// they are reachable with Tab and activated with Enter or Space.
pub fn empty_state(
    ui: &mut egui::Ui,
    icon: UiIcon,
    title: &str,
    guidance: &str,
    actions: &[EmptyAction<'_>],
) -> Option<usize> {
    let theme = lunco_theme::active(ui.ctx());
    let spacing = theme.spacing.item_spacing;
    ui.set_max_width(visible_width(ui));
    ui.vertical_centered(|ui| {
        ui.set_max_width(MAX_WIDTH.min(ui.available_width()));
        ui.add_space(spacing * 2.0);
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ICON_SIZE, ICON_SIZE), egui::Sense::hover());
        paint_icon(ui.painter(), icon, rect, theme.tokens.text_subdued);
        ui.add_space(spacing);
        ui.add(
            egui::Label::new(
                egui::RichText::new(title)
                    .text_style(TypographyRole::Section.text_style())
                    .strong(),
            )
            .wrap(),
        );
        ui.add(
            egui::Label::new(egui::RichText::new(guidance).color(theme.tokens.text_subdued)).wrap(),
        );
        if actions.is_empty() {
            return None;
        }
        ui.add_space(spacing * 2.0);
        action_row(ui, actions)
    })
    .inner
}

/// Lay out equal-width action buttons in one centered row, stacking them when
/// the panel is too narrow. Returns the index of the clicked action.
pub fn action_row(ui: &mut egui::Ui, actions: &[EmptyAction<'_>]) -> Option<usize> {
    let available = visible_width(ui);
    let width = available.min(ACTION_SIZE[0]);
    let gap = ui.spacing().item_spacing.x;
    let count = actions.len() as f32;
    let row_width = width * count + gap * (count - 1.0).max(0.0);
    let buttons = |ui: &mut egui::Ui| {
        let mut clicked = None;
        for (index, action) in actions.iter().enumerate() {
            if action_button(ui, action, width) {
                clicked = Some(index);
            }
        }
        clicked
    };
    if row_width <= available {
        ui.horizontal(|ui| {
            ui.add_space((available - row_width) / 2.0);
            buttons(ui)
        })
        .inner
    } else {
        ui.vertical_centered(buttons).inner
    }
}

/// Width left for content that is also inside the clip rect. A panel inside a
/// horizontal scroll area reports more width than it shows, so centered content
/// would land off-screen.
fn visible_width(ui: &egui::Ui) -> f32 {
    let left = ui.max_rect().left();
    (ui.clip_rect().right() - left)
        .min(ui.available_width())
        .max(0.0)
}

fn action_button(ui: &mut egui::Ui, action: &EmptyAction<'_>, width: f32) -> bool {
    ui.add_sized(
        [width, ACTION_SIZE[1]],
        egui::Button::new(
            egui::RichText::new(action.label)
                .text_style(TypographyRole::Button.text_style())
                .strong(),
        ),
    )
    .on_hover_text(action.hint)
    .clicked()
}
