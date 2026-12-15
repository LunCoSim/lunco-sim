//! Compile / run / fast-run commands and their modal UIs.
//!
//! Extracted from `ui/commands.rs` to keep that file focused on
//! lifecycle (open/save/close/undo) and navigation. This module owns:
//!
//! * `CompileFromView` — a view's Compile or Run gesture: resolves the
//!   drilled-in class or opens the class picker, then sends
//!   `lunco_modelica_api::run_control::{CompileModel, RunActiveModel}`.
//! * `FastRunActiveModel` — compile + simulate end-to-end off-thread
//!   (Web Worker on wasm, std::thread on native), result stored as an
//!   Experiment in `lunco_experiments::ExperimentRegistry`.
//! * Two egui modals: `render_compile_class_picker` (multi-class
//!   package "which one to compile?" prompt) and `render_fast_run_setup`
//!   (Simulation Setup dialog with editable input bounds).
//!
//! The [`CompileCommandsPlugin`] registers all observers, modal
//! resources, and the two egui systems in one shot — the parent
//! `ModelicaCommandsPlugin` adds it via `add_plugins`.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_doc::DocumentId;
use lunco_modelica_runner::resolve_setup_bounds;

use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};

use crate::ui::document_context::ModelicaDocuments;

use super::resolve_doc_or_active;

// Run the Auto-Arrange layout: assign each component of the active
// class a deterministic grid position and persist it via a batch of
// `SetPlacement` ops (undo-able as one group). Matches Dymola's
// **Edit → Auto Arrange** command. The passive open-time fallback
// stacks components at origin so nothing jumps around; users invoke
// this to lay out an imported model cleanly in one click.
//
// Exposed to the LunCo API: `POST /api/commands` with
// `{"type":"ExecuteCommand","command": "AutoArrangeDiagram", "params": {"doc_id": 0}}` where
// `doc_id = 0` targets the currently-active tab. The reflected
// `DocumentId` remains numeric on the wire, while keeping the command's
// in-process target typed at the document boundary.

// ─── Compile-class picker + Fast-Run setup modal types & renderers ───────

