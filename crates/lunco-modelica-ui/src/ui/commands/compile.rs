//! Compile / run / fast-run commands and their modal UIs.
//!
//! Extracted from `ui/commands.rs` to keep that file focused on
//! lifecycle (open/save/close/undo) and navigation. This module owns:
//!
//! * `CompileModel` — kick off a rumoca compile + DAE + simulator
//!   setup. One verb for the toolbar and the API alike: an unassigned
//!   `doc_id` means the active document.
//! * Run-control trio `PauseActiveModel` / `ResumeActiveModel` /
//!   `ResetActiveModel` — pause/resume/reset the per-doc Modelica
//!   simulation worker without recompiling.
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
use lunco_modelica_runtime::ModelicaModel;

#[cfg(feature = "api")]
use lunco_api::{DeferredCommandAppExt, executor::PendingApiRequest};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::ActiveCommandId;
use lunco_core::{Command, on_command, register_commands};
#[cfg(feature = "api")]
use lunco_hooks::HookValue;

use crate::ui::document_context::ModelicaDocuments;
use lunco_doc_bevy::DocumentDiagnostics;

use super::{entity_for_doc, resolve_doc_or_active};

// ─── Compile typed command ────────────────────────────────────────────────

/// Compile a document: rumoca front-end → DAE → simulator setup. Idempotent —
/// an already-compiled model with the same current source closure and target skips the worker dispatch unless
/// `force`. A dispatched compile leaves the model paused/ready unless the
/// request carries explicit Run intent; failures use `DocumentDiagnostics`.
#[Command(default, simulation)]
pub struct CompileModel {
    /// The document to compile. Unassigned (`0` over the API) means the
    /// **active** document, which is what a toolbar click and a headless
    /// `cmd("CompileModel", #{})` both want.
    pub doc_id: DocumentId,
    /// Optional explicit target class. When `Some`, bypass both the
    /// drilled-in pin and the picker — compile this exact class.
    /// Used by API callers that need deterministic behaviour without
    /// a GUI (cf. spec 033 User Story 1.5).
    pub class: Option<String>,
    /// Force a recompile even if the model is already compiled and
    /// current (same source closure and selected target). Defaults to `false` so a
    /// Compile on an up-to-date model is an idempotent no-op.
    pub force: bool,
    /// When `true`, the post-compile success handler unpauses the model
    /// so it starts live-stepping the instant the stepper is installed.
    /// Set by `RunActiveModel` ("Run live") so a single click compiles
    /// *and* plays — crucially including the first-ever compile, where
    /// no model entity yet exists to carry the resume intent. Defaults
    /// to `false`: a plain Compile leaves the model paused/ready.
    pub resume_after_compile: bool,
}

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
/// [`CompileClassPickerState`] is populated. Confirming re-dispatches
/// `CompileModel` with the chosen class stamped into
/// `DrilledInClassNames` so downstream observers see the user's
/// pick exactly as they would've after a manual drill-in. Cancel
/// just clears the state.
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
        // viewing this doc so subsequent reads via
        // `drilled_class_for_doc` see the user's choice. Replaces
        // the old `DrilledInClassNames` cache write.
        for (_, state) in tabs.iter_mut_for_doc(doc) {
            state.drilled_class = Some(qualified.clone());
        }
        picker.0 = None;
        match purpose {
            PickerPurpose::Compile => {
                commands.trigger(CompileModel {
                    doc_id: doc,
                    class: None,
                    force: false,
                    resume_after_compile: false,
                });
            }
            PickerPurpose::FastRun => {
                // Re-dispatch — second-time-around the drilled-class
                // pin is set so resolution skips the picker.
                commands.trigger(FastRunActiveModel {
                    doc_id: doc,
                    class: None,
                    t_end: None,
                    dt: None,
                    n_intervals: None,
                    tolerance: None,
                    solver: None,
                    h0: None,
                });
            }
        }
    } else if cancelled {
        picker.0 = None;
    }
}

// Plugin that installs all Modelica command observers.
//
// `ModelicaUiPlugin` adds this automatically. Keeping the registration
// in its own plugin makes it easy for headless tests (or another shell
// that doesn't want the rest of the UI plugin) to opt in to the
// command path alone.

// ─── on_compile_model ─────────────────────────────────────────────────────

#[derive(Resource, Default)]
pub struct PendingLifecycleCommands(Vec<PendingLifecycleCommand>);

struct PendingLifecycleCommand {
    command_id: Option<u64>,
    correlation_id: Option<u64>,
    reply: lunco_modelica_runtime::ModelicaLifecycleReply,
}

fn finish_modelica_command(
    world: &mut World,
    command_id: Option<u64>,
    correlation_id: Option<u64>,
    result: Result<Ack, String>,
) {
    #[cfg(feature = "api")]
    lunco_api::executor::finish_command_result(
        world,
        command_id,
        correlation_id,
        result,
        lunco_api_core::ApiErrorCode::CommandRejected,
    );
    #[cfg(not(feature = "api"))]
    {
        let _ = correlation_id;
        if let Some(id) = command_id {
            world
                .resource_mut::<lunco_core::CommandResults>()
                .record(id, result);
        }
    }
}

fn finish_lifecycle_commands(world: &mut World) {
    let mut completed = Vec::new();
    world
        .resource_mut::<PendingLifecycleCommands>()
        .0
        .retain(|pending| {
            if let Some(result) = pending.reply.try_take() {
                completed.push((pending.command_id, pending.correlation_id, result));
                false
            } else {
                true
            }
        });
    for (command_id, correlation_id, result) in completed {
        finish_modelica_command(
            world,
            command_id,
            correlation_id,
            result.map(|_| Ack::new(OpId::new())),
        );
    }
}

