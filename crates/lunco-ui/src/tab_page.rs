//! HTML surfaces inside the tabs of an instance panel. The dock does not paint
//! such a tab: the panel leaves a gap in it, and the surface, placed in the
//! `dock_panel` of its own name, is drawn there. There is one page of each
//! surface, so one tab shows it at a time. A floating host over the scene shows
//! a page the same way; any other floating window does not. A strip above the
//! page, such as a toolbar, is a copy of its surface for each tab.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_egui::egui;
use lunco_exposure_core::EngineExposures;
use lunco_workbench_core::viewport::{PanelRects, SceneHost};
use lunco_workbench_core::{DockBodyFill, PanelCtx, PanelId};

/// The tab a surface is shown in.
#[derive(Clone, Copy)]
struct TabPage {
    tab: u64,
    /// The egui frame that last left room for it.
    frame: u64,
}

/// The tab of each surface, by surface id. There is one page of each: it stays
/// in its tab until the user works in another one.
#[derive(Resource, Default)]
pub(super) struct TabPages(HashMap<&'static str, TabPage>);

/// The height that the content of each strip takes, by surface id.
#[derive(Resource, Default)]
pub(super) struct TabStrips(HashMap<String, f32>);

impl TabStrips {
    /// Returns whether the height changed.
    pub(super) fn set(&mut self, surface: &str, height: f32) -> bool {
        if self
            .0
            .get(surface)
            .is_some_and(|known| (known - height).abs() < 0.5)
        {
            return false;
        }
        self.0.insert(surface.to_owned(), height);
        true
    }
}

/// The height of a strip whose content is not laid out yet.
const STRIP_HEIGHT: f32 = 34.0;

/// The paint order of what surrounds the HTML of a tab, and the strip above its page.
pub struct Backdrop {
    shape: egui::layers::ShapeIdx,
    strip: Option<egui::Rect>,
}

/// Reserve the paint order for what surrounds the page, beneath what the tab paints itself.
pub fn reserve_backdrop(ui: &egui::Ui) -> Backdrop {
    Backdrop {
        shape: ui.painter().add(egui::Shape::Noop),
        strip: None,
    }
}

/// Leave the top of the tab to `surface`, a copy that belongs to this tab alone,
/// and as much height as its `ui_tab_strip` element takes. [`leave_room`] leaves
/// what is below to the page.
pub fn leave_strip(
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
    surface: PanelId,
    backdrop: &mut Backdrop,
) {
    if ui.layer_id().order != egui::Order::Background && !SceneHost::hosts(ui) {
        return;
    }
    let height = ctx
        .resource::<TabStrips>()
        .and_then(|strips| strips.0.get(surface.as_str()).copied())
        .unwrap_or(STRIP_HEIGHT);
    ui.spacing_mut().item_spacing.y = 0.0;
    let size = egui::vec2(ui.available_width(), height);
    let (strip, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let place = ui.new_child(egui::UiBuilder::new().max_rect(strip));
    let rect = PanelRects::panel_rect_from_ui(&place);
    ctx.resource_scope::<PanelRects, _>(|_, rects| rects.record(surface, rect));
    backdrop.strip = Some(strip);
}

/// What of `body` lies around `hole`.
fn around(body: egui::Rect, hole: egui::Rect, fill: egui::Color32) -> egui::Shape {
    let sides = [
        (body.min, egui::pos2(body.max.x, hole.min.y)),
        (egui::pos2(body.min.x, hole.max.y), body.max),
        (
            egui::pos2(body.min.x, hole.min.y),
            egui::pos2(hole.min.x, hole.max.y),
        ),
        (
            egui::pos2(hole.max.x, hole.min.y),
            egui::pos2(body.max.x, hole.max.y),
        ),
    ];
    let sides = sides
        .map(|(min, max)| egui::Shape::rect_filled(egui::Rect::from_min_max(min, max), 0.0, fill));
    egui::Shape::Vec(sides.into())
}

/// Leave the rest of the tab to the surface, and fill what surrounds it. The
/// page moves here from another tab once this one is worked in. Returns where
/// the surface is, if this tab shows it.
pub fn leave_room(
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
    surface: &'static str,
    tab: u64,
    worked_in: bool,
    backdrop: Backdrop,
) -> Option<egui::Rect> {
    let floats = ui.layer_id().order != egui::Order::Background;
    if floats && !SceneHost::hosts(ui) {
        ui.weak("Dock this tab to use this view.");
        return None;
    }
    let frame = ui.ctx().cumulative_frame_nr();
    let owns_page = ctx
        .resource_scope::<TabPages, _>(|_, pages| {
            let page = pages.0.get(surface);
            let owns =
                page.is_none_or(|page| page.tab == tab || page.frame + 1 < frame || worked_in);
            if owns {
                pages.0.insert(surface, TabPage { tab, frame });
            }
            owns
        })
        .unwrap_or(false);

    let fill = ctx
        .resource::<DockBodyFill>()
        .map_or(egui::Color32::TRANSPARENT, |fill| fill.0);
    let body = ui.clip_rect();
    if !owns_page {
        let filled = match backdrop.strip {
            Some(strip) => around(body, strip, fill),
            None => egui::Shape::rect_filled(body, 0.0, fill),
        };
        ui.painter().set(backdrop.shape, filled);
        ui.weak("Another tab shows this view. Click here to use it in this one.");
        return None;
    }
    let page = ui.available_rect_before_wrap();
    // Only a dock leaf has a body to fill around the page.
    if !floats {
        let hole = backdrop.strip.map_or(page, |strip| strip.union(page));
        ui.painter().set(backdrop.shape, around(body, hole, fill));
    }
    let rect = PanelRects::panel_rect_from_ui(ui);
    ctx.resource_scope::<PanelRects, _>(|_, rects| rects.record(PanelId(surface), rect));
    Some(page)
}

/// The tab whose page the surface is. `None` while no tab shows it; the surface
/// is hidden then.
pub fn shown(world: &mut World, surface: &'static str) -> Option<u64> {
    let rects = world.get_resource::<PanelRects>();
    if rects.is_some_and(|rects| rects.get(PanelId(surface)).is_some()) {
        let page = world.resource::<TabPages>().0.get(surface);
        if let Some(page) = page {
            return Some(page.tab);
        }
    }
    let mut exposures = world.resource_mut::<EngineExposures>();
    if exposures.surfaces.contains_key(surface) {
        exposures.writer(surface).visible(false);
    }
    None
}
