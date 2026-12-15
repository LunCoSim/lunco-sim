//! Journal panel — chronological edit log for the active document.
//!
//! Bottom-dock tab next to Console / Diagnostics. Reads directly from
//! the canonical Twin journal ([`lunco_doc_bevy::JournalResource`]) — no
//! per-doc denormalised cache. The journal is the single source of
//! truth for "what happened in this Twin".
//!
//! Entries shown:
//! - **Op entries** (`EntryKind::Op`) — domain ops (Modelica
//!   AddComponent / SetParameter / …). Tag + colour derived from the
//!   summary's `kind` field.
//! - **Lifecycle entries** (`EntryKind::Lifecycle`) — Opened / Saved /
//!   Closed. Useful as session boundaries in the timeline.
//! - **TextEdit entries** (`EntryKind::TextEdit`) — raw byte-range edits
//!   (code-pane commits, future text-CRDT path).
//! - **Snapshot entries** (`EntryKind::Snapshot`) — full source
//!   snapshots (file imports, save points).
//!
//! Why no per-frame cache layer (the previous design):
//! - Single-source-of-truth: panel and audit see identical data.
//! - Lock-and-clone keeps render allocation-free on the steady state
//!   (lock briefly, copy the slice, release; egui paints from the
//!   local Vec).
//! - Generation-based polling is unnecessary because the journal is
//!   append-only and entry counts are the natural change signal.

use bevy::prelude::*;
use bevy_egui::egui;
use lunco_doc_bevy::JournalResource;
use lunco_settings::SettingsSection;
use lunco_twin_journal::{EntryKind, JournalEntry, LifecycleKind};
use lunco_workbench_core::{Panel, PanelCtx, PanelId, PanelSlot};
use serde::{Deserialize, Serialize};

/// Panel id.
pub const JOURNAL_PANEL_ID: PanelId = PanelId("modelica_journal");

/// Persisted preferences for the Journal panel.
///
/// Per AGENTS.md §3 (Tunability), bounded display sizes and other
/// user-visible knobs go through `lunco-settings`. The previous
/// hard-coded `MAX_VISIBLE_ROWS = 1000` constant lived here as a
/// magic number; it's now `JournalPanelSettings::max_visible_rows`,
/// reachable from the in-app settings UI.
#[derive(Resource, Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct JournalPanelSettings {
    /// Max rows rendered at once. Larger journals still scroll;
    /// cap exists to keep render allocation-bounded on long sessions.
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

pub struct JournalPanel;

impl Panel for JournalPanel {
    fn id(&self) -> PanelId {
        JOURNAL_PANEL_ID
    }

    fn title(&self) -> String {
        "Change history".into()
    }

    fn menu_group(&self) -> lunco_workbench_core::PanelMenuGroup {
        lunco_workbench_core::PanelMenuGroup::Editor
    }

