//! Modelica section of the Twin Browser.
//!
//! ## What it shows
//!
//! 1. Every Modelica file indexed by the active Twin.
//! 2. Open standalone workspace documents from
//!    [`crate::ui::document_context::ModelicaDocuments`].
//! 3. Installed Modelica source roots from the shared package-tree provider.
//!
//! Library and open-document class rows are keyed by their **fully-qualified
//! path** (e.g. `"AnnotatedRocketStage.RocketStage"`). Twin source rows retain
//! their indexed relative path and open that exact file through the shared
//! Modelica loader. Class clicks emit typed browser actions for the existing
//! document and drill-in machinery.
//!
//! ## Single source of truth
//!
//! This panel **does not parse**. For open-document class rows, it reads
//! [`ModelicaDocument::syntax`](lunco_modelica_document::ModelicaDocument::syntax)
//! — the lenient parse cache that the off-thread refresh in
//! [`lunco_modelica_core::engine_resource::drive_engine_sync`] keeps up to date.
//! It derives those class trees on each render. The browser sees exactly the
//! same parse the rest of the workbench sees; no panel-local cache and no
//! panel-local rumoca call. Installed classes and Twin file identities come
//! from their respective source inventories.
//!
//! Building the `ClassEntry` tree from a `SyntaxCache` is sub-
//! millisecond on typical Modelica files (just walks the AST and
//! clones short strings), so we re-derive on every render rather
//! than maintain another cache layer.

use bevy_egui::egui;
use lunco_doc::DocumentId;
use lunco_modelica_ast::ClassType;
use lunco_modelica_runtime::generated_source::GeneratedModelicaSourceEntry;
use lunco_workbench_browser::twin_browser::LoadedClassView;
use lunco_workbench_browser::{BrowserAction, BrowserCtx, BrowserQuery, BrowserSection};

// `DrilledInClassNames` reads migrated to
// `crate::sim_default::drilled_class_for_doc`.
use crate::ui::document_context::ModelicaDocuments;

/// Stable id of the Modelica section in the shared Twin Browser.
pub const MODELICA_BROWSER_SECTION_ID: &str = "lunco.modelica.classes";

/// Stable id of the generated Modelica view.
pub const GENERATED_MODELICA_BROWSER_SECTION_ID: &str = "lunco.modelica.generated";

/// One Modelica class entry rendered in the tree.
#[derive(Debug, Clone)]
struct ClassEntry {
    /// Short identifier (e.g. `"Engine"`).
    short_name: String,
    /// Fully-qualified path (e.g. `"AnnotatedRocketStage.Engine"`).
    qualified_path: String,
    /// Modelica class kind — drives the row's letter badge.
    kind: ClassType,
    /// Children — nested classes inside a package / model.
    children: Vec<ClassEntry>,
}

#[derive(Debug, Clone)]
struct TwinModelicaFileEntry {
    relative_path: std::path::PathBuf,
    document: Option<DocumentId>,
    classes: Vec<ClassEntry>,
    is_parsing: bool,
    has_parse_errors: bool,
    is_dirty: bool,
}

/// The Modelica Twin-Browser section. Stateless — every render
/// derives the class tree from
/// [`ModelicaDocument::syntax`](lunco_modelica_document::ModelicaDocument::syntax),
/// which is kept up to date off-thread by [`lunco_modelica_core::engine_resource::drive_engine_sync`].
#[derive(Default)]
pub struct ModelicaSection;

impl BrowserSection for ModelicaSection {
    fn id(&self) -> &str {
        MODELICA_BROWSER_SECTION_ID
    }

    fn title(&self) -> &str {
        "Modelica"
    }

