//! Data and commands of the Behaviour Editor: scene-owned behaviour drafts,
//! compilation feedback, and explicit document authoring.
//!
//! Drafts survive selection changes and retire with their exact script/entity lease.
//! Running a draft and copying running source into the USD document are separate actions;
//! the document's normal Save operation owns durable storage.
//!
//! The panel is `assets/ui/rhai_editor.html`. Each draft is a text that its
//! `<code>` element shows while the script is selected.

use bevy::prelude::*;
use lunco_command_contracts::Ack;
use lunco_core::AppSceneExt;
use lunco_doc::{CompileState, Diagnostic, DiagnosticSeverity, DocumentId};
use lunco_doc_bevy::DocumentDiagnostics;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_scene_selection::SelectedEntities;
use lunco_scripting::doc::ScriptedModel;
use lunco_scripting::{ScenarioReloadPolicy, ScriptRegistry};
use lunco_scripting_rhai_runtime::commands::RunScenario;
use lunco_ui::{CodeMark, CodeOptions, RuntimeUiCodeText, RuntimeUiCodeTexts};
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

use lunco_luncosim_runtime::SaveScenario;

/// Panel id, exposure namespace and start of the names of its texts.
const EDITOR: &str = "rhai_editor";

type DraftKey = (Entity, u64);

fn text_name((entity, doc): DraftKey) -> String {
    format!("{EDITOR}.{}.{doc}", entity.to_bits())
}

/// Compile and run the draft of the selected script. The scene document and the
/// saved file stay as they are.
#[lunco_core::Command(default, window)]
pub struct RunBehaviourDraft {
    /// Script document of the draft; 0 for the selected one.
    pub doc_id: u64,
}

/// Discard the draft of the selected script and show its running source.
#[lunco_core::Command(default, window)]
pub struct RevertBehaviourDraft {
    /// Script document of the draft; 0 for the selected one.
    pub doc_id: u64,
}

/// Copy the running source of the selected script into the scene document.
/// Saving the document writes it to disk.
#[lunco_core::Command(default, window)]
pub struct ApplyBehaviourSource {
    /// Script document to apply; 0 for the selected one.
    pub doc_id: u64,
}

/// One draft belongs to an exact runtime script and entity lease.
#[derive(Default)]
struct BehaviourDraft {
    /// Revision of the text that was looked at last.
    seen: u64,
    loaded_key: Option<(u64, u64)>,
    dirty: bool,
    pending: Option<(u64, String)>,
    pending_apply: Option<u64>,
    error: Option<String>,
}

/// Carries the exact selected script lease into command admission.
#[derive(Event)]
struct BehaviourEditorAction {
    target: Entity,
    document: u64,
    source: Option<String>,
    diagnostic_revision: u64,
}

fn apply_editor_action(action: On<BehaviourEditorAction>, mut commands: Commands) {
    let target = action.target;
    let document = action.document;
    let source = action.source.clone();
    let revision = action.diagnostic_revision;
    commands.queue(move |world: &mut World| {
        if world
            .get::<ScriptedModel>(target)
            .and_then(|model| model.document_id)
            != Some(document)
        {
            return;
        }
        let submitted = source.clone();
        let id = match source {
            Some(source) => lunco_api::executor::submit_user_command(
                world,
                RunScenario {
                    target,
                    source,
                    params: Default::default(),
                    reload_policy: ScenarioReloadPolicy::Retain,
                },
            ),
            None => lunco_api::executor::submit_user_command(world, SaveScenario { target }),
        };
        // A command the simulation runs reports `Pending` here and its
        // outcome later; the draft tracks it until then.
        let in_flight = matches!(
            world.resource::<lunco_core::CommandResults>().get(id),
            Some(lunco_core::CommandOutcome::Pending)
        );
        let error = match world.resource::<lunco_core::CommandResults>().get(id) {
            Some(lunco_core::CommandOutcome::Failed(message)) => Some(message.clone()),
            Some(lunco_core::CommandOutcome::Rejected(reason)) => Some(reason.to_string()),
            Some(lunco_core::CommandOutcome::Succeeded(_))
            | Some(lunco_core::CommandOutcome::Pending) => None,
            None => Some("Behaviour command did not report its admission result".into()),
        };
        if let Some(draft) = world
            .resource_mut::<RhaiEditorVm>()
            .drafts
            .get_mut(&(target, document))
        {
            draft.error = error;
            if in_flight {
                draft.pending_apply = Some(id);
            }
            if let Some(source) = submitted.filter(|_| draft.error.is_none()) {
                draft.pending = Some((revision, source));
            }
        }
    });
}

