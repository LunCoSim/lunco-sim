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
//! * Two dialogs: the class picker of a package with several models, and the Fast
//!   Run setup, which shows the rows of the Experiments panel.
//!
//! [`CompileCommandsPlugin`] registers them; the parent `ModelicaCommandsPlugin`
//! adds it.

use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_modelica_runner::resolve_setup_bounds;
use lunco_ui::modal::{ModalBody, ModalButton, ModalId, ModalOutcome, ModalQueue, ModalRequest};
use lunco_ui::property_panel::Rows;
use lunco_workbench_core::PanelCtx;
use std::sync::Arc;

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
    /// Index into `candidates` of the picked class.
    pub chosen: usize,
    /// The dialog that asks, once it is requested.
    dialog: Option<ModalId>,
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
/// visible. See [`resolve_compile_class_picker`].
#[derive(Resource, Default)]
pub struct CompileClassPickerState(pub Option<CompileClassPickerEntry>);

/// The Fast Run dialog: the setup of the next run, as the Experiments panel shows
/// it, with a button that starts the run.
#[derive(Resource, Default)]
pub struct FastRunSetupState(Option<FastRunSetup>);

struct FastRunSetup {
    doc: DocumentId,
    dialog: ModalId,
    /// The setup of the document when the dialog opened. Cancel returns to it.
    before: lunco_modelica_runner::DocumentDrafts,
}

const RUN_LABEL: &str = "Run";

/// Ask for the setup of the next Fast Run in a dialog, and run it when confirmed.
/// The dialog changes the same setup as the Experiments panel; Cancel returns to
/// what it was.
#[Command(default, window)]
pub struct OpenFastRunSetup {
    /// Document to run. Unassigned means the active document.
    pub doc_id: DocumentId,
}

#[on_command(OpenFastRunSetup)]
fn on_open_fast_run_setup(
    trigger: On<OpenFastRunSetup>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    documents: Res<ModelicaDocuments>,
    drafts: Res<lunco_modelica_runner::ExperimentDrafts>,
    mut setup: ResMut<FastRunSetupState>,
    mut dialogs: ResMut<ModalQueue>,
) -> Result<Ack, String> {
    let doc = if trigger.doc_id.is_unassigned() {
        workspace
            .and_then(|workspace| workspace.active_document)
            .ok_or("No active Modelica document")?
    } else {
        trigger.doc_id
    };
    let host = documents
        .host(doc)
        .ok_or_else(|| format!("Modelica document {doc} is not open"))?;
    if host.document().index().simulation_candidates().is_empty() {
        return Err(format!("Modelica document {doc} has no simulatable class"));
    }
    if setup.0.is_some() {
        return Err("the run setup is already open".to_owned());
    }
    setup.0 = Some(FastRunSetup {
        doc,
        dialog: dialogs.request(fast_run_dialog(doc)),
        before: drafts.of_doc(doc),
    });
    Ok(Ack::new(OpId::new()))
}

fn fast_run_dialog(doc: DocumentId) -> ModalRequest {
    ModalRequest {
        title: "Set up the run".into(),
        body: ModalBody::Rows(Arc::new(move |rows, ctx| {
            crate::ui::panels::experiment_setup::run_setup_rows(rows, ctx, doc);
        })),
        buttons: vec![
            ModalButton::Confirm(RUN_LABEL.into()),
            ModalButton::Cancel("Cancel".into()),
        ],
    }
}

fn resolve_fast_run_setup(world: &mut World) {
    let Some((doc, dialog)) = world
        .resource::<FastRunSetupState>()
        .0
        .as_ref()
        .map(|setup| (setup.doc, setup.dialog))
    else {
        return;
    };
    if world.resource::<ModelicaDocuments>().host(doc).is_none() {
        world.resource_mut::<ModalQueue>().cancel(dialog);
        world.resource_mut::<FastRunSetupState>().0 = None;
        return;
    }
    crate::ui::panels::experiment_setup::read_run_setup_members(world, doc);
    let Some(outcome) = world.resource_mut::<ModalQueue>().poll(dialog) else {
        return;
    };
    if !matches!(outcome, ModalOutcome::Confirmed(_)) {
        if let Some(setup) = world.resource_mut::<FastRunSetupState>().0.take() {
            world
                .resource_mut::<lunco_modelica_runner::ExperimentDrafts>()
                .restore_doc(doc, setup.before);
        }
        return;
    }
    let class = crate::sim_default::default_simulation_class(world, doc);
    let runnable = class.as_ref().is_some_and(|class| {
        resolve_setup_bounds(world, doc, &lunco_experiments::ModelRef(class.clone()))
            .is_ok_and(|bounds| bounds.t_end > bounds.t_start)
    });
    if !runnable {
        // The rows say what is wrong; ask again so it can be corrected.
        let dialog = world
            .resource_mut::<ModalQueue>()
            .request(fast_run_dialog(doc));
        if let Some(setup) = &mut world.resource_mut::<FastRunSetupState>().0 {
            setup.dialog = dialog;
        }
        return;
    }
    world.resource_mut::<FastRunSetupState>().0 = None;
    // The class is explicit, so the run needs no class picker.
    world.trigger(FastRunActiveModel {
        doc_id: doc,
        class,
        t_end: None,
        dt: None,
        n_intervals: None,
        tolerance: None,
        solver: None,
        h0: None,
    });
}

