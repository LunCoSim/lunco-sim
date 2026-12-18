//! Theme-aware vector icons for workbench controls.
//!
//! Control glyphs are painted geometry, not text. This keeps controls legible
//! when the host font has no symbol glyph and gives every UI crate one icon
//! vocabulary instead of each panel inventing a different Unicode fallback.

use egui;

/// The semantic control icons shared by the workbench and its overlays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiIcon {
    /// Close or cancel.
    Close,
    /// Maximize a window.
    Maximize,
    /// Restore a maximized window.
    Restore,
    /// Minimize a window.
    Minimize,
    /// Start or resume.
    Play,
    /// Pause.
    Pause,
    /// Stop an active operation.
    Stop,
    /// Navigate backward.
    Back,
    /// Navigate forward.
    Forward,
    /// Mark a completed item.
    Check,
    /// Item is available but not completed.
    Pending,
    /// Warning state.
    Warning,
    /// Error state.
    Error,
    /// Informational state.
    Info,
    /// Download action.
    Download,
    /// Delete action.
    Delete,
    /// Edit or rename action.
    Edit,
    /// Reset or refresh action.
    Refresh,
    /// Keyboard help.
    Keyboard,
    /// Source text view.
    Text,
    /// Connection diagram view.
    Diagram,
    /// Graphical symbol view.
    Symbol,
    /// Documentation page.
    Document,
    /// Build or compile action.
    Build,
    /// Plot or chart.
    Chart,
    /// Duplicate or copy action.
    Copy,
    /// Arrange items on a grid.
    Arrange,
}

