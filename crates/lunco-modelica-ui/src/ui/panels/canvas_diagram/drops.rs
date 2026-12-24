//! What is dropped on the diagram: components from the Component Library panel
//! and channels from the Telemetry panel.
//!
//! The pointer is read while the model tab is drawn, which is where the
//! Telemetry panel hands over what it drags.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_canvas::Pos;
use lunco_ui::RuntimeUiDiagrams;
use lunco_viz::ChannelDragPayload;
use lunco_workbench_core::PanelCtx;

use super::CanvasDiagramState;
use super::edits::AddModelicaDiagramNode;
use super::publish::{DIAGRAM, DiagramFeed};
use crate::model_tabs_types::TabId;
use crate::ui::panels::palette::{ClearComponentDragPayload, ComponentDragPayload};

/// Where a channel goes that is put on the diagram without a place.
const PLOT_AT: Pos = Pos::new(20.0, 20.0);

/// The component held over the diagram, drawn there until it is let go.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Held {
    pub at: Pos,
    pub name: String,
}

#[derive(Event)]
struct Hold(Option<Held>);

#[derive(Event)]
struct DropChannels {
    tab: TabId,
    channels: Vec<(Pos, ChannelDragPayload)>,
}

pub(super) fn install(app: &mut App) {
    app.add_observer(hold).add_observer(drop_channels);
}

fn hold(held: On<Hold>, mut feed: ResMut<DiagramFeed>) {
    feed.held.clone_from(&held.0);
}

/// A dropped channel becomes a plot of the view; the source has none of it.
fn drop_channels(dropped: On<DropChannels>, mut state: ResMut<CanvasDiagramState>) {
    let Some(tab) = state.tab_mut(dropped.tab) else {
        return;
    };
    let scene = &mut tab.canvas.scene;
    for (at, channel) in &dropped.channels {
        let id = scene.alloc_node_id();
        scene.insert_node(lunco_viz::plot_node_at(id, *at, channel));
    }
}

/// The point of the diagram under the pointer, if that is over it.
fn under_pointer(ui: &egui::Ui, ctx: &PanelCtx, page: egui::Rect) -> Option<Pos> {
    let at = ui.input(|input| input.pointer.latest_pos())?;
    if !ui.rect_contains_pointer(page) {
        return None;
    }
    let view = ctx
        .resource::<RuntimeUiDiagrams>()?
        .view(DIAGRAM, DIAGRAM)?;
    let share = (at - page.min) / page.size();
    let along = |axis: usize, share: f32| {
        let from_center = (f64::from(share) - 0.5) * view.size[axis];
        // Rendering precision: the scene is drawn in `f32`.
        (view.center[axis] + from_center / view.zoom) as f32
    };
    Some(Pos::new(along(0, share.x), along(1, share.y)))
}

/// Take what is dropped on the diagram, which is shown in `page` of its tab.
pub(crate) fn take(ui: &egui::Ui, ctx: &mut PanelCtx, tab: TabId, page: egui::Rect) {
    let at = under_pointer(ui, ctx, page);
    let released = ui.input(|input| input.pointer.any_released());

    let dragged = ctx.resource::<ComponentDragPayload>();
    if let Some(part) = dragged.and_then(|dragged| dragged.def.clone()) {
        let held = at.filter(|_| !released).map(|at| Held {
            at,
            name: part.short_name().to_owned(),
        });
        ctx.trigger(Hold(held));
        if released {
            if let Some(at) = at {
                ctx.trigger(AddModelicaDiagramNode {
                    view_id: tab,
                    class: part.name.clone(),
                    x: at.x.into(),
                    y: at.y.into(),
                });
            }
            ctx.trigger(ClearComponentDragPayload);
        }
    } else if ctx
        .resource::<DiagramFeed>()
        .is_some_and(|feed| feed.held.is_some())
    {
        ctx.trigger(Hold(None));
    }

    let asked = lunco_viz::drain_plot_drops(ui.ctx()).into_iter();
    let asked = asked.map(|request| {
        let at = request.world_pos.map(|[x, y]| Pos::new(x, y));
        (at.unwrap_or(PLOT_AT), request.payload)
    });
    let mut channels: Vec<_> = asked.collect();
    if released
        && let Some(at) = at
        && let Some(channel) = egui::DragAndDrop::take_payload::<ChannelDragPayload>(ui.ctx())
    {
        channels.push((at, (*channel).clone()));
    }
    if !channels.is_empty() {
        ctx.trigger(DropChannels { tab, channels });
    }
}
