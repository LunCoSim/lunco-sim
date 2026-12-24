//! What the surface says besides the diagram: that it is being loaded, why it
//! cannot be shown, what a class without a diagram is, and that its libraries
//! are not there yet.

use bevy::prelude::*;
use lunco_assets_runtime::library::{LibraryLoadPhase, LibraryLoadState};
use lunco_doc::DocumentId;
use lunco_exposure_core::ExposureWriter;
use lunco_modelica_ast::{Causality, ClassType, ModelicaDefinitionExt, Variability};
use lunco_modelica_icon_ui::{IconInstance, icon_picture};
use lunco_status_core::status_bus::{BusyScope, LifecycleState, StatusBus};
use lunco_ui::RuntimeUiPictures;

use super::publish::DIAGRAM;
use super::{CanvasDocState, rows};
use crate::ui::document_context::{ModelicaDocuments, is_generated_document};
use crate::ui::theme::ModelicaThemeExt;

/// The picture of the class without a diagram, and the diagram that shows it.
const CLASS_ICON: &str = "modelica_diagram_class";
/// Names shown of each kind of variable.
const NAMES: usize = 6;
/// Characters shown of an error.
const ERROR: usize = 220;

#[derive(Default, PartialEq)]
struct Message {
    title: &'static str,
    detail: String,
    failed: bool,
}

#[derive(Default)]
struct Sheet {
    name: String,
    kind: &'static str,
    badge: &'static str,
    badge_color: String,
    description: String,
    facts: String,
    has_icon: bool,
}

#[derive(Default)]
pub(super) struct Notes {
    message: Option<Message>,
    sheet: Option<Sheet>,
    library: String,
    library_failed: bool,
}

pub(super) fn read(world: &mut World, state: &CanvasDocState, doc: DocumentId) -> Notes {
    let has_content = state.canvas.scene.node_count() > 0;
    let mut notes = Notes::default();
    if let Some(error) = &state.projection_error {
        let title = "Diagram projection failed";
        notes.message = Some(failure(state, title, error));
    } else if !has_content {
        let bus = world.get_resource::<StatusBus>();
        let scope = BusyScope::Document(doc.0);
        let lifecycle = bus.map(|bus| bus.lifecycle(scope, false));
        match lifecycle.unwrap_or(LifecycleState::Empty) {
            LifecycleState::Loading => {
                let entry = bus.and_then(|bus| bus.longest_in(scope));
                notes.message = Some(Message {
                    title: "Loading…",
                    detail: entry.map(|entry| entry.message.clone()).unwrap_or_default(),
                    failed: false,
                });
            }
            LifecycleState::Failed(error) => {
                let title = "Failed to load resource";
                notes.message = Some(failure(state, title, &error));
            }
            LifecycleState::Empty => {
                notes.sheet = sheet(world, doc, state.last_seen_target.as_deref());
            }
            LifecycleState::Content => {}
        }
    }
    if has_content {
        library(world, doc, &mut notes);
    }
    notes
}

fn failure(state: &CanvasDocState, title: &'static str, error: &str) -> Message {
    let class = state.last_seen_target.as_deref().unwrap_or_default();
    let mut shown: String = error.chars().take(ERROR).collect();
    if shown.len() < error.len() {
        shown.push('…');
    }
    Message {
        title,
        detail: format!("{class}\n{shown}").trim().to_owned(),
        failed: true,
    }
}

fn names(label: &str, names: &[&str]) -> Option<String> {
    let shown = names.iter().take(NAMES).copied().collect::<Vec<_>>();
    let more = match names.len() - shown.len() {
        0 => String::new(),
        more => format!(" + {more} more"),
    };
    (!names.is_empty()).then(|| format!("{label}: {}{more}", shown.join(", ")))
}