/// One entry in the compile-time class picker — captured when the
/// user hit Compile on a doc that's a package of ≥2 models without
/// having drilled into one.
#[derive(Debug, Clone)]
pub struct CompileClassPickerEntry {
    pub doc: DocumentId,
    /// Fully qualified class paths (e.g. `"AnnotatedRocketStage.RocketStage"`).
    pub candidates: Vec<String>,
    /// Index into `candidates` the modal's radio group starts on.
    pub preselected: usize,
    /// What to do once the user confirms a class. Lets the same
    /// picker serve both Compile and Fast Run without duplicating
    /// the modal UI.
    pub purpose: PickerPurpose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PickerPurpose {
    #[default]
    Compile,
    Run,
    FastRun,
}

/// Modal picker state for the "which class in this package to
/// compile?" prompt. `None` = no picker open; `Some(entry)` = modal
/// visible. See `render_compile_class_picker` in `ui/mod.rs`.
#[derive(Resource, Default)]
pub struct CompileClassPickerState(pub Option<CompileClassPickerEntry>);

/// Pre-flight dialog state for Fast Run. Mirrors Dymola's
/// "Simulation Setup" modal: confirm bounds before kicking off the
/// batch simulation. Populated by the Fast Run toolbar button;
/// rendered by [`render_fast_run_setup`]; on confirm dispatches
/// `FastRunActiveModel` (which re-reads bounds from the draft this
/// dialog wrote into).
#[derive(Resource, Default)]
pub struct FastRunSetupState(pub Option<FastRunSetupEntry>);

#[derive(Debug, Clone)]
pub struct FastRunSetupEntry {
    pub doc: DocumentId,
    pub model_ref: lunco_experiments::ModelRef,
    /// Tier-ranked simulatable classes for this doc. Drives the inline
    /// class dropdown so a multi-model package picks its target here
    /// instead of through the separate disambiguation modal.
    pub candidates: Vec<String>,
    pub bounds: lunco_experiments::RunBounds,
    /// Set when overrides are non-empty so the dialog hint nudges
    /// users toward the Experiments panel for full editing.
    pub overrides_count: usize,
    /// Resolved input declarations and their current draft values.
    /// Empty text preserves the checked declaration default.
    pub inputs: Vec<FastRunInput>,
}

#[derive(Debug, Clone)]
pub struct FastRunInput {
    pub name: String,
    pub type_name: String,
    /// Supported scalar type resolved from the declaration's scoped type.
    pub scalar_type: Option<lunco_modelica_ast::PredefinedComponentType>,
    /// User input as text, parsed on Run. An empty field retains a checked
    /// declaration default; an unbound input requires an explicit value.
    pub value_text: String,
}

pub(crate) fn render_fast_run_setup(
    mut egui_ctx: bevy_egui::EguiContexts,
    mut setup: ResMut<FastRunSetupState>,
    mut drafts: ResMut<lunco_modelica_runner::ExperimentDrafts>,
    mut run_targets: ResMut<crate::sim_default::RunTargetOverrides>,
    mut commands: Commands,
) {
    let Ok(ctx) = egui_ctx.ctx_mut() else {
        return;
    };
    let Some(entry) = setup.0.as_mut() else {
        return;
    };

    let mut confirmed = false;
    let mut cancelled = false;
    // `egui::Modal` (not `egui::Window`) provides the scrim,
    // pointer-event blocking, Esc-to-close, and focus trap that the
    // prior `Window` rendering missed. Live-state form bodies stay
    // in this system — `lunco_ui::modal::ModalQueue` is for
    // outcome-based dialogs (request once, poll outcome), not
    // forms that mutate a `ResMut` on every keystroke.
    let modal_response = egui::Modal::new(egui::Id::new((
        "fast_run_setup",
        entry.doc.raw(),
    )))
    .show(ctx, |ui| {
        ui.heading("Simulation Setup — Fast Run");
        ui.separator();
        // Scroll the setup body so the Run/Cancel row below stays pinned
        // and reachable even when inputs/params make the form taller than
        // the screen.
        egui::ScrollArea::vertical()
            .max_height(440.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
            // Class selector. Multi-model packages pick the run target
            // here (parity with the Experiments Setup dropdown) instead of
            // through the separate disambiguation modal. Switching records
            // the explicit run-target override so every other surface
            // re-resolves to it — the canvas view is left untouched.
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Class").strong());
                if entry.candidates.len() > 1 {
                    let mut pick: Option<String> = None;
                    egui::ComboBox::from_id_salt("fastrun_setup_class")
                        .selected_text(entry.model_ref.0.clone())
                        .show_ui(ui, |ui| {
                            for cand in &entry.candidates {
                                if ui
                                    .selectable_label(*cand == entry.model_ref.0, cand)
                                    .clicked()
                                    && *cand != entry.model_ref.0
                                {
                                    pick = Some(cand.clone());
                                }
                            }
                        });
                    if let Some(cls) = pick {
                        entry.model_ref = lunco_experiments::ModelRef(cls.clone());
                        run_targets.0.insert(entry.doc, cls);
                    }
                } else {
                    ui.label(egui::RichText::new(&entry.model_ref.0).strong());
                }
            });
            ui.add_space(6.0);
            egui::Grid::new("fastrun_setup_grid")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Start time");
                    ui.add(
                        egui::DragValue::new(&mut entry.bounds.t_start)
                            .speed(0.1)
                            .suffix(" s"),
                    );
                    ui.end_row();

                    ui.label("Stop time");
                    ui.add(
                        egui::DragValue::new(&mut entry.bounds.t_end)
                            .speed(0.1)
                            .suffix(" s"),
                    );
                    ui.end_row();

                    ui.label("Output").on_hover_text(
                        "Output sampling density. Adaptive = runtime picks. \
                         The two explicit options are the Modelica pair: \
                         Interval (seconds between samples) or Number of \
                         intervals (N → N+1 evenly-spaced points). Only one is \
                         active at a time.",
                    );
                    ui.horizontal(|ui| {
                        #[derive(PartialEq, Clone, Copy)]
                        enum OutMode {
                            Adaptive,
                            Interval,
                            Count,
                        }
                        let mut mode = if entry.bounds.n_intervals.is_some() {
                            OutMode::Count
                        } else if entry.bounds.dt.is_some() {
                            OutMode::Interval
                        } else {
                            OutMode::Adaptive
                        };
                        let span =
                            (entry.bounds.t_end - entry.bounds.t_start).max(0.0);
                        let default_step = if span > 0.0 { span / 500.0 } else { 0.01 };
                        let prev = mode;
                        ui.selectable_value(&mut mode, OutMode::Adaptive, "Adaptive");
                        ui.selectable_value(&mut mode, OutMode::Interval, "Interval");
                        ui.selectable_value(&mut mode, OutMode::Count, "N intervals");
                        // Switching mode resets to that mode's value and clears
                        // the other knob (the two are mutually exclusive).
                        if mode != prev {
                            match mode {
                                OutMode::Adaptive => {
                                    entry.bounds.dt = None;
                                    entry.bounds.n_intervals = None;
                                }
                                OutMode::Interval => {
                                    entry.bounds.n_intervals = None;
                                    entry.bounds.dt = Some(default_step);
                                }
                                OutMode::Count => {
                                    entry.bounds.dt = None;
                                    entry.bounds.n_intervals = Some(500);
                                }
                            }
                        }
                        // Value field for the active mode.
                        match mode {
                            OutMode::Adaptive => {}
                            OutMode::Interval => {
                                let mut v = entry.bounds.dt.unwrap_or(default_step);
                                // No upper clamp BY DESIGN: an output interval has
                                // no meaningful maximum. Speed scales with magnitude.
                                let speed = (v.abs() * 0.01).max(1e-6);
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut v)
                                            .speed(speed)
                                            .range(1e-9..=f64::INFINITY)
                                            .suffix(" s"),
                                    )
                                    .changed()
                                {
                                    entry.bounds.dt = Some(v);
                                }
                            }
                            OutMode::Count => {
                                let mut n = entry.bounds.n_intervals.unwrap_or(500);
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut n)
                                            .speed(1.0)
                                            .range(1..=10_000_000),
                                    )
                                    .changed()
                                {
                                    entry.bounds.n_intervals = Some(n);
                                }
                                ui.weak(format!("→ {} pts", n.saturating_add(1)));
                            }
                        }
                    });
                    ui.end_row();

                    ui.label("Tolerance")
                        .on_hover_text(
                            "Solver rtol/atol. Default 1e-6 — the standard \
                             Modelica tolerance (OMC/Dymola). Honoured by the \
                             non-interactive batch runtime across stiff \
                             long-horizon runs; override per-run here.",
                        );
                    let mut tol_on = entry.bounds.tolerance.is_some();
                    let mut tol_v = entry
                        .bounds
                        .tolerance
                        .unwrap_or(lunco_modelica_runner::DEFAULT_TOLERANCE);
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut tol_on, "set").changed() {
                            entry.bounds.tolerance = if tol_on {
                                Some(lunco_modelica_runner::DEFAULT_TOLERANCE)
                            } else {
                                None
                            };
                        }
                        if tol_on
                            && ui
                                .add(
                                    egui::DragValue::new(&mut tol_v)
                                        .speed(1e-7)
                                        .range(1e-12..=1.0),
                                )
                                .changed()
                        {
                            entry.bounds.tolerance = Some(tol_v);
                        }
                    });
                    ui.end_row();

                    // Solver picker — mirrors the Experiments-tab Setup so
                    // both surfaces expose the same control. `None` = use
                    // the annotation / backend default (BDF).
                    ui.label("Solver")
                        .on_hover_text(
                            "Integration method. Auto picks the backend default \
                             (BDF — recommended for stiff \
                             multi-day horizons).",
                        );
                    crate::ui::solver_picker::solver_picker(
                        ui,
                        "fastrun_setup_solver",
                        240.0,
                        &mut entry.bounds.solver,
                    );
                    ui.end_row();
                });

            // Run inputs enter checked simulation preparation.
            if !entry.inputs.is_empty() {
                ui.add_space(8.0);
                ui.label(egui::RichText::new("Inputs").strong());
                egui::Grid::new("fastrun_setup_inputs")
                    .num_columns(3)
                    .show(ui, |ui| {
                        ui.weak("Type");
                        ui.weak("Name");
                        ui.weak("Value");
                        ui.end_row();
                        for inp in entry.inputs.iter_mut() {
                            ui.label(&inp.type_name);
                            ui.label(&inp.name);
                            ui.add_enabled(
                                inp.scalar_type.is_some(),
                                lunco_workbench_widgets::text_editor::singleline(&mut inp.value_text)
                                    .desired_width(100.0),
                            )
                            .on_hover_text(
                                "Empty text retains the checked declaration default. \
                                 Overrides require numeric or Boolean scalars.",
                            )
                            .on_disabled_hover_text(
                                "Only numeric or Boolean scalar inputs can be overridden",
                            );
                            ui.end_row();
                        }
                    });
            }

            ui.add_space(6.0);
            if entry.overrides_count > 0 {
                ui.colored_label(
                    egui::Color32::from_rgb(180, 180, 100),
                    format!(
                        "{} parameter override(s) active — edit in the Experiments panel",
                        entry.overrides_count
                    ),
                );
            } else {
                ui.weak("Tip: open the Experiments panel, then Overrides + Bounds to override parameters.");
            }
            }); // end scrollable setup body
            ui.add_space(8.0);

            // Validation
            let valid = entry.bounds.t_end > entry.bounds.t_start;
            ui.horizontal(|ui| {
                let run = ui
                    .add_enabled_ui(valid, |ui| {
                        lunco_workbench_widgets::icon_text_button(
                            ui,
                            lunco_workbench_widgets::UiIcon::Play,
                            "Run",
                            "Run with these bounds",
                        )
                    })
                    .inner;
                if run.clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
                if !valid {
                    ui.colored_label(
                        egui::Color32::LIGHT_RED,
                        "Stop time must be greater than start time",
                    );
                }
            });
        });

    // Esc / scrim click also dismisses with Cancel semantics.
    if modal_response.should_close() {
        cancelled = true;
    }
    if confirmed {
        // Persist edited bounds + inputs into the draft so
        // FastRunActiveModel picks them up. Overrides untouched.
        // Validate every edited value before changing the draft.
        let mut new_inputs: std::collections::BTreeMap<
            lunco_experiments::ParamPath,
            lunco_experiments::ParamValue,
        > = std::collections::BTreeMap::new();
        for inp in entry.inputs.iter() {
            let txt = inp.value_text.trim();
            if txt.is_empty() {
                continue;
            }
            match lunco_modelica_runner::parse_scalar_run_value(inp.scalar_type, txt) {
                Ok(Some(value)) => {
                    new_inputs.insert(lunco_experiments::ParamPath(inp.name.clone()), value);
                }
                Ok(None) => {}
                Err(error) => {
                    commands.trigger(lunco_core::RuntimeError {
                        name: "experiment-admission-failed".to_owned(),
                        message: format!("{}: {error}", inp.name),
                    });
                    return;
                }
            }
        }
        let draft = drafts.entry(entry.doc, entry.model_ref.clone());
        draft.bounds_override = Some(entry.bounds.clone());
        draft.inputs = new_inputs;
        // Pass the chosen class explicitly so dispatch skips the
        // disambiguation modal — the dropdown above already resolved it.
        commands.trigger(FastRunActiveModel {
            doc_id: entry.doc,
            class: Some(entry.model_ref.0.clone()),
            t_end: None,
            dt: None,
            n_intervals: None,
            tolerance: None,
            solver: None,
            h0: None,
        });
        setup.0 = None;
    } else if cancelled {
        setup.0 = None;
    }
}

