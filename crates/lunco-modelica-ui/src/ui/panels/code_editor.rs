//! The source of a model, inside its model tab.
//!
//! The surface `modelica_code` is a [`tab_page`](super::tab_page) with a `<code>`
//! element. Each document has a text of its own, so that a tab goes on where it
//! was left. This owner keeps texts and documents the same: what is typed is
//! committed once the typing rests, and what else changes a document is shown.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_exposure_core::EngineExposures;
use lunco_status_core::status_bus::{BusyScope, StatusBus};
use lunco_ui::log::SourceLoc;
use lunco_ui::{
    CodeColor, CodeCommand, CodeLanguage, CodeOptions, RuntimeUiCodeText, RuntimeUiCodeTexts,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

use super::tab_page;
use crate::ui::document_context::ModelicaDocuments;

/// Surface id, exposure namespace and the name of the rectangle it follows.
pub(crate) const CODE: &str = "modelica_code";

/// How long the typing rests before it is committed: long enough for one edit of
/// the document and one undo step to hold a burst of typing.
const COMMIT_AFTER: Duration = Duration::from_millis(350);

/// How long an edit may be on its way to the document. The World that owns the
/// document answers with its next generation, or refuses the edit silently.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);

/// Application preferences shared by all Modelica source tabs, independent of
/// the model and Twin. Persisted through the application's settings document.
#[derive(Resource, Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
pub struct EditorSettings {
    pub word_wrap: bool,
    pub auto_indent: bool,
    pub text_scale: f64,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            word_wrap: true,
            auto_indent: true,
            text_scale: 1.0,
        }
    }
}

impl lunco_settings::SettingsSection for EditorSettings {
    const KEY: &'static str = "modelica_code_editor";

    fn validate_section(&self) -> Result<(), String> {
        let [least, most] = CodeOptions::SCALES;
        if (least..=most).contains(&self.text_scale) {
            Ok(())
        } else {
            Err("editor text scale must be between 50% and 300%".into())
        }
    }
}

/// The Settings menu changed the preferences.
#[derive(Event, Clone, Copy, Debug)]
pub struct EditorSettingsChanged {
    pub settings: EditorSettings,
}

fn on_editor_settings_changed(
    trigger: On<EditorSettingsChanged>,
    mut settings: ResMut<EditorSettings>,
) {
    settings.set_if_neq(trigger.settings);
}

/// An entry of the Edit menu, for the source that is shown.
#[derive(Event, Clone, Copy, Debug)]
pub struct CodeEditorMenuAction(pub CodeCommand);

fn on_code_editor_menu_action(trigger: On<CodeEditorMenuAction>, mut commands: Commands) {
    let command = trigger.0;
    commands.queue(move |world: &mut World| {
        if let Some(doc) = shown_document(world) {
            let mut texts = world.resource_mut::<RuntimeUiCodeTexts>();
            texts.run(&text_name(doc), command);
        }
    });
}

/// A place to show, from an entry of the Diagnostics panel. It waits for the
/// source of its document to be shown.
#[derive(Resource, Default)]
pub struct EditorJumpRequest(Option<(DocumentId, SourceLoc)>);

impl EditorJumpRequest {
    pub fn request(&mut self, doc: DocumentId, loc: SourceLoc) {
        self.0 = Some((doc, loc));
    }
}

/// How far a text and its document are the same.
struct OpenText {
    /// Of the document, when the text last had its source.
    generation: u64,
    /// Of the text, as far as its changes are noted.
    revision: u64,
    /// When something was typed that the document does not have yet.
    typed: Option<Duration>,
    /// The source that was sent to the document last, and when.
    sent: Option<(String, Duration)>,
    /// The diagnostics that the marks are of.
    reported: Option<u64>,
    scale: f64,
}

/// The documents whose source was shown.
#[derive(Resource, Default)]
pub struct ModelicaCodeTexts(HashMap<DocumentId, OpenText>);

impl ModelicaCodeTexts {
    /// Whether something typed is not in its document yet.
    pub fn uncommitted(&self) -> bool {
        self.0.values().any(|open| open.typed.is_some())
    }
}

fn text_name(doc: DocumentId) -> String {
    format!("{CODE}.{}", doc.raw())
}