#[on_command(CompileModel)]
pub fn on_compile_model(
    trigger: On<CompileModel>,
    mut requests: MessageWriter<lunco_modelica_runtime::CompileRequested>,
    registry: Res<ModelicaDocuments>,
    mut compile_states: ResMut<DocumentDiagnostics>,
    mut console: ResMut<lunco_ui::log::LogBuffer>,
    mut picker: ResMut<CompileClassPickerState>,
    model_tabs: Res<crate::model_tabs::ModelTabs>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    active_id: Option<Res<ActiveCommandId>>,
    #[cfg(feature = "api")] pending_request: Option<Res<PendingApiRequest>>,
    mut pending: ResMut<PendingLifecycleCommands>,
    mut admissions: ResMut<lunco_modelica_execution::PendingCompileAdmissions>,
    mut commands: Commands,
) {
    let request = trigger.event();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    #[cfg(feature = "api")]
    let correlation_id = pending_request
        .as_ref()
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);
    #[cfg(not(feature = "api"))]
    let correlation_id = None;
    let external = command_id.is_some() || correlation_id.is_some();
    let mut resolved_doc = None;
    let admission = (|| -> Result<Option<lunco_modelica_runtime::CompileRequested>, String> {
        let doc = if request.doc_id.is_unassigned() {
            workspace
                .as_ref()
                .and_then(|workspace| workspace.active_document)
                .ok_or("Compile failed: no active Modelica document")?
        } else {
            request.doc_id
        };
        resolved_doc = Some(doc);
        let host = registry
            .host(doc)
            .ok_or_else(|| format!("Compile failed: Modelica document {doc} is not open"))?;
        let document = host.document();
        if document.syntax_is_stale() || document.ast_is_stale() {
            return Err(format!(
                "Compile rejected: Modelica source analysis for document {doc} is still running"
            ));
        }
        let candidates = document.index().simulation_candidates();
        let preferred_count = document.index().simulation_preferred_count();
        let detected_first_class = candidates.first().cloned();
        let drilled_in_class = model_tabs.drilled_class_for_doc(doc);
        let chosen_via_explicit = request
            .class
            .as_ref()
            .map(|class| {
                crate::sim_target::resolve_requested_class(
                    class,
                    &candidates,
                    document.index().within_path.as_deref(),
                )
                .map_err(|error| {
                    format!(
                        "Compile failed: class `{class}` {error}. Candidates: [{}]",
                        candidates.join(", ")
                    )
                })
            })
            .transpose()?;
        if chosen_via_explicit.is_none()
            && drilled_in_class.is_none()
            && preferred_count != 1
            && candidates.len() >= 2
        {
            if external {
                return Err(format!(
                    "Compile requires an explicit class; choose one of [{}]",
                    candidates.join(", ")
                ));
            }
            if picker.0.as_ref().map(|entry| entry.doc) != Some(doc) {
                picker.0 = Some(CompileClassPickerEntry {
                    doc,
                    candidates,
                    preselected: 0,
                    purpose: PickerPurpose::Compile,
                });
            }
            return Ok(None);
        }
        let model_name = chosen_via_explicit
            .or(drilled_in_class)
            .or(detected_first_class)
            .ok_or("Compile failed: Could not find a valid Modelica model declaration.")?;
        let source = lunco_workspace::PinnedDocumentRuntimeOwner::for_document(
            doc,
            workspace.as_deref().map(|workspace| &workspace.0),
        )?;
        Ok(Some(lunco_modelica_runtime::CompileRequested {
            completions: Vec::new(),
            source,
            entity: None,
            class: Some(model_name),
            force: request.force,
            resume_after_compile: request.resume_after_compile,
        }))
    })();
    match admission {
        Ok(Some(request)) => {
            admissions.record_run_intent(&request);
            let request = {
                let mut request = request;
                if external {
                    let (completion, reply) =
                        lunco_modelica_runtime::ModelicaLifecycleCompletion::channel();
                    request.completions.push(completion);
                    pending.0.push(PendingLifecycleCommand {
                        command_id,
                        correlation_id,
                        reply,
                    });
                }
                request
            };
            requests.write(request);
        }
        Ok(None) => {}
        Err(error) => {
            if let Some(doc) = resolved_doc {
                compile_states.set_error_message(doc, error.clone());
            }
            console.error(error.clone());
            bevy::log::warn!("Modelica compile rejected: {error}");
            commands.trigger(lunco_core::RuntimeError {
                name: "modelica-compile-rejected".into(),
                message: error.clone(),
            });
            commands.queue(move |world: &mut World| {
                finish_modelica_command(world, command_id, correlation_id, Err(error));
            });
        }
    }
}

// ─── Run-control + FastRun typed commands & observers ────────────────────

/// Run-control events — fire against `doc_id=0` to target the active
/// document, or a specific `DocumentId.raw()` for automation.
///
/// A compiled, unpaused model advances automatically at its communication
/// points on the shared fixed clock. These commands control that loop:
///
///  * [`PauseActiveModel`]  — freeze stepping without tearing down
///    worker state. `paused = true`.
///  * [`ResumeActiveModel`] — thaw from paused. `paused = false`.
///  * [`ResetActiveModel`]  — send `ModelicaCommand::Reset` to the
///    worker so it rebuilds the stepper from the cached DAE and
///    zeroes `current_time`. Cheap — no recompile.
///
/// A separate Step-one-frame command is intentionally deferred until
/// #59 (named experiments / Runs panel) lands — the infrastructure
/// for a "force one step" flag is better designed alongside that.
#[Command(default, simulation)]
pub struct PauseActiveModel {
    pub doc_id: DocumentId,
}

/// See [`PauseActiveModel`].
#[Command(default, simulation)]
pub struct ResumeActiveModel {
    pub doc_id: DocumentId,
}

/// See [`PauseActiveModel`].
#[Command(default, simulation)]
pub struct ResetActiveModel {
    pub doc_id: DocumentId,
}

/// Start a live realtime simulation: compile-if-stale, then play.
///
/// This is the user-facing "Run" verb. If the model is already
/// compiled for the requested class and its admitted source context is current,
/// it unpauses without recompiling. Otherwise it admits [`CompileModel`] with
/// running intent; installation consumes the latest ordered intent, including
/// a later Pause or Resume. [`CompileModel`] defaults to paused installation;
/// [`ResumeActiveModel`] unpauses without compiling.
/// Invalid document, parse or class selection rejects before changing run intent.
#[Command(default, simulation)]
pub struct RunActiveModel {
    pub doc_id: DocumentId,
    /// Optional explicit target class, forwarded to the compile.
    pub class: Option<String>,
}

/// Reset the installed instance to `t=0` and resume after its exact checked
/// initialization completes. A later Pause or Resume supersedes this run intent.
#[Command(default, simulation)]
pub struct RestartActiveModel {
    pub doc_id: DocumentId,
}

fn run_control_source(
    raw: DocumentId,
    workspace: Option<&lunco_workspace::WorkspaceResource>,
) -> Result<lunco_workspace::PinnedDocumentRuntimeOwner, String> {
    let doc = if raw.is_unassigned() {
        workspace
            .and_then(|workspace| workspace.active_document)
            .ok_or("No Modelica document selected")?
    } else {
        raw
    };
    lunco_workspace::PinnedDocumentRuntimeOwner::for_document(
        doc,
        workspace.map(|workspace| &workspace.0),
    )
}