/// Render the compile-class picker modal when
/// [`CompileClassPickerState`] is populated. Confirming pins the chosen class
/// as the drilled class of the document's tabs and dispatches the picker's
/// purpose with that class. Cancel just clears the state.
pub(crate) fn render_compile_class_picker(
    mut egui_ctx: bevy_egui::EguiContexts,
    mut picker: ResMut<CompileClassPickerState>,
    mut tabs: ResMut<crate::model_tabs::ModelTabs>,
    mut commands: Commands,
) {
    let Ok(ctx) = egui_ctx.ctx_mut() else {
        return;
    };
    let Some(entry) = picker.0.as_mut() else {
        return;
    };

    let mut confirmed: Option<String> = None;
    let mut cancelled = false;
    let title = match entry.purpose {
        PickerPurpose::Compile => "Which class should Compile run?",
        PickerPurpose::Run => "Which class should Run simulate?",
        PickerPurpose::FastRun => "Which class should Fast Run simulate?",
    };
    // Live-state radio-button list — body owns mutable
    // `entry.preselected` across frames, so this dialog stays in
    // its own system and uses `egui::Modal` directly for scrim /
    // Esc / focus trap. (Stateful forms aren't a fit for the
    // outcome-based `ModalQueue`.)
    let modal_response = egui::Modal::new(egui::Id::new(("compile_class_picker", entry.doc.raw())))
        .show(ctx, |ui| {
            ui.heading(title);
            ui.separator();
            ui.label(egui::RichText::new(
                "This file is a package with more than one model. Pick \
                     the class you want to compile:",
            ));
            ui.add_space(8.0);
            let mut selected = entry
                .preselected
                .min(entry.candidates.len().saturating_sub(1));
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    for (i, name) in entry.candidates.iter().enumerate() {
                        ui.radio_value(&mut selected, i, name);
                    }
                });
            entry.preselected = selected;
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let ok_label = match entry.purpose {
                    PickerPurpose::Compile => "Compile",
                    PickerPurpose::Run => "Run",
                    PickerPurpose::FastRun => "Fast Run",
                };
                let ok = ui.add(egui::Button::new(egui::RichText::new(ok_label).strong()));
                if ok.clicked() {
                    confirmed = entry.candidates.get(selected).cloned();
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
                ui.add_space(10.0);
                ui.colored_label(
                    egui::Color32::from_rgb(160, 160, 180),
                    "Tip: drill into a class (Canvas / Package Browser) \
                     to skip this dialog next time.",
                );
            });
        });
    if modal_response.should_close() {
        cancelled = true;
    }
    if let Some(qualified) = confirmed {
        let doc = entry.doc;
        let purpose = entry.purpose;
        // Pin the confirmed class on every tab viewing this doc so the
        // shared drill pin reports the user's choice.
        for (_, state) in tabs.iter_mut_for_doc(doc) {
            state.drilled_class = Some(qualified.clone());
        }
        picker.0 = None;
        dispatch_class(&mut commands, doc, purpose, Some(qualified));
    } else if cancelled {
        picker.0 = None;
    }
}