    fn search_hint(&self) -> &'static str {
        "Search Modelica files, library packages, and loaded classes…"
    }

    fn order(&self) -> u32 {
        100
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut BrowserCtx<'_, '_>) {
        let query = ctx.resource::<BrowserQuery>().cloned().unwrap_or_default();
        // OMEdit-style source browser — installed source roots, active-Twin
        // files, and standalone workspace documents. Each comes from its
        // owning source-of-truth resource:
        //   * libraries come from `PackageTreeCache::roots` (the
        //     same tree the Package Browser panel renders);
        //   * Twin files come from `Twin::files()`;
        //   * open documents come from `ModelicaDocuments`, excluding files
        //     already represented by the active Twin inventory.

        // ── System library roots ─────────────────────────────────
        // Pull `(id, name)` pairs first so we can re-borrow `world`
        // mutably inside `render_root_subtree` without overlapping
        // an immutable cache borrow.
        let library_rows: Vec<(String, String)> = ctx
            .resource::<crate::package_tree::PackageTreeCache>()
            .map(|cache| {
                cache
                    .roots
                    .iter()
                    .filter_map(|root| match root {
                        lunco_modelica_index::package_tree::types::PackageNode::Category {
                            id,
                            name,
                            ..
                        } => Some((id.clone(), name.clone())),
                        _ => None,
                    })
                    .filter(|(id, name)| {
                        !query.is_active()
                            || query.matches(name)
                            || crate::ui::panels::package_browser::root_matches(cache, id, &query)
                    })
                    .collect()
            })
            .unwrap_or_default();

        let active_twin = ctx
            .resource::<lunco_workspace::WorkspaceResource>()
            .and_then(|workspace| {
                workspace
                    .active_twin
                    .and_then(|id| workspace.twin(id))
                    .map(|twin| {
                        let files = twin
                            .files()
                            .iter()
                            .filter(|file| {
                                matches!(
                                    &file.kind,
                                    lunco_twin::FileKind::Document(kind)
                                        if kind.as_str() == "modelica"
                                )
                            })
                            .map(|file| file.relative_path.clone())
                            .collect::<Vec<_>>();
                        (twin.display_name(), twin.root.clone(), files)
                    })
            });
        let twin_model_rows: Vec<TwinModelicaFileEntry> = active_twin
            .as_ref()
            .map(|(_, twin_root, files)| {
                files
                    .iter()
                    .filter_map(|relative_path| {
                        let absolute_path = twin_root.join(relative_path);
                        let loaded = ctx.resource::<ModelicaDocuments>().and_then(|registry| {
                            registry.iter().find_map(|(doc_id, host)| {
                                (host.document().origin().canonical_path()
                                    == Some(absolute_path.as_path()))
                                .then(|| {
                                    let document = host.document();
                                    let (classes, has_parse_errors) =
                                        classes_from_index(document.index());
                                    let is_parsing = document.ast_is_stale();
                                    (
                                        doc_id,
                                        classes,
                                        is_parsing,
                                        has_parse_errors && !is_parsing,
                                        document.is_dirty(),
                                    )
                                })
                            })
                        });
                        let (document, classes, is_parsing, has_parse_errors, is_dirty) = loaded
                            .map(|(doc, classes, parsing, errors, dirty)| {
                                (Some(doc), classes, parsing, errors, dirty)
                            })
                            .unwrap_or_else(|| (None, Vec::new(), false, false, false));
                        let class_matches = classes
                            .iter()
                            .any(|class| !query.is_active() || class_tree_matches(class, &query));
                        (!query.is_active()
                            || query.matches(&relative_path.to_string_lossy())
                            || class_matches
                            || (has_parse_errors && query.matches("parse error")))
                        .then_some(TwinModelicaFileEntry {
                            relative_path: relative_path.clone(),
                            document,
                            classes,
                            is_parsing,
                            has_parse_errors,
                            is_dirty,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        if !twin_model_rows.is_empty()
            && let Some((twin_name, twin_root, files)) = active_twin.as_ref()
        {
            let count = files.len();
            let header =
                egui::CollapsingHeader::new(format!("{twin_name} Modelica files ({count})"))
                    .id_salt(("twin.modelica.files", twin_root))
                    .default_open(true)
                    .open(query.is_active().then_some(true));
            header.show(ui, |ui| {
                let active_doc = ctx
                    .resource::<lunco_workspace::WorkspaceResource>()
                    .and_then(|workspace| workspace.active_document);
                let active_qualified = active_doc
                    .and_then(|doc| crate::ui::context::drilled_class_for_browser_doc(ctx, doc));
                let theme = ctx
                    .resource::<lunco_theme::Theme>()
                    .cloned()
                    .unwrap_or_else(lunco_theme::Theme::default);
                let rows: Vec<&TwinModelicaFileEntry> = twin_model_rows.iter().collect();
                render_twin_folder(
                    ui,
                    ctx,
                    &rows,
                    0,
                    twin_root,
                    active_doc,
                    active_qualified.as_deref(),
                    &theme,
                    twin_name,
                );
            });
        }

        if !library_rows.is_empty() {
            ui.separator();
            ui.label(egui::RichText::new("Modelica libraries · read-only").weak());
        }
        for (root_id, root_name) in &library_rows {
            // All libraries start collapsed; user expands the ones
            // they care about. Keeps the browser scannable on startup.
            let id = ui.make_persistent_id(("twin.modelica.library", root_id));
            lunco_workbench_widgets::tree::branch(
                ui,
                id,
                false,
                query.is_active().then_some(true),
                |ui| {
                    let width = ui.available_width();
                    lunco_workbench_widgets::tree::label(
                        ui,
                        root_name.as_str(),
                        width,
                        egui::Sense::click(),
                    )
                    .on_hover_text("Read-only Modelica source library")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                },
                |ui| {
                    crate::ui::panels::package_browser::render_root_subtree(ui, ctx, root_id);
                },
            );
        }

        // ── Writable / untitled workspace documents ──────────────
        // For Untitled docs prefer the first non-package class name
        // over the origin slug (`Untitled-1`) — the class name is
        // the identity the user sees in the canvas / tab title, so
        // showing a different label in the browser is just confusing.
        // Falls back to the origin slug while no class exists yet
        // (mid-parse, empty draft).
        let workspace = ctx.resource::<lunco_workspace::WorkspaceResource>();
        let workspace_docs: Vec<(DocumentId, String)> = ctx
            .resource::<ModelicaDocuments>()
            .map(|registry| {
                registry
                    .iter()
                    .filter_map(|(doc_id, host)| {
                        if workspace.is_some_and(|ws| {
                            ws.document(doc_id)
                                .is_some_and(|entry| !ws.document_is_in_active_scope(entry))
                        }) {
                            return None;
                        }
                        let document = host.document();
                        let origin = document.origin();
                        if !(origin.is_writable() || origin.is_untitled()) {
                            return None;
                        }
                        if origin.canonical_path().is_some_and(|path| {
                            active_twin
                                .as_ref()
                                .is_some_and(|(_, root, _)| path.starts_with(root))
                        }) {
                            return None;
                        }
                        // Doc-row label reflects the *container* (origin
                        // slug for Untitled drafts, filename for on-disk
                        // docs). The inner class name is rendered as the
                        // M-badge child row, so the two stay decoupled —
                        // renaming the doc row doesn't rewrite source.
                        let label: String = origin.display_name();
                        if query.is_active()
                            && !query.matches(&label)
                            && !classes_from_index(document.index())
                                .0
                                .iter()
                                .any(|class| class_tree_matches(class, &query))
                        {
                            return None;
                        }
                        Some((doc_id, label))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let has_matching_library_item = ctx
            .resource::<crate::package_tree::PackageTreeCache>()
            .is_some_and(|cache| {
                cache.roots.iter().any(|root| match root {
                    lunco_modelica_index::package_tree::types::PackageNode::Category {
                        id, ..
                    } => crate::ui::panels::package_browser::root_matches(cache, id, &query),
                    lunco_modelica_index::package_tree::types::PackageNode::Model {
                        name, ..
                    } => query.matches(name),
                })
            });

        let has_matching_workspace_doc = !workspace_docs.is_empty();
        let has_matching_twin_file = !twin_model_rows.is_empty();
        let has_matching_library_item = if query.is_active() {
            has_matching_library_item
        } else {
            !library_rows.is_empty()
        };
        if !has_matching_library_item && !has_matching_workspace_doc && !has_matching_twin_file {
            ui.label(
                egui::RichText::new(if query.is_active() {
                    "No Modelica items match the filter."
                } else {
                    "No Modelica classes loaded."
                })
                .weak()
                .italics(),
            );
        }

        for (doc_id, doc_name) in workspace_docs {
            render_workspace_doc_row(ui, ctx, doc_id, &doc_name);
        }
    }
}

/// Current scene's generated documents, separate from authored sources and libraries.
#[derive(Default)]
pub struct GeneratedModelicaSection;

impl BrowserSection for GeneratedModelicaSection {
    fn id(&self) -> &str {
        GENERATED_MODELICA_BROWSER_SECTION_ID
    }

    fn title(&self) -> &str {
        "Generated Modelica"
    }

    fn search_hint(&self) -> &'static str {
        "Search generated models…"
    }

    fn order(&self) -> u32 {
        101
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut BrowserCtx<'_, '_>) {
        let query = ctx.resource::<BrowserQuery>().cloned().unwrap_or_default();
        let active_doc = ctx
            .resource::<lunco_workspace::WorkspaceResource>()
            .and_then(|workspace| workspace.active_document);
        let theme = ctx
            .resource::<lunco_theme::Theme>()
            .cloned()
            .unwrap_or_else(lunco_theme::Theme::default);
        let Some(sources) =
            ctx.resource::<lunco_modelica_runtime::generated_source::GeneratedModelicaSources>()
        else {
            ui.weak("No generated Modelica networks in the current scene.");
            return;
        };
        if sources.entries.is_empty() {
            ui.weak("No generated Modelica networks in the current scene.");
            return;
        }
        let groups: Vec<_> = generated_model_groups(&sources.entries)
            .into_iter()
            .filter_map(|(group_path, entries)| {
                let is_group = entries.len() > 1;
                let matching: Vec<_> = entries
                    .into_iter()
                    .filter(|entry| generated_entry_matches(entry, &query))
                    .collect();
                (!matching.is_empty()).then_some((group_path, is_group, matching))
            })
            .collect();
        let matching_count = groups
            .iter()
            .map(|(_, _, entries)| entries.len())
            .sum::<usize>();
        if matching_count == 0 {
            ui.weak("No generated Modelica models match the filter.");
            return;
        }
        ui.horizontal(|ui| {
            let total = sources.entries.len();
            let count = if query.is_active() {
                format!("{matching_count} of {total} models")
            } else {
                format!("{total} generated model{}", plural_suffix(total))
            };
            ui.strong(count);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak("Read-only");
            });
        });
        ui.label(
            egui::RichText::new("Select a model for its diagram, or Source for code.")
                .weak()
                .text_style(lunco_theme::TypographyRole::Caption.text_style()),
        );
        ui.separator();
        let mut actions = Vec::new();
        for (group_path, is_group, matching) in groups {
            let mut paint_rows = |ui: &mut egui::Ui| {
                for entry in &matching {
                    let label = generated_row_label(&group_path, &entry.network_root, is_group);
                    if let Some(action) =
                        render_generated_network_row(ui, active_doc, &theme, entry, &label)
                    {
                        actions.push(action);
                    }
                }
            };
            if is_group {
                let label = format!(
                    "{} ({})",
                    generated_owner_label(&group_path),
                    matching.len()
                );
                lunco_workbench_widgets::tree::branch(
                    ui,
                    ui.make_persistent_id(("generated-group", &group_path)),
                    true,
                    query.is_active().then_some(true),
                    |ui| {
                        lunco_workbench_widgets::tree::label(
                            ui,
                            egui::RichText::new(label).strong(),
                            ui.available_width(),
                            egui::Sense::click(),
                        )
                        .on_hover_text(&group_path)
                        .clicked()
                    },
                    paint_rows,
                );
            } else {
                paint_rows(ui);
            }
        }
        for action in actions {
            ctx.actions.push(action);
        }
    }
}

/// Group by the first composed owner path beneath a shared outer scene root.
/// Derive the grouping from the complete inventory, not the active search, so
/// filtering never changes model identities or their group membership.
fn generated_model_groups(
    entries: &[GeneratedModelicaSourceEntry],
) -> std::collections::BTreeMap<String, Vec<&GeneratedModelicaSourceEntry>> {
    let outer_root = entries.first().and_then(|entry| {
        entry
            .network_root
            .trim_matches('/')
            .split('/')
            .next()
            .filter(|root| !root.is_empty())
    });
    let shared_outer = outer_root.filter(|outer| {
        entries.iter().all(|entry| {
            let mut parts = entry.network_root.trim_matches('/').split('/');
            parts.next() == Some(*outer) && parts.next().is_some_and(|part| !part.is_empty())
        })
    });
    let mut groups: std::collections::BTreeMap<String, Vec<&GeneratedModelicaSourceEntry>> =
        Default::default();
    for entry in entries {
        let mut parts = entry.network_root.trim_matches('/').split('/');
        let first = parts.next().unwrap_or_default();
        let group = if shared_outer.is_some() {
            format!("/{first}/{}", parts.next().unwrap_or_default())
        } else if first.is_empty() {
            "/".to_string()
        } else {
            format!("/{first}")
        };
        groups.entry(group).or_default().push(entry);
    }
    for entries in groups.values_mut() {
        entries.sort_by(|a, b| (&a.network_root, &a.uri).cmp(&(&b.network_root, &b.uri)));
    }
    groups
}

fn generated_owner_label(path: &str) -> String {
    if path == "/" {
        "Scene root".to_string()
    } else {
        lunco_core::humanize_identifier(crate::ui::generated_source::path_leaf(path))
    }
}

fn generated_row_label(group: &str, path: &str, grouped: bool) -> String {
    let name = if grouped {
        let relative = path.strip_prefix(group).unwrap_or(path).trim_matches('/');
        if relative.is_empty() {
            return format!("{} (root model)", generated_owner_label(group));
        }
        relative
    } else {
        // Preserve the relative owner path for solitary deeper networks.
        let first = group.rsplit('/').next().unwrap_or_default();
        let suffix = path.strip_prefix(group).unwrap_or(path).trim_matches('/');
        if suffix.is_empty() {
            first
        } else {
            return std::iter::once(first)
                .chain(suffix.split('/'))
                .map(lunco_core::humanize_identifier)
                .collect::<Vec<_>>()
                .join(" / ");
        }
    };
    if name.is_empty() {
        "Root model".to_string()
    } else {
        name.split('/')
            .map(lunco_core::humanize_identifier)
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

/// The Twin's model files as the folders they live in: folders first, then files.
/// `depth` is how many leading path components the rows already share.
#[allow(clippy::too_many_arguments)]
fn render_twin_folder(
    ui: &mut egui::Ui,
    ctx: &mut BrowserCtx<'_, '_>,
    rows: &[&TwinModelicaFileEntry],
    depth: usize,
    twin_root: &std::path::Path,
    active_doc: Option<DocumentId>,
    active_qualified: Option<&str>,
    theme: &lunco_theme::Theme,
    twin_name: &str,
) {
    let mut folders =
        std::collections::BTreeMap::<std::ffi::OsString, Vec<&TwinModelicaFileEntry>>::new();
    let mut files = Vec::new();
    for &entry in rows {
        let mut rest = entry.relative_path.components().skip(depth);
        match (rest.next(), rest.next()) {
            (Some(folder), Some(_)) => folders
                .entry(folder.as_os_str().to_owned())
                .or_default()
                .push(entry),
            _ => files.push(entry),
        }
    }
    let searching = ctx
        .resource::<BrowserQuery>()
        .is_some_and(BrowserQuery::is_active);
    for (name, inside) in folders {
        let prefix: std::path::PathBuf = inside[0]
            .relative_path
            .components()
            .take(depth + 1)
            .collect();
        egui::CollapsingHeader::new(format!("{} ({})", name.to_string_lossy(), inside.len()))
            .id_salt(("twin.modelica.folder", twin_root, prefix))
            .default_open(true)
            .open(searching.then_some(true))
            .show(ui, |ui| {
                render_twin_folder(
                    ui,
                    ctx,
                    &inside,
                    depth + 1,
                    twin_root,
                    active_doc,
                    active_qualified,
                    theme,
                    twin_name,
                );
            });
    }
    for entry in files {
        let absolute_path = twin_root.join(&entry.relative_path);
        render_twin_modelica_file(
            ui,
            ctx,
            entry,
            &absolute_path,
            active_doc,
            active_qualified,
            theme,
            twin_name,
        );
    }
}

fn render_twin_modelica_file(
    ui: &mut egui::Ui,
    ctx: &mut BrowserCtx<'_, '_>,
    entry: &TwinModelicaFileEntry,
    absolute_path: &std::path::Path,
    active_doc: Option<DocumentId>,
    active_qualified: Option<&str>,
    theme: &lunco_theme::Theme,
    twin_name: &str,
) {
    let id = ui.make_persistent_id(("twin.modelica.file", absolute_path));
    let path_label = entry.relative_path.to_string_lossy().into_owned();
    let file_label = entry.relative_path.file_name().map_or_else(
        || path_label.clone(),
        |name| name.to_string_lossy().into_owned(),
    );
    let mut open_file = false;
    let mut show_diagnostics = false;
    lunco_workbench_widgets::tree::branch(
        ui,
        id,
        false,
        ctx.resource::<BrowserQuery>()
            .is_some_and(BrowserQuery::is_active)
            .then_some(true),
        |ui| {
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if entry.is_parsing {
                        ui.label(egui::RichText::new("Parsing…").weak())
                            .on_hover_text("The source parser is updating this document.");
                    } else if entry.has_parse_errors {
                        show_diagnostics = ui
                            .button(
                                egui::RichText::new("Parse error")
                                    .color(ui.visuals().error_fg_color),
                            )
                            .on_hover_text("Open this source and its Modelica Diagnostics.")
                            .clicked();
                        open_file |= show_diagnostics;
                    } else if entry.document.is_some() {
                        let status = if entry.is_dirty {
                            "Modified · parsed"
                        } else {
                            "Open · parsed"
                        };
                        ui.label(egui::RichText::new(status).weak()).on_hover_text(
                            "Parsed source status only; this does not indicate that a scene participant is running.",
                        );
                    }
                    let width = ui.available_width();
                    let response = lunco_workbench_widgets::tree::label(
                        ui,
                        file_label.as_str(),
                        width,
                        egui::Sense::click(),
                    )
                    .on_hover_text(format!(
                        "Open Modelica source from {twin_name}: {path_label}"
                    ));
                    open_file |= response.clicked();
                },
            );
            open_file
        },
        |ui| {
            if let Some(doc_id) = entry.document {
                let classes: Vec<ClassEntry> = entry
                    .classes
                    .iter()
                    .filter_map(|class| {
                        if let Some(query) = ctx.resource::<BrowserQuery>()
                            && query.is_active()
                        {
                            filter_class_tree(class, query)
                        } else {
                            Some(class.clone())
                        }
                    })
                    .collect();
                if classes.is_empty() {
                    ui.label(
                        egui::RichText::new(if entry.has_parse_errors {
                            "No classes could be recovered from this source."
                        } else {
                            "No Modelica classes in this file."
                        })
                        .weak()
                        .italics(),
                    );
                } else {
                    for class in &classes {
                        render_class_row(
                            ui,
                            class,
                            doc_id,
                            active_doc,
                            active_qualified,
                            theme,
                            ctx,
                        );
                    }
                }
            } else {
                ui.label(
                    egui::RichText::new("Open the file to show its parsed classes.")
                        .weak()
                        .italics(),
                );
            }
        },
    );
    if open_file {
        ctx.actions.push(BrowserAction::OpenFile {
            relative_path: absolute_path.to_path_buf(),
        });
    }
    if show_diagnostics {
        ctx.trigger(lunco_workbench_core::commands::FocusPanel {
            id: crate::ui::panels::diagnostics::DIAGNOSTICS_PANEL_ID
                .as_str()
                .to_owned(),
        });
    }
}

/// Render one generated document as a useful model entry instead of exposing
/// its compiler URI as the primary label. The row keeps the source URI in a
/// tooltip for diagnostics while the visible metadata explains the topology
/// the user will find after opening it.
fn render_generated_network_row(
    ui: &mut egui::Ui,
    active_doc: Option<DocumentId>,
    theme: &lunco_theme::Theme,
    entry: &GeneratedModelicaSourceEntry,
    label: &str,
) -> Option<BrowserAction> {
    let open_class = generated_network_open_class(entry);
    let is_open = active_doc == Some(entry.document);
    let can_open = !entry.document.is_unassigned() && !entry.source.is_empty();
    let open_hint = format!(
        "Open diagram\nUSD: {}\nClass: {}",
        entry.network_root, open_class
    );
    let mut action = None;
    let id = ui.make_persistent_id(("generated-model", &entry.uri));
    lunco_workbench_widgets::tree::branch(
        ui,
        id,
        false,
        None,
        |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(can_open, egui::Button::new("Source"))
                    .on_hover_text(format!("Open read-only generated file: {}", entry.uri))
                    .on_disabled_hover_text("This generated model has no source document yet")
                    .clicked()
                {
                    action = Some(BrowserAction::OpenLoadedClass {
                        doc_id: entry.document.raw(),
                        qualified_path: entry.model_name.clone(),
                        view: Some(LoadedClassView::Text),
                    });
                }
                let width = ui.available_width();
                if ui
                    .add_enabled_ui(can_open, |ui| {
                        lunco_workbench_widgets::tree::selectable_label(ui, is_open, label, width)
                            .on_hover_text(&open_hint)
                    })
                    .inner
                    .clicked()
                {
                    action = Some(BrowserAction::OpenLoadedClass {
                        doc_id: entry.document.raw(),
                        qualified_path: open_class.clone(),
                        view: Some(LoadedClassView::Diagram),
                    });
                }
            });
            // Only the disclosure toggles details; the label opens the diagram.
            false
        },
        |ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{} unit{} · {} components · {} in / {} out",
                    entry.units.len(),
                    plural_suffix(entry.units.len()),
                    entry.component_paths.len(),
                    entry.boundary_inputs.len(),
                    entry.boundary_outputs.len()
                ))
                .weak(),
            );
            if let Some(error) = &entry.projection_error {
                ui.colored_label(theme.tokens.error, error);
            }
            ui.label("USD network");
            ui.weak(&entry.network_root);
            ui.label("Generated file");
            ui.weak(&entry.uri);
            ui.label("Modelica class");
            ui.weak(&entry.model_name);
            for (name, values) in [
                ("Inputs", &entry.boundary_inputs),
                ("Outputs", &entry.boundary_outputs),
                ("Source roots", &entry.source_roots),
            ] {
                if !values.is_empty() {
                    ui.collapsing(format!("{name} ({})", values.len()), |ui| {
                        for value in values {
                            ui.label(value);
                        }
                    });
                }
            }
            if entry.units.is_empty() && !entry.component_paths.is_empty() {
                ui.collapsing(
                    format!("Components ({})", entry.component_paths.len()),
                    |ui| {
                        for path in &entry.component_paths {
                            ui.label(crate::ui::generated_source::path_leaf(path))
                                .on_hover_text(path);
                        }
                    },
                );
            }
            for unit in &entry.units {
                let unit_label = crate::ui::generated_source::unit_display_name(unit);
                ui.collapsing(
                    format!("{} · {} member(s)", unit_label, unit.members.len()),
                    |ui| {
                        ui.label(
                            egui::RichText::new(format!("Modelica class: {}", unit.name))
                                .small()
                                .color(theme.schematic.text_muted),
                        );
                        for member in &unit.members {
                            if let Some((_, asset, class)) =
                                entry.members.iter().find(|(path, _, _)| path == member)
                            {
                                ui.label(crate::ui::generated_source::member_display_name(
                                    member, class,
                                ))
                                .on_hover_text(format!("USD: {member}\nSource asset: {asset}"));
                            } else {
                                ui.label(crate::ui::generated_source::path_leaf(member))
                                    .on_hover_text(member);
                            }
                        }
                    },
                );
            }
            if !entry.member_output_aliases.is_empty() {
                ui.collapsing(
                    format!("Promoted telemetry ({})", entry.member_output_aliases.len()),
                    |ui| {
                        ui.label(
                            egui::RichText::new("Operator-facing member values")
                                .small()
                                .color(theme.schematic.text_muted),
                        );
                        for (member, output, alias) in &entry.member_output_aliases {
                            ui.label(crate::ui::generated_source::member_output_display_name(
                                member, output,
                            ))
                            .on_hover_text(format!(
                                "Generated alias: {alias}\nUSD: {member}.outputs:{output}"
                            ));
                        }
                    },
                );
            }
        },
    );
    if let Some(error) = &entry.projection_error {
        ui.colored_label(theme.tokens.error, "Projection failed")
            .on_hover_text(error);
    } else if !can_open {
        ui.colored_label(theme.tokens.warning, "Generating source…");
    }
    action
}