fn validate_run_control_source(
    world: &World,
    source: &lunco_workspace::PinnedDocumentRuntimeOwner,
) -> Result<(), String> {
    let workspace = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .map(|workspace| &workspace.0);
    let replication = lunco_core_session::current_replication_owner_in(world);
    if !source.is_current(workspace, replication.as_ref()) {
        return Err("Modelica run-control source runtime has retired".into());
    }
    Ok(())
}

fn finish_run_control(
    world: &mut World,
    command_id: Option<u64>,
    correlation_id: Option<u64>,
    result: Result<(), String>,
) {
    if let Err(message) = &result {
        bevy::log::warn!("Modelica run control rejected: {message}");
        world.commands().trigger(lunco_core::RuntimeError {
            name: "modelica-run-control-rejected".into(),
            message: message.clone(),
        });
    }
    finish_modelica_command(
        world,
        command_id,
        correlation_id,
        result.map(|()| Ack::new(OpId::new())),
    );
}

fn queue_run_intent(
    commands: &mut Commands,
    source: Result<lunco_workspace::PinnedDocumentRuntimeOwner, String>,
    running: bool,
    command_id: Option<u64>,
    correlation_id: Option<u64>,
) {
    commands.queue(move |world: &mut World| {
        let result = source.and_then(|source| {
            validate_run_control_source(world, &source)?;
            lunco_modelica_execution::set_modelica_document_run_intent(
                world,
                source.document,
                running,
            )
        });
        finish_run_control(world, command_id, correlation_id, result);
    });
}

#[on_command(PauseActiveModel)]
pub fn on_pause_active_model(
    trigger: On<PauseActiveModel>,
    mut commands: Commands,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    active: Option<Res<ActiveCommandId>>,
    #[cfg(feature = "api")] pending: Option<Res<PendingApiRequest>>,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    let command_id = active.as_ref().and_then(|active| active.get());
    #[cfg(feature = "api")]
    let correlation_id = pending
        .as_ref()
        .map(|pending| pending.correlation_id)
        .filter(|id| *id != 0);
    #[cfg(not(feature = "api"))]
    let correlation_id = None;
    queue_run_intent(&mut commands, source, false, command_id, correlation_id);
}

#[on_command(ResumeActiveModel)]
pub fn on_resume_active_model(
    trigger: On<ResumeActiveModel>,
    mut commands: Commands,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    active: Option<Res<ActiveCommandId>>,
    #[cfg(feature = "api")] pending: Option<Res<PendingApiRequest>>,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    let command_id = active.as_ref().and_then(|active| active.get());
    #[cfg(feature = "api")]
    let correlation_id = pending
        .as_ref()
        .map(|pending| pending.correlation_id)
        .filter(|id| *id != 0);
    #[cfg(not(feature = "api"))]
    let correlation_id = None;
    queue_run_intent(&mut commands, source, true, command_id, correlation_id);
}

#[on_command(RunActiveModel)]
pub fn on_run_active_model(
    trigger: On<RunActiveModel>,
    mut commands: Commands,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    active: Option<Res<ActiveCommandId>>,
    #[cfg(feature = "api")] pending: Option<Res<PendingApiRequest>>,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    let class = trigger.event().class.clone();
    let context = active.as_deref().cloned().unwrap_or_default();
    let command_id = context.get();
    #[cfg(feature = "api")]
    let correlation_id = pending
        .as_ref()
        .map(|pending| pending.correlation_id)
        .filter(|id| *id != 0);
    #[cfg(not(feature = "api"))]
    let correlation_id = None;
    commands.queue(move |world: &mut World| {
        let result = source.and_then(|source| {
            validate_run_control_source(world, &source)?;
            run_active_model(world, source.document, class)
        });
        match result {
            Ok(Some(compile)) => {
                let previous =
                    std::mem::replace(&mut *world.resource_mut::<ActiveCommandId>(), context);
                #[cfg(feature = "api")]
                let previous_correlation =
                    world
                        .get_resource_mut::<PendingApiRequest>()
                        .map(|mut pending| {
                            std::mem::replace(
                                &mut pending.correlation_id,
                                correlation_id.unwrap_or(0),
                            )
                        });
                world.trigger(compile);
                *world.resource_mut::<ActiveCommandId>() = previous;
                #[cfg(feature = "api")]
                if let Some(previous) = previous_correlation {
                    world.resource_mut::<PendingApiRequest>().correlation_id = previous;
                }
            }
            Ok(None) => finish_run_control(world, command_id, correlation_id, Ok(())),
            Err(error) => finish_run_control(world, command_id, correlation_id, Err(error)),
        }
    });
}

/// Validate the selected document/class before admitting Run intent. The
/// compile owner retains checked installation and its worker diagnostics.
fn run_active_model(
    world: &mut World,
    raw: DocumentId,
    class: Option<String>,
) -> Result<Option<CompileModel>, String> {
    let doc =
        resolve_doc_or_active(world, raw).ok_or("Run requires a selected Modelica document")?;
    let documents = world
        .get_resource::<ModelicaDocuments>()
        .ok_or("Run document registry is unavailable")?;
    let document = documents
        .host(doc)
        .ok_or("Run source document is closed")?
        .document();
    if document.syntax_is_stale() || document.ast_is_stale() {
        return Err("Run source analysis is pending; wait for its current parse".into());
    }
    if document.strict_ast().is_none() {
        return Err("Run source has no valid parsed definition".into());
    }
    let doc_generation = document.generation_owned();
    let selected_class = class
        .as_deref()
        .map(|requested| {
            crate::sim_target::resolve_requested_class(
                requested,
                &document.index().simulation_candidates(),
                document.index().within_path.as_deref(),
            )
            .map_err(|error| format!("Run class '{requested}' {error}"))
        })
        .transpose()?;
    let Some(entity) = entity_for_doc(world, doc) else {
        return Ok(Some(CompileModel {
            doc_id: doc,
            class,
            force: false,
            resume_after_compile: true,
        }));
    };
    let (is_compiled, is_compiling, stale) = world
        .get::<ModelicaModel>(entity)
        .map(|model| {
            let stale = !model.is_compiled
                || model.compiled_generation != doc_generation
                || selected_class
                    .as_ref()
                    .is_some_and(|selected| selected != &model.model_name)
                || !lunco_modelica_core::source_snapshot::model_is_current(world, model);
            (model.is_compiled, model.is_compiling, stale)
        })
        .ok_or("Run document has no Modelica participant")?;
    if is_compiled && !stale && !is_compiling {
        lunco_modelica_execution::set_modelica_document_run_intent(world, doc, true)?;
        return Ok(None);
    }
    Ok(Some(CompileModel {
        doc_id: doc,
        class,
        force: false,
        resume_after_compile: true,
    }))
}

