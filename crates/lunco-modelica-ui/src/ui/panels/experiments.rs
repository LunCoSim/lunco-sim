//! Runs of a model as data: loading a run's setup back, running it again, saving
//! it as CSV, and drawing the runs in a plot. The Experiments panel that lists
//! them is `super::experiment_setup`; the design is in
//! `docs/architecture/25-experiments.md`.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_doc::DocumentId;
use lunco_experiments::{ExperimentId, ExperimentRegistry};
use lunco_experiments_ui::{ExperimentVisibility, ExperimentsViewModel, PlotPanelStates};
use lunco_viz::VizId;
use lunco_viz::multi_series_plot::{
    MultiSeriesLine, MultiSeriesOverlay, MultiSeriesPlotOptions, MultiSeriesStyle,
    render_multi_series_plot,
};
use lunco_workbench_core::PanelCtx;

#[derive(Event, Clone, Copy, Debug)]
pub(crate) struct LoadExperimentRequested {
    pub(crate) id: ExperimentId,
}

#[derive(Event, Clone, Copy, Debug)]
pub(crate) struct ExportExperimentRequested {
    pub(crate) id: ExperimentId,
}

#[derive(Event, Clone, Copy, Debug)]
pub(crate) struct RerunExperimentRequested {
    pub(crate) id: ExperimentId,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct SetExperimentRunTargetRequested {
    pub(crate) doc: DocumentId,
    pub(crate) class: String,
}

pub(crate) fn on_load_experiment_requested(
    trigger: On<LoadExperimentRequested>,
    mut commands: Commands,
) {
    let id = trigger.id;
    commands.queue(move |world: &mut World| {
        if let Err(error) = load_run_into_draft(world, id) {
            reject_experiment_action(world, "experiment-setup-rejected", error);
        }
    });
}

pub(crate) fn on_export_experiment_requested(
    trigger: On<ExportExperimentRequested>,
    mut commands: Commands,
) {
    let id = trigger.id;
    commands.queue(move |world: &mut World| {
        export_experiment_csv(world, id);
    });
}

pub(crate) fn on_rerun_experiment_requested(
    trigger: On<RerunExperimentRequested>,
    mut commands: Commands,
) {
    let id = trigger.event().id;
    commands.queue(move |world: &mut World| {
        let (doc, model_ref) = match load_run_into_draft(world, id) {
            Ok(source) => source,
            Err(error) => {
                reject_experiment_action(world, "experiment-rerun-rejected", error);
                return;
            }
        };
        world
            .commands()
            .trigger(crate::ui::commands::FastRunActiveModel {
                doc_id: doc,
                class: Some(model_ref.0),
                t_end: None,
                dt: None,
                n_intervals: None,
                tolerance: None,
                solver: None,
                h0: None,
            });
    });
}

pub(crate) fn on_set_experiment_run_target_requested(
    trigger: On<SetExperimentRunTargetRequested>,
    mut commands: Commands,
) {
    let doc = trigger.doc;
    let class = trigger.class.clone();
    commands.queue(move |world: &mut World| {
        crate::sim_default::set_run_target_for_doc(world, doc, &class);
    });
}

/// Host adapter for the shared experiment trajectory cache.
pub fn populate_experiments_view_model(world: &mut World) {
    let twin = crate::ui::doc_pin::resolved_experiments_doc(world)
        .map(lunco_modelica_core::sim_target::twin_id_for_doc);
    let eligible = twin
        .as_ref()
        .and_then(|twin| {
            world.get_resource::<ExperimentRegistry>().map(|registry| {
                registry
                    .list_for_twin(twin)
                    .iter()
                    .filter(|run| crate::ui::doc_pin::run_is_in_active_scope(world, run.id))
                    .map(|run| run.id)
                    .collect()
            })
        })
        .unwrap_or_default();
    lunco_experiments_ui::populate_experiments_view_model(world, twin.as_ref(), &eligible);
}

/// Render the experiments multi-series plot. Picker lives in
/// Telemetry now; this just collects whatever variables Telemetry
/// has ticked + every visible experiment, builds series, and fills
/// the available space. v1 single-twin scope.
///
/// Variable units are pulled from the active doc's per-component
/// index (`modifications.get("unit")`) and surfaced two ways:
/// - Legend: `Run 1 · engine.thrust [N]`.
/// - Y-axis label: shows the unit when every visible variable shares
///   one; otherwise blank (mixed-unit plots happen often when users
///   tick variables across components).
///
pub fn render_experiments_plot(
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
    viz_id: VizId,
) -> ExpPlotSummary {
    render_experiments_plot_inner(ui, ctx, viz_id, &[])
}

pub fn render_experiments_plot_with_extras(
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
    viz_id: VizId,
    extras: &[MultiSeriesOverlay],
) -> ExpPlotSummary {
    render_experiments_plot_inner(ui, ctx, viz_id, extras)
}

fn render_experiments_plot_inner(
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
    viz_id: VizId,
    extras: &[MultiSeriesOverlay],
) -> ExpPlotSummary {
    let style = ctx
        .resource::<lunco_viz::VisualizationRegistry>()
        .and_then(|registry| registry.get(viz_id))
        .map(|config| lunco_viz::kinds::line_plot::LinePlotStyle::load_cached(ui.ctx(), config))
        .unwrap_or_default();
    // Scope to the experiments-pinned (or active) doc — same
    // semantics as the Experiments table above. When that doc is not
    // an open Modelica model (boot, welcome screen, a USD or SysML
    // document is active) we still render an empty plot widget plus
    // any live overlays so the Graphs tab never collapses to a blank panel.
    let Some((doc_id, doc_label)) =
        crate::ui::doc_pin::resolved_experiments_doc_ctx(ctx).and_then(|doc| {
            crate::ui::doc_pin::modelica_doc_name_ctx(ctx, doc).map(|name| (doc, name))
        })
    else {
        let col_muted = ctx
            .resource_expect::<lunco_theme::Theme>()
            .tokens
            .text_subdued;
        if extras.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.heading("Choose signals to compare");
                    ui.label("Check channels in Signals, or open a Modelica model to inspect its results.");
                    if ui.button("Browse signals").clicked() {
                        ctx.trigger(lunco_workbench_core::commands::FocusPanel {
                            id: "telemetry_browser".to_owned(),
                        });
                    }
                    if ui.button("Browse models").clicked() {
                        ctx.trigger(lunco_workbench_core::commands::FocusPanel {
                            id: crate::ui::panels::welcome::WELCOME_PANEL_ID
                                .as_str()
                                .to_owned(),
                        });
                    }
                });
            });
            return ExpPlotSummary::default();
        }
        ui.label(
            egui::RichText::new("No Modelica model selected · live telemetry is shown below")
                .color(col_muted)
                .small(),
        );
        let options = MultiSeriesPlotOptions {
            id: egui::Id::new(("graphs_experiments_plot_empty", viz_id.0)),
            ..Default::default()
        };
        let _ = render_multi_series_plot(ui, &[], extras, &options);
        return ExpPlotSummary::default();
    };
    let twin = lunco_modelica_core::sim_target::twin_id_for_doc(doc_id);
    let t = ctx.resource_expect::<lunco_theme::Theme>();
    let (col_warning, col_accent, col_muted) =
        (t.tokens.warning, t.tokens.accent, t.tokens.text_subdued);

    // PlotPanelStates is both read AND written across this single frame:
    // `sync_twin` mutates it up front and the result must be visible to
    // every read below (visible / picked / scrub / log-Y / auto-show).
    // `resource_scope` removes it from the world, hands back `&mut states`
    // plus a still-usable `ctx` (with other resources intact), then
    // reinserts it — so all PlotPanelStates access goes through `states`
    // while everything else keeps reading via `ctx`.
    ctx.resource_scope::<PlotPanelStates, _>(|ctx, states| {
        // Doc switch → archive the previous twin's picks / visibility
        // and restore any prior stash for the new twin, so returning to
        // a tab brings back its plot selections instead of dropping them.
        states.sync_twin(viz_id, &twin);

        // `doc_label` badges which model's runs are plotted (this plot
        // inherits the Experiments panel's pin / active-doc resolution;
        // there's no per-plot pin).
        let run_count = ctx
            .resource::<ExperimentRegistry>()
            .map(|r| r.list_for_twin(&twin).len())
            .unwrap_or(0);

        let (visible, picked_vars) = (states.visible(viz_id), states.picked(viz_id));
        let color_by_run = states
            .by_viz
            .get(&viz_id)
            .map(|st| st.color_by_run)
            .unwrap_or(false);

        let mut series: Vec<MultiSeriesLine> = Vec::new();
        let mut total_runs = 0usize;
        let mut visible_runs = 0usize;
        let mut shared_unit: Option<String> = None;
        let mut shared_unit_init = false;
        // Stable per-variable index so each picked var gets a distinct
        // colour rotation regardless of run. Sort the picked set so the
        // mapping doesn't depend on insertion order.
        let var_idx: std::collections::HashMap<String, usize> = {
            let mut sorted: Vec<&String> = picked_vars.iter().collect();
            sorted.sort();
            sorted
                .into_iter()
                .enumerate()
                .map(|(i, s)| (s.clone(), i))
                .collect()
        };
        let exp_vm = ctx.resource::<ExperimentsViewModel>();
        if let Some(reg) = ctx.resource::<ExperimentRegistry>() {
            for exp in reg
                .list_for_twin(&twin)
                .iter()
                .filter(|run| crate::ui::context::run_is_in_active_scope(ctx, run.id))
            {
                total_runs += 1;
                if exp.result.is_none() {
                    continue;
                }
                if !visible.contains(&exp.id) {
                    continue;
                }
                visible_runs += 1;
                for var in &picked_vars {
                    // Shared samples are precomputed in `ExperimentsViewModel`
                    // (CQ-207) — a pointer-bump clone, not a per-frame re-zip.
                    // Absence means this run has no data for `var`.
                    let Some((pts, all_positive)) =
                        exp_vm.and_then(|vm| vm.series_for(exp.id, var))
                    else {
                        continue;
                    };
                    let unit = exp
                        .result
                        .as_ref()
                        .and_then(|result| result.meta.variable_metadata.get(var))
                        .and_then(|metadata| metadata.unit.clone());
                    // Track shared-unit-across-series for the y-axis
                    // label; flip to None on first mismatch.
                    if !shared_unit_init {
                        shared_unit = unit.clone();
                        shared_unit_init = true;
                    } else if shared_unit != unit {
                        shared_unit = None;
                    }
                    // Truncate long dotted paths to keep the legend
                    // readable when nested components are picked.
                    // Keep the leaf + previous segment; collapse the rest as `…`.
                    let var_short = {
                        let parts: Vec<&str> = var.split('.').collect();
                        if parts.len() <= 2 {
                            var.clone()
                        } else {
                            format!("…{}.{}", parts[parts.len() - 2], parts[parts.len() - 1])
                        }
                    };
                    let label = match &unit {
                        Some(u) if !u.is_empty() => {
                            format!("{} · {} [{}]", exp.name, var_short, u)
                        }
                        _ => format!("{} · {}", exp.name, var_short),
                    };
                    // Two encodings, user-selectable via `color_by_run`:
                    //   default  → colour = variable, style = run.
                    //   by-run   → colour = run, style = variable.
                    let v_idx = var_idx.get(var).copied().unwrap_or(0) as u8;
                    let (color, style_idx) = if color_by_run {
                        (palette_color(exp.color_hint), v_idx % 4)
                    } else {
                        (palette_color(v_idx), exp.color_hint % 4)
                    };
                    series.push(MultiSeriesLine {
                        cache_key: egui::Id::new(("experiment_series", exp.id, var)),
                        label,
                        color: egui::Color32::from_rgb(color.0, color.1, color.2),
                        points: pts,
                        all_positive,
                        style: match style_idx {
                            0 => MultiSeriesStyle::Solid,
                            1 => MultiSeriesStyle::Dashed,
                            2 => MultiSeriesStyle::Dotted,
                            _ => MultiSeriesStyle::DashDot,
                        },
                    });
                }
            }
        }

        let scrub_time = states.scrub(viz_id);

        let mut new_scrub: Option<Option<f64>> = None;

        // Inline variable picker — surfaces every variable known across
        // visible runs as a chip-style toggle row, so the user doesn't
        // need to hunt the Telemetry panel just to swap out a series.
        // Renders even when nothing is plotted yet so a fresh run lands
        // with an obvious "tick a chip" affordance.
        // The variable groups are immutable shared view-model data; painting
        // does not clone the full catalog or regroup names every frame.
        let variable_catalog = ctx
            .resource::<ExperimentsViewModel>()
            .map(ExperimentsViewModel::variable_catalog)
            .unwrap_or_default();
        // Variable picker — a compact Dymola / OMEdit-style component tree
        // in a persistent popup. Variables group by their first dotted
        // segment; stable group IDs preserve expansion while selecting
        // several leaves.
        let mut toggle_var: Option<String> = None;
        let mut reset_clicked = false;
        // Deferred run-comparison actions, applied after the header (the
        // menu closures borrow `world`-derived locals, so we collect intent
        // and mutate `PlotPanelStates` once afterwards).
        let mut toggle_run: Option<ExperimentId> = None;
        let mut set_color_by_run: Option<bool> = None;
        // Completed runs for this twin: (id, name, visible?, colour_hint).
        // Drives the "▾ Runs" dropdown so the user picks overlays right on
        // the graph instead of leaving for the Experiments table.
        let runs_info: Vec<(ExperimentId, String, bool, u8)> = ctx
            .resource::<ExperimentRegistry>()
            .map(|reg| {
                reg.list_for_twin(&twin)
                    .iter()
                    .filter(|e| e.result.is_some())
                    .map(|e| (e.id, e.name.clone(), visible.contains(&e.id), e.color_hint))
                    .collect()
            })
            .unwrap_or_default();
        // Picker filter lives on the shared `ExperimentVisibility`
        // resource (read into a local for the popup, written back after).
        // A blank filter shows the whole tree; a non-empty one force-opens
        // every surviving group so matches are visible without a click.
        let mut var_filter = ctx
            .resource::<ExperimentVisibility>()
            .map(|v| v.var_filter.clone())
            .unwrap_or_default();
        // Header — doc badge + var picker chips. Plot action buttons
        // (New / Dup / Fit / CSV) live in the Graphs panel's shared
        // header rendered above this body, so they stay reachable in
        // every state including the pure-live LinePlot mode.
        let var_count = picked_vars.len();
        // Current log-Y state for the inline toggle button on this row.
        // Reflects the stored value; the auto-default (mixed units) is
        // persisted further down, so it shows pressed from the next frame.
        let log_y_now = states
            .by_viz
            .get(&viz_id)
            .map(|st| st.log_y)
            .unwrap_or(false);
        let mut log_y_toggle: Option<bool> = None;
        if style.show_controls {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{doc_label}  ·  {var_count} var{}",
                    if var_count == 1 { "" } else { "s" }
                ))
                .color(col_muted)
                .small(),
            );
            // The component tree stays open while groups unfold and leaves
            // are selected; only a click outside or Escape closes it.
            if !variable_catalog.is_empty() {
                let total_vars = variable_catalog.len();
                let variable_button =
                    ui.button(format!("▾ Variables {}/{}", picked_vars.len(), total_vars));
                egui::Popup::menu(&variable_button)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_min_width(240.0);
                        ui.horizontal(|ui| {
                            ui.label("Search");
                            ui.add(
                                lunco_workbench_widgets::text_editor::singleline(&mut var_filter)
                                    .hint_text("filter…")
                                    .desired_width(150.0),
                            );
                            if !var_filter.is_empty()
                                && lunco_workbench_widgets::icon_button(
                                    ui,
                                    lunco_workbench_widgets::UiIcon::Close,
                                    "Clear filter",
                                )
                                .clicked()
                            {
                                var_filter.clear();
                            }
                        });
                        let needle = var_filter.to_lowercase();
                        let filtering = !needle.is_empty();
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .id_salt("exp_picker_menu_scroll")
                            .max_height(360.0)
                            // Fill the popup's width instead of shrinking to
                            // the variable names, so the scrollbar sits at the
                            // right edge with no dead space beside it.
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for (head, tails) in variable_catalog.groups() {
                                    // Filter leaves; hide a group entirely
                                    // when nothing under it matches.
                                    let matching: Vec<&String> = tails
                                        .iter()
                                        .filter(|t| {
                                            if !filtering {
                                                return true;
                                            }
                                            let full = if head.is_empty() {
                                                (*t).clone()
                                            } else {
                                                format!("{head}.{t}")
                                            };
                                            full.to_lowercase().contains(&needle)
                                        })
                                        .collect();
                                    if matching.is_empty() {
                                        continue;
                                    }
                                    let picked_in_group = matching
                                        .iter()
                                        .filter(|t| {
                                            let full = if head.is_empty() {
                                                (**t).clone()
                                            } else {
                                                format!("{head}.{t}")
                                            };
                                            picked_vars.contains(&full)
                                        })
                                        .count();
                                    let label = if head.is_empty() {
                                        format!("(top) {}/{}", picked_in_group, matching.len())
                                    } else {
                                        format!("{head} {}/{}", picked_in_group, matching.len())
                                    };
                                    let group_id =
                                        ui.make_persistent_id(("exp_picker_group", head.as_str()));
                                    let _ = lunco_workbench_widgets::tree::branch(
                                        ui,
                                        group_id,
                                        false,
                                        filtering.then_some(true),
                                        |ui| {
                                            let width = ui.available_width();
                                            lunco_workbench_widgets::tree::label(
                                                ui,
                                                label,
                                                width,
                                                egui::Sense::click(),
                                            )
                                            .clicked()
                                        },
                                        |ui| {
                                            for t in matching {
                                                let full = if head.is_empty() {
                                                    t.clone()
                                                } else {
                                                    format!("{head}.{t}")
                                                };
                                                let mut on = picked_vars.contains(&full);
                                                let changed =
                                                    lunco_workbench_widgets::tree::leaf(ui, |ui| {
                                                        let changed = ui
                                                            .checkbox(&mut on, "")
                                                            .on_hover_text(&full)
                                                            .changed();
                                                        let width = ui.available_width();
                                                        let label_clicked =
                                                            lunco_workbench_widgets::tree::label(
                                                                ui,
                                                                t.as_str(),
                                                                width,
                                                                egui::Sense::click(),
                                                            )
                                                            .on_hover_text(&full)
                                                            .clicked();
                                                        if label_clicked {
                                                            on = !on;
                                                        }
                                                        changed || label_clicked
                                                    })
                                                    .inner;
                                                if changed {
                                                    toggle_var = Some(full);
                                                }
                                            }
                                        },
                                    );
                                }
                            });
                    });
            }
            // Runs picker — pick which completed runs overlay, right on
            // the graph. Each row: visibility checkbox + colour swatch +
            // name. The "Colour by run" toggle at the top flips the curve
            // palette so a one-variable / many-run sweep is legible.
            if !runs_info.is_empty() {
                let vis_n = runs_info.iter().filter(|r| r.2).count();
                ui.menu_button(format!("▾ Runs {}/{}", vis_n, runs_info.len()), |ui| {
                    ui.set_min_width(200.0);
                    let mut cbr = color_by_run;
                    if ui
                        .checkbox(&mut cbr, "Colour by run")
                        .on_hover_text(
                            "Colour encodes the run (best for comparing one \
                             variable across many runs). Off → colour encodes \
                             the variable, line-style the run.",
                        )
                        .changed()
                    {
                        set_color_by_run = Some(cbr);
                    }
                    ui.separator();
                    for (id, name, vis, hint) in &runs_info {
                        ui.horizontal(|ui| {
                            let mut on = *vis;
                            if ui.checkbox(&mut on, "").changed() {
                                toggle_run = Some(*id);
                            }
                            let (r, g, b) = palette_color(*hint);
                            let (rect, _) = ui
                                .allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                            ui.painter()
                                .rect_filled(rect, 2.0, egui::Color32::from_rgb(r, g, b));
                            ui.label(name);
                        });
                    }
                });
            }
            // Right-aligned status cluster: scrub readout + mixed-units
            // warning. The picker no longer lives here (it's the menu
            // button above), so it never competes for the row's width.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Action buttons (New / Dup / Fit / CSV) land rightmost, so the
                // whole toolbar — pickers on the left, actions + log-Y on the
                // right — sits on this single line.
                crate::ui::panels::graphs::plot_action_buttons(ui, ctx, viz_id);
                // log-Y toggle, styled as a button (framed even when off) and
                // grouped on the same row as the Variables/Runs pickers.
                if ui
                    .add(egui::Button::new("log Y").small().selected(log_y_now))
                    .on_hover_text(
                        "Plot the Y axis on a log₁₀ scale (drops values ≤ 0). \
                     Auto-enabled on mixed-unit plots until you toggle it.",
                    )
                    .clicked()
                {
                    log_y_toggle = Some(!log_y_now);
                }
                if scrub_time.is_some() {
                    if lunco_workbench_widgets::icon_button(
                        ui,
                        lunco_workbench_widgets::UiIcon::Close,
                        "Drop scrub cursor",
                    )
                    .clicked()
                    {
                        reset_clicked = true;
                    }
                    if let Some(t) = scrub_time {
                        ui.label(
                            egui::RichText::new(format!("t={t:.3}s"))
                                .text_style(lunco_theme::TypographyRole::DenseCode.text_style())
                                .monospace(),
                        );
                    }
                }
                if shared_unit.is_none() && !series.is_empty() && picked_vars.len() > 1 {
                    ui.label(
                        egui::RichText::new("Mixed units")
                            .text_style(lunco_theme::TypographyRole::Label.text_style())
                            .color(col_warning),
                    )
                    .on_hover_text(
                        "These quantities share one vertical axis and use different units. Use Variables to select comparable quantities, or duplicate Graphs and split them across plots.",
                    );
                }
            });
        });
        }
        if let Some(v) = toggle_var {
            states.toggle_var(viz_id, v);
        }
        if let Some(v) = log_y_toggle {
            let e = states.entry(viz_id);
            e.log_y = v;
            e.log_y_user_set = true;
        }
        // Persist the popup's filter text back onto the shared resource so
        // it survives across frames (the menu rebuilds every frame).
        {
            let current = ctx
                .resource::<ExperimentVisibility>()
                .map(|v| v.var_filter.clone())
                .unwrap_or_default();
            if current != var_filter {
                ctx.resource_scope::<ExperimentVisibility, _>(|_, visibility| {
                    visibility.var_filter = var_filter;
                });
            }
        }
        // Apply deferred run-comparison actions from the Runs dropdown.
        if let Some(id) = toggle_run {
            states.toggle_visible(viz_id, id);
        }
        if let Some(v) = set_color_by_run {
            states.entry(viz_id).color_by_run = v;
        }

        // Auto-plot — every completed run becomes visible exactly once,
        // automatically, so a finished Fast Run shows its curve without the
        // user hunting for the 👁 toggle. `auto_shown` records each id we
        // promote, so a later un-tick sticks (we never re-promote it). This
        // fires for the first run AND every subsequent completed run, not
        // just when the plot is empty.
        let _ = run_count;
        let pending_auto: Vec<ExperimentId> = {
            let already = states
                .by_viz
                .get(&viz_id)
                .map(|st| st.auto_shown.clone())
                .unwrap_or_default();
            ctx.resource::<ExperimentRegistry>()
                .map(|reg| {
                    reg.list_for_twin(&twin)
                        .iter()
                        .filter(|e| {
                            e.result.is_some()
                                && !already.contains(&e.id)
                                && crate::ui::context::run_is_in_active_scope(ctx, e.id)
                        })
                        .map(|e| e.id)
                        .collect()
                })
                .unwrap_or_default()
        };

        // Drain any one-shot Fit request for this plot. The Graphs
        // panel's shared header queues it via `VizFitRequests`; the
        // LinePlot body drains the same resource, so Fit behaves
        // identically in both plot modes. Read-only peek during paint,
        // then clear through the narrow resource scope.
        let fit_requested = ctx
            .resource::<lunco_viz::VizFitRequests>()
            .map(|r| r.is_pending(viz_id))
            .unwrap_or(false);
        if fit_requested {
            ctx.resource_scope::<lunco_viz::VizFitRequests, _>(|_, requests| {
                requests.take(viz_id);
            });
        }

        // Auto-default to log-Y when the plot mixes units (a strong proxy
        // for wide magnitude spread — e.g. E_night_kWh ~1e6 next to Isp=360,
        // which on a linear axis flattens everything but the largest). Only
        // when it's SAFE — every visible value strictly positive, so log-Y
        // drops nothing — and only until the user toggles it themselves.
        let mixed_units = shared_unit.is_none() && !series.is_empty() && picked_vars.len() > 1;
        let all_positive = !series.is_empty() && series.iter().all(|s| s.all_positive);
        let (stored_log_y, log_y_user_set) = states
            .by_viz
            .get(&viz_id)
            .map(|st| (st.log_y, st.log_y_user_set))
            .unwrap_or((false, false));
        let auto_log = mixed_units && all_positive && !log_y_user_set;
        // Persist the auto choice so the toggle below reflects it and the
        // setting survives across frames / tab switches.
        if auto_log && !stored_log_y {
            states.entry(viz_id).log_y = true;
        }
        let log_y = stored_log_y || auto_log;
        // The log-Y toggle UI now lives in the shared Graphs header
        // (`render_plot_header`), grouped top-right with Fit / + / CSV.
        // This body only computes `log_y` and persists the auto-default.

        // Plot rendering is shared with other trajectory producers; this
        // panel supplies only the selected series and its display policy.
        let y_axis_label = shared_unit
            .as_ref()
            .filter(|unit| !unit.is_empty())
            .map(|unit| format!("[{unit}]"));
        let overlays = if visible.contains(&ExperimentId::live()) {
            extras
        } else {
            &[]
        };
        let options = MultiSeriesPlotOptions {
            id: egui::Id::new(("graphs_experiments_plot", viz_id.0)),
            show_hover_values: style.show_hover_values,
            log_y,
            reset_bounds: fit_requested,
            y_axis_label: style.y_label.clone().or(y_axis_label),
            x_axis_label: Some(style.x_label.clone().unwrap_or_else(|| "Time (s)".into())),
            line_width: style.line_width,
            text_size: style.text_size,
            show_legend: style.show_legend,
            simplified_grid: style.simplified_grid,
            compact_layout: style.compact_layout,
            show_latest_value: style.show_latest_value,
            caption: style.caption.clone(),
            y_reference_range: style.y_reference_range,
            follow_latest: style.follow_latest,
            time_window_s: style.time_window_s,
            time_window_revision: style.time_window_revision,
            scrub_time,
            scrub_color: col_accent,
        };
        if let Some([r, g, b]) = style.series_color {
            for line in &mut series {
                line.color = egui::Color32::from_rgb(r, g, b);
            }
        }
        let clicked_x = if series.is_empty() && overlays.is_empty() {
            let (heading, guidance) = if runs_info.is_empty() {
                (
                    "No simulation results yet",
                    "Use Fast Run in the model toolbar to create results, or check live channels in Signals.",
                )
            } else if variable_catalog.is_empty() {
                (
                    "No result variables available",
                    "Check live channels in Signals to add them to this plot.",
                )
            } else {
                (
                    "Choose variables to plot",
                    "Open Variables above, or check live channels in Signals.",
                )
            };
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.heading(heading);
                    ui.label(guidance);
                });
            });
            None
        } else {
            let plot_response = render_multi_series_plot(ui, &series, overlays, &options);
            plot_response.response.context_menu(|ui| {
                lunco_viz::kinds::line_plot::render_appearance_menu(
                    ui,
                    ctx,
                    viz_id.0,
                    &style,
                    plot_response.time_span_s,
                );
            });
            plot_response.clicked_x
        };
        if let Some(x) = clicked_x {
            new_scrub = Some(Some(x));
        }

        if let Some(s) = new_scrub {
            states.set_scrub(viz_id, s);
        }
        if !pending_auto.is_empty() {
            // Auto-pick top-3 dynamic vars (by series variance) from the
            // most recently completed run, but only if the user hasn't
            // picked anything yet — mirrors the first-completion behavior.
            let latest_result = ctx.resource::<ExperimentRegistry>().and_then(|reg| {
                reg.list_for_twin(&twin)
                    .iter()
                    .rev()
                    .find(|e| {
                        e.result.is_some() && crate::ui::context::run_is_in_active_scope(ctx, e.id)
                    })
                    .and_then(|e| e.result.clone())
            });
            let entry = states.entry(viz_id);
            for id in &pending_auto {
                entry.visible_experiments.insert(*id);
                entry.auto_shown.insert(*id);
            }
            if !entry.auto_show_attempted && entry.picked_vars.is_empty() {
                if let Some(result) = &latest_result {
                    let mut by_var: Vec<(&String, f64)> = result
                        .series
                        .iter()
                        .map(|(k, v)| {
                            let n = v.len().max(1) as f64;
                            let mean = v.iter().copied().sum::<f64>() / n;
                            let var = v.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / n;
                            (k, var)
                        })
                        .filter(|(_, v)| v.is_finite() && *v > 1e-12)
                        .collect();
                    by_var
                        .sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                    for (k, _) in by_var.into_iter().take(3) {
                        entry.picked_vars.insert(k.clone());
                    }
                }
            }
            entry.auto_show_attempted = true;
        }
        ExpPlotSummary {
            total_runs,
            visible_runs,
            series_drawn: series.len(),
            picked_vars: picked_vars.len(),
        }
    })
    .unwrap_or_default()
}

