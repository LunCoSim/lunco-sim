//! Data of the Change history panel: the edits made to the active document.
//!
//! The panel is `assets/ui/journal.html`. [`publish_journal`] fills its
//! `modelica_journal` namespace from the canonical Twin journal
//! ([`JournalResource`]) while the panel is visible. The journal is append-only,
//! so its length and the active document tell whether anything changed.

use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_doc_bevy::JournalResource;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_settings::SettingsSection;
use lunco_twin_journal::{EntryKind, JournalEntry, LifecycleKind};
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};
use serde::{Deserialize, Serialize};

/// Panel id and exposure namespace.
const JOURNAL: &str = "modelica_journal";

/// Persisted preferences of the panel.
#[derive(Resource, Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct JournalPanelSettings {
    /// Most rows shown; the newest are kept.
    pub max_visible_rows: usize,
}

impl Default for JournalPanelSettings {
    fn default() -> Self {
        Self {
            max_visible_rows: 1_000,
        }
    }
}

impl SettingsSection for JournalPanelSettings {
    const KEY: &'static str = "modelica_journal_panel";
}

fn journal_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(JOURNAL)))
}

fn publish_journal(
    mut exposures: ResMut<EngineExposures>,
    workspace: Res<lunco_workspace::WorkspaceResource>,
    journal: Option<Res<JournalResource>>,
    settings: Res<JournalPanelSettings>,
    mut shown: Local<Option<(Option<DocumentId>, usize)>>,
) {
    let document = workspace.active_document;
    let length = journal
        .as_ref()
        .map_or(0, |journal| journal.with_read(|journal| journal.len()));
    if *shown == Some((document, length)) && !settings.is_changed() {
        return;
    }
    *shown = Some((document, length));

    let (total, rows) = match (document, &journal) {
        (Some(document), Some(journal)) => journal.with_read(|journal| {
            let entries: Vec<&JournalEntry> = journal.entries_for_doc(document).collect();
            let start = entries.first().map_or(0, |entry| entry.at_ms);
            let skipped = entries.len().saturating_sub(settings.max_visible_rows);
            let rows = entries[skipped..]
                .iter()
                .map(|entry| row(entry, start))
                .collect();
            (entries.len(), rows)
        }),
        _ => (0, Vec::new()),
    };
    exposures.retain_across_scenes(JOURNAL);
    let mut surface = exposures.writer(JOURNAL);
    surface.property(
        "state",
        match (document, total) {
            (None, _) => "no_document",
            (Some(_), 0) => "unchanged",
            _ => "changed",
        },
    );
    let noun = if total == 1 { "entry" } else { "entries" };
    surface.property(
        "count",
        if total > settings.max_visible_rows {
            format!(
                "{total} {noun}, the last {} shown",
                settings.max_visible_rows
            )
        } else {
            format!("{total} {noun}")
        },
    );
    surface.property("entries", ExposureValue::Array(rows));
    surface.visible(true);
}

pub(crate) fn install(app: &mut App) {
    use lunco_settings::AppSettingsExt;
    app.register_settings_section::<JournalPanelSettings>();
    app.add_systems(
        Update,
        publish_journal
            .run_if(journal_visible)
            .run_if(lunco_exposure_core::publication_due()),
    );
}

/// One table row; times count from the document's first entry.
fn row(entry: &JournalEntry, start_ms: u64) -> ExposureValue {
    let (tag, summary, class) = match &entry.kind {
        EntryKind::Op { op, .. } => summarize_op(op),
        EntryKind::TextEdit {
            range, replacement, ..
        } => (
            "TEXT".to_owned(),
            format!(
                "{}..{} ← {} bytes",
                range.start,
                range.end,
                replacement.len()
            ),
            "plain",
        ),
        EntryKind::Snapshot { source, .. } => (
            "SNAP".to_owned(),
            format!("source snapshot ({} bytes)", source.len()),
            "plain",
        ),
        EntryKind::Lifecycle(kind) => {
            let (tag, summary) = match kind {
                LifecycleKind::Opened { .. } => ("OPEN", "document opened"),
                LifecycleKind::Saved => ("SAVE", "document saved"),
                LifecycleKind::Closed => ("CLOS", "document closed"),
            };
            (tag.to_owned(), summary.to_owned(), "session")
        }
    };
    // The default local user is not named, to keep single-user rows short.
    let author = if entry.author.user == "local" && entry.author.tool == "workbench" {
        String::new()
    } else if entry.author.tool.is_empty() {
        entry.author.user.clone()
    } else {
        format!("{}/{}", entry.author.user, entry.author.tool)
    };
    let seconds = entry.at_ms.saturating_sub(start_ms) as f64 / 1000.0;
    ExposureValue::Map(
        [
            ("key", format!("{}/{}", entry.id.author.0, entry.id.lamport)),
            ("time", format!("+{seconds:.2} s")),
            ("order", entry.id.lamport.to_string()),
            ("tag", tag),
            ("summary", summary),
            ("author", author),
            ("class", class.to_owned()),
        ]
        .map(|(name, value)| (name.to_owned(), ExposureValue::from(value)))
        .to_vec(),
    )
}

