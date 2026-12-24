//! Views of a model tab that are HTML surfaces. The dock does not paint such a
//! tab: the view leaves a gap in it, and the surface, placed in the `dock_panel`
//! of its own name, is drawn there.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_egui::egui;
use lunco_doc::DocumentId;
use lunco_exposure_core::EngineExposures;
use lunco_workbench_core::viewport::PanelRects;
use lunco_workbench_core::{DockBodyFill, PanelCtx, PanelId};

use crate::model_tabs_types::{TabId, TabRenderContext};

/// The tab a surface is shown in, and what that tab is about.
#[derive(Clone, Default)]
pub(crate) struct TabPage {
    pub tab: Option<TabId>,
    pub doc: Option<DocumentId>,
    pub class: Option<String>,
    /// The egui frame that last left room for it.
    frame: u64,
}

/// The tab of each surface, by surface id. There is one page of each: it stays
/// in its tab until the user works in another one.
#[derive(Resource, Default)]
pub(crate) struct TabPages(HashMap<&'static str, TabPage>);

/// Reserve the paint order for what surrounds the page, beneath the tab's toolbar.
pub(crate) fn reserve_backdrop(ui: &egui::Ui) -> egui::layers::ShapeIdx {
    ui.painter().add(egui::Shape::Noop)
}

/// Leave the rest of the tab to the surface, and fill what surrounds it. Returns
/// where the surface is, if this tab shows it.
pub(crate) fn leave_room(
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
    surface: &'static str,
    backdrop: egui::layers::ShapeIdx,
) -> Option<egui::Rect> {
    if ui.layer_id().order != egui::Order::Background {
        ui.weak("Dock this tab to use this view.");
        return None;
    }
    let tab = ctx
        .resource::<TabRenderContext>()
        .cloned()
        .unwrap_or_default();
    let active = ctx
        .resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|workspace| workspace.active_document);
    let frame = ui.ctx().cumulative_frame_nr();
    let owns_page = ctx
        .resource_scope::<TabPages, _>(|_, pages| {
            let page = pages.0.entry(surface).or_default();
            let unused = page.frame + 1 < frame;
            if page.tab == tab.tab_id || unused || (active.is_some() && active == tab.doc) {
                *page = TabPage {
                    tab: tab.tab_id,
                    doc: tab.doc,
                    class: tab.drilled_class.clone(),
                    frame,
                };
                true
            } else {
                false
            }
        })
        .unwrap_or(false);

    let fill = ctx
        .resource::<DockBodyFill>()
        .map_or(egui::Color32::TRANSPARENT, |fill| fill.0);
    let body = ui.clip_rect();
    if !owns_page {
        ui.painter()
            .set(backdrop, egui::Shape::rect_filled(body, 0.0, fill));
        ui.weak("Another tab shows this view. Select this model to use it here.");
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
    let sides = sides
        .map(|(min, max)| egui::Shape::rect_filled(egui::Rect::from_min_max(min, max), 0.0, fill));
    ui.painter().set(backdrop, egui::Shape::Vec(sides.into()));
    let rect = PanelRects::panel_rect_from_ui(ui);
    ctx.resource_scope::<PanelRects, _>(|_, rects| rects.record(PanelId(surface), rect));
    Some(page)
}

/// What the surface is to show. `None` while no tab shows it; the surface is
/// hidden then.
pub(crate) fn shown(world: &mut World, surface: &'static str) -> Option<TabPage> {
    let rects = world.get_resource::<PanelRects>();
    if rects.is_some_and(|rects| rects.get(PanelId(surface)).is_some()) {
        let page = world.resource::<TabPages>().0.get(surface);
        if let Some(page) = page.filter(|page| page.doc.is_some()) {
            return Some(page.clone());
        }
    }
    let mut exposures = world.resource_mut::<EngineExposures>();
    if exposures.surfaces.contains_key(surface) {
        exposures.writer(surface).visible(false);
    }
    None
}