/// Select the useful first view for a generated network.
///
/// The synthesized root is still the authoritative Modelica wrapper and is
/// intentionally kept in the document. A single-unit network, however, has
/// no useful topology at the wrapper level: its diagram is one legitimate
/// unit instance. Opening the unit class here lets the normal Modelica canvas
/// show the actual composed members while preserving the root for source,
/// interface, and multi-unit navigation.
fn generated_network_open_class(
    entry: &lunco_modelica_runtime::generated_source::GeneratedModelicaSourceEntry,
) -> String {
    if entry.units.len() == 1 {
        entry.units[0].name.clone()
    } else {
        entry.model_name.clone()
    }
}

fn plural_suffix(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn class_tree_matches(class: &ClassEntry, query: &BrowserQuery) -> bool {
    query.matches(&class.short_name)
        || query.matches(&class.qualified_path)
        || class
            .children
            .iter()
            .any(|child| class_tree_matches(child, query))
}

fn filter_class_tree(class: &ClassEntry, query: &BrowserQuery) -> Option<ClassEntry> {
    let row_matches = query.matches(&class.short_name) || query.matches(&class.qualified_path);
    let children: Vec<ClassEntry> = if row_matches {
        class.children.clone()
    } else {
        class
            .children
            .iter()
            .filter_map(|child| filter_class_tree(child, query))
            .collect()
    };
    (row_matches || !children.is_empty()).then(|| ClassEntry {
        short_name: class.short_name.clone(),
        qualified_path: class.qualified_path.clone(),
        kind: class.kind.clone(),
        children,
    })
}

fn generated_entry_matches(
    entry: &lunco_modelica_runtime::generated_source::GeneratedModelicaSourceEntry,
    query: &BrowserQuery,
) -> bool {
    if !query.is_active() {
        return true;
    }
    query.matches(&entry.network_root)
        || query.matches(&entry.model_name)
        || query.matches(&entry.uri)
        || query.matches(&lunco_core::humanize_identifier(&entry.network_root))
        || query.matches(&crate::ui::generated_source::network_display_name(
            &entry.network_root,
        ))
        || entry.component_paths.iter().any(|path| query.matches(path))
        || entry.members.iter().any(|(path, asset, class)| {
            query.matches(path) || query.matches(asset) || query.matches(class)
        })
        || entry
            .member_output_aliases
            .iter()
            .any(|(member, output, alias)| {
                query.matches(member) || query.matches(output) || query.matches(alias)
            })
}

/// Inline-rename state for Twin Browser doc rows. `Some((doc, draft))`
/// → the row for `doc` renders a `TextEdit` instead of a tree label;
/// `None` → all rows show their normal shared tree branch. Committed
/// on Enter or focus-loss, cancelled on Escape.
#[derive(bevy::prelude::Resource, Default, Debug)]
pub struct DocRenameState {
    pub editing: Option<(DocumentId, String)>,
    /// Set to `true` for one frame after a rename starts so the
    /// `TextEdit` can grab focus on the first paint; cleared once
    /// focus is delivered. Without this latch, calling
    /// `request_focus()` every frame would re-steal focus the moment
    /// the user clicks elsewhere, making it impossible to cancel or
    /// commit by clicking away.
    pub needs_focus: bool,
}

/// Renders one writable / Untitled workspace doc row. The shared tree branch
/// owns expansion; double-clicking its label
/// switches to an inline `TextEdit` whose commit dispatches
/// `RenameModelicaClass` on the doc's default class (and that
/// command also updates Untitled origins, so the row label flips
/// alongside the class rename).
fn render_workspace_doc_row(
    ui: &mut egui::Ui,
    ctx: &mut BrowserCtx<'_, '_>,
    doc_id: DocumentId,
    doc_name: &str,
) {
    let editing = ctx
        .resource::<DocRenameState>()
        .and_then(|s| s.editing.clone())
        .filter(|(d, _)| *d == doc_id);

    let mut start_rename: Option<String> = None;
    let mut commit_rename: Option<String> = None;
    let mut cancel_rename = false;
    let mut close_doc = false;
    let update_draft: Option<String> = None;

    if let Some((_, draft)) = editing {
        // Inline edit mode — replaces the tree label
        // with a TextEdit so the doc's child class tree disappears
        // for the moment (consistent with VS Code rename UX in the
        // file explorer).
        let mut buf = draft;
        ui.horizontal(|ui| {
            ui.label("Draft");
            let resp = ui.add(
                lunco_workbench_widgets::text_editor::singleline(&mut buf).desired_width(180.0),
            );
            // One-shot focus grab: only on the first frame after the
            // rename began. Calling `request_focus()` every frame
            // re-steals focus and prevents click-away from working.
            if ctx
                .resource::<DocRenameState>()
                .map(|s| s.needs_focus)
                .unwrap_or(false)
            {
                resp.request_focus();
                let _ = ctx.resource_scope::<DocRenameState, _>(|_, state| {
                    state.needs_focus = false;
                });
            }
            let enter = resp.lost_focus() && resp.ctx.input(|i| i.key_pressed(egui::Key::Enter));
            let escape = resp.ctx.input(|i| i.key_pressed(egui::Key::Escape));
            if enter || (resp.lost_focus() && !escape) {
                let trimmed = buf.trim().to_string();
                if trimmed.is_empty() {
                    cancel_rename = true;
                } else {
                    commit_rename = Some(trimmed);
                }
            } else if escape {
                cancel_rename = true;
            }
        });
    } else {
        // The shared tree branch gives the label its own Response, so
        // double-click rename and ordinary expand/collapse remain separate
        // domain actions.
        let id = ui.make_persistent_id(("twin.modelica.workspace_doc", doc_id.raw()));
        // Icon prefix: 📝 untitled draft, 📄 saved on disk. Read
        // the origin once before the header so we don't re-borrow
        // the registry inside the closure.
        let icon: &'static str = ctx
            .resource::<ModelicaDocuments>()
            .and_then(|r| r.host(doc_id))
            .map(|h| {
                if h.document().origin().is_untitled() {
                    "Draft"
                } else {
                    "File"
                }
            })
            .unwrap_or("File");
        lunco_workbench_widgets::tree::branch(
            ui,
            id,
            true,
            None,
            |ui| {
                let width = ui.available_width();
                let resp = lunco_workbench_widgets::tree::label(
                    ui,
                    format!("{icon}  {doc_name}"),
                    width,
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(
                    "Click to expand/collapse. \
                         Double-click (or F2 while focused) to rename. \
                         Untitled drafts → renames the top-level class. \
                         Saved files → renames the file on disk.",
                );
                if resp.double_clicked() {
                    start_rename = Some(doc_name.to_string());
                }
                // F2 while the label has keyboard focus also starts a
                // rename — mirrors the VS Code / OMEdit shortcut.
                if resp.has_focus() && resp.ctx.input(|i| i.key_pressed(egui::Key::F2)) {
                    start_rename = Some(doc_name.to_string());
                }
                resp.context_menu(|ui| {
                    if lunco_workbench_widgets::icon_text_button(
                        ui,
                        lunco_workbench_widgets::UiIcon::Edit,
                        "Rename",
                        "Rename this document",
                    )
                    .clicked()
                    {
                        start_rename = Some(doc_name.to_string());
                        ui.close();
                    }
                    if lunco_workbench_widgets::icon_button(
                        ui,
                        lunco_workbench_widgets::UiIcon::Close,
                        "Close",
                    )
                    .clicked()
                    {
                        close_doc = true;
                        ui.close();
                    }
                });
                // Single click on the label folds/unfolds the row;
                // double-click is reserved for rename.
                resp.clicked() && !resp.double_clicked()
            },
            |ui| render_workspace_doc(ui, ctx, doc_id),
        );
    }

    // Close the document — drops its tabs and (for an autosaved
    // wasm draft) its localStorage entry. Dispatched after the egui
    // closures release their borrow on `ctx`.
    if close_doc {
        ctx.actions.push(BrowserAction::CloseDoc { doc: doc_id });
    }

    // State transitions, priority: commit > cancel > start > update.
    if let Some(new_name) = commit_rename {
        // The doc-row rename is a *container* rename, not a class
        // rename. Untitled draft → update `DocumentOrigin::Untitled`
        // only; File-backed → rename the file on disk via
        // `RenameTwinEntry`. Source is not rewritten and no reparse
        // is triggered — the Modelica class inside keeps its name.
        // Users who want to rename the class itself click the inner
        // M-badge row, which still goes through `RenameModelicaClass`.
        enum RenameTarget {
            File {
                twin_root: String,
                relative_path: String,
            },
            UntitledOrigin,
            None,
        }
        let target = {
            let origin = ctx
                .resource::<ModelicaDocuments>()
                .and_then(|r| r.host(doc_id))
                .map(|h| h.document().origin().clone());
            match origin {
                Some(lunco_doc::DocumentOrigin::File {
                    path,
                    writable: true,
                }) => {
                    let twin_root = ctx
                        .resource::<lunco_workspace::WorkspaceResource>()
                        .and_then(|ws| {
                            ws.active_twin
                                .and_then(|id| ws.twin(id))
                                .map(|t| t.root.clone())
                        });
                    if let Some(root) = twin_root {
                        if let Ok(rel) = path.strip_prefix(&root) {
                            RenameTarget::File {
                                twin_root: root.to_string_lossy().into_owned(),
                                relative_path: rel.to_string_lossy().into_owned(),
                            }
                        } else {
                            RenameTarget::None
                        }
                    } else {
                        RenameTarget::None
                    }
                }
                Some(lunco_doc::DocumentOrigin::Untitled { .. }) => RenameTarget::UntitledOrigin,
                _ => RenameTarget::None,
            }
        };
        match target {
            RenameTarget::File {
                twin_root,
                relative_path,
            } => {
                let new_file_name = {
                    use std::path::Path;
                    let typed = Path::new(&new_name);
                    if typed.extension().is_some() {
                        new_name.clone()
                    } else if let Some(ext) = Path::new(&relative_path)
                        .extension()
                        .and_then(|s| s.to_str())
                    {
                        format!("{new_name}.{ext}")
                    } else {
                        new_name.clone()
                    }
                };
                ctx.trigger(lunco_workspace::rename::RenameTwinEntry {
                    twin_root,
                    relative_path,
                    new_name: new_file_name,
                });
            }
            RenameTarget::UntitledOrigin => {
                if !new_name.is_empty() {
                    let _ = ctx.resource_scope::<ModelicaDocuments, _>(|_, registry| {
                        if let Some(host) = registry.host_mut(doc_id) {
                            host.document_mut()
                                .set_origin(lunco_doc::DocumentOrigin::untitled(new_name));
                        }
                    });
                }
            }
            RenameTarget::None => {}
        }
        let _ = ctx.resource_scope::<DocRenameState, _>(|_, state| {
            state.editing = None;
        });
    } else if cancel_rename {
        let _ = ctx.resource_scope::<DocRenameState, _>(|_, state| {
            state.editing = None;
        });
    } else if let Some(initial) = start_rename {
        let _ = ctx.resource_scope::<DocRenameState, _>(|_, state| {
            state.editing = Some((doc_id, initial));
            state.needs_focus = true;
        });
    } else if let Some(draft) = update_draft {
        let _ = ctx.resource_scope::<DocRenameState, _>(|_, state| {
            state.editing = Some((doc_id, draft));
        });
    }
}

/// Render the class tree of one writable / Untitled workspace
/// document. Called by the Modelica browser section —
/// the outer tree branch carrying this doc's name has
/// already been drawn; we just paint the children inline.
///
/// Source-of-truth read of [`crate::ui::document_context::ModelicaDocuments`] via the doc's
/// [`lunco_modelica_index::index::ModelicaIndex`]. Stateless; the registry's
/// off-thread refresh + per-op optimistic patches keep the Index current.
pub(crate) fn render_workspace_doc(
    ui: &mut egui::Ui,
    ctx: &mut BrowserCtx<'_, '_>,
    doc_id: DocumentId,
) {
    let (classes, has_parse_errors) = match ctx
        .resource::<ModelicaDocuments>()
        .and_then(|reg| reg.host(doc_id))
        .map(|host| classes_from_index(host.document().index()))
    {
        Some(t) => t,
        None => {
            ui.label(
                egui::RichText::new("(document not in registry)")
                    .weak()
                    .italics(),
            );
            return;
        }
    };

    let theme = ctx
        .resource::<lunco_theme::Theme>()
        .cloned()
        .unwrap_or_else(lunco_theme::Theme::default);

    let active_doc: Option<DocumentId> = ctx
        .resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|ws| ws.active_document);
    let active_qualified: Option<String> =
        active_doc.and_then(|d| crate::ui::context::drilled_class_for_browser_doc(ctx, d));

    // Collapse the redundant wrapper when the document holds a
    // single top-level class whose short name matches the outer
    // header (e.g. duplicated `AnnotatedRocketStageCopy.mo` whose
    // sole top class is `package AnnotatedRocketStageCopy`). Without
    // this, the browser shows the same name twice — once on the
    // workspace doc row, once on the package row immediately below.
    // We promote the wrapper's children to the top so the inner
    // classes (Airframe, Engine, FluidPort, …) sit directly under
    // the doc header.
    let doc_display_name: Option<String> = ctx
        .resource::<ModelicaDocuments>()
        .and_then(|reg| reg.host(doc_id))
        .map(|host| host.document().origin().display_name());
    let classes: Vec<ClassEntry> = if classes.len() == 1
        && doc_display_name
            .as_deref()
            .map(|n| n == classes[0].short_name)
            .unwrap_or(false)
        && !classes[0].children.is_empty()
    {
        classes.into_iter().next().unwrap().children
    } else {
        classes
    };

    let query = ctx.resource::<BrowserQuery>().cloned().unwrap_or_default();
    let classes: Vec<ClassEntry> = classes
        .iter()
        .filter_map(|class| {
            if query.is_active() {
                filter_class_tree(class, &query)
            } else {
                Some(class.clone())
            }
        })
        .collect();

    if classes.is_empty() {
        // Distinguish empty-draft from broken-file. A blank
        // "(no classes yet)" row on a file the user just broke
        // looks identical to a healthy empty draft — the user
        // thinks their classes were deleted. Label the error case
        // explicitly.
        let (text, color) = if has_parse_errors {
            (
                "Parse error".to_string(),
                egui::Color32::from_rgb(220, 160, 60),
            )
        } else {
            (
                "(no classes yet)".to_string(),
                ui.visuals().weak_text_color(),
            )
        };
        ui.label(egui::RichText::new(text).color(color).italics());
        return;
    }
    for class in &classes {
        render_class_row(
            ui,
            class,
            doc_id,
            active_doc,
            active_qualified.as_deref(),
            &theme,
            ctx,
        );
    }
}

/// Build the same class tree from the per-doc Index. Reads only the
/// [`lunco_modelica_index::index::ClassEntry`]s (no AST walk). Used by the live
/// renderer; `classes_from_syntax` is kept for the test fixtures
/// below until those migrate.
fn classes_from_index(
    index: &lunco_modelica_index::index::ModelicaIndex,
) -> (Vec<ClassEntry>, bool) {
    use lunco_modelica_index::index::ClassKind;
    fn map_kind(k: ClassKind) -> ClassType {
        match k {
            ClassKind::Model => ClassType::Model,
            ClassKind::Block => ClassType::Block,
            ClassKind::Connector => ClassType::Connector,
            ClassKind::Package => ClassType::Package,
            ClassKind::Function => ClassType::Function,
            ClassKind::Class => ClassType::Class,
            ClassKind::Type => ClassType::Type,
            ClassKind::Record => ClassType::Record,
            ClassKind::ExpandableConnector => ClassType::Connector,
            ClassKind::Operator => ClassType::Operator,
            ClassKind::OperatorRecord => ClassType::Record,
        }
    }
    fn build_subtree(
        index: &lunco_modelica_index::index::ModelicaIndex,
        qualified: &str,
    ) -> Option<ClassEntry> {
        let entry = index.classes.get(qualified)?;
        let short = entry
            .name
            .rsplit('.')
            .next()
            .unwrap_or(&entry.name)
            .to_string();
        let mut children: Vec<ClassEntry> = entry
            .children
            .iter()
            .filter_map(|child_qual| build_subtree(index, child_qual))
            .collect();
        children.sort_by_key(|c| (browser_sort_group(c), c.short_name.to_lowercase()));
        Some(ClassEntry {
            short_name: short,
            qualified_path: entry.name.clone(),
            kind: map_kind(entry.kind),
            children,
        })
    }

    // Top-level classes: Index keys whose qualified name has no `.`
    let mut top: Vec<ClassEntry> = index
        .classes
        .keys()
        .filter(|k| !k.contains('.'))
        .filter_map(|k| build_subtree(index, k))
        .collect();
    top.sort_by_key(|c| (browser_sort_group(c), c.short_name.to_lowercase()));
    (top, index.has_errors)
}

// ---------------------------------------------------------------------------
// Test helpers
// ---------------------------------------------------------------------------

/// Test-only convenience: build a `ModelicaDocument` from `source`
/// and derive the class tree through the same `classes_from_index`
/// path the production renderer uses. Replaces the old
/// `SyntaxCache → classes_from_syntax` shortcut that was deleted in
/// the index-refactor.
#[cfg(test)]
fn parse_classes(source: &str) -> (Vec<ClassEntry>, bool) {
    use lunco_doc::{DocumentId, DocumentOrigin};
    let mut doc = lunco_modelica_document::ModelicaDocument::with_origin(
        DocumentId::new(1),
        source.to_string(),
        DocumentOrigin::untitled("test"),
    );
    // Parsing is lazy — the constructor seeds an empty placeholder index.
    // `refresh_ast_now()` parses (with error recovery, via the single
    // `SyntaxCache::from_source` path) and rebuilds the index. This is also a
    // regression guard: if anyone makes refresh_ast_now parse strictly again,
    // `broken_sibling_class_does_not_wipe_the_others` below will fail.
    doc.refresh_ast_now();
    classes_from_index(doc.index())
}

/// Sort bucket for `ClassEntry`. Variant order = display order via
/// derived `Ord`, so adding a new bucket is a one-line edit.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
enum BrowserSortGroup {
    UsersGuide,
    Examples,
    SubPackage,
    LeafModel,
    LeafBlock,
    LeafConnector,
    LeafRecord,
    LeafFunction,
    LeafType,
    LeafClass,
    LeafOperator,
}

fn browser_sort_group(c: &ClassEntry) -> BrowserSortGroup {
    match c.short_name.as_str() {
        "UsersGuide" => BrowserSortGroup::UsersGuide,
        "Examples" => BrowserSortGroup::Examples,
        _ => match c.kind {
            ClassType::Package => BrowserSortGroup::SubPackage,
            ClassType::Model => BrowserSortGroup::LeafModel,
            ClassType::Block => BrowserSortGroup::LeafBlock,
            ClassType::Connector => BrowserSortGroup::LeafConnector,
            ClassType::Record => BrowserSortGroup::LeafRecord,
            ClassType::Function => BrowserSortGroup::LeafFunction,
            ClassType::Type => BrowserSortGroup::LeafType,
            ClassType::Class => BrowserSortGroup::LeafClass,
            ClassType::Operator => BrowserSortGroup::LeafOperator,
        },
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Paint one class row. Recurses into children when the row is
/// expanded. Click → [`lunco_workbench_browser::BrowserAction::OpenLoadedClass`] keyed by the
/// owning document's id.
///
/// `active_doc`/`active_qualified` describe what the foreground tab
/// is currently editing; the matching row paints "selected" so users
/// see at a glance which class they're on.
fn render_class_row(
    ui: &mut egui::Ui,
    class: &ClassEntry,
    doc_id: DocumentId,
    active_doc: Option<DocumentId>,
    active_qualified: Option<&str>,
    theme: &lunco_theme::Theme,
    ctx: &mut BrowserCtx<'_, '_>,
) {
    use crate::ui::theme::ModelicaThemeExt;
    let badge = type_badge(&class.kind, theme);
    let is_active =
        Some(doc_id) == active_doc && active_qualified == Some(class.qualified_path.as_str());

    if class.children.is_empty() {
        let resp = lunco_workbench_widgets::tree::leaf(ui, |ui| {
            paint_badge(ui, badge, theme);
            let label = if is_active {
                egui::RichText::new(&class.short_name).strong()
            } else {
                egui::RichText::new(&class.short_name)
            };
            let width = ui.available_width();
            lunco_workbench_widgets::tree::label(ui, label, width, egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
        })
        .inner;
        // Explicit highlight band — `selectable_label`'s default
        // selected chrome blends into the panel background under a
        // dark egui theme, leaving the user with no visual cue. We
        // paint the same translucent yellow the package-browser
        // tree's `render_node` uses so the active row matches across
        // both views (Twin sidebar Modelica section + standalone
        // Package Browser).
        if is_active {
            ui.painter().rect_filled(
                resp.rect,
                2.0,
                egui::Color32::from_rgba_unmultiplied(80, 80, 0, 40),
            );
        }
        if resp.clicked() {
            ctx.actions.push(BrowserAction::OpenLoadedClass {
                doc_id: doc_id.raw(),
                qualified_path: class.qualified_path.clone(),
                view: None,
            });
        }
        {
            // Hover stays lightweight — short name + qualified path
            // only. The docstring lives in the Docs view, not on
            // hover, so we don't duplicate content one click away.
            let muted = theme.text_muted();
            resp.on_hover_ui(|ui| {
                ui.strong(&class.short_name);
                ui.label(
                    egui::RichText::new(&class.qualified_path)
                        .small()
                        .color(muted),
                );
            });
        }
    } else {
        let header_text = format!("{} {}", badge.letter, class.short_name);
        let qualified = class.qualified_path.clone();
        let short = class.short_name.clone();
        let muted = theme.text_muted();
        let id = ui.make_persistent_id(("modelica_class", &class.qualified_path));
        let mut header_clicked = false;
        lunco_workbench_widgets::tree::branch(
            ui,
            id,
            true,
            None,
            |ui| {
                paint_badge(ui, badge, theme);
                let label = if is_active {
                    egui::RichText::new(header_text.as_str()).strong()
                } else {
                    egui::RichText::new(header_text.as_str())
                };
                let width = ui.available_width();
                let resp =
                    lunco_workbench_widgets::tree::label(ui, label, width, egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                header_clicked = resp.clicked();
                resp.on_hover_ui(|ui| {
                    ui.strong(&short);
                    ui.label(egui::RichText::new(&qualified).small().color(muted));
                });
                header_clicked
            },
            |ui| {
                for child in &class.children {
                    render_class_row(ui, child, doc_id, active_doc, active_qualified, theme, ctx);
                }
            },
        );
        if header_clicked {
            ctx.actions.push(BrowserAction::OpenLoadedClass {
                doc_id: doc_id.raw(),
                qualified_path: class.qualified_path.clone(),
                view: None,
            });
        }
    }
}

/// Visual descriptor for a class-kind badge.
pub(crate) struct Badge {
    pub letter: &'static str,
    pub bg: egui::Color32,
}

pub(crate) fn type_badge(kind: &ClassType, theme: &lunco_theme::Theme) -> Badge {
    use crate::ui::theme::ModelicaThemeExt;
    let letter = match kind {
        ClassType::Model => "M",
        ClassType::Block => "B",
        ClassType::Class => "C",
        ClassType::Connector => "X",
        ClassType::Record => "R",
        ClassType::Type => "T",
        ClassType::Package => "P",
        ClassType::Function => "F",
        ClassType::Operator => "O",
    };
    Badge {
        letter,
        bg: theme.class_badge_bg(kind),
    }
}

/// Badge mapping keyed by our typed [`lunco_modelica_index::index::ClassKind`].
/// Translates the workbench enum to rumoca's `ClassType` (the
/// shape `type_badge` expects) at the one boundary instead of
/// every consumer rolling its own string match.
pub(crate) fn type_badge_for_kind(
    kind: lunco_modelica_index::index::ClassKind,
    theme: &lunco_theme::Theme,
) -> Badge {
    use lunco_modelica_index::index::ClassKind;
    let ct = match kind {
        ClassKind::Model => ClassType::Model,
        ClassKind::Block => ClassType::Block,
        // Expandable connectors share the connector badge —
        // the dashed-border distinction lives in the canvas
        // visual, not the tree icon.
        ClassKind::Connector | ClassKind::ExpandableConnector => ClassType::Connector,
        ClassKind::Record | ClassKind::OperatorRecord => ClassType::Record,
        ClassKind::Type => ClassType::Type,
        ClassKind::Package => ClassType::Package,
        ClassKind::Function => ClassType::Function,
        ClassKind::Operator => ClassType::Operator,
        ClassKind::Class => ClassType::Class,
    };
    type_badge(&ct, theme)
}

pub(crate) fn paint_badge(ui: &mut egui::Ui, badge: Badge, theme: &lunco_theme::Theme) {
    use crate::ui::theme::ModelicaThemeExt;
    ui.add(
        egui::Label::new(
            egui::RichText::new(badge.letter)
                .monospace()
                .small()
                .background_color(badge.bg)
                .color(theme.class_badge_fg()),
        )
        .selectable(false),
    );
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_top_level_models() {
        let src = r#"
model A end A;
model B end B;
"#;
        let (cs, errors) = parse_classes(src);
        assert!(!errors);
        assert_eq!(cs.len(), 2);
        assert_eq!(cs[0].short_name, "A");
        assert_eq!(cs[0].qualified_path, "A");
        assert!(matches!(cs[0].kind, ClassType::Model));
        assert_eq!(cs[1].short_name, "B");
    }

    #[test]
    fn parses_nested_classes_with_qualified_paths() {
        let src = r#"
package P
  model Inner end Inner;
  model Other "x" end Other;
end P;
"#;
        let (cs, errors) = parse_classes(src);
        assert!(!errors);
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].short_name, "P");
        assert!(matches!(cs[0].kind, ClassType::Package));
        assert_eq!(cs[0].children.len(), 2);
        assert_eq!(cs[0].children[0].qualified_path, "P.Inner");
        assert_eq!(cs[0].children[1].qualified_path, "P.Other");
    }

    #[test]
    fn empty_source_returns_empty() {
        let (cs, errors) = parse_classes("");
        assert!(cs.is_empty());
        assert!(!errors);
    }

    #[test]
    fn broken_sibling_class_does_not_wipe_the_others() {
        // Primary regression guard for the "classes disappear from
        // browser when file invalid" bug: a syntax error in the last
        // class must not remove the preceding healthy ones from the
        // tree. Uses rumoca's error recovery via `parse_to_syntax`.
        let src = r#"
model Good1 end Good1;
model Good2 end Good2;
model Broken
    Real x =   // missing RHS, broken on purpose
end Broken;
"#;
        let (cs, errors) = parse_classes(src);
        assert!(errors, "parse should report errors on the broken class");
        let names: Vec<&str> = cs.iter().map(|c| c.short_name.as_str()).collect();
        assert!(
            names.contains(&"Good1") && names.contains(&"Good2"),
            "healthy sibling classes must survive recovery, got {names:?}"
        );
    }

    #[test]
    fn totally_broken_file_signals_error_even_when_empty() {
        // Second half of the bug fix: when recovery yields zero
        // classes we must still tell the UI it was a parse error so
        // the browser can distinguish "empty draft" from "broken
        // file" in its empty-state label.
        let (_cs, errors) = parse_classes("model ");
        assert!(errors);
    }

    #[test]
    fn class_kind_variants_round_trip() {
        let src = r#"
model M end M;
block B end B;
connector C end C;
record R end R;
package P end P;
function F end F;
"#;
        let (cs, _errors) = parse_classes(src);
        let kinds: Vec<&ClassType> = cs.iter().map(|c| &c.kind).collect();
        // Order is the browser's display sort (`browser_sort_group`), not the
        // source order: sub-packages first, then Model/Block/Connector/Record/
        // Function leaves.
        // Don't `use ClassType::*` — `Function` collides with
        // `bevy::reflect::Function` re-exported through other paths.
        assert!(matches!(
            kinds.as_slice(),
            [
                ClassType::Package,
                ClassType::Model,
                ClassType::Block,
                ClassType::Connector,
                ClassType::Record,
                ClassType::Function,
            ]
        ));
    }

    #[test]
    fn composite_package_fixture_parses() {
        // The shipped multi-class model is covered by its authored scene. This
        // browser test only needs a compact package-shaped source to pin class
        // discovery and qualified child paths without coupling the UI test
        // target to an asset file.
        let src = "\
package CompositeFixture
  model RocketStage end RocketStage;
  model Engine end Engine;
  model Tank end Tank;
  model Valve end Valve;
  model Airframe end Airframe;
end CompositeFixture;
";
        let (cs, _errors) = parse_classes(src);
        // Top level: one package.
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].short_name, "CompositeFixture");
        assert!(matches!(cs[0].kind, ClassType::Package));
        // Models in the package: the browser must retain every child class.
        let child_names: Vec<&str> = cs[0]
            .children
            .iter()
            .map(|c| c.short_name.as_str())
            .collect();
        for expected in ["RocketStage", "Engine", "Tank", "Valve", "Airframe"] {
            assert!(
                child_names.contains(&expected),
                "missing {expected} (have {child_names:?})"
            );
        }
        // Qualified path correctness.
        assert!(
            cs[0]
                .children
                .iter()
                .any(|c| c.qualified_path == "CompositeFixture.Engine")
        );
    }

    #[test]
    fn generated_network_name_uses_the_composed_network_root_leaf() {
        assert_eq!(
            crate::ui::generated_source::network_display_name("/Rover"),
            "Rover network"
        );
        assert_eq!(
            crate::ui::generated_source::network_display_name("/Rover/"),
            "Rover network"
        );
        assert_eq!(
            crate::ui::generated_source::network_display_name("/"),
            "Generated network"
        );
    }

    #[test]
    fn generated_metadata_pluralization_stays_readable() {
        assert_eq!(plural_suffix(1), "");
        assert_eq!(plural_suffix(0), "s");
        assert_eq!(plural_suffix(2), "s");
    }

    #[test]
    fn single_unit_generated_network_opens_member_class() {
        let entry = lunco_modelica_runtime::generated_source::GeneratedModelicaSourceEntry {
            document: DocumentId::new(1),
            uri: "generated://Rover.mo".to_string(),
            network_root: "/Rover".to_string(),
            model_name: "Rover_System".to_string(),
            source: "model Rover_System end Rover_System;".to_string(),
            component_paths: Vec::new(),
            units: vec![
                lunco_modelica_runtime::generated_source::GeneratedModelicaUnit {
                    name: "Unit_Rover_Battery".to_string(),
                    ..Default::default()
                },
            ],
            members: Vec::new(),
            source_roots: Vec::new(),
            boundary_inputs: Vec::new(),
            boundary_outputs: Vec::new(),
            member_output_aliases: Vec::new(),
            projection_error: None,
        };
        assert_eq!(generated_network_open_class(&entry), "Unit_Rover_Battery");
    }

    #[test]
    fn generated_details_use_readable_names_and_keep_technical_names_for_tooltips() {
        assert_eq!(
            crate::ui::generated_source::path_leaf("/Rover/YawHead/SolarPanel"),
            "SolarPanel"
        );
        assert_eq!(
            crate::ui::generated_source::class_display_name("SolarRoverTest_x2f_SolarRover_System"),
            "SolarRoverTest / SolarRover"
        );
        assert_eq!(
            crate::ui::generated_source::member_display_name(
                "/SolarRoverTest/SolarRover/Motor_FL",
                "LunCo.Electrical.DCMotor"
            ),
            "Motor_FL · DCMotor"
        );
        assert_eq!(
            crate::ui::generated_source::member_output_display_name(
                "/SolarRoverTest/SolarRover/Motor_FL",
                "electrical_power"
            ),
            "Motor_FL.electrical_power"
        );
    }

    #[test]
    fn multi_unit_generated_network_opens_root_class() {
        let entry = lunco_modelica_runtime::generated_source::GeneratedModelicaSourceEntry {
            document: DocumentId::new(1),
            uri: "generated://Rover.mo".to_string(),
            network_root: "/Rover".to_string(),
            model_name: "Rover_System".to_string(),
            source: "model Rover_System end Rover_System;".to_string(),
            component_paths: Vec::new(),
            units: vec![
                lunco_modelica_runtime::generated_source::GeneratedModelicaUnit {
                    name: "Unit_Rover_Battery".to_string(),
                    ..Default::default()
                },
                lunco_modelica_runtime::generated_source::GeneratedModelicaUnit {
                    name: "Unit_Rover_Controller".to_string(),
                    ..Default::default()
                },
            ],
            members: Vec::new(),
            source_roots: Vec::new(),
            boundary_inputs: Vec::new(),
            boundary_outputs: Vec::new(),
            member_output_aliases: Vec::new(),
            projection_error: None,
        };
        assert_eq!(generated_network_open_class(&entry), "Rover_System");
    }
}