// ─── View compile and run ──────────────────────────────────────────────────

/// A view's Compile or Run gesture. The window resolves which class the view
/// targets — the view's drill pin, the class every tab of the document is
/// drilled into, the document's single preferred or only candidate, or the
/// user's pick from the class picker — and sends the simulation-owned
/// `CompileModel` or `RunActiveModel` with it. Automation should send those
/// commands directly with an explicit class.
#[Command(default, window)]
pub struct CompileFromView {
    /// Document the view shows. Unassigned means the active document.
    pub doc_id: DocumentId,
    /// The class the requesting view is drilled into, so a view of one class
    /// never compiles the class another tab of the document shows.
    pub class: Option<String>,
    /// Play after compiling, or resume a model that is already current.
    pub run: bool,
}

#[on_command(CompileFromView)]
fn on_compile_from_view(
    trigger: On<CompileFromView>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    registry: Res<ModelicaDocuments>,
    tabs: Res<crate::model_tabs::ModelTabs>,
    mut picker: ResMut<CompileClassPickerState>,
    mut commands: Commands,
) -> Result<lunco_core::CommandOutcome, String> {
    let request = trigger.event();
    let doc = if request.doc_id.is_unassigned() {
        workspace
            .as_ref()
            .and_then(|workspace| workspace.active_document)
            .ok_or("No active Modelica document")?
    } else {
        request.doc_id
    };
    let purpose = if request.run {
        PickerPurpose::Run
    } else {
        PickerPurpose::Compile
    };
    let class = match request
        .class
        .clone()
        .or_else(|| tabs.shared_drilled_class(doc))
    {
        Some(class) => Some(class),
        None => {
            let index = registry
                .host(doc)
                .ok_or_else(|| format!("Modelica document {doc} is not open"))?
                .document()
                .index();
            let candidates = index.simulation_candidates();
            if index.simulation_preferred_count() != 1 && candidates.len() >= 2 {
                if picker.0.as_ref().map(|entry| entry.doc) != Some(doc) {
                    picker.0 = Some(CompileClassPickerEntry {
                        doc,
                        candidates,
                        preselected: 0,
                        purpose,
                    });
                }
                return Ok(lunco_core::CommandOutcome::Succeeded(Ack::new(OpId::new())));
            }
            None
        }
    };
    dispatch_class(&mut commands, doc, purpose, class);
    Ok(lunco_core::CommandOutcome::Succeeded(Ack::new(OpId::new())))
}