#[on_command(RestartActiveModel)]
pub fn on_restart_active_model(
    trigger: On<RestartActiveModel>,
    mut commands: Commands,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    active: Option<Res<ActiveCommandId>>,
    #[cfg(feature = "api")] pending: Option<Res<PendingApiRequest>>,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    let command_id = active.as_ref().and_then(|active| active.get());
    #[cfg(feature = "api")]
    let correlation_id = pending
        .as_ref()
        .map(|pending| pending.correlation_id)
        .filter(|id| *id != 0);
    #[cfg(not(feature = "api"))]
    let correlation_id = None;
    queue_reset(&mut commands, source, true, command_id, correlation_id);
}

/// Fast Run — compile + simulate end-to-end off-thread (Web Worker on
/// wasm, std::thread on native). The result is stored as an Experiment
/// in [`lunco_experiments::ExperimentRegistry`]. See
/// `docs/architecture/25-experiments.md`.
#[Command(default, simulation)]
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

/// Bounds fields a command may override on top of annotation/draft.
/// Each `None` leaves the composed value untouched.
#[derive(Default, Clone)]
struct BoundsOverride {
    t_start: Option<f64>,
    t_end: Option<f64>,
    dt: Option<f64>,
    n_intervals: Option<u32>,
    tolerance: Option<f64>,
    solver: Option<lunco_experiments::SolverId>,
    h0: Option<f64>,
}

/// Parse an API solver string into a registered [`SolverId`](lunco_experiments::SolverId).
///
/// `None`/empty/`"auto"` → `None`, meaning "let `solver::resolve` pick from what
/// the model needs" — which is the normal case, not a fallback.
///
/// An id that is not registered is an ERROR, and the run does not start. Falling
/// back to the resolver's pick would produce numbers under a solver the caller
/// did not ask for and has no way to notice — the same silent-substitution
/// failure [`solver::resolve`](lunco_experiments::solver::resolve) refuses at the
/// other end. Names come from the registry, so this validates against what is
/// actually available instead of a hand-maintained alias table.
///
/// The vocabulary is the registry's, and it is not the old `SolverChoice` enum's:
/// pre-registry spellings such as `"rk_like"` no longer name anything and are
/// rejected here rather than aliased. `ListSolvers` enumerates what is valid.
fn parse_solver_arg(s: Option<&str>) -> Result<Option<lunco_experiments::SolverId>, String> {
    let Some(raw) = s else {
        return Ok(None);
    };
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    lunco_modelica_execution::ensure_builtin_solvers();
    let id = lunco_experiments::SolverId::from(t);
    if lunco_experiments::solver::get(&id).is_some() {
        return Ok(Some(id));
    }
    let known = lunco_experiments::solver::registered()
        .into_iter()
        .map(|s| s.id.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "unknown solver `{t}`; registered: {known} (or omit / `auto` to let the \
         resolver pick)"
    ))
}

/// Parse a textual override/input value into a typed `ParamValue`.
/// Mirrors the Simulation-Setup input parser: `true`/`false` → `Bool`,
/// integer-looking → `Int`, otherwise `Real`, else `String`. Empty → `None`
/// (skip the entry). Values are string-injected into source before compile,
/// so the exact variant mostly affects formatting; numeric model parameters
/// accept either `Int` or `Real`.
fn parse_param_value(txt: &str) -> Option<lunco_experiments::ParamValue> {
    use lunco_experiments::ParamValue;
    let t = txt.trim();
    if t.is_empty() {
        return None;
    }
    match t {
        "true" => return Some(ParamValue::Bool(true)),
        "false" => return Some(ParamValue::Bool(false)),
        _ => {}
    }
    let looks_float = t.contains('.') || t.contains('e') || t.contains('E');
    if !looks_float {
        if let Ok(i) = t.parse::<i64>() {
            return Some(ParamValue::Int(i));
        }
    }
    if let Ok(f) = t.parse::<f64>() {
        return Some(ParamValue::Real(f));
    }
    Some(ParamValue::String(t.to_string()))
}

/// Turn API `[{name, value}]` rows into a typed param map (skips empties).
fn param_map_from_mods(
    mods: &[lunco_modelica_api::edit::ApiModification],
) -> std::collections::BTreeMap<lunco_experiments::ParamPath, lunco_experiments::ParamValue> {
    let mut map = std::collections::BTreeMap::new();
    for m in mods {
        if let Some(v) = parse_param_value(&m.value) {
            map.insert(lunco_experiments::ParamPath(m.name.clone()), v);
        }
    }
    map
}