/// Scene-owned editable state, including drafts for temporarily unselected scripts.
#[derive(Resource, Default)]
pub(crate) struct RhaiEditorVm {
    entity: Option<Entity>,
    doc_id: Option<u64>,
    drafts: std::collections::HashMap<DraftKey, BehaviourDraft>,
    state: CompileState,
    diagnostics: Vec<Diagnostic>,
    diagnostic_revision: u64,
}

impl lunco_core::SceneResource for RhaiEditorVm {}

impl RhaiEditorVm {
    /// The selected script.
    fn key(&self) -> Option<DraftKey> {
        self.entity.zip(self.doc_id)
    }

    /// The selected script, if it is the wanted one and nothing is under way.
    fn admit(&self, doc_id: u64) -> Result<(DraftKey, &BehaviourDraft), String> {
        let key = self.key().ok_or("no behaviour script is selected")?;
        if doc_id != 0 && doc_id != key.1 {
            return Err(format!("script {doc_id} is not selected"));
        }
        let draft = self.drafts.get(&key).ok_or("the script is not loaded")?;
        if draft.pending.is_some() || draft.pending_apply.is_some() {
            return Err("wait for the current compile or apply to finish".into());
        }
        Ok((key, draft))
    }
}

#[lunco_core::on_command(RunBehaviourDraft)]
fn on_run_behaviour_draft(
    trigger: On<RunBehaviourDraft>,
    vm: Res<RhaiEditorVm>,
    texts: Res<RuntimeUiCodeTexts>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let (key, draft) = vm.admit(trigger.event().doc_id)?;
    if !draft.dirty {
        return Err("the draft has no changes to run".into());
    }
    let text = texts.get(&text_name(key)).ok_or("the draft has no text")?;
    commands.trigger(BehaviourEditorAction {
        target: key.0,
        document: key.1,
        source: Some(text.text()),
        diagnostic_revision: vm.diagnostic_revision,
    });
    Ok(Ack::default())
}

#[lunco_core::on_command(RevertBehaviourDraft)]
fn on_revert_behaviour_draft(
    trigger: On<RevertBehaviourDraft>,
    mut vm: ResMut<RhaiEditorVm>,
) -> Result<Ack, String> {
    let (key, _) = vm.admit(trigger.event().doc_id)?;
    if let Some(draft) = vm.drafts.get_mut(&key) {
        // The producer shows the running source again.
        draft.loaded_key = None;
        draft.dirty = false;
        draft.error = None;
    }
    Ok(Ack::default())
}

#[lunco_core::on_command(ApplyBehaviourSource)]
fn on_apply_behaviour_source(
    trigger: On<ApplyBehaviourSource>,
    vm: Res<RhaiEditorVm>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let (key, draft) = vm.admit(trigger.event().doc_id)?;
    if draft.dirty {
        return Err("run the draft first; only the running source can be applied".into());
    }
    if vm.state != CompileState::Ready {
        return Err("the running source has not compiled successfully".into());
    }
    commands.trigger(BehaviourEditorAction {
        target: key.0,
        document: key.1,
        source: None,
        diagnostic_revision: vm.diagnostic_revision,
    });
    Ok(Ack::default())
}

lunco_core::register_commands!(
    on_run_behaviour_draft,
    on_revert_behaviour_draft,
    on_apply_behaviour_source
);