/// Write a completed experiment's full trajectory to a user-picked
/// CSV file. Format: header `time,<var1>,<var2>,…` followed by one
/// row per sample. All variables share the run's `times` vector
/// already, so no resampling is needed (unlike the live-cosim CSV
/// export in the Graphs panel which has to merge per-signal histories).
///
/// Captures the immutable result at admission. Encoding, destination selection,
/// and storage run through the shared asynchronous export owners.
fn export_experiment_csv(world: &mut World, id: ExperimentId) {
    use crate::ui::panels::csv_export;

    let (file_stem, result) = {
        let registry = match world.get_resource::<ExperimentRegistry>() {
            Some(r) => r,
            None => return,
        };
        let Some(exp) = registry.get(id) else { return };
        let Some(result) = &exp.result else {
            if let Some(mut console) = world.get_resource_mut::<lunco_ui::log::LogBuffer>() {
                console.error("CSV export: experiment has no result yet (still running or failed)");
            }
            return;
        };
        // Filename suggestion: <model>_<run>_<unix_ts>. Unix seconds
        // is unambiguous across timezones and easy to glob; the run
        // name is included for readability when filing multiple
        // exports of the same model.
        let model_short = exp
            .model_ref
            .0
            .rsplit('.')
            .next()
            .unwrap_or(&exp.model_ref.0);
        let ts = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let raw = format!("{model_short}_{}_{ts}", exp.name);
        let safe_name: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        (safe_name, result.clone())
    };

    csv_export::export_snapshot(world, format!("{file_stem}.csv"), move || {
        if result.times.iter().any(|time| !time.is_finite())
            || result.times.windows(2).any(|pair| pair[0] > pair[1])
        {
            return Err("CSV export sample timestamps must be finite and ordered".into());
        }
        let mut text = String::new();
        // Header row.
        text.push_str("time (s)");
        let mut var_order: Vec<&String> = result.series.keys().collect();
        var_order.sort();
        for v in &var_order {
            text.push(',');
            // Quote names that contain commas / quotes; Modelica
            // dotted paths normally don't, but be defensive.
            csv_export::push_csv_field(&mut text, v);
        }
        text.push('\n');
        // Data rows.
        for (i, t) in result.times.iter().enumerate() {
            text.push_str(&format!("{t}"));
            for v in &var_order {
                text.push(',');
                let val = result.series.get(*v).and_then(|col| col.get(i));
                match val {
                    Some(x) if x.is_finite() => text.push_str(&format!("{x}")),
                    _ => {} // empty cell for NaN / out-of-range
                }
            }
            text.push('\n');
        }
        Ok(text)
    });
}