/// Send the picker's or view's resolved class to the command its purpose names.
fn dispatch_class(
    commands: &mut Commands,
    doc: DocumentId,
    purpose: PickerPurpose,
    class: Option<String>,
) {
    match purpose {
        PickerPurpose::Compile => commands.trigger(lunco_modelica_api::run_control::CompileModel {
            doc_id: doc,
            class,
            force: false,
            resume_after_compile: false,
        }),
        PickerPurpose::Run => {
            commands.trigger(lunco_modelica_api::run_control::RunActiveModel { doc_id: doc, class })
        }
        // Fast Run reads the drilled class the picker just pinned.
        PickerPurpose::FastRun => commands.trigger(FastRunActiveModel {
            doc_id: doc,
            class: None,
            t_end: None,
            dt: None,
            n_intervals: None,
            tolerance: None,
            solver: None,
            h0: None,
        }),
    }
}

// ─── Fast Run typed commands & observers ───────────────────────────────────
/// Fast Run — a view's Run gesture for the run setup it shows. It resolves
/// the document, the class (explicit, drilled-in, or the class picker) and
/// the setup draft's overrides, inputs and bounds, and sends them as one
/// complete `RunExperiment`, which compiles and simulates off-thread and
/// stores the result as an Experiment. See
/// `docs/architecture/25-experiments.md`.
#[Command(default, window)]
pub struct FastRunActiveModel {
    pub doc_id: DocumentId,
    /// Target class. When `None`, resolves via drilled-in class or picker.
    pub class: Option<String>,
    /// Override experiment StopTime (seconds). `None` = use annotation or fallback.
    pub t_end: Option<f64>,
    /// Override output interval / step (seconds, Modelica `Interval`). `None`
    /// = use annotation or fallback. Mutually exclusive with `n_intervals`.
    pub dt: Option<f64>,
    /// Override output point count as a number of intervals (Modelica
    /// `NumberOfIntervals`): emits `n + 1` evenly-spaced samples. The count
    /// alternative to `dt`; when set it takes precedence and clears `dt`.
    pub n_intervals: Option<u32>,
    /// Override solver tolerance. `None` = use annotation or fallback.
    pub tolerance: Option<f64>,
    /// Pin the solver to a registered id — `ListSolvers` enumerates them and is
    /// the only vocabulary accepted. An unregistered id fails the run rather
    /// than falling back, so a typo cannot silently produce numbers from a
    /// different backend. `None`/`"auto"` lets the resolver pick from where the
    /// run executes.
    pub solver: Option<String>,
    /// Override the solver's initial step (seconds). `None` = the backend's
    /// span-based default. A diagnostic for long-horizon runs that fail at a
    /// stiff transient near `t₀`.
    pub h0: Option<f64>,
}