fn kind(class: &ClassType) -> [&'static str; 2] {
    match class {
        ClassType::Model => ["model", "M"],
        ClassType::Block => ["block", "B"],
        ClassType::Class => ["class", "C"],
        ClassType::Connector => ["connector", "X"],
        ClassType::Record => ["record", "R"],
        ClassType::Type => ["type", "T"],
        ClassType::Package => ["package", "P"],
        ClassType::Function => ["function", "F"],
        ClassType::Operator => ["operator", "O"],
    }
}

/// What a class without a diagram is: its icon, its variables and equations.
fn sheet(world: &mut World, doc: DocumentId, target: Option<&str>) -> Option<Sheet> {
    let theme = world.resource::<lunco_theme::Theme>();
    let document = world.resource::<ModelicaDocuments>().host(doc)?.document();
    let ast = document.strict_ast()?;
    let class = ast.class_by_path(target?)?;
    let name = target?.to_owned();
    let of = |wanted: fn(&Variability, &Causality) -> bool| {
        let components = class.components.iter();
        let named = components.filter(|(_, part)| wanted(&part.variability, &part.causality));
        named.map(|(name, _)| name.as_str()).collect::<Vec<_>>()
    };
    let parameters = of(|kind, _| matches!(kind, Variability::Parameter(_)));
    let inputs = of(|_, role| matches!(role, Causality::Input(_)));
    let outputs = of(|_, role| matches!(role, Causality::Output(_)));
    let index = document.index();
    let connections = index.connections_in_class(&name).count();
    let equations = index.classes.get(&name);
    let equations = equations.map_or(0, |class| class.equation_count);
    let counted = equations + connections > 0;
    let counts =
        counted.then(|| format!("{equations} equations · {connections} connect equations"));
    let facts = [
        names("Parameters", &parameters),
        names("Inputs", &inputs),
        names("Outputs", &outputs),
        counts,
    ];
    let [kind, badge] = kind(&class.class_type);
    let engine = world.get_resource::<crate::engine_resource::ModelicaEngineHandle>();
    let icon = engine
        .and_then(|engine| engine.try_cached_icon_for(&name))
        .or_else(|| lunco_modelica_ast::annotations::extract_icon(&class.annotation));
    let sheet = Sheet {
        kind,
        badge,
        badge_color: rows::css(theme.class_badge_bg_by_keyword(kind)),
        description: lunco_modelica_ast::ast_extract::description_from_tokens(&class.description)
            .unwrap_or_default(),
        facts: facts.into_iter().flatten().collect::<Vec<_>>().join("\n"),
        has_icon: icon.is_some(),
        name,
    };
    if let Some(icon) = icon {
        let settings = world.get_resource::<lunco_theme::DiagramPresentationSettings>();
        let palette = settings.cloned().unwrap_or_default().icon_palette(theme);
        let mut picture = icon_picture(&icon, &palette, &IconInstance::default());
        super::super::icon_images::load(world, DIAGRAM, &mut picture);
        let mut pictures = world.resource_mut::<RuntimeUiPictures>();
        pictures.set(CLASS_ICON, picture);
    }
    Some(sheet)
}