fn reject_experiment_action(world: &mut World, name: &str, message: String) {
    bevy::log::warn!("[{name}] {message}");
    world.commands().trigger(lunco_core::RuntimeError {
        name: name.to_owned(),
        message,
    });
}

/// Copy saved setup only into its exact admitted document and current owner.
/// Validate ownership and target before changing the document's draft.
fn load_run_into_draft(
    world: &mut World,
    id: ExperimentId,
) -> Result<(DocumentId, lunco_experiments::ModelRef), String> {
    let source = world
        .get_resource::<lunco_experiments::ExperimentOrigins>()
        .and_then(|sources| sources.local_document(&id))
        .cloned()
        .ok_or_else(|| format!("experiment {id:?} has no source attribution"))?;
    let workspace = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .map(|workspace| &workspace.0);
    let replication = lunco_core_session::current_replication_owner_in(world);
    if !source.is_in_active_scope(workspace, replication.as_ref()) {
        return Err(format!(
            "experiment {id:?} no longer belongs to the active document owner scope"
        ));
    }
    let (model_ref, bounds, inputs, overrides) = world
        .get_resource::<ExperimentRegistry>()
        .and_then(|registry| registry.get(id))
        .map(|run| {
            (
                run.model_ref.clone(),
                run.bounds.clone(),
                run.inputs.clone(),
                run.overrides.clone(),
            )
        })
        .ok_or_else(|| format!("experiment {id:?} is no longer in run history"))?;
    let host = world
        .get_resource::<crate::ui::document_context::ModelicaDocuments>()
        .and_then(|documents| documents.host(source.document))
        .ok_or_else(|| format!("experiment {id:?} source document is no longer open"))?;
    let class = lunco_modelica_core::sim_target::resolve_requested_class(
        &model_ref.0,
        &host.document().index().simulation_candidates(),
        host.document().index().within_path.as_deref(),
    )
    .map_err(|error| format!("experiment {id:?} target `{}` {error}", model_ref.0))?;
    let model_ref = lunco_experiments::ModelRef(class);
    let mut drafts = world
        .get_resource_mut::<lunco_modelica_runner::ExperimentDrafts>()
        .ok_or_else(|| "Modelica experiment draft registry is not installed".to_owned())?;
    let entry = drafts.entry(source.document, model_ref.clone());
    entry.bounds_override = Some(bounds);
    entry.inputs = inputs;
    entry.overrides = overrides;
    Ok((source.document, model_ref))
}

