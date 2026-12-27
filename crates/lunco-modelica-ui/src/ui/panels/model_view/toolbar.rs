//! The toolbar of a model tab: how the model is shown, its state and what runs it.
//!
//! Each tab has its own copy of the surface `modelica_toolbar`, in the strip
//! above its page. The buttons name their commands in `ui/modelica_toolbar.html`.

use bevy::prelude::*;
use lunco_core::{Command, on_command};
use lunco_doc::{CompileState, DocumentId};
use lunco_doc_bevy::DocumentDiagnostics;
use lunco_experiments::{ExperimentOrigins, ExperimentRegistry, RunStatus};
use lunco_exposure_core::EngineExposures;
use lunco_ui::{RuntimeUiInstances, instance_surface};
use lunco_workbench_core::viewport::PanelRects;
use lunco_workbench_core::{PanelCtx, PanelId, WorkbenchSnapshot};

use crate::model_tabs::ModelTabs;
use crate::model_tabs_types::{ModelViewMode, TabId};
use crate::ui::MODEL_VIEW_KIND;
use crate::ui::document_context::{ModelicaDocuments, is_generated_document};

const TOOLBAR: &str = "modelica_toolbar";

/// The copy of the toolbar in `tab`.
pub(crate) fn surface(tab: TabId) -> PanelId {
    PanelId::intern(&instance_surface(TOOLBAR, tab))
}

/// Forget why a model does not compile. The next compilation reports again.
#[Command(default, window)]
pub struct DismissCompileError {
    /// Document whose error to dismiss.
    pub doc_id: DocumentId,
}

#[on_command(DismissCompileError)]
pub(crate) fn on_dismiss_compile_error(
    trigger: On<DismissCompileError>,
    mut diagnostics: ResMut<DocumentDiagnostics>,
) {
    diagnostics.clear_error(trigger.event().doc_id);
}

pub(crate) fn install(app: &mut App) {
    app.add_systems(
        Update,
        (
            sync_toolbars,
            publish_toolbars.run_if(lunco_exposure_core::publication_due()),
        )
            .chain(),
    );
}

/// One toolbar for every open model tab.
fn sync_toolbars(layout: Res<WorkbenchSnapshot>, mut instances: ResMut<RuntimeUiInstances>) {
    if layout.is_changed() {
        let tabs = layout.instances_in_order(MODEL_VIEW_KIND).into_iter();
        let copies = tabs.map(|tab| (tab.to_string(), None));
        RuntimeUiInstances::set(instances.reborrow(), TOOLBAR, copies);
    }
}

/// What the state of a model is called, what that means, and its tone.
struct Status {
    label: String,
    hint: String,
    tone: &'static str,
}

impl Status {
    fn new(label: impl Into<String>, hint: impl Into<String>, tone: &'static str) -> Self {
        Self {
            label: label.into(),
            hint: hint.into(),
            tone,
        }
    }
}

fn publish_toolbars(world: &mut World) {
    let tabs = world
        .resource::<WorkbenchSnapshot>()
        .instances_in_order(MODEL_VIEW_KIND);
    for tab in tabs {
        let id = surface(tab);
        let shown = world.resource::<PanelRects>().get(id).is_some();
        let state = world
            .resource::<ModelTabs>()
            .get(tab)
            .map(|state| (state.doc, state.drilled_class.clone(), state.view_mode));
        let Some((doc, class, view)) = state.filter(|_| shown) else {
            let mut exposures = world.resource_mut::<EngineExposures>();
            if exposures.surfaces.contains_key(id.as_str()) {
                exposures.writer(id.as_str()).visible(false);
            }
            continue;
        };
        publish(world, tab, doc, class.as_deref(), view);
    }
}

