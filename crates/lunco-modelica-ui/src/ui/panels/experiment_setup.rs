//! Experiments: the setup of a model's next run, and its runs so far.
//!
//! The panel is a [`lunco_ui::property_panel`]. It follows the active model or the
//! model it is pinned to. The setup is the model's draft, which the Fast Run button
//! of the model toolbar reads too. Each run has a checkbox that shows it in the plot
//! used last, or in the plot Model State names.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_experiments::{
    Experiment, ExperimentId, ExperimentRegistry, ModelRef, ParamPath, ParamValue, RunBounds,
    RunStatus, solver,
};
use lunco_experiments_ui::{ActivePlot, ExperimentVisibility, PlotPanelStates};
use lunco_modelica_api::experiments::{CancelExperiment, DeleteExperiment, RenameExperiment};
use lunco_modelica_core::engine::InheritedMember;
use lunco_modelica_runner::{ExperimentDrafts, parse_scalar_run_value};
use lunco_ui::property_panel::{Limits, Rows, publish_property_panel};
use lunco_viz::VizId;
use lunco_workbench_core::PanelCtx;

use super::experiments::{
    ExportExperimentRequested, LoadExperimentRequested, RerunExperimentRequested,
    SetExperimentRunTargetRequested, palette_color,
};
use crate::ui::context;
use crate::ui::doc_pin::{PinKind, pin_rows, resolved_experiments_doc};

/// Panel id, exposure namespace and form id.
const EXPERIMENTS: &str = "modelica_experiments";

/// The choice that leaves the solver to the resolver.
const AUTO_SOLVER: &str = "auto";

/// The setup in the Fast Run dialog, as a key of [`SetupMembers`].
const FAST_RUN: &str = "fast_run";

/// The declarations of the class each setup shows. A compile can hold the engine
/// for seconds; the rows and what is typed in them stay meanwhile.
#[derive(Resource, Default)]
struct SetupMembers(HashMap<&'static str, (DocumentId, String, Vec<InheritedMember>)>);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<SetupMembers>().add_systems(
        Update,
        publish_experiments
            .run_if(super::panel_visible(EXPERIMENTS))
            .run_if(lunco_exposure_core::publication_due()),
    );
}

fn publish_experiments(world: &mut World) {
    let doc = resolved_experiments_doc(world);
    let class = doc.and_then(|doc| {
        let class = context::default_simulation_class(&PanelCtx::new(world), doc)?;
        read_members(world, EXPERIMENTS, doc, &class);
        Some(class)
    });
    let subject = doc.map_or("none".to_owned(), |doc| doc.raw().to_string());
    publish_property_panel(world, EXPERIMENTS, subject, |rows, ctx| {
        pin_rows(rows, ctx, PinKind::Experiments);
        let Some(doc) = doc else {
            super::no_model_rows(
                rows,
                "Open or create a model to run experiments and compare their results.",
            );
            return;
        };
        next_run_rows(rows, ctx, EXPERIMENTS, doc, class);
        run_rows(rows, ctx, doc);
    });
}

/// Read what [`run_setup_rows`] shows of the class that `doc` runs.
pub(crate) fn read_run_setup_members(world: &mut World, doc: DocumentId) {
    if let Some(class) = context::default_simulation_class(&PanelCtx::new(world), doc) {
        read_members(world, FAST_RUN, doc, &class);
    }
}

/// The setup of the next run of `doc`, for the Fast Run dialog.
pub(crate) fn run_setup_rows(rows: &mut Rows, ctx: &PanelCtx, doc: DocumentId) {
    let class = context::default_simulation_class(ctx, doc);
    next_run_rows(rows, ctx, FAST_RUN, doc, class);
}

fn next_run_rows(
    rows: &mut Rows,
    ctx: &PanelCtx,
    view: &str,
    doc: DocumentId,
    class: Option<String>,
) {
    match class {
        Some(class) => setup_rows(rows, ctx, view, doc, ModelRef(class)),
        None => rows.note(
            "This document has no model to run yet. Add one in the Text view, \
             such as `model Foo … end Foo;`.",
        ),
    }
}

