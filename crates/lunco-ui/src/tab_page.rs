//! HTML surfaces inside the tabs of an instance panel. The dock does not paint
//! such a tab: the panel leaves a gap in it, and the surface, placed in the
//! `dock_panel` of its own name, is drawn there. There is one page of each
//! surface, so one tab shows it at a time. A floating host over the scene shows
//! a page the same way; any other floating window does not.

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

/// Reserve the paint order for what surrounds the page, beneath the tab's toolbar.
pub fn reserve_backdrop(ui: &egui::Ui) -> egui::layers::ShapeIdx {
    ui.painter().add(egui::Shape::Noop)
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
    backdrop: egui::layers::ShapeIdx,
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
        ui.painter()
            .set(backdrop, egui::Shape::rect_filled(body, 0.0, fill));
        ui.weak("Another tab shows this view. Click here to use it in this one.");
        return None;
    }
    let page = ui.available_rect_before_wrap();
    let sides = [
        (body.min, egui::pos2(body.max.x, page.min.y)),
        (egui::pos2(body.min.x, page.max.y), body.max),
        (
            egui::pos2(body.min.x, page.min.y),
            egui::pos2(page.min.x, page.max.y),
        ),
        (
            egui::pos2(page.max.x, page.min.y),
            egui::pos2(body.max.x, page.max.y),
        ),
    ];
    // Only a dock leaf has a body to fill around the page.
    if !floats {
        let sides = sides.map(|(min, max)| {
            egui::Shape::rect_filled(egui::Rect::from_min_max(min, max), 0.0, fill)
        });
        ui.painter().set(backdrop, egui::Shape::Vec(sides.into()));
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
