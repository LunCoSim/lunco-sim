//! Plots, signal grids and graph HUDs as surfaces of the runtime UI.
//!
//! A sheet shows the charts of one plot tab, one grid tab or one HUD. The
//! manifest declares two surfaces with instances, [`PLOTS`] for the tabs and
//! [`GRAPH_HUD`] for the windows; each sheet is a copy of one of them. A tab's
//! panel only leaves room for its sheet, with [`host_plot`]. [`PlotTabKinds`]
//! names the kinds of tab that show one plot each.

use std::collections::BTreeSet;
use std::sync::Arc;

use bevy::prelude::*;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_ui::{RuntimeUiCharts, RuntimeUiInstances, instance_surface, tab_page};
use lunco_viz_core::VizId;
use lunco_workbench_core::{PanelCtx, PanelId, WorkbenchSnapshot};

use crate::panel::BindChannelRequested;

use crate::kinds::line_plot::LinePlotStyle;
use crate::panel::VIZ_PANEL_KIND;
use crate::plot_charts::{self, PlotOverlay, PlotOverlays};
use crate::ui::graph_hud::GraphHuds;
use crate::ui::signal_grid::{SIGNAL_GRID_KIND, SignalGrids};
use crate::viz::VisualizationConfig;
use crate::{SignalRegistry, VisualizationRegistry};

/// The surface of the plot and grid tabs.
pub(crate) const PLOTS: &str = "plots";
/// The surface of the graph HUD windows.
pub(crate) const GRAPH_HUD: &str = "graph_hud";

/// The kinds of tab whose instance is a plot's id and whose body is that
/// plot's sheet. The plot tabs of this crate are one; a domain adds its own.
#[derive(Resource)]
pub struct PlotTabKinds(Vec<PanelId>);

impl Default for PlotTabKinds {
    fn default() -> Self {
        Self(vec![VIZ_PANEL_KIND])
    }
}

impl PlotTabKinds {
    pub fn add(&mut self, kind: PanelId) {
        if !self.0.contains(&kind) {
            self.0.push(kind);
        }
    }

    /// The plots that have a tab, in dock order.
    fn plots(&self, layout: &WorkbenchSnapshot) -> Vec<u64> {
        let mut plots = Vec::new();
        for kind in &self.0 {
            for plot in layout.instances_in_order(*kind) {
                if !plots.contains(&plot) {
                    plots.push(plot);
                }
            }
        }
        plots
    }
}

/// What a sheet shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Sheet {
    Plot(u64),
    Grid(u64),
    Hud(u64),
}

impl Sheet {
    fn template(self) -> &'static str {
        match self {
            Self::Plot(_) | Self::Grid(_) => PLOTS,
            Self::Hud(_) => GRAPH_HUD,
        }
    }

    fn name(self) -> String {
        match self {
            Self::Plot(plot) => plot.to_string(),
            Self::Grid(grid) => format!("grid{grid}"),
            Self::Hud(hud) => hud.to_string(),
        }
    }

    /// The id of the sheet's surface, which is also its exposure namespace.
    pub(crate) fn surface(self) -> String {
        instance_surface(self.template(), self.name())
    }
}

/// Leave the body of a tab to its sheet. Returns where the sheet is.
pub(crate) fn host(ui: &mut egui::Ui, ctx: &mut PanelCtx, sheet: Sheet) -> Option<egui::Rect> {
    let surface = PanelId::intern(&sheet.surface());
    let backdrop = tab_page::reserve_backdrop(ui);
    tab_page::leave_room(ui, ctx, surface.as_str(), 0, true, backdrop)
}

/// Leave the body of a plot's tab to the plot's sheet, and bind a channel that
/// is dragged out of the signal browser and let go there.
pub fn host_plot(ui: &mut egui::Ui, ctx: &mut PanelCtx, plot: VizId) {
    let Some(page) = host(ui, ctx, Sheet::Plot(plot.raw())) else {
        return;
    };
    let target = ui.interact(
        page,
        ui.id().with(("plot_drop_target", plot.raw())),
        egui::Sense::hover(),
    );
    if let Some(payload) = target.dnd_release_payload::<crate::ChannelDragPayload>() {
        ctx.trigger(BindChannelRequested {
            viz: plot,
            payload: (*payload).clone(),
        });
    }
}