fn read_members(world: &mut World, view: &'static str, doc: DocumentId, class: &str) {
    let members = world
        .get_resource::<lunco_modelica_core::engine_resource::ModelicaEngineHandle>()
        .and_then(|handle| handle.try_lock())
        .map(|mut engine| engine.inherited_members_typed(class));
    let mut shown = world.resource_mut::<SetupMembers>();
    match members {
        Some(Some(members)) => {
            shown.0.insert(view, (doc, class.to_owned(), members));
        }
        Some(None) => {
            shown.0.remove(view);
        }
        // The engine is busy: keep the members of the same class.
        None => {
            if !matches!(shown.0.get(view), Some((of, name, _)) if *of == doc && name == class) {
                shown.0.remove(view);
            }
        }
    }
}

fn setup_rows(rows: &mut Rows, ctx: &PanelCtx, view: &str, doc: DocumentId, model: ModelRef) {
    if !rows.section("setup", "Setup of the next run", true) {
        return;
    }
    let candidates = ctx
        .resource::<crate::ui::document_context::ModelicaDocuments>()
        .and_then(|documents| documents.host(doc))
        .map(|host| host.document().index().simulation_candidates())
        .unwrap_or_default();
    if candidates.len() > 1 {
        rows.choice(
            "class",
            "Model to run",
            &model.0,
            candidates.into_iter().map(|class| (class.clone(), class)),
            move |ctx, class| {
                ctx.trigger(SetExperimentRunTargetRequested {
                    doc,
                    class: class.to_owned(),
                });
            },
        );
    } else {
        rows.value("class", "Model to run", &model.0);
    }
    let bounds = match context::resolve_setup_bounds(ctx, doc, &model) {
        Ok(bounds) => bounds,
        Err(error) => return rows.problem(error.to_string()),
    };
    match context::bounds_from_annotation(ctx, doc, &model) {
        Ok(Some(_)) => rows.note("Times default to the model's experiment(...) annotation."),
        Ok(None) => {}
        Err(error) => return rows.problem(error.to_string()),
    }
    queue_rows(rows, ctx);
    if bounds.t_end <= bounds.t_start {
        rows.problem("The end time must be greater than the start time.");
    } else if view == EXPERIMENTS {
        let class = model.0.clone();
        rows.action("run", "Run", move |ctx| {
            ctx.trigger(crate::ui::commands::FastRunActiveModel {
                doc_id: doc,
                class: Some(class.clone()),
                t_end: None,
                dt: None,
                n_intervals: None,
                tolerance: None,
                solver: None,
                h0: None,
            });
        });
    }
    bounds_rows(rows, doc, &model, &bounds);
    let Some((_, _, members)) = ctx
        .resource::<SetupMembers>()
        .and_then(|members| members.0.get(view))
    else {
        rows.problem("The model's types are not resolved yet.");
        return;
    };
    input_rows(rows, ctx, doc, &model, members);
    override_rows(rows, ctx, doc, &model, members);
}

/// What runs now, and why a run may be waiting.
fn queue_rows(rows: &mut Rows, ctx: &PanelCtx) {
    use lunco_assets_runtime::library::LibraryLoadState;
    let Some(runner) = ctx.resource::<lunco_modelica_runner::ModelicaRunnerResource>() else {
        return;
    };
    let (running, queued) = (runner.0.in_flight_count(), runner.0.queued_count());
    if running == 0 && queued == 0 {
        return;
    }
    rows.hint("Set the limit with `experiments.max_parallel` in settings.json")
        .value(
            "queue",
            "Now",
            format!(
                "{running} of {} running, {queued} queued",
                runner.0.max_parallel()
            ),
        );
    match ctx.resource::<LibraryLoadState>() {
        Some(LibraryLoadState::Failed(error)) => rows.problem(format!(
            "The source library failed to load, so a run that needs it cannot \
             complete. Install the library again, then run again. ({error})"
        )),
        Some(state) if state.is_pending() => {
            rows.note("The source library is loading. A run that needs it starts afterwards.");
        }
        _ => {}
    }
}