/// Paint an icon into an already allocated rectangle.
pub fn paint_icon(painter: &egui::Painter, icon: UiIcon, rect: egui::Rect, color: egui::Color32) {
    // Icon controls are often wider than they are tall (for example the
    // title-bar buttons). Keep the drawing canvas square so a maximize icon
    // stays square and all control glyphs share the same visual scale. The
    // surrounding rectangle remains the full interactive area.
    let rect = icon_drawing_rect(rect);
    let stroke = egui::Stroke::new((rect.width() * 0.075).max(1.2), color);
    let inset = rect.width() * 0.2;
    let left = rect.left() + inset;
    let right = rect.right() - inset;
    let top = rect.top() + inset;
    let bottom = rect.bottom() - inset;
    let center = rect.center();

    match icon {
        UiIcon::Edit => {
            painter.line_segment(
                [
                    egui::pos2(left + rect.width() * 0.1, bottom - rect.height() * 0.1),
                    egui::pos2(right - rect.width() * 0.08, top + rect.height() * 0.12),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(left + rect.width() * 0.1, bottom - rect.height() * 0.1),
                    egui::pos2(left + rect.width() * 0.3, bottom - rect.height() * 0.18),
                ],
                stroke,
            );
        }
        UiIcon::Close | UiIcon::Error => {
            painter.line_segment([egui::pos2(left, top), egui::pos2(right, bottom)], stroke);
            painter.line_segment([egui::pos2(right, top), egui::pos2(left, bottom)], stroke);
        }
        UiIcon::Info => {
            painter.circle_stroke(center, rect.width() * 0.34, stroke);
            painter.circle_filled(
                egui::pos2(center.x, top + rect.height() * 0.22),
                stroke.width,
                color,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x, top + rect.height() * 0.4),
                    egui::pos2(center.x, bottom - rect.height() * 0.16),
                ],
                stroke,
            );
        }
        UiIcon::Refresh => {
            painter.circle_stroke(center, rect.width() * 0.31, stroke);
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(right, top + rect.height() * 0.34),
                    egui::pos2(right, top),
                    egui::pos2(right - rect.width() * 0.28, top),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        UiIcon::Maximize => {
            painter.rect_stroke(
                egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom)),
                0.0,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        UiIcon::Restore => {
            let back = egui::Rect::from_min_max(
                egui::pos2(left + inset * 0.55, top),
                egui::pos2(right, bottom - inset * 0.55),
            );
            let front = egui::Rect::from_min_max(
                egui::pos2(left, top + inset * 0.55),
                egui::pos2(right - inset * 0.55, bottom),
            );
            painter.rect_stroke(back, 0.0, stroke, egui::StrokeKind::Inside);
            painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Inside);
        }
        UiIcon::Minimize => {
            painter.line_segment(
                [egui::pos2(left, center.y), egui::pos2(right, center.y)],
                stroke,
            );
        }
        UiIcon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(left, top),
                    egui::pos2(right, center.y),
                    egui::pos2(left, bottom),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        UiIcon::Pause => {
            let bar_w = (rect.width() * 0.18).max(2.0);
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(center.x - bar_w - bar_w * 0.55, top),
                    egui::pos2(center.x - bar_w * 0.55, bottom),
                ),
                1.0,
                color,
            );
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(center.x + bar_w * 0.55, top),
                    egui::pos2(center.x + bar_w + bar_w * 0.55, bottom),
                ),
                1.0,
                color,
            );
        }
        UiIcon::Stop => {
            painter.rect_filled(
                egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom)),
                1.5,
                color,
            );
        }
        UiIcon::Back | UiIcon::Forward => {
            let forward = matches!(icon, UiIcon::Forward);
            let tip = if forward { right } else { left };
            let base = if forward { left } else { right };
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(tip, center.y),
                    egui::pos2(base, top),
                    egui::pos2(base, bottom),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        UiIcon::Check => {
            painter.line_segment(
                [
                    egui::pos2(left, center.y),
                    egui::pos2(center.x - rect.width() * 0.06, bottom),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x - rect.width() * 0.06, bottom),
                    egui::pos2(right, top),
                ],
                stroke,
            );
        }
        UiIcon::Pending => {
            painter.circle_stroke(center, rect.width() * 0.3, stroke);
        }
        UiIcon::Warning => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(center.x, top),
                    egui::pos2(right, bottom),
                    egui::pos2(left, bottom),
                ],
                egui::Color32::TRANSPARENT,
                stroke,
            ));
            painter.line_segment(
                [
                    egui::pos2(center.x, top + rect.height() * 0.37),
                    egui::pos2(center.x, bottom - rect.height() * 0.2),
                ],
                stroke,
            );
            painter.circle_filled(
                egui::pos2(center.x, bottom - rect.height() * 0.1),
                stroke.width,
                color,
            );
        }
        UiIcon::Download => {
            painter.line_segment(
                [
                    egui::pos2(center.x, top),
                    egui::pos2(center.x, bottom - rect.height() * 0.2),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x - rect.width() * 0.2, center.y),
                    egui::pos2(center.x, bottom - rect.height() * 0.2),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x + rect.width() * 0.2, center.y),
                    egui::pos2(center.x, bottom - rect.height() * 0.2),
                ],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(left, bottom), egui::pos2(right, bottom)],
                stroke,
            );
        }
        UiIcon::Delete => {
            painter.rect_stroke(
                egui::Rect::from_min_max(
                    egui::pos2(left + rect.width() * 0.08, top + rect.height() * 0.12),
                    egui::pos2(right - rect.width() * 0.08, bottom),
                ),
                1.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([egui::pos2(left, top), egui::pos2(right, top)], stroke);
            painter.line_segment(
                [
                    egui::pos2(center.x - rect.width() * 0.14, top),
                    egui::pos2(center.x + rect.width() * 0.14, top),
                ],
                stroke,
            );
        }
        UiIcon::Keyboard => {
            painter.rect_stroke(
                egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom)),
                2.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            for column in 0..3 {
                for row in 0..2 {
                    let x = left + rect.width() * (0.22 + column as f32 * 0.22);
                    let y = top + rect.height() * (0.36 + row as f32 * 0.27);
                    painter.circle_filled(egui::pos2(x, y), stroke.width * 0.7, color);
                }
            }
        }
        UiIcon::Text => {
            for (row, width) in [1.0, 0.75, 1.0, 0.55].into_iter().enumerate() {
                let y = top + (bottom - top) * row as f32 / 3.0;
                painter.line_segment(
                    [
                        egui::pos2(left, y),
                        egui::pos2(left + (right - left) * width, y),
                    ],
                    stroke,
                );
            }
        }
        UiIcon::Diagram => {
            let box_size = egui::vec2((right - left) * 0.42, (bottom - top) * 0.36);
            let source = egui::Rect::from_min_size(egui::pos2(left, top), box_size);
            let target = egui::Rect::from_min_size(
                egui::pos2(right - box_size.x, bottom - box_size.y),
                box_size,
            );
            painter.rect_stroke(source, 1.0, stroke, egui::StrokeKind::Inside);
            painter.rect_stroke(target, 1.0, stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    egui::pos2(source.right(), source.center().y),
                    egui::pos2(target.center().x, source.center().y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(target.center().x, source.center().y),
                    egui::pos2(target.center().x, target.top()),
                ],
                stroke,
            );
        }
        UiIcon::Symbol => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(left, bottom),
                    egui::pos2(left + (right - left) * 0.3, top),
                    egui::pos2(center.x + rect.width() * 0.05, bottom),
                ],
                egui::Color32::TRANSPARENT,
                stroke,
            ));
            painter.circle_stroke(
                egui::pos2(right - rect.width() * 0.13, bottom - rect.height() * 0.13),
                rect.width() * 0.13,
                stroke,
            );
        }
        UiIcon::Document => {
            let fold = rect.width() * 0.16;
            let page_left = left + rect.width() * 0.06;
            let page_right = right - rect.width() * 0.06;
            painter.add(egui::Shape::closed_line(
                vec![
                    egui::pos2(page_left, top),
                    egui::pos2(page_right - fold, top),
                    egui::pos2(page_right, top + fold),
                    egui::pos2(page_right, bottom),
                    egui::pos2(page_left, bottom),
                ],
                stroke,
            ));
            for row in 1..=3 {
                let y = top + (bottom - top) * (0.25 + row as f32 * 0.17);
                painter.line_segment(
                    [
                        egui::pos2(page_left + rect.width() * 0.1, y),
                        egui::pos2(page_right - rect.width() * 0.1, y),
                    ],
                    stroke,
                );
            }
        }
        UiIcon::Build => {
            // A hammer: a square head on a diagonal handle.
            let head = egui::Rect::from_min_max(
                egui::pos2(center.x - rect.width() * 0.05, top),
                egui::pos2(right, top + rect.height() * 0.24),
            );
            painter.rect_filled(head, 1.0, color);
            painter.line_segment(
                [
                    egui::pos2(head.center().x, head.bottom()),
                    egui::pos2(left, bottom),
                ],
                egui::Stroke::new(stroke.width * 1.3, color),
            );
        }
        UiIcon::Chart => {
            painter.line_segment([egui::pos2(left, top), egui::pos2(left, bottom)], stroke);
            painter.line_segment(
                [egui::pos2(left, bottom), egui::pos2(right, bottom)],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(left + rect.width() * 0.08, bottom - rect.height() * 0.18),
                    egui::pos2(left + rect.width() * 0.25, center.y),
                    egui::pos2(
                        center.x + rect.width() * 0.04,
                        center.y + rect.height() * 0.1,
                    ),
                    egui::pos2(right, top + rect.height() * 0.05),
                ],
                stroke,
            ));
        }
        UiIcon::Copy => {
            let offset = rect.width() * 0.18;
            let front = egui::Rect::from_min_max(
                egui::pos2(left, top + offset),
                egui::pos2(right - offset, bottom),
            );
            // Only the part of the back sheet that the front sheet leaves visible.
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(left + offset, front.top()),
                    egui::pos2(left + offset, top),
                    egui::pos2(right, top),
                    egui::pos2(right, bottom - offset),
                    egui::pos2(front.right(), bottom - offset),
                ],
                stroke,
            ));
            painter.rect_stroke(front, 1.0, stroke, egui::StrokeKind::Inside);
        }
        UiIcon::Arrange => {
            let gap = rect.width() * 0.08;
            let cell = egui::vec2((right - left - gap) * 0.5, (bottom - top - gap) * 0.5);
            for column in 0..2 {
                for row in 0..2 {
                    let min = egui::pos2(
                        left + column as f32 * (cell.x + gap),
                        top + row as f32 * (cell.y + gap),
                    );
                    painter.rect_stroke(
                        egui::Rect::from_min_size(min, cell),
                        1.0,
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
    }
}

fn icon_drawing_rect(rect: egui::Rect) -> egui::Rect {
    let side = rect.width().min(rect.height());
    egui::Rect::from_center_size(rect.center(), egui::vec2(side, side))
}

/// Allocate a compact icon-only button with a label shown on hover or focus.
pub fn icon_button(ui: &mut egui::Ui, icon: UiIcon, tooltip: &str) -> egui::Response {
    icon_button_sized(ui, icon, tooltip, egui::vec2(28.0, 24.0))
}

/// Allocate and paint an icon-only button with an explicit hit-area size.
///
/// The generic [`icon_button`] keeps its compact size for panels and dialogs.
/// The merged title bar uses this variant so all of its controls can share the
/// title-bar design metric without changing unrelated widgets.
pub fn icon_button_sized(
    ui: &mut egui::Ui,
    icon: UiIcon,
    tooltip: &str,
    size: egui::Vec2,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    paint_button_background(ui, rect, &response, false);
    paint_icon(
        ui.painter(),
        icon,
        rect.shrink(2.0),
        ui.visuals().widgets.inactive.fg_stroke.color,
    );
    icon_button_help(ui, response, tooltip, tooltip)
}

/// Allocate a compact icon-only toggle that shows whether it is selected.
pub fn selectable_icon_button(
    ui: &mut egui::Ui,
    selected: bool,
    icon: UiIcon,
    tooltip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(28.0, 24.0), egui::Sense::click());
    paint_button_background(ui, rect, &response, selected);
    let color = button_foreground(ui, &response, selected);
    paint_icon(ui.painter(), icon, rect.shrink(2.0), color);
    icon_button_help(ui, response, tooltip, tooltip)
}

/// Allocate a normal text button with a painted semantic icon on its left.
pub fn icon_text_button(
    ui: &mut egui::Ui,
    icon: UiIcon,
    label: &str,
    tooltip: &str,
) -> egui::Response {
    paint_icon_text_button(ui, false, icon, label, tooltip)
}

/// Allocate a text toggle with a painted semantic icon that shows whether it
/// is selected.
pub fn selectable_icon_text_button(
    ui: &mut egui::Ui,
    selected: bool,
    icon: UiIcon,
    label: &str,
    tooltip: &str,
) -> egui::Response {
    paint_icon_text_button(ui, selected, icon, label, tooltip)
}

/// Show a non-interactive status label with a painted icon in the label's color.
pub fn icon_label(
    ui: &mut egui::Ui,
    icon: UiIcon,
    label: &str,
    color: egui::Color32,
) -> egui::Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let icon_side = galley.size().y.max(14.0);
    let size = egui::vec2(icon_side + 4.0 + galley.size().x, icon_side);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    paint_icon(
        ui.painter(),
        icon,
        egui::Rect::from_min_size(rect.left_top(), egui::vec2(icon_side, icon_side)),
        color,
    );
    ui.painter().galley(
        egui::pos2(
            rect.left() + icon_side + 4.0,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        color,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
    response
}

fn paint_icon_text_button(
    ui: &mut egui::Ui,
    selected: bool,
    icon: UiIcon,
    label: &str,
    tooltip: &str,
) -> egui::Response {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        font,
        ui.visuals().widgets.inactive.fg_stroke.color,
    );
    let size = egui::vec2(galley.size().x + 36.0, galley.size().y + 8.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    paint_button_background(ui, rect, &response, selected);
    let color = button_foreground(ui, &response, selected);
    paint_icon(
        ui.painter(),
        icon,
        egui::Rect::from_min_size(
            rect.left_top() + egui::vec2(4.0, 4.0),
            egui::vec2(20.0, 20.0),
        ),
        color,
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 28.0, rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
    icon_button_help(ui, response, label, tooltip)
}

fn paint_button_background(
    ui: &egui::Ui,
    rect: egui::Rect,
    response: &egui::Response,
    selected: bool,
) {
    let visuals = ui.visuals();
    if selected {
        ui.painter()
            .rect_filled(rect, 4.0, visuals.selection.bg_fill);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, 4.0, visuals.widgets.hovered.bg_fill);
    }
}

fn button_foreground(ui: &egui::Ui, response: &egui::Response, selected: bool) -> egui::Color32 {
    let visuals = ui.visuals();
    if selected {
        visuals.selection.stroke.color
    } else if response.hovered() {
        visuals.widgets.hovered.fg_stroke.color
    } else {
        visuals.widgets.inactive.fg_stroke.color
    }
}

/// Give painted buttons the same accessible role as native buttons, and show help on focus.
fn icon_button_help(
    ui: &egui::Ui,
    response: egui::Response,
    label: &str,
    tooltip: &str,
) -> egui::Response {
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
    });
    if response.enabled() && response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            4.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
        egui::Tooltip::for_widget(&response).show(|ui| {
            ui.set_max_width(ui.spacing().tooltip_width);
            ui.label(tooltip);
        });
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

#[cfg(test)]
mod tests {
    use super::{UiIcon, icon_button, icon_drawing_rect, icon_text_button};
    use egui;

    #[test]
    fn icon_canvas_is_square_and_centered_in_titlebar_button() {
        let button = egui::Rect::from_min_size(egui::pos2(100.0, 40.0), egui::vec2(28.0, 24.0));
        let canvas = icon_drawing_rect(button.shrink(2.0));

        assert_eq!(canvas.size(), egui::vec2(20.0, 20.0));
        assert_eq!(canvas.center(), button.center());
    }

    #[test]
    fn painted_buttons_show_labeled_help_and_activate_from_the_keyboard() {
        let context = egui::Context::default();
        let frame = |key: Option<egui::Key>| {
            let events = key
                .map(|key| egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
                .into_iter()
                .collect();
            let mut output = context.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    icon_button(ui, UiIcon::Info, "View help");
                    icon_text_button(ui, UiIcon::Close, "Close", "Close the panel");
                },
            );
            output.textures_delta.clear();
            output
        };
        frame(None);
        for (label, hint) in [("View help", "View help"), ("Close", "Close the panel")] {
            let focused = frame(Some(egui::Key::Tab));
            assert!(focused.platform_output.events.iter().any(|event| {
                matches!(event, egui::output::OutputEvent::FocusGained(info)
                    if info.typ == egui::WidgetType::Button && info.label.as_deref() == Some(label))
            }));
            let activated = frame(Some(egui::Key::Enter));
            assert!(activated.platform_output.events.iter().any(|event| {
                matches!(event, egui::output::OutputEvent::Clicked(info)
                    if info.typ == egui::WidgetType::Button && info.label.as_deref() == Some(label))
            }));
            assert!(activated.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == hint)
            }));
        }
    }
}