    fn default_slot(&self) -> PanelSlot {
        PanelSlot::Bottom
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        let theme = ctx
            .resource::<lunco_theme::Theme>()
            .cloned()
            .unwrap_or_else(lunco_theme::Theme::default);
        let muted = theme.tokens.text_subdued;

        let active_doc = ctx
            .resource::<lunco_workspace::WorkspaceResource>()
            .and_then(|ws| ws.active_document);

        // Tunability: the row cap comes from `lunco-settings`. Falls
        // back to the type's default if the section hasn't been
        // registered (headless tests, unit-only setups).
        let max_rows = ctx
            .resource::<JournalPanelSettings>()
            .copied()
            .unwrap_or_default()
            .max_visible_rows;

        // Snapshot the journal slice for the active doc. Brief lock,
        // bounded copy — render path holds nothing across egui calls.
        let entries: Vec<DisplayRow> = match (active_doc, ctx.resource::<JournalResource>()) {
            (Some(doc), Some(journal)) => {
                journal.with_read(|j| j.entries_for_doc(doc).map(display_row).collect::<Vec<_>>())
            }
            _ => Vec::new(),
        };
        let total = entries.len();
        let display: &[DisplayRow] = if total > max_rows {
            &entries[total - max_rows..]
        } else {
            &entries
        };

        ui.horizontal(|ui| {
            let label = match active_doc {
                Some(_) => {
                    let noun = if total == 1 { "entry" } else { "entries" };
                    if total > max_rows {
                        format!("{total} {noun} (showing last {max_rows})")
                    } else {
                        format!("{total} {noun}")
                    }
                }
                None => "(no active document)".to_string(),
            };
            ui.label(
                egui::RichText::new(label)
                    .text_style(lunco_theme::TypographyRole::Caption.text_style())
                    .color(muted),
            );
        });
        ui.separator();

        if display.is_empty() {
            let (title, guidance) = match active_doc {
                Some(_) => (
                    "No changes yet",
                    "Edits to this document are listed here as you make them.",
                ),
                None => (
                    "No document open",
                    "Open a document to see the changes made to it.",
                ),
            };
            lunco_workbench_widgets::empty_state(
                ui,
                lunco_workbench_widgets::UiIcon::Info,
                title,
                guidance,
                &[],
            );
            return;
        }

        let session_start_ms = display.first().map(|r| r.at_ms).unwrap_or(0);

        egui::ScrollArea::both()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for row in display {
                    let offset = (row.at_ms.saturating_sub(session_start_ms) as f32) / 1000.0;
                    let ts = format!("[+{offset:>6.2}s]");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(&ts)
                                .text_style(lunco_theme::TypographyRole::DenseCode.text_style())
                                .color(muted),
                        );
                        ui.label(
                            egui::RichText::new(format!("L{:>4}", row.lamport))
                                .monospace()
                                .text_style(lunco_theme::TypographyRole::DenseCode.text_style())
                                .color(muted),
                        );
                        ui.label(
                            egui::RichText::new(&row.tag)
                                .monospace()
                                .text_style(lunco_theme::TypographyRole::DenseCode.text_style())
                                .strong()
                                .color(row.color),
                        );
                        ui.label(
                            egui::RichText::new(&row.summary)
                                .monospace()
                                .text_style(lunco_theme::TypographyRole::DenseCode.text_style())
                                .color(theme.tokens.text),
                        );
                        if !row.author.is_empty() {
                            ui.label(
                                egui::RichText::new(format!("@{}", row.author))
                                    .monospace()
                                    .text_style(lunco_theme::TypographyRole::DenseCode.text_style())
                                    .color(muted),
                            );
                        }
                    });
                }
            });
    }
}

struct DisplayRow {
    at_ms: u64,
    lamport: u64,
    tag: String,
    summary: String,
    color: egui::Color32,
    author: String,
}

fn display_row(entry: &JournalEntry) -> DisplayRow {
    let (tag, summary, color) = match &entry.kind {
        EntryKind::Op { op, .. } => summarize_op(op),
        EntryKind::TextEdit {
            range, replacement, ..
        } => (
            "TEXT".to_string(),
            format!(
                "{}..{} ← {} bytes",
                range.start,
                range.end,
                replacement.len()
            ),
            egui::Color32::from_rgb(180, 180, 180),
        ),
        EntryKind::Snapshot { source, .. } => (
            "SNAP".to_string(),
            format!("source snapshot ({} bytes)", source.len()),
            egui::Color32::from_rgb(140, 140, 200),
        ),
        EntryKind::Lifecycle(kind) => match kind {
            LifecycleKind::Opened { .. } => (
                "OPEN".to_string(),
                "document opened".to_string(),
                egui::Color32::from_rgb(140, 200, 200),
            ),
            LifecycleKind::Saved => (
                "SAVE".to_string(),
                "document saved".to_string(),
                egui::Color32::from_rgb(120, 200, 130),
            ),
            LifecycleKind::Closed => (
                "CLOS".to_string(),
                "document closed".to_string(),
                egui::Color32::from_rgb(180, 130, 180),
            ),
        },
    };

    // Show author only when it differs from the default local user, to
    // keep single-user rows uncluttered.
    let author_label = if entry.author.user == "local" && entry.author.tool == "workbench" {
        String::new()
    } else if entry.author.tool.is_empty() {
        entry.author.user.clone()
    } else {
        format!("{}/{}", entry.author.user, entry.author.tool)
    };

    DisplayRow {
        at_ms: entry.at_ms,
        lamport: entry.id.lamport,
        tag,
        summary,
        color,
        author: author_label,
    }
}

