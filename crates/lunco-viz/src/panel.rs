//! `VizPanel`: the tab of a plot.
//!
//! One tab per [`VizId`]. The tab leaves its body to the plot's sheet, see
//! [`crate::plot_sheets`]. Making a plot is inserting a
//! [`crate::viz::VisualizationConfig`] in the [`VisualizationRegistry`] and
//! opening the tab.

use bevy::prelude::*;
use egui;
use lunco_workbench_core::commands::CloseTab;
use lunco_workbench_core::{InstancePanel, PanelCtx, PanelId, PanelSlot};

use crate::registry::VisualizationRegistry;
use lunco_viz_core::VizId;

/// Bind a dropped telemetry channel to a visualization instance.
#[derive(Event, Clone, Debug)]
pub(crate) struct BindChannelRequested {
    pub(crate) viz: VizId,
    pub(crate) payload: crate::ChannelDragPayload,
}

pub(crate) fn on_bind_channel_requested(
    trigger: On<BindChannelRequested>,
    mut registry: ResMut<VisualizationRegistry>,
) {
    crate::bind_dropped_channel(&mut registry, trigger.viz, &trigger.payload);
}

/// Multi-instance kind id used by `lunco_workbench` to address
/// viz-panel instances. Same `kind` value across every viz instance;
/// the `instance` field is the [`VizId`].
pub const VIZ_PANEL_KIND: PanelId = PanelId("lunco_viz_panel");

/// Generic viz-hosting panel. One instance per [`VizId`].
#[derive(Default)]
pub struct VizPanel;

impl InstancePanel for VizPanel {
    fn kind(&self) -> PanelId {
        VIZ_PANEL_KIND
    }

    fn default_slot(&self) -> PanelSlot {
        // Time-series charts live in the bottom dock by default —
        // same as the old dedicated Graphs panel. Users can drag
        // them anywhere from there.
        PanelSlot::Bottom
    }

    fn title(&self, world: &World, instance: u64) -> String {
        let id = VizId(instance);
        world
            .get_resource::<VisualizationRegistry>()
            .and_then(|r| r.get(id))
            .map(|cfg| cfg.title.clone())
            .unwrap_or_else(|| format!("Plot #{instance}"))
    }

    fn shows_retained_body(&self, world: &World, instance: u64) -> bool {
        world
            .get_resource::<VisualizationRegistry>()
            .is_some_and(|plots| plots.get(VizId(instance)).is_some())
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx, instance: u64) {
        let known = ctx
            .resource::<VisualizationRegistry>()
            .is_some_and(|plots| plots.get(VizId(instance)).is_some());
        if !known {
            // The dock layout may be older than the plots: the registry says
            // which there are.
            ctx.trigger(CloseTab {
                kind: VIZ_PANEL_KIND.as_str().to_owned(),
                instance,
            });
            return;
        }
        let sheet = crate::plot_sheets::Sheet::Plot(instance);
        let Some(page) = crate::plot_sheets::host(ui, ctx, sheet) else {
            return;
        };
        // A channel dragged out of the signal browser is bound where it is let go.
        let target = ui.interact(
            page,
            ui.id().with(("viz_drop_target", instance)),
            egui::Sense::hover(),
        );
        if let Some(payload) = target.dnd_release_payload::<crate::ChannelDragPayload>() {
            ctx.trigger(BindChannelRequested {
                viz: VizId(instance),
                payload: (*payload).clone(),
            });
        }
    }
}
