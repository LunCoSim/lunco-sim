//! Data and commands of the Diagnostics panel: Modelica parse, compile and lint
//! findings.
//!
//! The Console accumulates every workbench event; Diagnostics shows what the
//! checks said about the open model. The panel is
//! `assets/ui/diagnostics.html`, and [`publish_diagnostics`] fills its
//! `modelica_diagnostics` namespace while it is visible.
//!
//! # Source of truth
//!
//! Refreshed by [`refresh_diagnostics`] when the active Modelica source,
//! compile result, or shared Rumoca lint snapshot changes. Located parse,
//! compiler, and lint findings are collected into [`DiagnosticsLog`], whose
//! bounded history keeps recent authoring feedback visible while the source is
//! edited.

use bevy::clipboard::Clipboard;
use bevy::prelude::*;
use lunco_core::{Command, on_command, register_commands};
use lunco_doc::{Diagnostic, DiagnosticSourceState, DocDiagnostics};
use lunco_exposure_core::EngineExposures;
use lunco_ui::CodeMark;
use lunco_ui::log::{LogBuffer, LogEntry, LogLevel, SourceLoc};
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

use crate::ui::document_context::ModelicaDocuments;

/// Panel id and exposure namespace.
const DIAGNOSTICS: &str = "modelica_diagnostics";

/// Panel id.
pub const DIAGNOSTICS_PANEL_ID: PanelId = PanelId(DIAGNOSTICS);

/// Remove all entries from the Diagnostics panel.
#[Command(default, window)]
pub struct ClearModelicaDiagnostics {}

/// Copy all Diagnostics entries to the clipboard as text.
#[Command(default, window)]
pub struct CopyModelicaDiagnostics {}

/// Move the code editor's caret to the place a Diagnostics entry names. An
/// entry without a place leaves the caret where it is.
#[Command(default, window)]
pub struct GoToModelicaDiagnostic {
    /// Number of the entry, the part of its row key before the dot.
    pub entry: u64,
}

#[on_command(ClearModelicaDiagnostics)]
fn on_clear_diagnostics(_trigger: On<ClearModelicaDiagnostics>, mut log: ResMut<DiagnosticsLog>) {
    log.0.clear();
}

#[on_command(CopyModelicaDiagnostics)]
fn on_copy_diagnostics(
    _trigger: On<CopyModelicaDiagnostics>,
    log: Res<DiagnosticsLog>,
    mut clipboard: ResMut<Clipboard>,
) {
    crate::ui::model_share::copy_to_clipboard(&mut clipboard, log.0.plain_text());
}

// The checks run on the active document, so its editor is the one to move.
#[on_command(GoToModelicaDiagnostic)]
fn on_go_to_diagnostic(
    trigger: On<GoToModelicaDiagnostic>,
    log: Res<DiagnosticsLog>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    mut request: ResMut<crate::ui::panels::code_editor::EditorJumpRequest>,
) -> Result<lunco_command_contracts::Ack, String> {
    let number = trigger.event().entry;
    let entry = log
        .0
        .entry(number)
        .ok_or_else(|| format!("the Diagnostics panel has no entry {number}"))?;
    if let Some(loc) = entry.loc {
        let doc = workspace.active_document;
        request.request(doc.ok_or("no model is open")?, loc);
    }
    Ok(lunco_command_contracts::Ack::new(
        lunco_command_contracts::OpId::new(),
    ))
}

register_commands!(
    on_clear_diagnostics,
    on_copy_diagnostics,
    on_go_to_diagnostic
);

/// Bounded history of diagnostics for the open Modelica model.
#[derive(Resource)]
pub struct DiagnosticsLog(LogBuffer);

impl Default for DiagnosticsLog {
    /// Errors come in bursts, not streams, so a short history is enough.
    fn default() -> Self {
        Self(LogBuffer::with_capacity(200))
    }
}

impl DiagnosticsLog {
    /// Append entries, skipping any that repeats the entry before it. The
    /// history keeps "compile failed, then succeeded, then failed again" while
    /// it collapses one error reported twice in one refresh.
    fn append(&mut self, entries: Vec<LogEntry>) {
        for entry in entries {
            let repeated = self
                .0
                .entries()
                .back()
                .is_some_and(|last| last.text == entry.text && last.level == entry.level);
            if !repeated {
                self.0.append(entry);
            }
        }
    }
}

fn diagnostics_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(DIAGNOSTICS_PANEL_ID))
}

/// Publish the history and how far the checks of the current source have got.
fn publish_diagnostics(
    mut exposures: ResMut<EngineExposures>,
    log: Res<DiagnosticsLog>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    registry: Res<ModelicaDocuments>,
    document_diagnostics: Res<lunco_doc_bevy::DocumentDiagnostics>,
) {
    if log.is_changed() {
        super::console::publish_log(&mut exposures, DIAGNOSTICS, &log.0);
    }
    let model = workspace
        .active_document
        .and_then(|doc| Some((doc, registry.host(doc)?)));
    let lint = model.and_then(|(doc, host)| {
        let generation = host.document().ast().generation;
        document_diagnostics
            .get(doc)?
            .sources
            .get("modelica.rumoca-lint")
            .filter(|snapshot| snapshot.generation == generation)
            .map(|snapshot| &snapshot.state)
    });
    let (state, status) = match (model, lint) {
        (None, _) => ("no_model", String::new()),
        (Some(_), None) => ("not_checked", String::new()),
        (Some(_), Some(DiagnosticSourceState::Ready)) => ("passed", String::new()),
        (Some(_), Some(DiagnosticSourceState::Pending)) => (
            "checking",
            "Rumoca lint is running in the background".to_owned(),
        ),
        (
            Some(_),
            Some(
                DiagnosticSourceState::Failed(message)
                | DiagnosticSourceState::Unavailable(message),
            ),
        ) => ("failed", format!("Rumoca lint: {message}")),
    };
    let mut surface = exposures.writer(DIAGNOSTICS);
    surface.property("state", state);
    surface.property("status", status);
}

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<DiagnosticsLog>().add_systems(
        Update,
        (
            refresh_diagnostics,
            publish_diagnostics
                .run_if(diagnostics_visible)
                .run_if(lunco_exposure_core::publication_due()),
        )
            .chain(),
    );
}