/// Change the draft bounds of the next run.
fn edit_bounds(
    ctx: &mut PanelCtx,
    doc: DocumentId,
    model: &ModelRef,
    change: impl FnOnce(&mut RunBounds),
) {
    // The rows show a problem in place of the bounds that do not resolve.
    let Ok(mut bounds) = context::resolve_setup_bounds(&*ctx, doc, model) else {
        return;
    };
    change(&mut bounds);
    ctx.resource_scope::<ExperimentDrafts, _>(|_, drafts| {
        drafts.entry(doc, model.clone()).bounds_override = Some(bounds);
    });
}

fn bounds_rows(rows: &mut Rows, doc: DocumentId, model: &ModelRef, bounds: &RunBounds) {
    let seconds = || Limits::free(0.1).unit("s");
    let of = model.clone();
    rows.number(
        "start",
        "Start",
        bounds.t_start,
        seconds(),
        move |ctx, value| {
            edit_bounds(ctx, doc, &of, |bounds| bounds.t_start = value);
        },
    );
    let of = model.clone();
    rows.number("end", "End", bounds.t_end, seconds(), move |ctx, value| {
        edit_bounds(ctx, doc, &of, |bounds| bounds.t_end = value);
    });

    let span = bounds.t_end - bounds.t_start;
    let default_step = if span > 0.0 { span / 500.0 } else { 0.01 };
    let output = match (bounds.n_intervals, bounds.dt) {
        (Some(_), _) => "count",
        (None, Some(_)) => "interval",
        (None, None) => "auto",
    };
    let of = model.clone();
    rows.choice(
        "output",
        "Recorded samples",
        output,
        [
            ("auto", "Automatic"),
            ("interval", "Every interval"),
            ("count", "Number of intervals"),
        ]
        .map(|(key, label)| (key.to_owned(), label.to_owned())),
        move |ctx, output| {
            edit_bounds(ctx, doc, &of, |bounds| {
                bounds.dt = (output == "interval").then_some(default_step);
                bounds.n_intervals = (output == "count").then_some(500);
            });
        },
    );
    let of = model.clone();
    if let Some(count) = bounds.n_intervals {
        let limits = Limits::free(1.0)
            .within(Some(1.0), Some(10_000_000.0))
            .whole();
        rows.number(
            "count",
            "Intervals",
            f64::from(count),
            limits,
            move |ctx, value| {
                // The limits keep the value a whole number in range.
                edit_bounds(ctx, doc, &of, |bounds| {
                    bounds.n_intervals = Some(value as u32)
                });
            },
        );
    } else if let Some(step) = bounds.dt {
        let limits = Limits::free((step.abs() * 0.01).max(1e-6))
            .within(Some(1e-9), None)
            .unit("s");
        rows.number("interval", "Interval", step, limits, move |ctx, value| {
            edit_bounds(ctx, doc, &of, |bounds| bounds.dt = Some(value));
        });
    }

    let of = model.clone();
    let tolerance = bounds.tolerance;
    rows.hint("Relative and absolute tolerance of the solver. Off uses 1e-6")
        .flag(
            "own_tolerance",
            "Set the tolerance",
            tolerance.is_some(),
            move |ctx, on| {
                edit_bounds(ctx, doc, &of, |bounds| {
                    bounds.tolerance = on.then_some(lunco_modelica_runner::DEFAULT_TOLERANCE);
                });
            },
        );
    if let Some(tolerance) = tolerance {
        let of = model.clone();
        let limits = Limits::free(1e-7).within(Some(1e-12), Some(1.0));
        rows.number(
            "tolerance",
            "Tolerance",
            tolerance,
            limits,
            move |ctx, value| {
                edit_bounds(ctx, doc, &of, |bounds| bounds.tolerance = Some(value));
            },
        );
    }

    lunco_modelica_execution::ensure_builtin_solvers();
    let of = model.clone();
    rows.hint("A solver that cannot serve the run refuses it")
        .choice(
            "solver",
            "Solver",
            bounds
                .solver
                .as_ref()
                .map_or(AUTO_SOLVER, |solver| solver.as_str()),
            std::iter::once((AUTO_SOLVER.to_owned(), "Automatic".to_owned())).chain(
                solver::registered()
                    .into_iter()
                    .map(|spec| (spec.id.as_str().to_owned(), spec.label.to_string())),
            ),
            move |ctx, chosen| {
                edit_bounds(ctx, doc, &of, |bounds| {
                    bounds.solver = (chosen != AUTO_SOLVER).then(|| solver::SolverId::from(chosen));
                });
            },
        );
}