pub(super) fn install(app: &mut App) {
    lunco_ui::RuntimeUiCapabilities::provide(app, "behaviour-editor");
    register_all_commands(app);
    app.init_scene_resource::<RhaiEditorVm>()
        .init_resource::<lunco_workbench_core::app_close::AppCloseGuards>()
        .add_observer(apply_editor_action)
        .add_systems(
            Update,
            (
                produce_rhai_editor_vm,
                publish_editor.run_if(editor_visible),
            )
                .chain(),
        );
    app.world_mut()
        .resource_mut::<lunco_workbench_core::app_close::AppCloseGuards>()
        .register("behaviour-editor", close_guard);
    register_inspection(app);
}

fn live_draft_lease(
    model: Option<&ScriptedModel>,
    doc: u64,
    registry: Option<&ScriptRegistry>,
) -> bool {
    model.is_some_and(|model| model.document_id == Some(doc))
        && registry.is_some_and(|registry| registry.documents.contains_key(&DocumentId::new(doc)))
}

fn pending_draft_entity(world: &World) -> Option<Entity> {
    world
        .get_resource::<RhaiEditorVm>()?
        .drafts
        .iter()
        .find_map(|((entity, doc), draft)| {
            ((draft.dirty || draft.pending_apply.is_some())
                && live_draft_lease(
                    world.get::<ScriptedModel>(*entity),
                    *doc,
                    world.get_resource::<ScriptRegistry>(),
                ))
            .then_some(*entity)
        })
}

fn close_guard(world: &World) -> Option<lunco_workbench_core::app_close::AppCloseBlocker> {
    let unavailable =
        !world.contains_resource::<RhaiEditorVm>() || !world.contains_resource::<ScriptRegistry>();
    if !unavailable {
        pending_draft_entity(world)?;
    }
    Some(lunco_workbench_core::app_close::AppCloseBlocker {
        message: if unavailable {
            "Behaviour Editor state is unavailable; normal close is held to preserve drafts."
        } else {
            "Behaviour Editor has an unapplied draft or pending Apply. Run, revert, or finish applying it before closing."
        }.into(),
        reveal: |world| {
            if let Some(target) = pending_draft_entity(world) {
                world.trigger(lunco_scene_selection::SelectEntityTarget {
                    target, intent: lunco_scene_selection::SelectionIntent::Replace,
                });
            }
            world.trigger(lunco_workbench_core::commands::FocusPanel { id: "rhai_editor".into() });
        },
    })
}