/// Aggregate counters returned by [`render_experiments_plot`] so the
/// Graphs panel can fold them into its single header line instead of
/// rendering its own status text.
#[derive(Default)]
pub struct ExpPlotSummary {
    pub total_runs: usize,
    pub visible_runs: usize,
    pub series_drawn: usize,
    pub picked_vars: usize,
}

/// Cheap predicate: does the experiments-resolved twin have any runs
/// (a recorded experiment or a live interactive model)?
///
/// The Graphs panel only needs "are there runs?" to choose between the
/// experiments body and the pure-live LinePlot — it doesn't need the
/// full [`ExpPlotSummary`] (which re-walked the registry counting
/// per-variable series). The experiments body recomputes and returns its
/// own [`ExpPlotSummary`] anyway, so the standalone summary walk was pure
/// duplicate work (CQ-207). This is the equivalent of the old
/// `total_runs > 0`: `live_exists || any registry run for the twin`.
pub fn has_experiment_runs(ctx: &mut PanelCtx) -> bool {
    let Some(doc_id) = crate::ui::doc_pin::resolved_experiments_doc_ctx(ctx) else {
        return false;
    };
    // Live interactive sim → the doc has a compiled simulator entity.
    // Resolve it through the registry (O(1)) rather than scanning every
    // `ModelicaModel` entity (WP-8).
    let live_exists = crate::ui::context::simulator_for(ctx, doc_id).is_some();
    if live_exists {
        return true;
    }
    let twin = lunco_modelica_core::sim_target::twin_id_for_doc(doc_id);
    ctx.resource::<ExperimentRegistry>()
        .map(|reg| !reg.list_for_twin(&twin).is_empty())
        .unwrap_or(false)
}