/// Values for the model's top-level inputs. An empty one keeps the default.
fn input_rows(
    rows: &mut Rows,
    ctx: &PanelCtx,
    doc: DocumentId,
    model: &ModelRef,
    members: &[InheritedMember],
) {
    let inputs = lunco_modelica_runner::input_rows(members);
    if inputs.is_empty() || !rows.section("inputs", &format!("Inputs ({})", inputs.len()), true) {
        return;
    }
    let draft = ctx
        .resource::<ExperimentDrafts>()
        .and_then(|drafts| drafts.get(doc, model));
    for input in inputs {
        let path = ParamPath(input.name.clone());
        let Some(kind) = input.scalar_type else {
            rows.value(
                &input.name,
                &input.name,
                "Only numbers and Booleans can be set",
            );
            continue;
        };
        let value = draft
            .and_then(|draft| draft.inputs.get(&path))
            .map(value_text)
            .unwrap_or_default();
        let model = model.clone();
        rows.hint("Empty keeps the model's default").checked_text(
            &input.name,
            &input.name,
            &value,
            move |text| parse_scalar_run_value(Some(kind), text).map(drop),
            move |ctx, text| {
                let Ok(value) = parse_scalar_run_value(Some(kind), text) else {
                    return;
                };
                ctx.resource_scope::<ExperimentDrafts, _>(|_, drafts| {
                    let inputs = &mut drafts.entry(doc, model.clone()).inputs;
                    match value {
                        Some(value) => inputs.insert(path.clone(), value),
                        None => inputs.remove(&path),
                    };
                });
            },
        );
    }
}

/// The model's parameters with the value the next run uses.
fn override_rows(
    rows: &mut Rows,
    ctx: &PanelCtx,
    doc: DocumentId,
    model: &ModelRef,
    members: &[InheritedMember],
) {
    let params = lunco_modelica_runner::parameter_rows(members);
    if params.is_empty() {
        return;
    }
    let draft = ctx
        .resource::<ExperimentDrafts>()
        .and_then(|drafts| drafts.get(doc, model));
    let changed = draft.map_or(0, |draft| draft.overrides.len());
    let title = format!("Parameter overrides ({changed} of {})", params.len());
    if !rows.section("overrides", &title, false) {
        return;
    }
    for param in params {
        let default = param.default_literal.unwrap_or_default();
        let mut hint = param.type_name.clone();
        if !default.is_empty() {
            hint += &format!(", default {default}");
        }
        if let Some(description) = &param.description {
            hint += &format!(": {description}");
        }
        rows.hint(&hint);
        if !param.supportable {
            let reason = param
                .reason
                .unwrap_or_else(|| "This type cannot be overridden".to_owned());
            rows.value(&param.name, &param.name, reason);
            continue;
        }
        let path = ParamPath(param.name.clone());
        let set = draft.and_then(|draft| draft.overrides.get(&path));
        let shown = set.map_or_else(|| default.clone(), value_text);
        let (kind, before) = (param.scalar_type, shown.clone());
        let (of, target) = (model.clone(), path.clone());
        rows.checked_text(
            &param.name,
            &param.name,
            &shown,
            move |text| parse_scalar_run_value(kind, text).map(drop),
            move |ctx, text| {
                if text == before {
                    return;
                }
                if let Ok(value) = parse_scalar_run_value(kind, text) {
                    set_override(ctx, doc, &of, &target, value);
                }
            },
        );
        if set.is_some() {
            let of = model.clone();
            rows.action(
                &format!("clear-{}", param.name),
                &format!("Clear override of {}", param.name),
                move |ctx| set_override(ctx, doc, &of, &path, None),
            );
        }
    }
}

