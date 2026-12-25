//! The options of one plot or graph HUD, as a property panel in a window.
//!
//! `ShowPlotOptions` names what the window is about. A plot lists its signals
//! and its appearance; a HUD lists the parameters it charts and the size of its
//! window. Every edit goes through the command that owns the fact.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::EngineExposures;
use lunco_ui::property_panel::{Limits, Rows, publish_property_panel};
use lunco_viz_core::VizId;
use lunco_workbench_core::PanelCtx;

use crate::kinds::line_plot::{ConfigureLinePlot, LINE_PLOT_KIND, LinePlotStyle};
use crate::ui::graph_hud::{
    GraphHuds, MAX_PARAMETERS, RemoveGraphHud, SetGraphHud, selected_entries, signal_entry,
};
use crate::ui::signal_grid::SignalGrids;
use crate::viz::SignalBinding;
use crate::{SignalExposure, SignalGridEntry, SignalRef, SignalRegistry, SignalType};
use crate::{VisualizationRegistry, humanize_identifier};

/// The surface and exposure namespace of the window.
const OPTIONS: &str = "plot_options";
/// The most signals offered at once; the search narrows them down.
const OFFERED: usize = 40;

/// Show the options of one plot or of one graph HUD in their window. With
/// neither, the window closes.
#[Command(default, window)]
pub struct ShowPlotOptions {
    pub plot: Option<u64>,
    pub hud: Option<u64>,
}

/// Rows other owners add to the options of a plot, between its signals and
/// its appearance: the runs a domain draws in the plot, say.
#[derive(Resource, Default)]
pub struct PlotOptionRows(Vec<fn(&mut Rows, &mut PanelCtx, VizId)>);