/// Shared batch-experiment dispatch behind both `FastRunActiveModel`
/// (active-model convenience: annotation + UI draft) and `RunExperiment`
/// (explicit API spec). Resolves the target class, snapshots source into the
/// runner, composes bounds across four layers (fallback → annotation → draft
/// → command), merges command-supplied parameter `overrides`/`inputs` over
/// any UI draft (command wins), inserts the experiment, and dispatches it.
///
/// `label`, when set, replaces the auto-generated "Run N" name so sweep rows
/// are identifiable in `ListRuns`. Rejection returns the owning diagnostic before
/// experiment registration or worker admission.
fn dispatch_experiment(
    world: &mut World,
    raw: DocumentId,
    explicit_class: Option<String>,
    cmd_overrides: std::collections::BTreeMap<
        lunco_experiments::ParamPath,
        lunco_experiments::ParamValue,
    >,
    cmd_inputs: std::collections::BTreeMap<
        lunco_experiments::ParamPath,
        lunco_experiments::ParamValue,
    >,
    cmd_bounds: BoundsOverride,
    label: Option<String>,
) -> Result<lunco_experiments::ExperimentId, String> {
    use lunco_experiments::ExperimentRunner;
    let result = (|| {
        let Some(doc) = resolve_doc_or_active(world, raw) else {
            return Err("no active Modelica document".to_owned());
        };
        let attribution = match lunco_workspace::PinnedDocumentRuntimeOwner::for_document(
            doc,
            world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .map(|workspace| &workspace.0),
        ) {
            Ok(source) => source,
            Err(message) => return Err(message),
        };
        let replication = lunco_core_session::current_replication_owner_in(world);
        if !attribution.is_current(
            world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .map(|workspace| &workspace.0),
            replication.as_ref(),
        ) {
            return Err("experiment source runtime has retired".into());
        }

        // Resolve source + target class. Mirrors `on_compile_model`
        // class resolution: drilled-in class > picker (when ambiguous)
        // > sole non-package class. Without this, package-wrapped
        // models (AnnotatedRocketStage etc.) fail with "no compilable
        // top-level class".
        let (source, filename, candidates, within, dependency_roots) = {
            let registry = world.resource::<crate::ui::document_context::ModelicaDocuments>();
            let host = match registry.host(doc) {
                Some(h) => h,
                None => {
                    return Err(format!("Modelica document {doc} is not open"));
                }
            };
            let document = host.document();
            if document.syntax_is_stale() || document.ast_is_stale() {
                return Err("experiment requires a current parsed Modelica source snapshot".into());
            }
            // Library classes compile from the loaded session, not a temp
            // overlay — this is what makes a
            // drilled source library example (e.g. `Library.Examples.Sample`)
            // run without a self-duplicate-class collision.
            let source = lunco_modelica_source_roots::compile_overlay_source(document);
            // The document's stable session URI — the SAME canonical identity
            // the interactive `Compile` path passes (file path / bundled name /
            // Untitled-<id>). NOT `display_name()` (a non-unique label) and NOT
            // a class name (a file may declare several classes). Keying both
            // paths identically is what stops the shared per-worker rumoca
            // session from registering this document under two filenames and
            // tripping the duplicate-class merge error.
            let filename = document.origin().session_uri();
            let index = document.index();
            // Tier-ranked candidates (an `experiment(...)`-annotated class
            // sorts first), the SAME ranking the Experiments Setup form and
            // Fast Run popup use — not arbitrary HashMap order. Also filters to
            // genuinely simulatable, non-partial classes. Without this, the
            // sole/ambiguous fallback (`candidates[0]`) could pick a leaf model
            // over the annotated system.
            let candidates: Vec<String> = index.simulation_candidates();
            let ast = document.strict_ast().ok_or_else(|| {
                "experiment requires a current strict Modelica source snapshot".to_owned()
            })?;
            let dependency_roots =
                lunco_modelica_ast::source_dependencies::required_source_roots(&ast);
            (
                source,
                filename,
                candidates,
                index.within_path.clone(),
                dependency_roots,
            )
        };
        // Class resolution precedence:
        //   1. explicit_class on the command — API/agent caller knows exactly.
        //   2. no drill pin + several candidates → open the picker modal
        //      (same one Compile uses, tagged FastRun so confirmation
        //      re-dispatches FastRunActiveModel). This is the one rule
        //      `default_simulation_class` deliberately does NOT encode —
        //      it silently takes the first candidate.
        //   3. otherwise the shared default: drilled-in pin → tier-ranked
        //      simulation root (`default_simulation_class`), so this API
        //      path can't drift from the Fast Run popup / Setup form.
        let requested_class = match explicit_class {
            Some(requested) => requested,
            None => {
                let has_drill = crate::sim_default::drilled_class_for_doc(world, doc).is_some();
                if !has_drill && candidates.len() > 1 {
                    if let Some(mut picker) = world.get_resource_mut::<CompileClassPickerState>() {
                        if picker.0.as_ref().map(|p| p.doc) != Some(doc) {
                            picker.0 = Some(CompileClassPickerEntry {
                                doc,
                                candidates,
                                preselected: 0,
                                purpose: PickerPurpose::FastRun,
                            });
                        }
                    }
                    return Err("choose an explicit Modelica class before running".to_owned());
                }
                match crate::sim_default::default_simulation_class(world, doc) {
                    Some(c) => c,
                    None => {
                        return Err(format!("Modelica document {doc} has no simulatable class"));
                    }
                }
            }
        };

        let model_name = crate::sim_target::resolve_requested_class(
            &requested_class,
            &candidates,
            within.as_deref(),
        )
        .map_err(|error| {
            format!(
                "class `{requested_class}` {error}; candidates: [{}]",
                candidates.join(", ")
            )
        })?;

        // Bundled package source supplies sibling declarations for editable
        // copies that retain its lexical scope. Filesystem libraries enter
        // through the compiler's source-root admission instead.
        let extras: Vec<(String, String)> = match within.as_deref() {
            Some(pkg) => crate::ui::class_source::bundled_source_for(pkg)
                .map(|s| vec![(format!("{pkg}.mo"), s)])
                .unwrap_or_default(),
            None => Vec::new(),
        };

        // Host-authoritative runs: a networked Client never launches sims
        // locally. The RunExperiment / FastRun command replicates to the host,
        // which creates + runs + journals the experiment; the client receives
        // the *definition* via the experiment journal and the *results* via the
        // content plane. Mirrors `scripts_run_here` in lunco-scripting.
        if matches!(
            world.get_resource::<lunco_core_session::NetworkRole>(),
            Some(lunco_core_session::NetworkRole::Client)
        ) {
            return Err("Fast Runs execute on the authoritative host".to_owned());
        }

        let model_ref = lunco_experiments::ModelRef(model_name.clone());

        // Snapshot source into the runner so the worker thread / web
        // worker can compile without touching the live editor state.
        let runner_res = match world.get_resource::<lunco_modelica_runner::ModelicaRunnerResource>()
        {
            Some(r) => r.clone(),
            None => {
                return Err("Modelica runner is not installed".to_owned());
            }
        };
        let source_snapshot = lunco_modelica_runner::ModelSource {
            model_name: model_name.clone(),
            source,
            filename,
            extras,
            runtime: attribution.runtime.clone(),
            result_limits: world
                .resource::<lunco_experiments::ExperimentSettings>()
                .result_limits,
        };

        // Bounds use the current document AST and draft through the shared
        // resolver, then apply explicit command overrides without a prior
        // interactive compile.
        let mut bounds =
            resolve_setup_bounds(world, doc, &model_ref).map_err(|error| error.to_string())?;

        // Parameter overrides / inputs from the draft, with command-supplied
        // values winning. Empty maps (the FastRunActiveModel path) = no-op.
        let (mut overrides, mut inputs) = {
            let drafts = world.resource::<lunco_modelica_runner::ExperimentDrafts>();
            match drafts.get(doc, &model_ref) {
                Some(d) => (d.overrides.clone(), d.inputs.clone()),
                None => (Default::default(), Default::default()),
            }
        };
        overrides.extend(cmd_overrides);
        inputs.extend(cmd_inputs);

        // Command bounds override (explicit API params, highest priority).
        if let Some(t) = cmd_bounds.t_start {
            bounds.t_start = t;
        }
        if let Some(t) = cmd_bounds.t_end {
            bounds.t_end = t;
        }
        // A command spacing choice replaces the other draft choice. When both
        // command fields are supplied, the count wins but the interval stays
        // present for validation so an invalid explicit value cannot be hidden.
        if let Some(d) = cmd_bounds.dt {
            bounds.dt = Some(d);
            bounds.n_intervals = None;
        }
        if let Some(n) = cmd_bounds.n_intervals {
            bounds.n_intervals = Some(n);
            bounds.dt = cmd_bounds.dt;
        }
        if let Some(t) = cmd_bounds.tolerance {
            bounds.tolerance = Some(t);
        }
        if let Some(s) = cmd_bounds.solver {
            bounds.solver = Some(s);
        }
        if let Some(h) = cmd_bounds.h0 {
            bounds.h0 = Some(h);
        }

        lunco_modelica_core::sim_target::validate_run_bounds(&bounds)
            .map_err(|error| error.to_string())?;

        if !dependency_roots.is_empty() {
            if !world.contains_resource::<lunco_modelica_source_roots::SourceRootRegistry>() {
                return Err("Modelica source-root registry is not installed".to_owned());
            }
            world.resource_scope(|world, mut roots| {
                let channels = world
                    .get_resource::<lunco_modelica_runtime::ModelicaChannels>()
                    .ok_or_else(|| "Modelica worker channel is not available".to_owned())?;
                lunco_modelica_source_roots::admit_compile_roots(
                    &mut roots,
                    dependency_roots,
                    channels,
                )
            })?;
        }

        // Insert experiment + dispatch run. Scope to the originating
        // doc so multi-tab workflows keep run histories separate
        // (Model A's runs ≠ Model B's runs).
        let twin_id = crate::ui::doc_pin::twin_id_for_doc(doc);
        let origin = lunco_experiments::ExperimentOrigin::LocalDocument(attribution);
        let exp_id = world.resource_scope(
            |world, mut origins: Mut<lunco_experiments::ExperimentOrigins>| {
                let mut reg = world.resource_mut::<lunco_experiments::ExperimentRegistry>();
                let id = origins.insert_new(
                    &mut reg,
                    origin.clone(),
                    twin_id,
                    model_ref,
                    overrides,
                    inputs,
                    bounds,
                );
                // Apply a caller-supplied label so sweep rows are identifiable
                // in ListRuns (e.g. "Isp=300") instead of the auto "Run N".
                if let Some(name) = label {
                    if let Some(e) = reg.get_mut(id) {
                        e.name = name;
                    }
                }
                id
            },
        );
        let exp = world
            .resource::<lunco_experiments::ExperimentRegistry>()
            .get(exp_id)
            .cloned();
        let Some(exp) = exp else {
            return Err("new experiment disappeared before dispatch".to_owned());
        };

        // Journal the experiment *definition* (create) so the setup syncs across
        // peers + persists. Run status/results are NOT journaled — they ride the
        // presence / content planes respectively.
        if let Some(journal) = world
            .get_resource::<lunco_doc_bevy::JournalResource>()
            .cloned()
        {
            crate::experiment_journal::record_create(&journal, &exp);
        }

        // Freeze the execution definition before admitting its immutable job.
        world
            .resource_mut::<lunco_experiments::ExperimentRegistry>()
            .set_status(exp_id, lunco_experiments::RunStatus::Queued);
        let result_limits = source_snapshot.result_limits;
        let artifact_admission = origin.artifact_admission(
            world
                .get_resource::<lunco_workspace::WorkspaceResource>()
                .map(|workspace| &workspace.0),
            result_limits,
        );
        let handle = runner_res.0.run_fast(&exp, source_snapshot);
        // Store the handle so a draining system can pump updates into
        // registry status.
        world
            .resource_mut::<lunco_modelica_runner::PendingHandles>()
            .0
            .push(lunco_modelica_runner::PendingRun {
                artifact_admission,
                handle,
                origin,
                result_limits,
            });
        bevy::log::info!(
            "[dispatch_experiment] dispatched run {:?} '{}' for class '{}'",
            exp_id,
            exp.name,
            model_name
        );
        if let Some(mut console) = world.get_resource_mut::<lunco_ui::log::LogBuffer>() {
            console.info(format!(
                "Run: '{}' (t={:.2} to {:.2}s)",
                model_name, exp.bounds.t_start, exp.bounds.t_end
            ));
        }
        Ok(exp_id)
    })();
    if let Err(message) = &result {
        bevy::log::warn!("[dispatch_experiment] {message}");
        world.commands().trigger(lunco_core::RuntimeError {
            name: "experiment-admission-failed".to_owned(),
            message: message.clone(),
        });
        if let Some(mut console) = world.get_resource_mut::<lunco_ui::log::LogBuffer>() {
            console.error(format!("Run refused: {message}"));
        }
    }
    result
}