#[on_command(FastRunActiveModel)]
pub fn on_fast_run_active_model(trigger: On<FastRunActiveModel>, mut commands: Commands) {
    let request = trigger.event().clone();
    commands.queue(
        move |world: &mut World| match compose_fast_run(world, request) {
            Ok(Some(run)) => {
                world.commands().trigger(run);
            }
            // The class picker is open; confirming it sends Fast Run again.
            Ok(None) => {}
            Err(why) => {
                error!("[FastRun] run refused: {why}");
                if let Some(mut console) = world.get_resource_mut::<lunco_ui::log::LogBuffer>() {
                    console.error(format!("Run refused: {why}"));
                }
                world.commands().trigger(lunco_core::RuntimeError {
                    name: "experiment-admission-failed".to_owned(),
                    message: why,
                });
            }
        },
    );
}

/// The `RunExperiment` a Fast Run request asks for, or `None` while the class
/// picker chooses among several runnable classes. The run carries this
/// view's setup draft for the class, with the request's bounds on top.
fn compose_fast_run(
    world: &mut World,
    request: FastRunActiveModel,
) -> Result<Option<lunco_modelica_api::experiments::RunExperiment>, String> {
    use lunco_modelica_api::edit::ApiModification;
    use lunco_modelica_api::experiments::modification_text;
    let doc = resolve_doc_or_active(world, request.doc_id)
        .ok_or_else(|| "no active Modelica document".to_owned())?;
    let (candidates, within) = {
        let host = world
            .resource::<ModelicaDocuments>()
            .host(doc)
            .ok_or_else(|| format!("Modelica document {doc} is not open"))?;
        let index = host.document().index();
        (index.simulation_candidates(), index.within_path.clone())
    };
    let requested = match request.class {
        Some(class) => class,
        None => {
            let drilled = lunco_modelica_core::sim_default::drilled_class_for_doc(world, doc);
            if drilled.is_none() && candidates.len() > 1 {
                if let Some(mut picker) = world.get_resource_mut::<CompileClassPickerState>()
                    && picker.0.as_ref().map(|p| p.doc) != Some(doc)
                {
                    picker.0 = Some(CompileClassPickerEntry {
                        doc,
                        candidates,
                        preselected: 0,
                        purpose: PickerPurpose::FastRun,
                    });
                }
                return Ok(None);
            }
            lunco_modelica_core::sim_default::default_simulation_class(world, doc)
                .ok_or_else(|| format!("Modelica document {doc} has no simulatable class"))?
        }
    };
    let class = lunco_modelica_core::sim_target::resolve_requested_class(
        &requested,
        &candidates,
        within.as_deref(),
    )
    .map_err(|error| {
        format!(
            "class `{requested}` {error}; candidates: [{}]",
            candidates.join(", ")
        )
    })?;
    let model_ref = lunco_experiments::ModelRef(class.clone());
    let bounds = resolve_setup_bounds(world, doc, &model_ref).map_err(|error| error.to_string())?;
    let rows = |values: &std::collections::BTreeMap<
        lunco_experiments::ParamPath,
        lunco_experiments::ParamValue,
    >|
     -> Result<Vec<ApiModification>, String> {
        values
            .iter()
            .map(|(path, value)| {
                Ok(ApiModification {
                    name: path.0.clone(),
                    value: modification_text(value)?,
                })
            })
            .collect()
    };
    let (overrides, inputs) = match world
        .get_resource::<lunco_modelica_runner::ExperimentDrafts>()
        .and_then(|drafts| drafts.get(doc, &model_ref))
    {
        Some(draft) => (rows(&draft.overrides)?, rows(&draft.inputs)?),
        None => (Vec::new(), Vec::new()),
    };
    // A requested spacing choice replaces the setup's.
    let (dt, n_intervals) = if request.dt.is_some() || request.n_intervals.is_some() {
        (request.dt, request.n_intervals)
    } else {
        (bounds.dt, bounds.n_intervals)
    };
    Ok(Some(lunco_modelica_api::experiments::RunExperiment {
        doc_id: doc,
        class: Some(class),
        overrides,
        inputs,
        t_start: Some(bounds.t_start),
        t_end: Some(request.t_end.unwrap_or(bounds.t_end)),
        dt,
        n_intervals,
        tolerance: request.tolerance.or(bounds.tolerance),
        solver: request
            .solver
            .or_else(|| bounds.solver.map(|solver| solver.to_string())),
        h0: request.h0.or(bounds.h0),
        label: None,
    }))
}