fn set_override(
    ctx: &mut PanelCtx,
    doc: DocumentId,
    model: &ModelRef,
    path: &ParamPath,
    value: Option<ParamValue>,
) {
    ctx.resource_scope::<ExperimentDrafts, _>(|_, drafts| {
        let overrides = &mut drafts.entry(doc, model.clone()).overrides;
        match value {
            Some(value) => overrides.insert(path.clone(), value),
            None => overrides.remove(path),
        };
    });
}

fn run_rows(rows: &mut Rows, ctx: &PanelCtx, doc: DocumentId) {
    let twin = lunco_modelica_core::sim_target::twin_id_for_doc(doc);
    let runs = ctx
        .resource::<ExperimentRegistry>()
        .map(|registry| registry.list_for_twin(&twin))
        .unwrap_or_default();
    let live = context::simulator_for(ctx, doc)
        .and_then(|entity| ctx.get::<lunco_modelica_runtime::ModelicaModel>(entity))
        .filter(|model| model.document == doc);
    let count = runs.len() + usize::from(live.is_some());
    if !rows.section("runs", &format!("Runs ({count})"), true) {
        return;
    }
    if count == 0 {
        rows.note(
            "Press Run to simulate the model from start to end. Every run is listed \
             here and can be compared with the others in a plot.",
        );
        return;
    }
    rows.note("Ticked runs show in the plot used last.");
    let plot = ctx
        .resource::<ExperimentVisibility>()
        .and_then(|visibility| visibility.target_plot)
        .unwrap_or_else(|| {
            ctx.resource::<ActivePlot>()
                .copied()
                .unwrap_or_default()
                .or_default(crate::ui::viz::DEFAULT_MODELICA_GRAPH)
        });
    let shown = ctx
        .resource::<PlotPanelStates>()
        .map(|states| states.visible(plot))
        .unwrap_or_default();
    if let Some(model) = live {
        let state = if model.paused { "paused" } else { "running" };
        let title = format!("Interactive run · {state} at {:.2} s", model.current_time);
        let id = ExperimentId::live();
        if run_item(rows, id, &title, u8::MAX, plot, shown.contains(&id)) {
            rows.note("The compiled model that Model State controls.");
        }
    }
    for run in runs {
        one_run(rows, run, plot, shown.contains(&run.id));
    }
}

fn run_item(
    rows: &mut Rows,
    id: ExperimentId,
    title: &str,
    color: u8,
    plot: VizId,
    shown: bool,
) -> bool {
    let (r, g, b) = palette_color(color);
    rows.item(
        &format!("run-{}", id.0),
        title,
        &format!("#{r:02x}{g:02x}{b:02x}"),
        (&format!("Plot {title}"), shown),
        move |ctx, on| {
            ctx.resource_scope::<PlotPanelStates, _>(|_, states| states.set_visible(plot, id, on));
        },
    )
}