/// One sheet for every open plot or grid tab and for every HUD.
pub(crate) fn sync_sheets(
    layout: Res<WorkbenchSnapshot>,
    kinds: Res<PlotTabKinds>,
    huds: Res<GraphHuds>,
    mut instances: ResMut<RuntimeUiInstances>,
) {
    if !layout.is_changed() && !huds.is_changed() && !kinds.is_changed() {
        return;
    }
    let plots = kinds.plots(&layout).into_iter();
    let grids = layout.instances_in_order(SIGNAL_GRID_KIND).into_iter();
    let tabs = plots
        .map(Sheet::Plot)
        .chain(grids.map(Sheet::Grid))
        .map(|sheet| (sheet.name(), None));
    RuntimeUiInstances::set(instances.reborrow(), PLOTS, tabs);
    let windows = huds
        .ids()
        .map(|hud| (Sheet::Hud(hud).name(), Some(format!("Telemetry {hud}"))));
    RuntimeUiInstances::set(instances.reborrow(), GRAPH_HUD, windows);
}

/// The plots of a sheet in reading order, their columns and whether they share
/// one time axis.
fn layout_of(world: &World, sheet: Sheet) -> (Vec<VizId>, usize, bool) {
    let grids = world.resource::<SignalGrids>();
    let grid = match sheet {
        Sheet::Plot(plot) => return (vec![VizId(plot)], 1, false),
        Sheet::Grid(grid) => Some(grid),
        Sheet::Hud(hud) => world.resource::<GraphHuds>().grid(hud),
    };
    grid.and_then(|grid| grids.layout(grid))
        .map_or((Vec::new(), 1, false), |(plots, columns, sync)| {
            (plots.to_vec(), columns, sync)
        })
}

/// What a plot says in place of its curves.
fn waiting_note(
    world: &World,
    config: &VisualizationConfig,
    overlay: Option<&PlotOverlay>,
) -> String {
    if overlay.is_some_and(|overlay| !overlay.series.is_empty()) {
        return String::new();
    }
    let signals = world.resource::<SignalRegistry>();
    let hidden = overlay.is_some_and(|overlay| overlay.signals_hidden);
    let mut shown = plot_charts::shown_bindings(config)
        .filter(|_| !hidden)
        .peekable();
    if shown.peek().is_none() {
        let note = overlay.and_then(|overlay| overlay.note.clone());
        return note.unwrap_or_else(|| {
            "No signals yet. Drop one here, or choose them in the options.".into()
        });
    }
    let recorded = |history: &crate::ScalarHistory| !history.is_empty();
    if shown.any(|binding| {
        signals
            .scalar_history(&binding.source)
            .is_some_and(recorded)
    }) {
        String::new()
    } else {
        "Waiting for telemetry…".into()
    }
}

fn display(shown: bool) -> &'static str {
    if shown { "flex" } else { "none" }
}