/// Refresh from the owning script/diagnostics registries without discarding local drafts.
fn produce_rhai_editor_vm(
    selected: Option<Res<SelectedEntities>>,
    scripted: Query<&ScriptedModel>,
    registry: Option<Res<ScriptRegistry>>,
    diagnostics: Option<Res<DocumentDiagnostics>>,
    results: Res<lunco_core::CommandResults>,
    mut vm: ResMut<RhaiEditorVm>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
) {
    vm.drafts.retain(|(entity, doc), _| {
        live_draft_lease(scripted.get(*entity).ok(), *doc, registry.as_deref())
    });
    let live: Vec<String> = vm.drafts.keys().copied().map(text_name).collect();
    texts.retain(|name| {
        let draft = name
            .strip_prefix(EDITOR)
            .is_some_and(|rest| rest.starts_with('.'));
        !draft || live.iter().any(|live| live == name)
    });
    for draft in vm.drafts.values_mut() {
        if let Some(id) = draft.pending_apply {
            let error = match results.get(id) {
                Some(lunco_core::CommandOutcome::Pending) => continue,
                Some(lunco_core::CommandOutcome::Succeeded(_)) => None,
                Some(lunco_core::CommandOutcome::Failed(message)) => Some(message.clone()),
                Some(lunco_core::CommandOutcome::Rejected(reason)) => Some(reason.to_string()),
                None => Some(
                    "The document apply result is no longer available. Check Recent events.".into(),
                ),
            };
            draft.pending_apply = None;
            draft.error = error;
        }
    }
    let entity = selected
        .as_deref()
        .and_then(|selection| selection.primary());
    let doc_id = entity.and_then(|entity| scripted.get(entity).ok()?.document_id);
    let selection_changed = vm.entity != entity || vm.doc_id != doc_id;
    vm.entity = entity;
    vm.doc_id = doc_id;
    let report = doc_id.and_then(|doc_id| diagnostics.as_deref()?.get(DocumentId::new(doc_id)));
    let revision = report.map_or(0, |report| report.revision);
    let diagnostics_changed = vm.diagnostic_revision != revision;
    if selection_changed || diagnostics_changed {
        vm.state = report.map_or_else(CompileState::default, |report| report.state);
        if let Some(report) = report {
            vm.diagnostics.clone_from(&report.diagnostics);
        } else {
            vm.diagnostics.clear();
        }
        vm.diagnostic_revision = revision;
    }
    let (Some(entity), Some(doc_id)) = (entity, doc_id) else {
        return;
    };
    let did = DocumentId::new(doc_id);
    let state = vm.state;
    let revision = vm.diagnostic_revision;
    if let Some(host) = registry
        .as_deref()
        .and_then(|registry| registry.documents.get(&did))
    {
        let doc = host.document();
        let name = text_name((entity, doc_id));
        if texts.get(&name).is_none() {
            let options = CodeOptions {
                wrap: true,
                ..default()
            };
            texts.open(&name, RuntimeUiCodeText::new(&doc.source, options));
        }
        let Some(text) = texts.get_mut(&name) else {
            return;
        };
        let marks = selection_changed || diagnostics_changed;
        if marks {
            let marks = vm.diagnostics.iter();
            let marks = marks.filter_map(|found| CodeMark::of(found, found.message.clone()));
            text.set_marks(marks.collect());
        }
        let draft = vm.drafts.entry((entity, doc_id)).or_default();
        if draft.seen != text.revision() {
            draft.seen = text.revision();
            draft.dirty = text.text() != doc.source;
        }
        let key = (doc_id, doc.generation);
        if let Some((submitted_revision, submitted_source)) = &draft.pending {
            if revision > *submitted_revision {
                if state == CompileState::Ready {
                    if doc.source == *submitted_source {
                        draft.dirty = text.text() != *submitted_source;
                        draft.loaded_key = Some(key);
                    } else {
                        draft.error = Some("Running source changed before this draft completed. Your draft is retained.".into());
                    }
                    draft.pending = None;
                } else if state == CompileState::Error {
                    draft.pending = None;
                }
            }
        } else if draft.loaded_key != Some(key) && !draft.dirty {
            text.set_text(&doc.source);
            draft.seen = text.revision();
            draft.loaded_key = Some(key);
        }
    }
}

fn editor_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(EDITOR)))
}

/// Say which draft the panel shows and what can be done with it.
fn publish_editor(vm: Res<RhaiEditorVm>, mut exposures: ResMut<EngineExposures>) {
    exposures.retain_across_scenes(EDITOR);
    let mut surface = exposures.writer(EDITOR);
    let state = match (vm.entity, vm.doc_id) {
        (None, _) => "no_selection",
        (Some(_), None) => "no_script",
        (Some(_), Some(_)) => "script",
    };
    surface.property("state", state);
    let draft = vm.key().and_then(|key| Some((key, vm.drafts.get(&key)?)));
    let name = draft.map_or_else(String::new, |(key, _)| text_name(key));
    surface.property("text", name);
    surface.property("document", vm.doc_id.unwrap_or_default().to_string());
    let draft = draft.map(|(_, draft)| draft);
    let compiling = draft.is_some_and(|draft| draft.pending.is_some());
    let applying = draft.is_some_and(|draft| draft.pending_apply.is_some());
    let dirty = draft.is_some_and(|draft| draft.dirty);
    let idle = draft.is_some() && !compiling && !applying;
    surface.property("dirty", dirty);
    surface.property("can_run", idle && dirty);
    surface.property(
        "can_apply",
        idle && !dirty && vm.state == CompileState::Ready,
    );
    let progress = match (compiling, applying) {
        (true, _) => "Compiling draft…",
        (_, true) => "Applying source to document…",
        _ => "",
    };
    surface.property("busy", !progress.is_empty());
    surface.property("progress", progress);
    let error = draft.and_then(|draft| draft.error.as_deref());
    surface.property("has_error", error.is_some());
    surface.property("error", error.unwrap_or_default());
    let (level, status) = status(vm.state, &vm.diagnostics);
    surface.property("level", level);
    surface.property("status", status);
    surface.property("has_diagnostics", !vm.diagnostics.is_empty());
    surface.property("diagnostics", rows(&vm.diagnostics));
    surface.visible(true);
}