fn shown_document(world: &mut World) -> Option<DocumentId> {
    Some(tab_page::shown(world, CODE)?.doc)
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<ModelicaCodeTexts>()
        .init_resource::<EditorJumpRequest>()
        .add_observer(on_editor_settings_changed)
        .add_observer(on_code_editor_menu_action)
        .add_systems(
            Update,
            (
                sync_texts,
                publish_code.run_if(super::log_publication_due()),
            )
                .chain(),
        );
}

/// Keep the texts and their documents the same.
fn sync_texts(world: &mut World) {
    let shown = shown_document(world);
    if shown.is_none() && world.resource::<ModelicaCodeTexts>().0.is_empty() {
        return;
    }
    let now = world.resource::<Time<Real>>().elapsed();
    world.resource_scope(|world, mut open: Mut<ModelicaCodeTexts>| {
        open.0.retain(|doc, _| {
            let exists = world.resource::<ModelicaDocuments>().host(*doc).is_some();
            if !exists {
                let mut texts = world.resource_mut::<RuntimeUiCodeTexts>();
                texts.close(&text_name(*doc));
            }
            exists
        });
        for (doc, open) in &mut open.0 {
            sync_text(world, *doc, open, shown == Some(*doc), now);
        }
        if let Some(doc) = shown {
            if !open.0.contains_key(&doc) {
                let Some(made) = open_text(world, doc) else {
                    return;
                };
                open.0.insert(doc, made);
            }
            jump(world, doc);
        }
    });
}

fn open_text(world: &mut World, doc: DocumentId) -> Option<OpenText> {
    let settings = *world.resource::<EditorSettings>();
    let host = world.resource::<ModelicaDocuments>().host(doc)?;
    let options = options(&settings, host.document().is_read_only());
    let text = RuntimeUiCodeText::new(host.document().source(), options);
    let made = OpenText {
        generation: host.generation(),
        revision: text.revision(),
        typed: None,
        sent: None,
        reported: None,
        scale: settings.text_scale,
    };
    let mut texts = world.resource_mut::<RuntimeUiCodeTexts>();
    texts.open(&text_name(doc), text);
    Some(made)
}

fn options(settings: &EditorSettings, read_only: bool) -> CodeOptions {
    CodeOptions {
        read_only,
        wrap: settings.word_wrap,
        auto_indent: settings.auto_indent,
        scale: settings.text_scale,
        language: Some(&MODELICA),
    }
}

fn sync_text(world: &mut World, doc: DocumentId, open: &mut OpenText, shown: bool, now: Duration) {
    let name = text_name(doc);
    let texts = world.resource::<RuntimeUiCodeTexts>();
    let Some(text) = texts.get(&name) else {
        return;
    };
    let writing = shown && text.focused();
    if text.revision() != open.revision {
        open.revision = text.revision();
        open.typed = Some(now);
    }
    // The keys of the editor change its scale for all sources.
    let scale = text.options().scale;
    if scale != open.scale {
        world.resource_mut::<EditorSettings>().text_scale = scale;
    }
    let on_its_way = open
        .sent
        .as_ref()
        .is_some_and(|(_, at)| now.saturating_sub(*at) < ANSWER_WITHIN);
    let rested = open
        .typed
        .is_some_and(|typed| !writing || now.saturating_sub(typed) >= COMMIT_AFTER);
    let current = world.resource::<ModelicaDocuments>().host(doc);
    let current = current.map(|host| host.generation());
    // An edit counts from what the document holds, so one goes at a time.
    if rested && !on_its_way && current == Some(open.generation) {
        open.typed = None;
        let source = world.resource::<RuntimeUiCodeTexts>().get(&name);
        let source = source.map(RuntimeUiCodeText::text).unwrap_or_default();
        open.sent = commit(world, doc, &source).then_some((source, now));
    }
    let settings = *world.resource::<EditorSettings>();
    open.scale = settings.text_scale;
    let Some(host) = world.resource::<ModelicaDocuments>().host(doc) else {
        return;
    };
    let options = options(&settings, host.document().is_read_only());
    let generation = host.generation();
    let source = (generation != open.generation).then(|| host.document().source().to_owned());
    let parsed = host.document().ast().generation;
    let report = world.get_resource::<lunco_doc_bevy::DocumentDiagnostics>();
    let report = report.and_then(|diagnostics| diagnostics.get(doc));
    // The marks of the last check stay until the next one has ended.
    let marks = report
        .filter(|report| open.reported != Some(report.revision))
        .and_then(|report| {
            let marks = super::diagnostics::marks(report, parsed)?;
            open.reported = Some(report.revision);
            Some(marks)
        });
    let same = marks.is_none() && source.is_none();
    let texts = world.resource::<RuntimeUiCodeTexts>();
    if same
        && texts
            .get(&name)
            .is_some_and(|text| *text.options() == options)
    {
        return;
    }
    let mut texts = world.resource_mut::<RuntimeUiCodeTexts>();
    let Some(text) = texts.get_mut(&name) else {
        return;
    };
    text.set_options(options);
    if let Some(source) = source {
        open.generation = generation;
        let ours = open.sent.take().is_some_and(|(sent, _)| sent == source);
        // What is being typed is newer than what the document holds.
        if !ours && open.typed.is_none() {
            text.set_text(&source);
            open.revision = text.revision();
        }
    }
    if let Some(marks) = marks {
        text.set_marks(marks);
    }
}