fn publish(
    world: &mut World,
    tab: TabId,
    doc: DocumentId,
    class: Option<&str>,
    view: ModelViewMode,
) {
    // The simulator of the document: whether it is paused, and its time.
    let (simulator, scene_bound) = {
        let ctx = PanelCtx::new(world);
        let simulator = crate::ui::context::simulator_for(&ctx, doc)
            .and_then(|entity| ctx.get::<lunco_modelica_runtime::ModelicaModel>(entity))
            .map(|model| (model.paused, model.current_time));
        // A scene participant runs on the scene clock, and only a scene restart
        // rewinds it.
        let scene_bound = crate::ui::context::runs_scene_participant(&ctx, doc);
        (simulator, scene_bound)
    };
    let running = simulator.is_some_and(|(paused, _)| !paused);

    let documents = world.resource::<ModelicaDocuments>();
    let host = documents.host(doc);
    let read_only = host.is_some_and(|host| host.document().is_read_only());
    let generated = host.is_some_and(|host| is_generated_document(host.document()));
    let (undo, redo) = host.map_or((0, 0), |host| (host.undo_depth(), host.redo_depth()));

    let diagnostics = world.get_resource::<DocumentDiagnostics>();
    let compile = diagnostics.map_or(CompileState::Idle, |known| known.state_of(doc));
    let error = diagnostics.and_then(|known| known.error_message(doc).map(str::to_owned));
    let compiling = matches!(compile, CompileState::Compiling);

    // The runner counts as busy only when it is full, so its runs are counted.
    let (runs, queued) = world
        .get_resource::<lunco_modelica_runner::ModelicaRunnerResource>()
        .map_or((0, 0), |runner| {
            (runner.0.in_flight_count(), runner.0.queued_count())
        });
    let fast_running = runs > 0 || queued > 0;
    let status = if let Some(error) = &error {
        let hint = format!("{error} — open Diagnostics");
        Status::new("Error", hint, "danger")
    } else if fast_running {
        let time = run_time(world, doc).map_or(String::new(), |time| format!(" · t={time:.2} s"));
        let waiting = if queued > 0 {
            format!(" · {queued} queued")
        } else {
            String::new()
        };
        Status::new(
            format!("{runs} running{time}{waiting}"),
            "Fast Run simulates in the background",
            "caution",
        )
    } else if running {
        Status::new("Running", "The model steps in real time", "caution")
    } else {
        match compile {
            CompileState::Compiling => Status::new("Compiling", "The model is built", "caution"),
            CompileState::Ready => Status::new("Ready", "The model is compiled", "ok"),
            CompileState::Error => Status::new("Error", "The model does not compile", "danger"),
            CompileState::Idle => Status::new("Idle", "The model is not compiled yet", "muted"),
        }
    };
    let view = match view {
        ModelViewMode::Text => "text",
        ModelViewMode::Canvas => "diagram",
        ModelViewMode::Icon => "icon",
        ModelViewMode::Docs => "docs",
    };

    let id = surface(tab);
    let mut exposures = world.resource_mut::<EngineExposures>();
    exposures.retain_across_scenes(id.as_str());
    let mut toolbar = exposures.writer(id.as_str());
    toolbar.property("tab", tab.to_string());
    toolbar.property("document", doc.raw().to_string());
    toolbar.property("class_name", class.unwrap_or_default());
    toolbar.property("view", view);
    toolbar.property("status", status.label);
    toolbar.property("status_hint", status.hint);
    toolbar.property("status_tone", status.tone);
    toolbar.property("has_error", error.is_some());
    toolbar.property("undo_hint", format!("Undo ({undo})"));
    toolbar.property("redo_hint", format!("Redo ({redo})"));
    toolbar.property("can_undo", undo > 0);
    toolbar.property("can_redo", redo > 0);
    toolbar.property("can_compile", !compiling && !fast_running);
    toolbar.property("can_run", !compiling && !running);
    toolbar.property("can_pause", !compiling && running);
    toolbar.property("compiling", compiling);
    toolbar.property("can_rewind", simulator.is_some() && !scene_bound);
    toolbar.property("has_time", simulator.is_some());
    let time = simulator.map_or(String::new(), |(_, time)| format!("t = {time:.3} s"));
    toolbar.property("time", time);
    toolbar.property("can_arrange", view == "diagram" && !read_only);
    toolbar.property("read_only", read_only);
    toolbar.property(
        "read_only_note",
        if generated {
            "Generated from the composed USD network. Changes come from the Rhai synthesis policy."
        } else {
            "Read-only library model. Duplicate it to your workspace to change it."
        },
    );
    toolbar.visible(true);
}

/// How far the run of an experiment of `doc` is.
fn run_time(world: &World, doc: DocumentId) -> Option<f64> {
    let registry = world.get_resource::<ExperimentRegistry>()?;
    let origins = world.get_resource::<ExperimentOrigins>()?;
    let own = origins.iter().filter(|(_, origin)| {
        let source = origin.local_document();
        source.is_some_and(|source| source.document == doc)
    });
    own.filter_map(|(id, _)| registry.get(*id))
        .find_map(|run| match run.status {
            RunStatus::Running { t_current } => Some(t_current),
            _ => None,
        })
}