/// Report a run that was refused before dispatch, to the log AND the console.
///
/// The console line is the point: a run that never started is otherwise
/// indistinguishable from one still compiling, and the caller is looking at the
/// UI rather than at stderr.
fn refuse_run(who: &str, why: String, commands: &mut Commands) {
    error!("[{who}] run refused: {why}");
    commands.queue(move |world: &mut World| {
        if let Some(mut console) = world.get_resource_mut::<lunco_ui::log::LogBuffer>() {
            console.error(format!("Run refused: {why}"));
        }
    });
}

#[on_command(FastRunActiveModel)]
pub fn on_fast_run_active_model(trigger: On<FastRunActiveModel>, mut commands: Commands) {
    let raw = trigger.event().doc_id;
    let explicit_class = trigger.event().class.clone();
    let solver = match parse_solver_arg(trigger.event().solver.as_deref()) {
        Ok(s) => s,
        Err(why) => {
            refuse_run("FastRun", why, &mut commands);
            return;
        }
    };
    let cmd_bounds = BoundsOverride {
        t_start: None,
        t_end: trigger.event().t_end,
        dt: trigger.event().dt,
        n_intervals: trigger.event().n_intervals,
        tolerance: trigger.event().tolerance,
        solver,
        h0: trigger.event().h0,
    };
    commands.queue(move |world: &mut World| {
        // Active-model convenience: no command overrides — bounds come from
        // annotation/draft, parameters from the UI draft (if any).
        let _ = dispatch_experiment(
            world,
            raw,
            explicit_class,
            Default::default(),
            Default::default(),
            cmd_bounds,
            None,
        );
    });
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
        match entry.purpose {
            PickerPurpose::Compile => {
                world.commands().trigger(CompileModel {
                    doc_id: doc,
                    class: None,
                    force: false,
                    resume_after_compile: false,
                });
            }
            PickerPurpose::FastRun => {
                world.commands().trigger(FastRunActiveModel {
                    doc_id: doc,
                    class: None,
                    t_end: None,
                    dt: None,
                    n_intervals: None,
                    tolerance: None,
                    solver: None,
                    h0: None,
                });
            }
        }
    });
}