fn jump(world: &mut World, doc: DocumentId) {
    let mut request = world.resource_mut::<EditorJumpRequest>();
    let Some((_, loc)) = request.0.take_if(|(wanted, _)| *wanted == doc) else {
        return;
    };
    let mut texts = world.resource_mut::<RuntimeUiCodeTexts>();
    if let Some(text) = texts.get_mut(&text_name(doc)) {
        let at = text.place(loc.line, loc.column);
        text.select(at, at);
        text.request_focus();
    }
}

/// Send what differs to the document. Returns whether anything does.
fn commit(world: &mut World, doc: DocumentId, source: &str) -> bool {
    let Some(host) = world.resource::<ModelicaDocuments>().host(doc) else {
        return false;
    };
    let edit = crate::text_diff::diff_to_edit(host.document().source(), source);
    let Some((range, replacement)) = edit else {
        return false;
    };
    super::canvas_diagram::apply_ops(
        world,
        doc,
        vec![lunco_modelica_document::ModelicaOp::EditText { range, replacement }],
        lunco_twin_journal::AuthorTag::for_tool("code-editor"),
    );
    true
}

/// Say which text the page shows.
fn publish_code(world: &mut World) {
    let Some(doc) = shown_document(world) else {
        return;
    };
    let host = world.resource::<ModelicaDocuments>().host(doc);
    let (empty, read_only) = host.map_or((true, true), |host| {
        let document = host.document();
        (document.source().is_empty(), document.is_read_only())
    });
    let loading = empty
        && world
            .get_resource::<StatusBus>()
            .is_some_and(|bus| bus.is_busy(BusyScope::Document(doc.0)));
    let open = world.resource::<ModelicaCodeTexts>().0.contains_key(&doc);
    let name = if open { text_name(doc) } else { String::new() };
    let display = |shown: bool| if shown { "flex" } else { "none" };
    let mut exposures = world.resource_mut::<EngineExposures>();
    exposures.retain_across_scenes(CODE);
    let mut surface = exposures.writer(CODE);
    surface.property("text", name.as_str());
    surface.property("read_only_display", display(read_only && !loading));
    surface.property("message_display", display(loading));
    surface.visible(true);
}

// Lists are kept small on purpose: MLS §A.1 defines the full reserved-word set,
// but the editor only needs the ones users type and read.
static MODELICA: CodeLanguage = CodeLanguage {
    words: &[
        (
            CodeColor::Modifier,
            &[
                "parameter",
                "input",
                "output",
                "constant",
                "discrete",
                "flow",
                "stream",
                "final",
                "inner",
                "outer",
                "replaceable",
                "redeclare",
                "each",
                "partial",
            ],
        ),
        (
            CodeColor::Structure,
            &[
                "model",
                "block",
                "connector",
                "function",
                "package",
                "record",
                "type",
                "class",
                "operator",
                "equation",
                "algorithm",
                "initial",
                "annotation",
                "end",
                "extends",
                "within",
                "import",
                "public",
                "protected",
            ],
        ),
        (
            CodeColor::Control,
            &[
                "if", "then", "else", "elseif", "for", "in", "loop", "while", "when", "elsewhen",
                "break", "return",
            ],
        ),
        (
            CodeColor::Operator,
            &[
                "and", "or", "not", "der", "connect", "time", "true", "false",
            ],
        ),
        (
            CodeColor::Type,
            &["Real", "Integer", "Boolean", "String", "enumeration"],
        ),
    ],
    line_comment: "//",
    block_comment: Some(("/*", "*/")),
    quotes: &[('"', true), ('\'', false)],
};