/// Map an op summary (built by `crate::journal::summarize_op`) to a
/// row tag, label and class. Reads the `kind` discriminant string and
/// known field shapes; unknown kinds fall through to a generic display.
fn summarize_op(payload: &serde_json::Value) -> (String, String, &'static str) {
    // Modelica records a labelled summary; USD records its lossless externally
    // tagged operation. Both are canonical journal persistence formats.
    let (kind, payload) = if let Some(kind) = payload.get("kind").and_then(|v| v.as_str()) {
        (kind, payload)
    } else if let Some(object) = payload.as_object().filter(|object| object.len() == 1) {
        let (kind, body) = object.iter().next().expect("one operation");
        (kind.as_str(), body)
    } else {
        ("?", payload)
    };
    let class = payload.get("class").and_then(|v| v.as_str()).unwrap_or("");
    let name = payload.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let component = payload
        .get("component")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let from = payload.get("from").and_then(|v| v.as_str()).unwrap_or("");
    let to = payload.get("to").and_then(|v| v.as_str()).unwrap_or("");
    let path = payload.get("path").and_then(|v| v.as_str()).unwrap_or("");

    match kind {
        "AddPrim" => {
            let parent = payload
                .get("parent_path")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            (
                "ADD".into(),
                format!("{}/{name}", parent.trim_end_matches('/')),
                "added",
            )
        }
        "RemovePrim" => ("DEL".into(), path.into(), "removed"),
        "SetAttribute" => {
            let value = payload.get("value").and_then(|v| v.as_str()).unwrap_or("");
            // Mesh arrays stay in the journal; the narrow history pane only
            // needs a bounded preview, not thousands of coordinate labels.
            let value = if let Some((end, _)) = value.char_indices().nth(96) {
                format!("{}…", &value[..end])
            } else {
                value.to_string()
            };
            ("EDIT".into(), format!("{path}.{name} = {value}"), "changed")
        }
        "SetTranslate" | "SetRotate" | "SetScale" => {
            ("MOVE".into(), format!("{kind} {path}"), "plain")
        }
        "SetConnection" | "SetRelationship" => ("LINK".into(), format!("{path}.{name}"), "linked"),
        "AddComponent" => ("ADD".into(), format!("{class} added {name}"), "added"),
        "RemoveComponent" => ("DEL".into(), format!("{class} removed {name}"), "removed"),
        "AddConnection" => (
            "WIRE".into(),
            format!("{class}: {from} connected to {to}"),
            "linked",
        ),
        "RemoveConnection" => (
            "UNWR".into(),
            format!("{class}: {from} disconnected from {to}"),
            "unlinked",
        ),
        "SetPlacement" => ("MOVE".into(), format!("{class}.{name}"), "plain"),
        "SetParameter" => {
            let param = payload.get("param").and_then(|v| v.as_str()).unwrap_or("");
            let value = payload.get("value").and_then(|v| v.as_str()).unwrap_or("");
            (
                "PARM".into(),
                format!("{class}.{component}.{param} = {value}"),
                "changed",
            )
        }
        "ReplaceSource" => ("TEXT".into(), "source replaced".into(), "plain"),
        "EditText" => {
            let range = payload.get("range").and_then(|v| v.as_array());
            let len = payload
                .get("replacement_len")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let span = match range {
                Some(arr) if arr.len() == 2 => {
                    let s = arr[0].as_u64().unwrap_or(0);
                    let e = arr[1].as_u64().unwrap_or(0);
                    let removed = e.saturating_sub(s);
                    if removed == 0 {
                        format!("@{} inserted {}b", s, len)
                    } else if len == 0 {
                        format!("@{}..{} removed {}b", s, e, removed)
                    } else {
                        format!("@{}..{} replaced with {}b", s, e, len)
                    }
                }
                _ => format!("{}b", len),
            };
            ("EDIT".into(), span, "plain")
        }
        "AddClass" => ("CLAS".into(), format!("{class}/{name}"), "added"),
        "RemoveClass" => {
            let qualified = payload
                .get("qualified")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            ("CLAS".into(), format!("removed {qualified}"), "removed")
        }
        "AddShortClass" => ("CLAS".into(), format!("{class}/{name} (short)"), "added"),
        "AddVariable" => ("VAR".into(), format!("{class} added {name}"), "added"),
        "RemoveVariable" => ("VAR".into(), format!("{class} removed {name}"), "removed"),
        "AddEquation" => ("EQN".into(), class.to_string(), "linked"),
        "AddPlotNode" | "RemovePlotNode" | "SetPlotNodeExtent" | "SetPlotNodeTitle" => {
            ("PLOT".into(), class.to_string(), "plain")
        }
        "AddIconGraphic" | "AddDiagramGraphic" => ("GFX".into(), class.to_string(), "plain"),
        "SetDiagramTextExtent" | "SetDiagramTextString" | "RemoveDiagramText" => {
            ("TXT".into(), class.to_string(), "plain")
        }
        "SetExperimentAnnotation" => ("EXP".into(), class.to_string(), "plain"),
        // Fallback for unknown / new variants.
        _ => (
            "EDIT".into(),
            if path.is_empty() {
                kind.to_string()
            } else {
                format!("{kind} {path}")
            },
            "plain",
        ),
    }
}