/// Ask which class of a package to run, and send the picked one on.
fn resolve_compile_class_picker(world: &mut World) {
    let Some(entry) = world.resource::<CompileClassPickerState>().0.clone() else {
        return;
    };
    let Some(dialog) = entry.dialog else {
        let dialog = world
            .resource_mut::<ModalQueue>()
            .request(class_picker_dialog(&entry));
        if let Some(entry) = &mut world.resource_mut::<CompileClassPickerState>().0 {
            entry.dialog = Some(dialog);
        }
        return;
    };
    let Some(outcome) = world.resource_mut::<ModalQueue>().poll(dialog) else {
        return;
    };
    world.resource_mut::<CompileClassPickerState>().0 = None;
    if let (ModalOutcome::Confirmed(_), Some(class)) =
        (outcome, entry.candidates.get(entry.chosen).cloned())
    {
        run_picked_class(world, &entry, class);
    }
}

fn class_picker_dialog(entry: &CompileClassPickerEntry) -> ModalRequest {
    let (title, confirm) = match entry.purpose {
        PickerPurpose::Compile => ("Which class should Compile build?", "Compile"),
        PickerPurpose::Run => ("Which class should Run simulate?", "Run"),
        PickerPurpose::FastRun => ("Which class should Fast Run simulate?", "Fast Run"),
    };
    ModalRequest {
        title: title.into(),
        body: ModalBody::Rows(Arc::new(class_picker_rows)),
        buttons: vec![
            ModalButton::Confirm(confirm.into()),
            ModalButton::Cancel("Cancel".into()),
        ],
    }
}

fn class_picker_rows(rows: &mut Rows, ctx: &mut PanelCtx) {
    let Some(entry) = ctx
        .resource::<CompileClassPickerState>()
        .and_then(|picker| picker.0.as_ref())
    else {
        return;
    };
    let Some(chosen) = entry.candidates.get(entry.chosen) else {
        return;
    };
    rows.choice(
        "class",
        "Class",
        chosen,
        entry
            .candidates
            .iter()
            .map(|class| (class.clone(), class.clone())),
        |ctx, class| {
            ctx.resource_scope::<CompileClassPickerState, _>(|_, picker| {
                if let Some(entry) = &mut picker.0
                    && let Some(index) = entry.candidates.iter().position(|name| name == class)
                {
                    entry.chosen = index;
                }
            });
        },
    );
    rows.note(
        "This file holds several models. Open one in the Diagram or the Package \
         Browser and this question is not asked for it.",
    );
}

/// Pin the picked class on every tab of the document, so they agree with it, and
/// do what the picker was opened for.
fn run_picked_class(world: &mut World, entry: &CompileClassPickerEntry, class: String) {
    if let Some(mut tabs) = world.get_resource_mut::<crate::model_tabs::ModelTabs>() {
        for (_, state) in tabs.iter_mut_for_doc(entry.doc) {
            state.drilled_class = Some(class.clone());
        }
    }
    dispatch_class(&mut world.commands(), entry.doc, entry.purpose, Some(class));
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
                        chosen: 0,
                        dialog: None,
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
                        chosen: 0,
                        dialog: None,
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

/// Answer the class picker that opens when a package has more than one runnable
/// model: pin the class and carry on with what the picker was opened for, or close
/// it. A class that is not offered is refused and the picker stays open.
#[Command(default, window)]
pub struct ConfirmClassPicker {
    /// Class to pick. `None` = the class the dialog shows as picked.
    pub qualified: Option<String>,
    /// Close the picker without running, as its Cancel button does.
    pub cancel: bool,
}

#[on_command(ConfirmClassPicker)]
fn on_confirm_class_picker(
    trigger: On<ConfirmClassPicker>,
    mut picker: ResMut<CompileClassPickerState>,
    mut dialogs: ResMut<ModalQueue>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let entry = picker.0.as_ref().ok_or("no class picker is open")?;
    let class = trigger
        .qualified
        .as_ref()
        .or(entry.candidates.get(entry.chosen))
        .cloned()
        .ok_or("the class picker offers no class")?;
    if !trigger.cancel && !entry.candidates.contains(&class) {
        return Err(format!(
            "`{class}` is not offered; pick one of: {}",
            entry.candidates.join(", ")
        ));
    }
    if let Some(dialog) = entry.dialog {
        dialogs.cancel(dialog);
    }
    let entry = picker.0.take();
    if let Some(entry) = entry.filter(|_| !trigger.cancel) {
        commands.queue(move |world: &mut World| run_picked_class(world, &entry, class));
    }
    Ok(Ack::new(OpId::new()))
}

// ─── Compile command plugin ────────────────────────────────────────────────

/// Bundles the compile, run and Fast Run observers with their dialogs. Added by the parent `ModelicaCommandsPlugin`.
pub(super) struct CompileCommandsPlugin;

impl Plugin for CompileCommandsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CompileClassPickerState>()
            .init_resource::<FastRunSetupState>()
            .add_systems(
                Update,
                (resolve_compile_class_picker, resolve_fast_run_setup),
            );
        register_all_commands(app);
    }
}

// Generates `register_all_commands(app)` for this module's compile/run
// commands (all defined in this file, so bare idents).
register_commands!(
    on_compile_from_view,
    on_fast_run_active_model,
    on_open_fast_run_setup,
    on_confirm_class_picker,
);
