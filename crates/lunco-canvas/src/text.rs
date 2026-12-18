//! Canvas text lives in world space.
//!
//! A canvas label has its size in canvas units, like the node it names, and
//! the view transform scales it together with the geometry: zooming in makes
//! it bigger, zooming out makes it smaller. Zoomed out, [`TextLod`] decides:
//! a label (a title naming its node or frame) stops shrinking at a legible
//! size and is dropped once its natural size is far below that; detail text
//! (ports, badges, values) is dropped as soon as it would be too small to
//! read, so it never outgrows the layout it sits in. Deep zoom keeps glyph
//! rasterization bounded
//! through `lunco_theme::presentation::diagram_text_galley_within`. Callers
//! pick a world size (usually a theme typography role, which equals its
//! on-screen size at zoom 1) and never a screen-space font size.
//!
//! Pointer-anchored UI such as hover cards and tooltips is ordinary screen
//! UI and does not use this path.

/// Smallest on-screen font size, in points, canvas text is drawn at.
pub const MIN_LEGIBLE_TEXT_PX: f32 = 8.0;

/// Natural on-screen size, in points, below which a label is not drawn.
pub const HIDE_LABEL_BELOW_PX: f32 = 4.0;

/// How canvas text behaves when zoomed out below a legible size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextLod {
    /// A title naming its node or frame: held at [`MIN_LEGIBLE_TEXT_PX`]
    /// until its natural size falls below [`HIDE_LABEL_BELOW_PX`].
    #[default]
    Label,
    /// Ports, badges and values packed into a layout: hidden below
    /// [`MIN_LEGIBLE_TEXT_PX`], never drawn larger than its natural size.
    Detail,
}

/// On-screen font size for text of `world_size` canvas units shown at
/// `scale` screen points per canvas unit, or `None` when `lod` hides it.
pub fn screen_text_px(world_size: f32, scale: f32, lod: TextLod) -> Option<f32> {
    let px = world_size * scale;
    if !px.is_finite() {
        return None;
    }
    match lod {
        TextLod::Label => (px >= HIDE_LABEL_BELOW_PX).then_some(px.max(MIN_LEGIBLE_TEXT_PX)),
        TextLod::Detail => (px >= MIN_LEGIBLE_TEXT_PX).then_some(px),
    }
}

#[cfg(feature = "ui")]
pub use ui::CanvasText;

#[cfg(feature = "ui")]
mod ui {
    use std::sync::Arc;

    use super::{TextLod, screen_text_px};

    /// One line of canvas text whose size is in canvas units.
    #[derive(Clone, Debug)]
    pub struct CanvasText {
        text: String,
        size: f32,
        family: egui::FontFamily,
        color: egui::Color32,
        max_width: f32,
        lod: TextLod,
    }

    impl CanvasText {
        /// Text at `size` canvas units in `family`.
        pub fn new(
            text: impl Into<String>,
            size: f32,
            family: egui::FontFamily,
            color: egui::Color32,
        ) -> Self {
            Self {
                text: text.into(),
                size,
                family,
                color,
                max_width: f32::INFINITY,
                lod: TextLod::Label,
            }
        }

        /// Text sized by a theme role: the role's size at zoom 1, in canvas
        /// units.
        pub fn role(
            text: impl Into<String>,
            role: lunco_theme::TypographyRole,
            style: &egui::Style,
            color: egui::Color32,
        ) -> Self {
            let font = role.font_id(style);
            Self::new(text, font.size, font.family, color)
        }

        /// Treat the text as [`TextLod::Detail`]: hidden rather than
        /// enlarged when zoomed out.
        pub fn detail(mut self) -> Self {
            self.lod = TextLod::Detail;
            self
        }

        /// Cut the line with an ellipsis at `width` screen points.
        pub fn max_width(mut self, width: f32) -> Self {
            self.max_width = width.max(0.0);
            self
        }

        /// Lay the text out at `scale` screen points per canvas unit, or
        /// `None` when it is too small to show.
        pub fn layout(&self, painter: &egui::Painter, scale: f32) -> Option<Arc<egui::Galley>> {
            let px = screen_text_px(self.size, scale, self.lod)?;
            Some(lunco_theme::presentation::diagram_text_galley_within(
                painter,
                self.text.clone(),
                egui::FontId::new(px, self.family.clone()),
                self.color,
                self.max_width,
            ))
        }

        /// Paint the text aligned to `anchor` (screen points) and return its
        /// screen rect, or `None` when it is too small to show.
        pub fn paint(
            &self,
            painter: &egui::Painter,
            scale: f32,
            anchor: egui::Pos2,
            align: egui::Align2,
        ) -> Option<egui::Rect> {
            let galley = self.layout(painter, scale)?;
            let rect = align.anchor_size(anchor, galley.size());
            painter.galley(rect.min, galley, self.color);
            Some(rect)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_size_follows_the_view_scale() {
        for lod in [TextLod::Label, TextLod::Detail] {
            assert_eq!(screen_text_px(14.0, 1.0, lod), Some(14.0));
            assert_eq!(screen_text_px(14.0, 2.0, lod), Some(28.0));
            assert_eq!(screen_text_px(14.0, 0.75, lod), Some(10.5));
            // No upper cap: deep zoom keeps text proportional to its node.
            assert_eq!(screen_text_px(14.0, 40.0, lod), Some(560.0));
            assert_eq!(screen_text_px(14.0, f32::NAN, lod), None);
            assert_eq!(screen_text_px(14.0, f32::INFINITY, lod), None);
        }
    }

    #[test]
    fn zoomed_out_labels_stay_legible_then_hide() {
        assert_eq!(
            screen_text_px(14.0, 0.4, TextLod::Label),
            Some(MIN_LEGIBLE_TEXT_PX)
        );
        assert_eq!(
            screen_text_px(14.0, 0.3, TextLod::Label),
            Some(MIN_LEGIBLE_TEXT_PX)
        );
        assert_eq!(screen_text_px(14.0, 0.25, TextLod::Label), None);
    }

    #[test]
    fn zoomed_out_detail_hides_instead_of_growing() {
        assert_eq!(screen_text_px(16.0, 0.5, TextLod::Detail), Some(8.0));
        assert_eq!(screen_text_px(14.0, 0.5, TextLod::Detail), None);
    }
}