/// The rows of the diagnostics. A key holds the place that its row opens.
fn rows(diagnostics: &[Diagnostic]) -> ExposureValue {
    let rows = diagnostics.iter().enumerate().map(|(index, found)| {
        let line = found.line.unwrap_or_default();
        let column = found.col.unwrap_or(1);
        let place = match found.line {
            Some(line) => format!("{line}:{column}"),
            None => "—".into(),
        };
        let level = match found.severity {
            DiagnosticSeverity::Error => "error",
            DiagnosticSeverity::Warning => "warn",
            DiagnosticSeverity::Info | DiagnosticSeverity::Hint => "info",
        };
        ExposureValue::Map(vec![
            ("key".into(), format!("{index}.{line}.{column}").into()),
            ("class".into(), level.into()),
            ("level".into(), level.into()),
            ("at".into(), place.into()),
            ("text".into(), found.message.clone().into()),
        ])
    });
    ExposureValue::Array(rows.collect())
}

fn status(state: CompileState, diagnostics: &[Diagnostic]) -> (&'static str, String) {
    let count = |severity, word: &str| {
        let found = diagnostics
            .iter()
            .filter(|found| found.severity == severity);
        match found.count() {
            0 => None,
            1 => Some(format!("1 {word}")),
            count => Some(format!("{count} {word}s")),
        }
    };
    let errors = count(DiagnosticSeverity::Error, "error");
    match (state, count(DiagnosticSeverity::Warning, "warning")) {
        (CompileState::Ready, _) => ("ok", "compiled".into()),
        (CompileState::Error, _) => ("error", errors.unwrap_or_else(|| "error".into())),
        (_, Some(warnings)) => ("warn", warnings),
        _ => ("idle", "idle".into()),
    }
}

/// Read-only projection for automation and accessibility diagnostics of editor state.
struct InspectBehaviourEditor;
impl lunco_api::ApiQueryProvider for InspectBehaviourEditor {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Window
    }

    fn name(&self) -> &'static str {
        "InspectBehaviourEditor"
    }
    fn execute(&self, world: &World, _: &lunco_hooks::HookValue) -> lunco_api::ApiQueryResult {
        let vm = world.resource::<RhaiEditorVm>();
        let draft = vm.key().and_then(|key| vm.drafts.get(&key));
        let texts = world.resource::<RuntimeUiCodeTexts>();
        let text = vm.key().and_then(|key| texts.get(&text_name(key)));
        Ok(Some(lunco_api_core::api_value!({
            "selected_document": vm.doc_id,
            "draft_count": vm.drafts.len(),
            "source": text.map(RuntimeUiCodeText::text),
            "dirty": draft.is_some_and(|draft| draft.dirty),
            "pending": draft.is_some_and(|draft| draft.pending.is_some() || draft.pending_apply.is_some()),
            "applying": draft.is_some_and(|draft| draft.pending_apply.is_some()),
            "error": draft.and_then(|draft| draft.error.clone()),
        })))
    }
}

fn register_inspection(app: &mut App) {
    app.init_resource::<lunco_api::ApiQueryRegistry>();
    app.world_mut()
        .resource_mut::<lunco_api::ApiQueryRegistry>()
        .register(InspectBehaviourEditor);
}