fn library(world: &World, doc: DocumentId, notes: &mut Notes) {
    let Some(state) = world.get_resource::<LibraryLoadState>() else {
        return;
    };
    let loading = matches!(state, LibraryLoadState::Loading { .. });
    let text = match state {
        LibraryLoadState::Loading {
            phase,
            bytes_done,
            bytes_total,
        } => format!(
            "{} · icons update when ready",
            progress(*phase, *bytes_done, *bytes_total)
        ),
        LibraryLoadState::Failed(error) => format!("Source library error: {error}"),
        LibraryLoadState::NotStarted => "Source library unavailable".to_owned(),
        _ => return,
    };
    let documents = world.resource::<ModelicaDocuments>();
    let host = documents.host(doc);
    if host.is_some_and(|host| is_generated_document(host.document())) {
        return;
    }
    let engine = world.get_resource::<crate::engine_resource::ModelicaEngineHandle>();
    let engine = engine.and_then(|engine| engine.try_lock());
    if lunco_modelica_library::source_library::global_parsed_source_bundle().is_some()
        || engine.is_some_and(|engine| engine.source_set_installed("source-bundle"))
    {
        return;
    }
    notes.library = text;
    notes.library_failed = !loading;
    if !loading {
        return;
    }
    // What the user started meanwhile is not lost.
    let compiling = world.get_resource::<lunco_doc_bevy::DocumentDiagnostics>();
    let runner = world.get_resource::<lunco_modelica_runner::ModelicaRunnerResource>();
    let waiting = if compiling.is_some_and(|all| all.is_compiling(doc)) {
        "Compilation will run when source library is ready\n"
    } else if runner.is_some_and(|runner| runner.0.in_flight_count() + runner.0.queued_count() > 0)
    {
        "Simulation will start when source library is ready\n"
    } else {
        ""
    };
    notes.library.insert_str(0, waiting);
}

/// Parsing counts files, the other phases bytes.
fn progress(phase: LibraryLoadPhase, done: u64, total: u64) -> String {
    let label = phase.as_str();
    let share = match phase {
        _ if total == 0 => String::new(),
        LibraryLoadPhase::Parsing => format!(" {done}/{total}"),
        _ => format!(" {:.0}%", 100.0 * done as f64 / total as f64),
    };
    format!("Loading Modelica library — {label}{share}")
}

impl Notes {
    pub(super) fn publish(self, surface: &mut ExposureWriter) {
        let display = |shown: bool| if shown { "flex" } else { "none" };
        surface.property("message_display", display(self.message.is_some()));
        surface.property("sheet_display", display(self.sheet.is_some()));
        surface.property("library_display", display(!self.library.is_empty()));
        if let Some(message) = self.message {
            surface.property("message_title", message.title);
            surface.property("message", message.detail);
            surface.property("message_tone", tone(message.failed));
        }
        if !self.library.is_empty() {
            surface.property("library", self.library);
            surface.property("library_tone", tone(self.library_failed));
        }
        let icon = self.sheet.as_ref().is_some_and(|sheet| sheet.has_icon);
        surface.property("class_icon_display", display(icon));
        let node = rows::row([
            ("key", "icon".to_owned()),
            ("kind", "icon".to_owned()),
            ("picture", CLASS_ICON.to_owned()),
            ("x", "0".to_owned()),
            ("y", "0".to_owned()),
        ]);
        let nodes = if icon { vec![node] } else { Vec::new() };
        let nodes = lunco_exposure_core::ExposureValue::Array(nodes);
        surface.property("class_icon", nodes);
        if let Some(sheet) = self.sheet {
            surface.property("badge_display", display(!sheet.has_icon));
            surface.property("class_name", sheet.name);
            surface.property("class_kind", sheet.kind);
            surface.property("badge", sheet.badge);
            surface.property("badge_color", sheet.badge_color);
            surface.property("description", sheet.description);
            surface.property("facts", sheet.facts);
        }
    }
}

fn tone(failed: bool) -> &'static str {
    if failed { "danger" } else { "caution" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lists_and_unknown_totals_are_shortened() {
        let all = ["a", "b", "c", "d", "e", "f", "g", "h"];
        assert_eq!(
            names("Inputs", &all).unwrap(),
            "Inputs: a, b, c, d, e, f + 2 more"
        );
        assert_eq!(names("Inputs", &["u"]).unwrap(), "Inputs: u");
        assert_eq!(names("Inputs", &[]), None);
        let parsing = progress(LibraryLoadPhase::Parsing, 12, 48);
        assert!(parsing.ends_with(" 12/48"), "{parsing}");
        let unknown = progress(LibraryLoadPhase::Parsing, 12, 0);
        assert!(!unknown.contains("12"), "{unknown}");
    }
}