/// Map an op summary (built by `crate::journal::summarize_op`) to a
/// row tag + label + color. Reads the `kind` discriminant string and
/// known field shapes; unknown kinds fall through to a generic display.
fn summarize_op(payload: &serde_json::Value) -> (String, String, egui::Color32) {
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

    let green = egui::Color32::from_rgb(120, 200, 130);
    let red = egui::Color32::from_rgb(220, 120, 120);
    let blue = egui::Color32::from_rgb(140, 180, 220);
    let orange = egui::Color32::from_rgb(220, 160, 100);
    let yellow = egui::Color32::from_rgb(220, 200, 120);
    let neutral = egui::Color32::from_rgb(180, 180, 180);

    match kind {
        "AddPrim" => {
            let parent = payload
                .get("parent_path")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            (
                "ADD".into(),
                format!("{}/{name}", parent.trim_end_matches('/')),
                green,
            )
        }
        "RemovePrim" => ("DEL".into(), path.into(), red),
        "SetAttribute" => {
            let value = payload.get("value").and_then(|v| v.as_str()).unwrap_or("");
            // Mesh arrays stay in the journal; the narrow history pane only
            // needs a bounded preview, not thousands of coordinate labels.
            let value = if let Some((end, _)) = value.char_indices().nth(96) {
                format!("{}…", &value[..end])
            } else {
                value.to_string()
            };
            ("EDIT".into(), format!("{path}.{name} = {value}"), yellow)
        }
        "SetTranslate" | "SetRotate" | "SetScale" => {
            ("MOVE".into(), format!("{kind} {path}"), neutral)
        }
        "SetConnection" | "SetRelationship" => ("LINK".into(), format!("{path}.{name}"), blue),
        "AddComponent" => ("ADD ".into(), format!("{class} added {name}"), green),
        "RemoveComponent" => ("DEL ".into(), format!("{class} removed {name}"), red),
        "AddConnection" => (
            "WIRE".into(),
            format!("{class}: {from} connected to {to}"),
            blue,
        ),
        "RemoveConnection" => (
            "UNWR".into(),
            format!("{class}: {from} disconnected from {to}"),
            orange,
        ),
        "SetPlacement" => ("MOVE".into(), format!("{class}.{name}"), neutral),
        "SetParameter" => {
            let param = payload.get("param").and_then(|v| v.as_str()).unwrap_or("");
            let value = payload.get("value").and_then(|v| v.as_str()).unwrap_or("");
            (
                "PARM".into(),
                format!("{class}.{component}.{param} = {value}"),
                yellow,
            )
        }
        "ReplaceSource" => ("TEXT".into(), "source replaced".into(), neutral),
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
            ("EDIT".into(), span, neutral)
        }
        "AddClass" => ("CLAS".into(), format!("{class}/{name}"), green),
        "RemoveClass" => {
            let qualified = payload
                .get("qualified")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            ("CLAS".into(), format!("removed {qualified}"), red)
        }
        "AddShortClass" => ("CLAS".into(), format!("{class}/{name} (short)"), green),
        "AddVariable" => ("VAR ".into(), format!("{class} added {name}"), green),
        "RemoveVariable" => ("VAR ".into(), format!("{class} removed {name}"), red),
        "AddEquation" => ("EQN ".into(), class.to_string(), blue),
        "AddPlotNode" | "RemovePlotNode" | "SetPlotNodeExtent" | "SetPlotNodeTitle" => {
            ("PLOT".into(), class.to_string(), neutral)
        }
        "AddIconGraphic" | "AddDiagramGraphic" => ("GFX ".into(), class.to_string(), neutral),
        "SetDiagramTextExtent" | "SetDiagramTextString" | "RemoveDiagramText" => {
            ("TXT ".into(), class.to_string(), neutral)
        }
        "SetExperimentAnnotation" => ("EXP ".into(), class.to_string(), neutral),
        // Fallback for unknown / new variants.
        _ => (
            "EDIT".into(),
            if path.is_empty() {
                kind.to_string()
            } else {
                format!("{kind} {path}")
            },
            neutral,
        ),
    }
}