fn one_run(rows: &mut Rows, run: &Experiment, plot: VizId, shown: bool) {
    let title = format!("{} · {}", run.name, status_text(&run.status, &run.bounds));
    if !run_item(rows, run.id, &title, run.color_hint, plot, shown) {
        return;
    }
    let id = run.id;
    let experiment_id = id.0.to_string();
    if let RunStatus::Failed { error, .. } = &run.status {
        rows.problem(error);
    }
    let (of, before) = (experiment_id.clone(), run.name.clone());
    rows.text("name", "Name", &run.name, move |ctx, name| {
        let name = name.trim();
        if !name.is_empty() && name != before {
            ctx.trigger(RenameExperiment {
                experiment_id: of.clone(),
                name: name.to_owned(),
            });
        }
    });
    rows.value("bounds", "Time", bounds_text(&run.bounds));
    if !run.overrides.is_empty() {
        let overrides: Vec<_> = run
            .overrides
            .iter()
            .map(|(path, value)| format!("{} = {}", path.0, value_text(value)))
            .collect();
        rows.value("overrides", "Overrides", overrides.join(", "));
    }
    if let Some(result) = &run.result {
        rows.value(
            "samples",
            "Recorded",
            format!(
                "{} samples of {} variables",
                result.times.len(),
                result.series.len()
            ),
        );
    }
    if !run.status.is_terminal() {
        rows.action("cancel", "Cancel run", move |ctx| {
            ctx.trigger(CancelExperiment {
                experiment_id: Some(experiment_id.clone()),
                all: false,
            });
        });
        return;
    }
    rows.action("rerun", "Run again", move |ctx| {
        ctx.trigger(RerunExperimentRequested { id });
    });
    rows.action("load", "Copy to setup", move |ctx| {
        ctx.trigger(LoadExperimentRequested { id });
    });
    if run.result.is_some() {
        rows.action("export", "Export CSV…", move |ctx| {
            ctx.trigger(ExportExperimentRequested { id });
        });
    }
    rows.action("delete", "Delete run", move |ctx| {
        ctx.trigger(DeleteExperiment {
            experiment_id: Some(experiment_id.clone()),
            doc_id: None,
            all: false,
        });
    });
}

fn status_text(status: &RunStatus, bounds: &RunBounds) -> String {
    match status {
        RunStatus::Pending => "pending".to_owned(),
        RunStatus::Queued => "queued".to_owned(),
        RunStatus::Running { t_current } => {
            let span = (bounds.t_end - bounds.t_start).max(1e-9);
            let part = ((t_current - bounds.t_start) / span).clamp(0.0, 1.0);
            format!("running at {t_current:.2} s ({:.0}%)", part * 100.0)
        }
        RunStatus::Done { wall_time_ms } => format!("done in {wall_time_ms} ms"),
        RunStatus::Failed { .. } => "failed".to_owned(),
        RunStatus::Cancelled => "cancelled".to_owned(),
    }
}

fn bounds_text(bounds: &RunBounds) -> String {
    let samples = match (bounds.n_intervals, bounds.dt) {
        (Some(count), _) => format!("{count} intervals"),
        (None, Some(step)) => format!("every {step} s"),
        (None, None) => "automatic samples".to_owned(),
    };
    format!("{} to {} s, {samples}", bounds.t_start, bounds.t_end)
}

fn value_text(value: &ParamValue) -> String {
    match value {
        ParamValue::Real(value) => value.to_string(),
        ParamValue::Int(value) => value.to_string(),
        ParamValue::Bool(value) => value.to_string(),
        ParamValue::String(value) | ParamValue::Enum(value) => value.clone(),
        ParamValue::RealArray(_) => "(array)".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_says_how_far_it_is() {
        let bounds = RunBounds {
            t_start: 2.0,
            t_end: 12.0,
            dt: Some(0.5),
            n_intervals: None,
            tolerance: None,
            solver: None,
            h0: None,
        };
        let running = |t_current| status_text(&RunStatus::Running { t_current }, &bounds);
        assert_eq!(running(7.0), "running at 7.00 s (50%)");
        assert_eq!(running(40.0), "running at 40.00 s (100%)");
        assert_eq!(bounds_text(&bounds), "2 to 12 s, every 0.5 s");
    }
}