/// Define + dispatch a batch experiment with explicit parameter overrides,
/// inputs, and bounds — the programmatic counterpart to the Experiments
/// panel. Unlike `FastRunActiveModel`, overrides come from the command (not
/// the UI draft), so an agent can sweep parameters without touching source.
/// API callers receive a deferred acknowledgement containing the exact
/// `experiment_id` once the run has been registered. The numerical solve stays
/// asynchronous; observe it through `RunStatus` and read it with
/// `GetExperimentResult`.
#[Command(default, simulation)]
pub struct RunExperiment {
    /// Target document. Unassigned → the active document.
    pub doc_id: DocumentId,
    /// Target class. `None` → drilled-in class or sole non-package class.
    pub class: Option<String>,
    /// Parameter overrides `[{name, value}]` (e.g. `{name:"Isp", value:"300"}`).
    pub overrides: Vec<lunco_modelica_api::edit::ApiModification>,
    /// Runtime input overrides `[{name, value}]`.
    pub inputs: Vec<lunco_modelica_api::edit::ApiModification>,
    pub t_start: Option<f64>,
    pub t_end: Option<f64>,
    /// Output step in seconds (Modelica `Interval`). Mutually exclusive with
    /// `n_intervals`.
    pub dt: Option<f64>,
    /// Output point count as a number of intervals (Modelica
    /// `NumberOfIntervals`); takes precedence over `dt` when set.
    pub n_intervals: Option<u32>,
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
    /// Optional run name (shown in ListRuns). Defaults to auto "Run N".
    pub label: Option<String>,
}

#[cfg(feature = "api")]
#[on_command(RunExperiment)]
pub fn on_run_experiment(
    trigger: On<RunExperiment>,
    mut commands: Commands,
    active_id: Option<Res<ActiveCommandId>>,
    pending_request: Option<Res<PendingApiRequest>>,
) {
    let command = trigger.event();
    let raw = command.doc_id;
    let explicit_class = command.class.clone();
    let overrides = param_map_from_mods(&command.overrides);
    let inputs = param_map_from_mods(&command.inputs);
    let solver = parse_solver_arg(command.solver.as_deref());
    let cmd_bounds = BoundsOverride {
        t_start: command.t_start,
        t_end: command.t_end,
        dt: command.dt,
        n_intervals: command.n_intervals,
        tolerance: command.tolerance,
        solver: None,
        h0: command.h0,
    };
    let label = command.label.clone();
    let command_id = active_id.as_ref().and_then(|id| id.get());
    let correlation_id = pending_request
        .as_ref()
        .map(|request| request.correlation_id)
        .filter(|id| *id != 0);

    commands.queue(move |world: &mut World| {
        let result = solver.and_then(|solver| {
            let bounds = BoundsOverride {
                solver,
                ..cmd_bounds
            };
            let experiment_id =
                dispatch_experiment(world, raw, explicit_class, overrides, inputs, bounds, label)?;

            Ok(Ack::with_data(
                OpId::new(),
                HookValue::map([
                    ("experiment_id", HookValue::Str(experiment_id.0.to_string())),
                    ("state", HookValue::Str("dispatched".to_string())),
                ]),
            ))
        });

        lunco_api::executor::finish_command_result(
            world,
            command_id,
            correlation_id,
            result,
            lunco_api_core::ApiErrorCode::CommandRejected,
        );
    });
}

#[cfg(not(feature = "api"))]
#[on_command(RunExperiment)]
pub fn on_run_experiment(trigger: On<RunExperiment>, mut commands: Commands) {
    let ev = trigger.event();
    let raw = ev.doc_id;
    let explicit_class = ev.class.clone();
    let overrides = param_map_from_mods(&ev.overrides);
    let inputs = param_map_from_mods(&ev.inputs);
    let label = ev.label.clone();
    let solver = match parse_solver_arg(ev.solver.as_deref()) {
        Ok(s) => s,
        Err(why) => {
            refuse_run("RunExperiment", why, &mut commands);
            return;
        }
    };
    let cmd_bounds = BoundsOverride {
        t_start: ev.t_start,
        t_end: ev.t_end,
        dt: ev.dt,
        n_intervals: ev.n_intervals,
        tolerance: ev.tolerance,
        solver,
        h0: ev.h0,
    };
    commands.queue(move |world: &mut World| {
        let _ = dispatch_experiment(
            world,
            raw,
            explicit_class,
            overrides,
            inputs,
            cmd_bounds,
            label,
        );
    });
}

/// Cancel in-flight batch run(s). Signals the runner's cancel flag, which is
/// honored at compile boundaries and on every solver step; the run then ends
/// `Cancelled`. Target a specific run by `experiment_id`, or set `all`.
#[Command(default, simulation)]
pub struct CancelExperiment {
    /// Cancel one run by id (uuid string). Ignored when `all` is set.
    pub experiment_id: Option<String>,
    /// Cancel every in-flight run.
    pub all: bool,
}

#[on_command(CancelExperiment)]
pub fn on_cancel_experiment(trigger: On<CancelExperiment>, mut commands: Commands) {
    let target = trigger.event().experiment_id.clone();
    let all = trigger.event().all;
    commands.queue(move |world: &mut World| {
        let handles = world.resource::<lunco_modelica_runner::PendingHandles>();
        let mut n = 0u32;
        for h in handles.0.iter() {
            if all || target.as_deref() == Some(h.run_id.0.to_string().as_str()) {
                h.cancel();
                n += 1;
            }
        }
        bevy::log::info!("[CancelExperiment] signalled {n} run(s) (all={all}, id={target:?})");
    });
}

/// Remove experiment record(s) from the registry. Terminal runs only —
/// in-flight runs (via id / `all`) are skipped; cancel them first. Scope by
/// `experiment_id`, `doc` (every run for that doc's twin), or `all`.
#[Command(default, window)]
pub struct DeleteExperiment {
    pub experiment_id: Option<String>,
    pub doc_id: Option<DocumentId>,
    pub all: bool,
}