/// Every variable the completed runs of a document recorded.
pub fn all_experiment_variables_for_doc_ctx(
    ctx: &lunco_workbench_core::PanelCtx,
    doc_id: DocumentId,
) -> std::collections::BTreeSet<String> {
    let mut out: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let twin = lunco_modelica_core::sim_target::twin_id_for_doc(doc_id);
    if let Some(reg) = ctx.resource::<ExperimentRegistry>() {
        for exp in reg.list_for_twin(&twin) {
            if let Some(result) = &exp.result {
                for k in result.series.keys() {
                    out.insert(k.clone());
                }
            }
        }
    }
    out
}

/// Stable color palette indexed by `Experiment.color_hint`. Keep
/// in sync with the Graphs panel's per-series color (Step 7).
pub fn palette_color(idx: u8) -> (u8, u8, u8) {
    // 8-color qualitative palette; cycles via modulo so the registry
    // cap (20) doesn't matter for color reuse.
    const PALETTE: &[(u8, u8, u8)] = &[
        (66, 133, 244), // blue
        (219, 68, 55),  // red
        (244, 180, 0),  // amber
        (15, 157, 88),  // green
        (171, 71, 188), // purple
        (255, 112, 67), // orange
        (38, 166, 154), // teal
        (236, 64, 122), // pink
    ];
    PALETTE[idx as usize % PALETTE.len()]
}