/// Confirm (or dismiss) the "Which class should Compile/Fast Run …?" picker
/// modal that appears when a package has more than one runnable model. This is
/// the headless/API equivalent of clicking the dialog's button: it mirrors the
/// confirm path in [`render_compile_class_picker`] exactly — pin the chosen
/// class as the doc's drilled-in class (so resolution skips the picker), close
/// the dialog, and re-dispatch the original Compile / Fast Run for the pick.
///
/// - `qualified` `None` → use the dialog's pre-selected candidate.
/// - `qualified` set    → pick that class (must be one of the candidates).
/// - `cancel` `true`    → just close the dialog without running.
#[Command(default, window)]
pub struct ConfirmClassPicker {
    /// Class to pick. `None` = the dialog's pre-selected candidate.
    pub qualified: Option<String>,
    /// Dismiss the picker without running (same as the Cancel button).
    pub cancel: bool,
}

#[on_command(ConfirmClassPicker)]
pub fn on_confirm_class_picker(trigger: On<ConfirmClassPicker>, mut commands: Commands) {
    let want = trigger.event().qualified.clone();
    let cancel = trigger.event().cancel;
    commands.queue(move |world: &mut World| {
        // Take the pending picker entry (taking it closes the dialog).
        let Some(entry) = world
            .get_resource_mut::<CompileClassPickerState>()
            .and_then(|mut p| p.0.take())
        else {
            warn!("[ConfirmClassPicker] no class picker is currently open");
            return;
        };
        if cancel {
            return; // entry consumed → dialog dismissed, nothing to run
        }
        // Resolve the chosen class: an explicit (valid) `qualified`, else the
        // dialog's pre-selected candidate.
        let chosen = match want {
            Some(q) if entry.candidates.contains(&q) => q,
            Some(q) => {
                warn!(
                    "[ConfirmClassPicker] `{q}` is not a candidate ({:?}); using pre-selected",
                    entry.candidates
                );
                match entry.candidates.get(entry.preselected).cloned() {
                    Some(c) => c,
                    None => return,
                }
            }
            None => match entry.candidates.get(entry.preselected).cloned() {
                Some(c) => c,
                None => {
                    warn!("[ConfirmClassPicker] picker has no candidates");
                    return;
                }
            },
        };
        let doc = entry.doc;
        // Pin the drilled class so the re-dispatch resolves directly (mirrors
        // `render_compile_class_picker`'s confirm branch).
        if let Some(mut tabs) = world.get_resource_mut::<crate::model_tabs::ModelTabs>() {
            for (_, state) in tabs.iter_mut_for_doc(doc) {
                state.drilled_class = Some(chosen.clone());
            }
        }
        dispatch_class(&mut world.commands(), doc, entry.purpose, Some(chosen));
    });
}

// ─── Compile command plugin ────────────────────────────────────────────────

/// Bundles all compile/run/fast-run observers + modal renderers +
/// modal-state resources. Added by the parent `ModelicaCommandsPlugin`.
pub(super) struct CompileCommandsPlugin;

impl Plugin for CompileCommandsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CompileClassPickerState>()
            .init_resource::<FastRunSetupState>()
            .add_systems(
                bevy_egui::EguiPrimaryContextPass,
                (render_compile_class_picker, render_fast_run_setup)
                    .in_set(lunco_workbench_core::ApplicationOverlayRenderSet),
            );
        register_all_commands(app);
    }
}

// Generates `register_all_commands(app)` for this module's compile/run
// commands (all defined in this file, so bare idents).
register_commands!(
    on_compile_from_view,
    on_fast_run_active_model,
    on_confirm_class_picker,
);