fn publish_sheet(world: &mut World, sheet: Sheet) {
    let surface = sheet.surface();
    let (plots, columns, sync) = layout_of(world, sheet);
    let registry = world.resource::<VisualizationRegistry>();
    let configs: Vec<Arc<VisualizationConfig>> = plots
        .iter()
        .filter_map(|plot| registry.get_shared(*plot))
        .collect();
    let styles: Vec<_> = configs
        .iter()
        .map(|config| LinePlotStyle::load(config))
        .collect();
    // Charts on one axis show the same span, so they need the same window.
    let same_window = styles
        .windows(2)
        .all(|pair| pair[0].time_window_s == pair[1].time_window_s);
    let axis = (sync && same_window).then(|| "sheet".to_owned());
    let caption_size = world.resource::<lunco_theme::Theme>().typography.caption;
    let rows = configs.len().div_ceil(columns).max(1);
    let (width, height) = (
        format!("{}%", 100.0 / columns as f32),
        format!("{}%", 100.0 / rows as f32),
    );

    let mut charts = Vec::with_capacity(configs.len());
    let mut cells = Vec::with_capacity(configs.len());
    for (config, style) in configs.iter().zip(&styles) {
        let overlay = world.resource::<PlotOverlays>().of(config.id);
        let (chart, left_out) = plot_charts::chart(world, config, style, axis.clone(), overlay);
        let caption = style.caption.clone().unwrap_or_default();
        let mut note = waiting_note(world, config, overlay);
        if left_out > 0 {
            note = format!("{left_out} more curves are not drawn: a plot draws 16.");
        }
        let across = chart.x.as_ref().map_or("time", |x| x.label.as_str());
        cells.push(ExposureValue::row(
            &config.id.raw().to_string(),
            &[
                ("chart", &chart.id),
                ("caption", &caption),
                ("across", &format!("over {across}")),
                ("log_next", if style.log_y { "false" } else { "true" }),
                ("log_label", if style.log_y { "log Y ✓" } else { "log Y" }),
                ("width", &width),
                ("height", &height),
                ("head", display(style.show_controls || !caption.is_empty())),
                ("controls", display(style.show_controls)),
                ("legend", display(style.show_legend)),
                ("note", &note),
                ("noted", display(!note.is_empty())),
                (
                    "text",
                    &format!("{}px", style.text_size.unwrap_or(caption_size)),
                ),
            ],
        ));
        charts.push(chart);
    }
    let empty = charts.is_empty();
    let parameters = charts.len();
    RuntimeUiCharts::publish(world.resource_mut(), &surface, charts);

    let mut exposures = world.resource_mut::<EngineExposures>();
    if !matches!(sheet, Sheet::Hud(_)) {
        // A tab outlives the scene; a HUD belongs to it.
        exposures.retain_across_scenes(surface.as_str());
    }
    let mut writer = exposures.writer(&surface);
    writer.property("cells", ExposureValue::Array(cells));
    writer.property("empty", empty);
    if let Sheet::Hud(hud) = sheet {
        writer.property("hud", hud.to_string());
        writer.property("title", format!("Telemetry {hud}"));
        writer.property("parameters", format!("Parameters ({parameters})"));
    }
    writer.visible(true);
}

/// Publish the sheets that are on screen, and take down the others' charts.
pub(crate) fn publish_sheets(world: &mut World, mut published: Local<BTreeSet<Sheet>>) {
    let layout = world.resource::<WorkbenchSnapshot>();
    let plots = world.resource::<PlotTabKinds>().plots(layout).into_iter();
    let grids = layout.instances_in_order(SIGNAL_GRID_KIND).into_iter();
    let mut sheets: Vec<(Sheet, bool)> = plots
        .map(Sheet::Plot)
        .chain(grids.map(Sheet::Grid))
        .map(|sheet| (sheet, false))
        .collect();
    let huds = world.resource::<GraphHuds>();
    sheets.extend(
        huds.ids()
            .map(|hud| (Sheet::Hud(hud), huds.is_shown(hud, layout))),
    );
    for (sheet, shown) in &mut sheets {
        let surface = PanelId::intern(&sheet.surface());
        match sheet {
            Sheet::Hud(_) if !*shown => world
                .resource_mut::<EngineExposures>()
                .writer(surface.as_str())
                .visible(false),
            Sheet::Hud(_) => {}
            _ => *shown = tab_page::shown(world, surface.as_str()).is_some(),
        }
    }
    let shown: BTreeSet<Sheet> = sheets
        .iter()
        .filter(|(_, shown)| *shown)
        .map(|(sheet, _)| *sheet)
        .collect();
    for sheet in &shown {
        publish_sheet(world, *sheet);
    }
    for sheet in published.difference(&shown) {
        let surface = sheet.surface();
        RuntimeUiCharts::publish(world.resource_mut(), &surface, Vec::new());
        if !sheets.iter().any(|(open, _)| open == sheet) {
            world
                .resource_mut::<EngineExposures>()
                .remove_surface(&surface);
        }
    }
    *published = shown;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sheet_has_a_surface_of_its_own() {
        let surfaces = [
            Sheet::Plot(4).surface(),
            Sheet::Grid(4).surface(),
            Sheet::Hud(4).surface(),
        ];
        assert_eq!(surfaces, ["plots-4", "plots-grid4", "graph_hud-4"]);
    }
}