/// What changed between refreshes. Stored as `Local<DiagnosticsCursor>` so
/// background lint completion also refreshes the visible diagnostics.
#[derive(Default)]
struct DiagnosticsCursor {
    bound_doc: Option<lunco_doc::DocumentId>,
    last_revision: Option<u64>,
}

/// The diagnostics of the last compile and those that checks found in this
/// generation of the source, each with its check.
fn current(
    report: &DocDiagnostics,
    generation: u64,
) -> impl Iterator<Item = (&Diagnostic, Option<&str>)> {
    let sources = report.sources.values();
    let sources = sources.filter(move |channel| channel.generation == generation);
    let checked = sources.flat_map(|channel| {
        let found = channel.diagnostics.iter();
        found.map(move |diagnostic| (diagnostic, Some(channel.id.as_str())))
    });
    let compiled = report
        .diagnostics
        .iter()
        .map(|diagnostic| (diagnostic, None));
    compiled.chain(checked)
}

fn text_of(diagnostic: &Diagnostic, source: Option<&str>) -> String {
    let mut text = String::new();
    if let Some(tag) = diagnostic.code.as_deref().or(source) {
        text.push('[');
        text.push_str(tag);
        text.push_str("] ");
    }
    text.push_str(&diagnostic.message);
    if let Some(suggestion) = diagnostic.suggestion.as_deref() {
        text.push_str("\nSuggestion: ");
        text.push_str(suggestion);
    }
    text
}

/// The marks of the diagnostics that name a line; `None` while a check runs.
pub(super) fn marks(report: &DocDiagnostics, generation: u64) -> Option<Vec<CodeMark>> {
    let mut sources = report.sources.values();
    if sources.any(|source| source.state == DiagnosticSourceState::Pending) {
        return None;
    }
    let marks = current(report, generation)
        .filter_map(|(diagnostic, source)| CodeMark::of(diagnostic, text_of(diagnostic, source)));
    Some(marks.collect())
}

/// Bevy system: refresh [`DiagnosticsLog`] only when the set of
/// diagnostics *could* have changed.
///
/// Compares the bound document and its diagnostics revision with the previous
/// run and returns when both match.
fn refresh_diagnostics(
    workspace: Res<lunco_workspace::WorkspaceResource>,
    registry: Res<ModelicaDocuments>,
    document_diagnostics: Res<lunco_doc_bevy::DocumentDiagnostics>,
    mut diagnostics: ResMut<DiagnosticsLog>,
    mut cursor: Local<DiagnosticsCursor>,
) {
    let doc_id = workspace.active_document;

    // No doc bound → clear once and stop.
    let Some(doc_id) = doc_id else {
        if cursor.bound_doc.is_some() {
            cursor.bound_doc = None;
            cursor.last_revision = None;
            // Preserve history — user may want to read the last
            // compile error after closing the tab.
        }
        return;
    };

    let Some(host) = registry.host(doc_id) else {
        if cursor.bound_doc.is_some() {
            cursor.bound_doc = None;
            cursor.last_revision = None;
            // Preserve history — user may want to read the last
            // compile error after closing the tab.
        }
        return;
    };

    let revision = document_diagnostics
        .get(doc_id)
        .map(|report| report.revision);

    // Fast-path: nothing that could affect diagnostics changed.
    if cursor.bound_doc == Some(doc_id) && cursor.last_revision == revision {
        return;
    }

    // Something moved — rebuild the entry list.
    cursor.bound_doc = Some(doc_id);
    cursor.last_revision = revision;

    let mut entries: Vec<LogEntry> = Vec::new();

    // Model name used to tag every entry pushed in this refresh —
    // the user's ask: "we should show names of models there." Each
    // row carries which model the message came from so you can
    // read the Diagnostics log across multiple open tabs without
    // guessing. `display_name` falls back to the origin's filename
    // or "Untitled" when the doc has no explicit name yet.
    let model_tag = Some(host.document().origin().display_name());

    // Every domain producer publishes to this same document snapshot. The
    // panel keeps its bounded history, while its rows retain the API's code,
    // remediation, and source-location fields.
    if let Some(report) = document_diagnostics.get(doc_id) {
        let generation = host.document().ast().generation;
        for (diagnostic, source) in current(report, generation) {
            let level = match diagnostic.severity {
                lunco_doc::DiagnosticSeverity::Error => LogLevel::Error,
                lunco_doc::DiagnosticSeverity::Warning => LogLevel::Warn,
                lunco_doc::DiagnosticSeverity::Info | lunco_doc::DiagnosticSeverity::Hint => {
                    LogLevel::Info
                }
            };
            let text = text_of(diagnostic, source);
            entries.push(LogEntry {
                at: web_time::Instant::now(),
                level,
                text,
                model: model_tag.clone(),
                loc: diagnostic
                    .line
                    .zip(diagnostic.col)
                    .map(|(line, column)| SourceLoc { line, column }),
            });
        }
    }

    diagnostics.append(entries);
}