#[on_command(DeleteExperiment)]
pub fn on_delete_experiment(trigger: On<DeleteExperiment>, mut commands: Commands) {
    let target = trigger.event().experiment_id.clone();
    let doc = trigger.event().doc_id;
    let all = trigger.event().all;
    commands.queue(move |world: &mut World| {
        let journal = world
            .get_resource::<lunco_doc_bevy::JournalResource>()
            .cloned();
        let mut reg = world.resource_mut::<lunco_experiments::ExperimentRegistry>();
        // Snapshot ids before deletion so we can compute exactly which runs
        // were removed and journal the exact deletions.
        let before: std::collections::HashSet<lunco_experiments::ExperimentId> =
            reg.iter_all().map(|e| e.id).collect();
        let mut removed = 0usize;
        if all {
            let ids: Vec<_> = before.iter().copied().collect();
            for id in ids {
                if reg.delete(id) {
                    removed += 1;
                }
            }
        } else if let Some(t) = target.as_deref() {
            let id = reg
                .iter_all()
                .find(|e| e.id.0.to_string() == t)
                .map(|e| e.id);
            if let Some(id) = id {
                if reg.delete(id) {
                    removed += 1;
                }
            }
        } else if let Some(doc) = doc {
            let twin = crate::ui::doc_pin::twin_id_for_doc(doc);
            removed = reg.delete_for_twin(&twin);
        }
        // Drop the borrow before touching other resources.
        let live: std::collections::HashSet<lunco_experiments::ExperimentId> =
            reg.iter_all().map(|e| e.id).collect();
        let purged: Vec<lunco_experiments::ExperimentId> =
            before.difference(&live).copied().collect();
        // Journal each removal (Delete) so the deletion syncs + persists. Done
        // after the registry mutation, which keeps its counter cleanup.
        if let Some(journal) = &journal {
            for id in &purged {
                crate::experiment_journal::record_delete(journal, *id);
            }
        }
        bevy::log::info!(
            "[DeleteExperiment] removed {removed} run(s) (all={all}, id={target:?}, doc_id={doc:?})"
        );
    });
}

/// Rename an experiment run in the [`ExperimentRegistry`]. Mirrors
/// `DeleteExperiment`'s id-as-string addressing so the same value the UI
/// holds (and API callers pass) resolves the run.
#[Command(default, window)]
pub struct RenameExperiment {
    /// Target run id (the `ExperimentId`'s inner value as a string).
    pub experiment_id: String,
    /// New display name.
    pub name: String,
}

#[on_command(RenameExperiment)]
pub fn on_rename_experiment(trigger: On<RenameExperiment>, mut commands: Commands) {
    let target = trigger.event().experiment_id.clone();
    let name = trigger.event().name.clone();
    commands.queue(move |world: &mut World| {
        let journal = world
            .get_resource::<lunco_doc_bevy::JournalResource>()
            .cloned();
        let mut reg = world.resource_mut::<lunco_experiments::ExperimentRegistry>();
        let id = reg
            .iter_all()
            .find(|e| e.id.0.to_string() == target)
            .map(|e| e.id);
        match id {
            Some(id) => {
                // Journal the rename (SetName) so the edit syncs + persists.
                let result = crate::experiment_journal::apply_and_record(
                    &mut reg,
                    journal.as_ref(),
                    crate::experiment_journal::ExperimentOp::SetName { id, name },
                );
                drop(reg);
                match result {
                    Ok(()) => bevy::log::info!("[RenameExperiment] {target} → renamed"),
                    Err(message) => {
                        bevy::log::warn!("[RenameExperiment] {message}");
                        world.commands().trigger(lunco_core::RuntimeError {
                            name: "experiment-edit-rejected".to_owned(),
                            message,
                        });
                    }
                }
            }
            None => bevy::log::warn!("[RenameExperiment] no run with id {target}"),
        }
    });
}

fn queue_reset(
    commands: &mut Commands,
    source: Result<lunco_workspace::PinnedDocumentRuntimeOwner, String>,
    restart: bool,
    command_id: Option<u64>,
    correlation_id: Option<u64>,
) {
    commands.queue(move |world: &mut World| {
        let (completion, reply) = lunco_modelica_runtime::ModelicaLifecycleCompletion::channel();
        let result = source.and_then(|source| {
            validate_run_control_source(world, &source)?;
            lunco_modelica_execution::reset_modelica_document(world, source.document, completion)?;
            if restart {
                lunco_modelica_execution::set_modelica_document_run_intent(
                    world,
                    source.document,
                    true,
                )?;
            }
            Ok(())
        });
        match result {
            Ok(()) => {
                world
                    .resource_mut::<PendingLifecycleCommands>()
                    .0
                    .push(PendingLifecycleCommand {
                        command_id,
                        correlation_id,
                        reply,
                    })
            }
            Err(message) => finish_run_control(world, command_id, correlation_id, Err(message)),
        }
    });
}

#[on_command(ResetActiveModel)]
pub fn on_reset_active_model(
    trigger: On<ResetActiveModel>,
    mut commands: Commands,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    active: Option<Res<ActiveCommandId>>,
    #[cfg(feature = "api")] pending: Option<Res<PendingApiRequest>>,
) {
    let source = run_control_source(trigger.event().doc_id, workspace.as_deref());
    let command_id = active.as_ref().and_then(|active| active.get());
    #[cfg(feature = "api")]
    let correlation_id = pending
        .as_ref()
        .map(|pending| pending.correlation_id)
        .filter(|id| *id != 0);
    #[cfg(not(feature = "api"))]
    let correlation_id = None;
    queue_reset(&mut commands, source, false, command_id, correlation_id);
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
        #[cfg(feature = "api")]
        app.register_deferred_command::<RunExperiment>();
        #[cfg(feature = "api")]
        app.register_deferred_command::<ResetActiveModel>()
            .register_deferred_command::<RestartActiveModel>()
            .register_deferred_command::<PauseActiveModel>()
            .register_deferred_command::<ResumeActiveModel>()
            .register_deferred_command::<RunActiveModel>();
        #[cfg(feature = "api")]
        app.register_deferred_command::<CompileModel>();
        app.init_resource::<PendingLifecycleCommands>()
            .init_resource::<lunco_modelica_execution::PendingCompileAdmissions>()
            .add_systems(Update, finish_lifecycle_commands);
    }
}

// Generates `register_all_commands(app)` for this module's compile/run
// commands (all defined in this file, so bare idents).
register_commands!(
    on_compile_model,
    on_pause_active_model,
    on_resume_active_model,
    on_reset_active_model,
    on_run_active_model,
    on_restart_active_model,
    on_fast_run_active_model,
    on_confirm_class_picker,
    on_run_experiment,
    on_cancel_experiment,
    on_delete_experiment,
    on_rename_experiment,
);