impl PlotOptionRows {
    pub fn add(&mut self, rows: fn(&mut Rows, &mut PanelCtx, VizId)) {
        self.0.push(rows);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Subject {
    Plot(VizId),
    Hud(u64),
}

/// What the options window is about.
#[derive(Resource, Default)]
pub(crate) struct PlotOptions(Option<Subject>);

#[on_command(ShowPlotOptions)]
fn on_show_plot_options(
    trigger: On<ShowPlotOptions>,
    plots: Res<VisualizationRegistry>,
    huds: Res<GraphHuds>,
    mut options: ResMut<PlotOptions>,
) -> Result<Ack, String> {
    let subject = match (trigger.plot, trigger.hud) {
        (None, None) => None,
        (Some(plot), None) => {
            let config = plots.get(VizId(plot));
            if config.is_none_or(|config| config.kind != LINE_PLOT_KIND) {
                return Err(format!("no line plot {plot} exists"));
            }
            Some(Subject::Plot(VizId(plot)))
        }
        (None, Some(hud)) => {
            if !huds.ids().any(|id| id == hud) {
                return Err(format!("no graph HUD {hud} exists"));
            }
            Some(Subject::Hud(hud))
        }
        (Some(_), Some(_)) => return Err("name a plot or a HUD, not both".into()),
    };
    options.0 = subject;
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_show_plot_options);

/// A scalar signal the user can choose, with what the search looks at.
struct Offer {
    signal: SignalRef,
    label: String,
}

/// The active scalar signals that match `search`, the first [`OFFERED`] of
/// them, and how many more there are.
/// The key of the row of `signal`. It names the signal, so an edit of a row that
/// was read from an earlier list cannot reach another signal.
fn signal_row(kind: &str, signal: &SignalRef) -> String {
    format!("{kind}-{}:{}", signal.entity.to_bits(), signal.path)
}

/// The key of the row of a HUD parameter, which names the parameter.
fn entry_row(kind: &str, entry: &SignalGridEntry) -> String {
    format!("{kind}-{}:{}", entry.target_gid, entry.signal)
}

fn offers(ctx: &PanelCtx, search: &str, internal: bool) -> (Vec<Offer>, usize) {
    let signals = ctx.resource_expect::<SignalRegistry>();
    let needle = search.trim().to_lowercase();
    let mut found = Vec::new();
    let mut more = 0;
    for (signal, kind) in signals.iter_signals() {
        if kind != SignalType::Scalar || !signals.is_active(signal) {
            continue;
        }
        let meta = signals.meta(signal);
        let hidden = meta.is_some_and(|meta| {
            meta.exposure == SignalExposure::Internal
                || meta
                    .canonical_name
                    .as_ref()
                    .is_some_and(|name| name != &signal.path)
        });
        if hidden && !internal {
            continue;
        }
        let owner = ctx.get::<Name>(signal.entity).map(Name::as_str);
        let matches = |text: Option<&str>| text.is_some_and(|t| t.to_lowercase().contains(&needle));
        if !needle.is_empty()
            && !matches(Some(&signal.path))
            && !matches(owner)
            && !matches(meta.and_then(|meta| meta.group_path.as_deref()))
            && !matches(meta.and_then(|meta| meta.description.as_deref()))
        {
            continue;
        }
        if found.len() == OFFERED {
            more += 1;
            continue;
        }
        found.push(signal.clone());
    }
    let world_label = |signal: &SignalRef| {
        let owner = owner_name(ctx, signal);
        let generated = ctx
            .resource_expect::<crate::TelemetryDisplaySettings>()
            .show_generated_names;
        crate::plot_charts::owned_label(&owner, signal, signals.meta(signal), generated)
    };
    let offers = found
        .into_iter()
        .map(|signal| Offer {
            label: world_label(&signal),
            signal,
        })
        .collect();
    (offers, more)
}

fn owner_name(ctx: &PanelCtx, signal: &SignalRef) -> String {
    let name = lunco_core::entity_display_name(
        ctx.get::<Name>(signal.entity),
        ctx.get::<lunco_core::markers::Callsign>(signal.entity),
        ctx.get::<lunco_core::CatalogEntryId>(signal.entity),
    );
    if name.is_empty() {
        "Global signals".into()
    } else {
        humanize_identifier(&name)
    }
}

fn more_note(rows: &mut Rows, more: usize) {
    if more > 0 {
        rows.note(format!(
            "{more} more match. Type in the search to narrow them down."
        ));
    }
}

fn edit_plot(
    plot: VizId,
    edit: impl Fn(&mut crate::viz::VisualizationConfig),
) -> impl Fn(&mut PanelCtx) {
    move |ctx| {
        ctx.resource_scope::<VisualizationRegistry, _>(|_, plots| {
            if let Some(config) = plots.get_mut(plot) {
                edit(config);
            }
        });
    }
}

fn plot_rows(rows: &mut Rows, ctx: &mut PanelCtx, plot: VizId) {
    let Some(config) = ctx
        .resource_expect::<VisualizationRegistry>()
        .get_shared(plot)
    else {
        return;
    };
    let style = LinePlotStyle::load(&config);
    let id = plot.raw();
    let configure = move |request: ConfigureLinePlot| {
        move |ctx: &mut PanelCtx| {
            let request = ConfigureLinePlot {
                plot: id,
                ..request.clone()
            };
            ctx.trigger(request);
        }
    };

    if rows.section(
        "signals",
        &format!("Signals ({})", config.inputs.len()),
        true,
    ) {
        rows.note("Ticked signals are drawn. A signal can also be dropped on the plot.");
        for binding in &config.inputs {
            let signal = binding.source.clone();
            let label = ctx_label(ctx, binding);
            rows.flag(
                &signal_row("bound", &signal),
                &label,
                true,
                move |ctx, _| {
                    let signal = signal.clone();
                    edit_plot(plot, move |config| {
                        config.inputs.retain(|binding| binding.source != signal);
                    })(ctx);
                },
            );
        }
        let search = rows.search(ctx, "search", "Find a signal");
        let (found, more) = offers(ctx, &search, false);
        let unbound = |offer: &&Offer| !config.inputs.iter().any(|b| b.source == offer.signal);
        for offer in found.iter().filter(unbound) {
            let signal = offer.signal.clone();
            rows.flag(
                &signal_row("offer", &signal),
                &offer.label,
                false,
                move |ctx, _| {
                    let signal = signal.clone();
                    edit_plot(plot, move |config| {
                        if !config.inputs.iter().any(|b| b.source == signal) {
                            config.inputs.push(SignalBinding::live(signal.clone(), "y"));
                        }
                    })(ctx);
                },
            );
        }
        more_note(rows, more);

        // The horizontal axis: time, or one of the signals found.
        let across = style.x_signal.clone();
        let mut axes = vec![(String::new(), "Time".to_owned())];
        let named = |signal: &SignalRef| format!("{}/{}", signal.entity.to_bits(), signal.path);
        let listed = across.iter().chain(found.iter().map(|offer| &offer.signal));
        let mut choices: Vec<SignalRef> = Vec::new();
        for signal in listed {
            if !choices.contains(signal) {
                choices.push(signal.clone());
            }
        }
        for signal in &choices {
            let label = found
                .iter()
                .find(|offer| &offer.signal == signal)
                .map_or_else(|| signal.path.clone(), |offer| offer.label.clone());
            axes.push((named(signal), label));
        }
        let chosen = across.as_ref().map(named).unwrap_or_default();
        rows.hint("Plot the signals over another signal instead of over time.");
        rows.choice(
            "across",
            "Horizontal axis",
            &chosen,
            axes,
            move |ctx, key| {
                let next = choices.iter().find(|signal| named(signal) == key).cloned();
                edit_plot(plot, move |config| {
                    let mut style = LinePlotStyle::load(config);
                    style.x_signal = next.clone();
                    style.x_persisted_signal = None;
                    style.save(config);
                })(ctx);
            },
        );
    }

    let added = ctx.resource_expect::<PlotOptionRows>().0.clone();
    for add in added {
        add(rows, ctx, plot);
    }

    if rows.section("look", "Appearance", true) {
        let set = configure.clone();
        rows.flag(
            "log",
            "Logarithmic value axis",
            style.log_y,
            move |ctx, on| {
                set(ConfigureLinePlot {
                    log_y: Some(on),
                    ..default()
                })(ctx)
            },
        );
        let set = configure.clone();
        rows.flag("legend", "Legend", style.show_legend, move |ctx, on| {
            set(ConfigureLinePlot {
                show_legend: Some(on),
                ..default()
            })(ctx)
        });
        let set = configure.clone();
        rows.hint("Zoom with the wheel, drag through time and read values at the pointer.");
        rows.flag(
            "explore",
            "Zoom and readout",
            style.show_hover_values,
            move |ctx, on| {
                set(ConfigureLinePlot {
                    show_hover_values: Some(on),
                    ..default()
                })(ctx)
            },
        );
        let set = configure.clone();
        rows.flag(
            "latest",
            "Newest value in the plot",
            style.show_latest_value,
            move |ctx, on| {
                set(ConfigureLinePlot {
                    show_latest_value: Some(on),
                    ..default()
                })(ctx)
            },
        );
        let set = configure.clone();
        rows.flag(
            "controls",
            "Buttons above the plot",
            style.show_controls,
            move |ctx, on| {
                set(ConfigureLinePlot {
                    show_controls: Some(on),
                    ..default()
                })(ctx)
            },
        );
        let set = configure.clone();
        let width = Limits::range(0.5, 8.0).unit("px");
        rows.number(
            "width",
            "Line width",
            f64::from(style.line_width),
            width,
            move |ctx, width| {
                set(ConfigureLinePlot {
                    line_width: Some(width as f32),
                    ..default()
                })(ctx)
            },
        );
        let set = configure.clone();
        let window = Limits::free(1.0).within(Some(0.0), None).unit("s");
        rows.hint("Seconds of history shown. 0 shows all that was recorded.");
        rows.number(
            "window",
            "History",
            style.time_window_s.unwrap_or(0.0),
            window,
            move |ctx, window| {
                set(ConfigureLinePlot {
                    time_window_s: Some(window),
                    ..default()
                })(ctx)
            },
        );
        let set = configure.clone();
        let size = Limits::free(1.0).within(Some(0.0), Some(64.0)).unit("px");
        rows.hint("Size of the plot's text. 0 uses the theme's.");
        rows.number(
            "text",
            "Text size",
            f64::from(style.text_size.unwrap_or(0.0)),
            size,
            move |ctx, size| {
                set(ConfigureLinePlot {
                    text_size: Some(size as f32),
                    ..default()
                })(ctx)
            },
        );
        if !style.y_units.is_empty() {
            let set = configure.clone();
            let units = style
                .y_units
                .iter()
                .map(|unit| (unit.symbol.clone(), unit.symbol.clone()));
            let chosen = style.presentation_unit().map(|unit| unit.symbol.clone());
            rows.choice(
                "unit",
                "Unit",
                &chosen.unwrap_or_default(),
                units,
                move |ctx, unit| {
                    set(ConfigureLinePlot {
                        y_unit: Some(unit.to_owned()),
                        ..default()
                    })(ctx)
                },
            );
        }
        let set = configure.clone();
        rows.text(
            "caption",
            "Caption",
            style.caption.as_deref().unwrap_or_default(),
            move |ctx, caption| {
                set(ConfigureLinePlot {
                    caption: Some(caption.to_owned()),
                    ..default()
                })(ctx)
            },
        );
    }
}

fn ctx_label(ctx: &PanelCtx, binding: &SignalBinding) -> String {
    let signals = ctx.resource_expect::<SignalRegistry>();
    let label = binding.label.clone().unwrap_or_else(|| {
        let generated = ctx
            .resource_expect::<crate::TelemetryDisplaySettings>()
            .show_generated_names;
        let owner = owner_name(ctx, &binding.source);
        crate::plot_charts::owned_label(
            &owner,
            &binding.source,
            signals.meta(&binding.source),
            generated,
        )
    });
    if signals.is_active(&binding.source) {
        label
    } else {
        format!("{label} (not reporting now)")
    }
}

fn same(left: &SignalGridEntry, right: &SignalGridEntry) -> bool {
    left.target_gid == right.target_gid && left.signal == right.signal
}

fn hud_rows(rows: &mut Rows, ctx: &mut PanelCtx, hud: u64) {
    let selected = match selected_entries(ctx, hud) {
        Ok(selected) => selected,
        Err(problem) => {
            rows.problem(&problem);
            rows.action("clear", "Clear selection", move |ctx| {
                choose(ctx, hud, Vec::new())
            });
            return;
        }
    };
    let title = format!("Parameters ({} of {MAX_PARAMETERS})", selected.len());
    if rows.section("parameters", &title, true) {
        let full = selected.len() >= MAX_PARAMETERS;
        if full {
            rows.note("This HUD shows its most parameters. Untick one to choose another.");
        }
        for (index, entry) in selected.iter().enumerate() {
            let mut next = selected.clone();
            next.remove(index);
            rows.flag(
                &entry_row("on", entry),
                &entry.caption,
                true,
                move |ctx, _| choose(ctx, hud, next.clone()),
            );
        }
        let choices = ctx.resource_expect::<GraphHuds>().choices(hud).to_vec();
        let offer = |rows: &mut Rows, entry: SignalGridEntry| {
            if full || selected.iter().any(|old| same(old, &entry)) {
                return;
            }
            let mut next = selected.clone();
            let caption = entry.caption.clone();
            let row = entry_row("offer", &entry);
            next.push(entry);
            rows.flag(&row, &caption, false, move |ctx, _| {
                choose(ctx, hud, next.clone())
            });
        };
        if choices.is_empty() {
            let search = rows.search(ctx, "search", "Find a parameter");
            let (found, more) = offers(ctx, &search, false);
            let signals = ctx.resource_expect::<SignalRegistry>();
            // Only whether it is recorded: reading a history asks for all of it.
            let entries: Vec<_> = found
                .iter()
                .filter(|offer| signals.has_scalar_history(&offer.signal))
                .filter_map(|offer| {
                    let mut entry = signal_entry(ctx, &offer.signal).ok()?;
                    entry.caption = offer.label.clone();
                    Some(entry)
                })
                .collect();
            for entry in entries {
                offer(rows, entry);
            }
            more_note(rows, more);
        } else {
            for entry in choices {
                offer(rows, entry);
            }
        }
    }

    if rows.section("window", "Window", true) {
        rows.note("Drag the window by its title, and its corner to size it.");
        for (name, label, width, height) in [
            ("compact", "Compact", 420.0, 280.0),
            ("standard", "Standard", 640.0, 360.0),
            ("wide", "Wide", 900.0, 360.0),
        ] {
            rows.action(name, label, move |ctx| {
                let request = SetGraphHud {
                    hud: Some(hud),
                    width: Some(width),
                    height: Some(height),
                    ..default()
                };
                ctx.trigger(request);
            });
        }
        let grid = ctx.resource_expect::<GraphHuds>().grid(hud);
        let grids = ctx.resource_expect::<SignalGrids>();
        let layout = grid.and_then(|grid| grids.layout(grid));
        if let Some((plots, columns, _)) = layout {
            let plots = plots.to_vec();
            if selected.len() > 1 {
                let options = [("1", "One column"), ("2", "Two columns")]
                    .map(|(key, label)| (key.to_owned(), label.to_owned()));
                let entries = selected.clone();
                rows.choice(
                    "columns",
                    "Layout",
                    &columns.to_string(),
                    options,
                    move |ctx, key| {
                        let request = SetGraphHud {
                            hud: Some(hud),
                            signals: Some(entries.clone()),
                            columns: key.parse().ok(),
                            ..default()
                        };
                        ctx.trigger(request);
                    },
                );
            }
            let registry = ctx.resource_expect::<VisualizationRegistry>();
            let window = plots
                .first()
                .and_then(|plot| registry.get(*plot))
                .and_then(|config| LinePlotStyle::load(config).time_window_s);
            let options = [0.0, 5.0, 15.0, 30.0, 60.0].map(|seconds: f64| {
                let label = if seconds == 0.0 {
                    "All that was recorded".to_owned()
                } else {
                    format!("{seconds:.0} seconds")
                };
                (seconds.to_string(), label)
            });
            let chosen = window.unwrap_or(0.0).to_string();
            rows.choice("history", "History", &chosen, options, move |ctx, key| {
                let Ok(seconds) = key.parse::<f64>() else {
                    return;
                };
                for plot in &plots {
                    let request = ConfigureLinePlot {
                        plot: plot.raw(),
                        time_window_s: Some(seconds),
                        ..default()
                    };
                    ctx.trigger(request);
                }
            });
        }
        rows.action("close", "Close this HUD", move |ctx| {
            ctx.trigger(RemoveGraphHud { hud });
        });
    }
}

fn choose(ctx: &mut PanelCtx, hud: u64, signals: Vec<SignalGridEntry>) {
    let request = SetGraphHud {
        hud: Some(hud),
        signals: Some(signals),
        ..default()
    };
    ctx.trigger(request);
}

/// Show the options of what the window is about; close it once that is gone.
pub(crate) fn publish_options(world: &mut World, mut shown: Local<bool>) {
    let subject = world.resource::<PlotOptions>().0;
    let title = match subject {
        Some(Subject::Plot(plot)) => world
            .resource::<VisualizationRegistry>()
            .get(plot)
            .map(|config| format!("Plot options: {}", config.title)),
        Some(Subject::Hud(hud)) => {
            let known = world.resource::<GraphHuds>().ids().any(|id| id == hud);
            known.then(|| format!("Telemetry {hud}"))
        }
        None => None,
    };
    let (Some(subject), Some(title)) = (subject, title) else {
        if std::mem::take(&mut *shown) {
            world.resource_mut::<PlotOptions>().0 = None;
            let mut exposures = world.resource_mut::<EngineExposures>();
            exposures.writer(OPTIONS).visible(false);
        }
        return;
    };
    *shown = true;
    let name = match subject {
        Subject::Plot(plot) => format!("plot-{}", plot.raw()),
        Subject::Hud(hud) => format!("hud-{hud}"),
    };
    publish_property_panel(world, OPTIONS, name, |rows, ctx| match subject {
        Subject::Plot(plot) => plot_rows(rows, ctx, plot),
        Subject::Hud(hud) => hud_rows(rows, ctx, hud),
    });
    let mut exposures = world.resource_mut::<EngineExposures>();
    exposures.writer(OPTIONS).property("title", title);
}
