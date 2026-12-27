//! The HTML pages of a model tab: which document and class each one shows.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_doc::DocumentId;
use lunco_ui::tab_page;
use lunco_workbench_core::PanelCtx;

pub(crate) use lunco_ui::tab_page::{Backdrop, leave_strip, reserve_backdrop};

use crate::model_tabs_types::{TabId, TabRenderContext};

/// The tab a surface is shown in, and what that tab is about.
pub(crate) struct TabPage {
    pub tab: TabId,
    pub doc: DocumentId,
    pub class: Option<String>,
}

/// Leave the rest of the model tab to the surface. The tab of the active
/// document is the one that is worked in.
pub(crate) fn leave_room(
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
    surface: &'static str,
    backdrop: Backdrop,
) -> Option<egui::Rect> {
    let tab = ctx.resource::<TabRenderContext>()?.clone();
    let active = ctx
        .resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|workspace| workspace.active_document);
    let worked_in = active.is_some() && active == tab.doc;
    tab_page::leave_room(ui, ctx, surface, tab.tab_id?, worked_in, backdrop)
}

/// What the surface is to show. `None` while no tab shows it.
pub(crate) fn shown(world: &mut World, surface: &'static str) -> Option<TabPage> {
    let tab = tab_page::shown(world, surface)?;
    let (doc, class) = super::model_view::resolve_tab_target(world, tab);
    Some(TabPage { tab, doc, class })
}
