//! What Modelica adds to the Twin panel: the Modelica view and the view of the
//! models generated for the scene.
//!
//! The Modelica view lists the model files of the active Twin, the installed
//! libraries, and the open documents that are in neither. Nothing is parsed here:
//! the classes come from the index that each open document keeps, files from the
//! Twin's inventory and libraries from [`PackageTreeCache`], which reads a package
//! when its row opens and all of a library when the user searches.

use std::collections::BTreeMap;
use std::path::Path;

use bevy::prelude::*;
use lunco_doc::{DocumentId, DocumentOrigin};
use lunco_modelica_index::index::{ClassKind, ModelicaIndex};
use lunco_modelica_index::package_tree::types::{ModelSource, PackageNode};
use lunco_modelica_runtime::generated_source::{
    GeneratedModelicaSourceEntry, GeneratedModelicaSources,
};
use lunco_ui::{RuntimeUiFolds, TreeAct, TreeMenuItem, TreeRow};
use lunco_workbench_browser::{
    BrowserAction, BrowserActions, BrowserRows, BrowserSection, LoadedClassView,
    TWIN_BROWSER_PANEL_ID, toggle_row,
};
use lunco_workbench_core::commands::FocusPanel;
use lunco_workspace::WorkspaceResource;

use crate::model_tabs::ModelTabs;
use crate::package_tree::PackageTreeCache;
use crate::ui::document_context::ModelicaDocuments;
use crate::ui::generated_source;
use crate::ui::panels::package_browser::{self, OpenPackageClassRequested};

/// Id of the Modelica view of the Twin panel.
pub const MODELICA_BROWSER_SECTION_ID: &str = "lunco.modelica.classes";

/// Id of the view of generated models.
pub const GENERATED_MODELICA_BROWSER_SECTION_ID: &str = "lunco.modelica.generated";

const FILE: &str = "modelica-file:";
const DOCUMENT: &str = "modelica-doc:";
const CLASS: &str = "modelica-class:";
/// A package, or with `#` behind it a row that says something about it.
const PACKAGE: &str = "modelica-package:";
const LIBRARY_CLASS: &str = "modelica-library:";
const GENERATED: &str = "generated:";

pub(crate) const MODELICA: BrowserSection = BrowserSection {
    id: MODELICA_BROWSER_SECTION_ID,
    title: "Modelica",
    order: 100,
    menus: &[
        TreeMenuItem {
            list: "document",
            key: "rename",
            label: "Rename",
        },
        TreeMenuItem {
            list: "document",
            key: "close",
            label: "Close, discarding unsaved changes",
        },
        TreeMenuItem {
            list: "broken",
            key: "diagnostics",
            label: "Show what is wrong",
        },
    ],
    changed: |world| {
        world.is_resource_changed::<ModelicaDocuments>()
            || world.is_resource_changed::<PackageTreeCache>()
            || world.is_resource_changed::<WorkspaceResource>()
            || world.is_resource_changed::<ModelTabs>()
            || world.is_resource_changed::<RuntimeUiFolds>()
    },
    rows: modelica_rows,
    act: act_on_modelica,
};

pub(crate) const GENERATED_MODELICA: BrowserSection = BrowserSection {
    id: GENERATED_MODELICA_BROWSER_SECTION_ID,
    title: "Generated Modelica",
    order: 101,
    menus: &[
        TreeMenuItem {
            list: "generated",
            key: "diagram",
            label: "Open the diagram",
        },
        TreeMenuItem {
            list: "generated",
            key: "source",
            label: "Open the source",
        },
    ],
    changed: |world| {
        world.is_resource_changed::<GeneratedModelicaSources>()
            || world.is_resource_changed::<WorkspaceResource>()
            || world.is_resource_changed::<RuntimeUiFolds>()
    },
    rows: generated_rows,
    act: act_on_generated,
};

/// A Modelica class and those in it.
#[derive(Debug, Clone)]
struct ClassEntry {
    /// `Engine`
    short_name: String,
    /// `AnnotatedRocketStage.Engine`
    qualified_path: String,
    kind: ClassKind,
    children: Vec<ClassEntry>,
}

/// The classes of a document, and whether its source has errors.
fn classes_from_index(index: &ModelicaIndex) -> (Vec<ClassEntry>, bool) {
    fn entry(index: &ModelicaIndex, qualified: &str) -> Option<ClassEntry> {
        let class = index.classes.get(qualified)?;
        Some(ClassEntry {
            short_name: class.name.rsplit('.').next().unwrap_or_default().to_owned(),
            qualified_path: class.name.clone(),
            kind: class.kind,
            children: sorted(class.children.iter().filter_map(|name| entry(index, name))),
        })
    }
    fn sorted(classes: impl Iterator<Item = ClassEntry>) -> Vec<ClassEntry> {
        let mut classes: Vec<_> = classes.collect();
        classes.sort_by_key(|class| (browser_sort_group(class), class.short_name.to_lowercase()));
        classes
    }
    let top = index.classes.keys().filter(|name| !name.contains('.'));
    (
        sorted(top.filter_map(|name| entry(index, name))),
        index.has_errors,
    )
}

/// The class tree of a source, as the view makes it.
#[cfg(test)]
fn parse_classes(source: &str) -> (Vec<ClassEntry>, bool) {
    use lunco_doc::{DocumentId, DocumentOrigin};
    let mut doc = lunco_modelica_document::ModelicaDocument::with_origin(
        DocumentId::new(1),
        source.to_string(),
        DocumentOrigin::untitled("test"),
    );
    // Parsing is lazy: a new document has an empty index.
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
            ClassKind::Package => BrowserSortGroup::SubPackage,
            ClassKind::Model => BrowserSortGroup::LeafModel,
            ClassKind::Block => BrowserSortGroup::LeafBlock,
            ClassKind::Connector | ClassKind::ExpandableConnector => {
                BrowserSortGroup::LeafConnector
            }
            ClassKind::Record | ClassKind::OperatorRecord => BrowserSortGroup::LeafRecord,
            ClassKind::Function => BrowserSortGroup::LeafFunction,
            ClassKind::Type => BrowserSortGroup::LeafType,
            ClassKind::Class => BrowserSortGroup::LeafClass,
            ClassKind::Operator => BrowserSortGroup::LeafOperator,
        },
    }
}

/// Whether a branch that starts closed or, with `first`, open is open now.
fn is_open(world: &World, key: &str, first: bool) -> bool {
    world
        .resource::<RuntimeUiFolds>()
        .is_open(TWIN_BROWSER_PANEL_ID.as_str(), key, first)
}

/// A row that only says something.
fn remark(key: String, depth: usize, label: &str, class: &'static str) -> TreeRow {
    TreeRow {
        class,
        ..TreeRow::leaf(key, depth, label)
    }
}

fn class_key(doc: DocumentId, class: &str) -> String {
    format!("{CLASS}{}:{class}", doc.raw())
}

fn push_class(rows: &mut Vec<TreeRow>, class: &ClassEntry, doc: DocumentId, depth: usize) {
    rows.push(TreeRow {
        branch: (!class.children.is_empty()).then_some(true),
        note: class.kind.as_keyword().replace('_', " "),
        hint: class.qualified_path.clone(),
        search: class.qualified_path.clone(),
        ..TreeRow::leaf(
            class_key(doc, &class.qualified_path),
            depth,
            &class.short_name,
        )
    });
    for child in &class.children {
        push_class(rows, child, doc, depth + 1);
    }
}

fn modelica_rows(world: &mut World, search: &str) -> BrowserRows {
    let searching = !search.trim().is_empty();
    package_browser::load_shown_packages(world, search, |world, id| {
        is_open(world, &format!("{PACKAGE}{id}"), false)
    });
    let world = &*world;
    let mut found = BrowserRows::default();
    let rows = &mut found.rows;
    let workspace = world.get_resource::<WorkspaceResource>();
    let documents = world.resource::<ModelicaDocuments>();
    let twin = workspace.and_then(|workspace| workspace.twin(workspace.active_twin?));

    if let Some(twin) = twin {
        let files: Vec<_> = twin
            .files()
            .iter()
            .filter(|file| {
                matches!(&file.kind, lunco_twin::FileKind::Document(kind)
                    if kind.as_str() == "modelica")
            })
            .map(|file| file.relative_path.as_path())
            .collect();
        if !files.is_empty() {
            rows.push(TreeRow {
                note: files.len().to_string(),
                ..TreeRow::branch("modelica-twin", 0, twin.display_name())
            });
            push_folder(rows, documents, &twin.root, &files, 0);
        }
    }

    for (doc, host) in documents.iter() {
        let document = host.document();
        let origin = document.origin();
        let elsewhere = workspace.is_some_and(|workspace| {
            workspace
                .document(doc)
                .is_some_and(|entry| !workspace.document_is_in_active_scope(entry))
        });
        let in_twin = origin
            .canonical_path()
            .is_some_and(|path| twin.is_some_and(|twin| path.starts_with(&twin.root)));
        if elsewhere || in_twin || !(origin.is_writable() || origin.is_untitled()) {
            continue;
        }
        let name = origin.display_name();
        let key = format!("{DOCUMENT}{}", doc.raw());
        rows.push(TreeRow {
            note: if origin.is_untitled() {
                "draft"
            } else {
                "file"
            }
            .to_owned(),
            menu: "document",
            rename: name.clone(),
            ..TreeRow::branch(key.clone(), 0, &name)
        });
        let (mut classes, broken) = classes_from_index(document.index());
        // A single class only repeats the name of its document.
        if let [only] = classes.as_slice()
            && only.short_name == name
            && !only.children.is_empty()
        {
            classes = classes.remove(0).children;
        }
        push_classes(rows, &classes, doc, &key, broken, 1);
    }

    for root in &world.resource::<PackageTreeCache>().roots {
        push_package(rows, world, root, 0, searching);
    }

    if rows.is_empty() {
        found.text.note = "No Modelica classes are loaded.".to_owned();
    }
    let active = workspace.and_then(|workspace| workspace.active_document);
    if let Some(doc) = active
        && let Some(class) = crate::sim_default::drilled_class_for_doc(world, doc)
    {
        let in_library = documents
            .host(doc)
            .is_some_and(|host| host.document().is_read_only());
        found.selected = vec![if in_library {
            format!("{LIBRARY_CLASS}library_path:{class}")
        } else {
            class_key(doc, &class)
        }];
    }
    found
}

/// The classes in a file or document, or why there are none.
fn push_classes(
    rows: &mut Vec<TreeRow>,
    classes: &[ClassEntry],
    doc: DocumentId,
    key: &str,
    broken: bool,
    depth: usize,
) {
    if classes.is_empty() {
        let (label, class) = if broken {
            ("The source has errors", "problem")
        } else {
            ("No classes yet", "muted")
        };
        rows.push(remark(format!("{key}#"), depth, label, class));
    }
    for class in classes {
        push_class(rows, class, doc, depth);
    }
}

/// The Twin's model files as the folders they are in: folders first, then files.
/// `depth` is how many leading parts of their paths the files already share.
fn push_folder(
    rows: &mut Vec<TreeRow>,
    documents: &ModelicaDocuments,
    root: &Path,
    files: &[&Path],
    depth: usize,
) {
    let mut folders = BTreeMap::<String, Vec<&Path>>::new();
    let mut here = Vec::new();
    for &file in files {
        let mut rest = file.components().skip(depth);
        match (rest.next(), rest.next()) {
            (Some(folder), Some(_)) => folders
                .entry(folder.as_os_str().to_string_lossy().into_owned())
                .or_default()
                .push(file),
            _ => here.push(file),
        }
    }
    for (name, inside) in folders {
        let path: std::path::PathBuf = inside[0].components().take(depth + 1).collect();
        rows.push(TreeRow {
            branch: Some(true),
            note: inside.len().to_string(),
            ..TreeRow::branch(
                format!("modelica-folder:{}", path.display()),
                depth + 1,
                name,
            )
        });
        push_folder(rows, documents, root, &inside, depth + 1);
    }
    for file in here {
        let path = root.join(file);
        let key = format!("{FILE}{}", path.display());
        let open = documents
            .iter()
            .find(|(_, host)| host.document().origin().canonical_path() == Some(path.as_path()));
        let (note, class, menu) = match open.map(|(_, host)| host.document()) {
            None => ("", "", ""),
            Some(document) if document.ast_is_stale() => ("reading", "", ""),
            Some(document) if document.index().has_errors => ("errors", "problem", "broken"),
            Some(document) if document.is_dirty() => ("unsaved", "", ""),
            Some(_) => ("open", "", ""),
        };
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        rows.push(TreeRow {
            branch: open.is_some().then_some(false),
            note: note.to_owned(),
            hint: file.display().to_string(),
            class,
            menu,
            search: file.display().to_string(),
            ..TreeRow::leaf(key.clone(), depth + 1, name)
        });
        if let Some((doc, host)) = open {
            let (classes, broken) = classes_from_index(host.document().index());
            push_classes(rows, &classes, doc, &key, broken, depth + 2);
        }
    }
}

/// A package of a library with what is in it, when it is open or searched.
fn push_package(
    rows: &mut Vec<TreeRow>,
    world: &World,
    node: &PackageNode,
    depth: usize,
    searching: bool,
) {
    match node {
        PackageNode::Model {
            id,
            name,
            library,
            class_kind,
        } => rows.push(TreeRow {
            note: class_kind
                .map(|kind| kind.as_keyword().replace('_', " "))
                .unwrap_or_default(),
            drag: matches!(library, ModelSource::Source),
            ..TreeRow::leaf(format!("{LIBRARY_CLASS}{id}"), depth, name)
        }),
        PackageNode::Category {
            id,
            name,
            package_path,
            children,
            is_loading,
        } => {
            let key = format!("{PACKAGE}{id}");
            let indexing = *is_loading && id == crate::ui::panels::package_browser::BUNDLED_ROOT;
            rows.push(TreeRow {
                branch: Some(false),
                note: match depth {
                    _ if indexing => "preparing index",
                    0 => "library",
                    _ => "",
                }
                .to_owned(),
                hint: if depth == 0 { "Read-only" } else { "" }.to_owned(),
                search: package_path.clone(),
                ..TreeRow::branch(key.clone(), depth, name)
            });
            if !searching && !is_open(world, &key, false) {
                return;
            }
            let errors = &world.resource::<PackageTreeCache>().scan_errors;
            if let Some(error) = errors.get(id) {
                let label = format!("Cannot be read; click to try again: {error}");
                rows.push(remark(format!("{key}#"), depth + 1, &label, "problem"));
            } else if children.is_none() || *is_loading {
                let label = if indexing {
                    "Preparing the library index…"
                } else {
                    "Reading…"
                };
                rows.push(remark(format!("{key}#"), depth + 1, label, "muted"));
            }
            for child in children.iter().flatten() {
                push_package(rows, world, child, depth + 1, searching);
            }
        }
    }
}

fn act_on_modelica(world: &mut World, key: &str, act: TreeAct) {
    if let Some(path) = key.strip_prefix(FILE) {
        if path.ends_with('#') {
            return;
        }
        let diagnostics = act == TreeAct::Menu("diagnostics".to_owned());
        if diagnostics || act == TreeAct::Press {
            world
                .resource_mut::<BrowserActions>()
                .push(BrowserAction::OpenFile {
                    relative_path: path.into(),
                });
        }
        if diagnostics {
            world.trigger(FocusPanel {
                id: crate::ui::panels::diagnostics::DIAGNOSTICS_PANEL_ID
                    .as_str()
                    .to_owned(),
            });
        }
    } else if let Some(class) = key.strip_prefix(CLASS) {
        if act == TreeAct::Press
            && let Some((doc, class)) = class.split_once(':')
            && let Ok(doc_id) = doc.parse()
        {
            world
                .resource_mut::<BrowserActions>()
                .push(BrowserAction::OpenLoadedClass {
                    doc_id,
                    qualified_path: class.to_owned(),
                    view: None,
                });
        }
    } else if let Some(id) = key.strip_prefix(LIBRARY_CLASS) {
        match act {
            TreeAct::Press => world.trigger(OpenPackageClassRequested {
                tree_id: id.to_owned(),
                pinned: false,
            }),
            TreeAct::Drag => {
                let path = id.strip_prefix("library_path:").unwrap_or(id);
                let class = lunco_modelica_index::visual_diagram::library_class_by_path(path);
                if class.is_some() {
                    world
                        .resource_mut::<crate::ui::panels::palette::ComponentDragPayload>()
                        .def = class;
                }
            }
            _ => {}
        }
    } else if let Some(doc) = key.strip_prefix(DOCUMENT)
        && let Ok(doc) = doc.parse().map(DocumentId::new)
    {
        match act {
            TreeAct::Press => toggle_row(world, key),
            TreeAct::Rename(name) => rename_document(world, doc, name),
            TreeAct::Menu(item) if item == "close" => world
                .resource_mut::<BrowserActions>()
                .push(BrowserAction::CloseDoc { doc }),
            _ => {}
        }
    } else if act == TreeAct::Press {
        match key
            .strip_prefix(PACKAGE)
            .and_then(|key| key.strip_suffix('#'))
        {
            Some(package) => {
                world
                    .resource_mut::<PackageTreeCache>()
                    .scan_errors
                    .remove(package);
            }
            None => toggle_row(world, key),
        }
    }
}

/// Rename a file on disk, leaving the class in it alone, or the first class of a
/// draft, which has no other name.
fn rename_document(world: &mut World, doc_id: DocumentId, new_name: String) {
    let documents = world.resource::<ModelicaDocuments>();
    let Some(document) = documents.host(doc_id).map(|host| host.document()) else {
        return;
    };
    match document.origin().clone() {
        DocumentOrigin::Untitled { name } => {
            let first = document.index().classes.keys().next().cloned();
            let old_name = first.unwrap_or(name);
            if new_name != old_name {
                world.trigger(lunco_modelica_api::edit::class::RenameModelicaClass {
                    doc_id,
                    old_name,
                    new_name,
                });
            }
        }
        _ => world.trigger(lunco_doc_bevy::rename::RenameOpenDocument { doc_id, new_name }),
    }
}

fn generated_rows(world: &mut World, search: &str) -> BrowserRows {
    let searching = !search.trim().is_empty();
    let world = &*world;
    let mut found = BrowserRows::default();
    let entries = world
        .get_resource::<GeneratedModelicaSources>()
        .map(|sources| sources.entries.as_slice())
        .unwrap_or_default();
    if entries.is_empty() {
        found.text.note = "The current scene has no generated Modelica models.".to_owned();
        return found;
    }
    found.text.note = format!(
        "{} read-only. Click one for its diagram; its menu opens the source.",
        entries.len()
    );
    let active = world
        .get_resource::<WorkspaceResource>()
        .and_then(|workspace| workspace.active_document);
    for (group, entries) in generated_model_groups(entries) {
        let grouped = entries.len() > 1;
        if grouped {
            found.rows.push(TreeRow {
                note: entries.len().to_string(),
                hint: group.clone(),
                ..TreeRow::branch(
                    format!("generated-group:{group}"),
                    0,
                    generated_owner_label(&group),
                )
            });
        }
        let depth = usize::from(grouped);
        for entry in entries {
            let key = format!("{GENERATED}{}", entry.uri);
            let (note, class) = if entry.projection_error.is_some() {
                ("failed", "problem")
            } else if entry.document.is_unassigned() || entry.source.is_empty() {
                ("generating", "muted")
            } else {
                ("", "")
            };
            found.rows.push(TreeRow {
                branch: Some(false),
                note: note.to_owned(),
                hint: format!("{} as {}", entry.network_root, entry.model_name),
                class,
                menu: "generated",
                search: generated_search(entry),
                ..TreeRow::branch(
                    key.clone(),
                    depth,
                    generated_row_label(&group, &entry.network_root, grouped),
                )
            });
            if active == Some(entry.document) {
                found.selected = vec![key.clone()];
            }
            // A search looks in the details but lists only the models.
            if !searching && is_open(world, &key, false) {
                push_generated_details(&mut found.rows, entry, depth + 1);
            }
        }
    }
    found
}

/// What a search for a generated model looks in.
fn generated_search(entry: &GeneratedModelicaSourceEntry) -> String {
    let mut found = vec![entry.network_root.as_str(), &entry.model_name, &entry.uri];
    found.extend(entry.component_paths.iter().map(String::as_str));
    for (path, asset, class) in &entry.members {
        found.extend([path.as_str(), asset, class]);
    }
    for (member, output, alias) in &entry.member_output_aliases {
        found.extend([member.as_str(), output, alias]);
    }
    found.join("\n")
}

fn push_generated_details(
    rows: &mut Vec<TreeRow>,
    entry: &GeneratedModelicaSourceEntry,
    depth: usize,
) {
    let part = |name: &str| format!("generated-part:{}:{name}", entry.uri);
    let mut list = |name: &str, note: String, hint: &str, inside: Vec<(String, String)>| {
        if inside.is_empty() {
            return;
        }
        let key = part(name);
        rows.push(TreeRow {
            branch: Some(false),
            note,
            hint: hint.to_owned(),
            ..TreeRow::branch(key.clone(), depth, name)
        });
        rows.extend(
            inside
                .into_iter()
                .enumerate()
                .map(|(at, (label, hint))| TreeRow {
                    hint,
                    ..TreeRow::leaf(format!("{key}#{at}"), depth + 1, label)
                }),
        );
    };
    let plain = |values: &[String]| -> Vec<_> {
        values
            .iter()
            .map(|value| (value.clone(), String::new()))
            .collect()
    };
    let mut about = vec![
        (entry.network_root.clone(), "USD network".to_owned()),
        (entry.uri.clone(), "Generated file".to_owned()),
        (entry.model_name.clone(), "Modelica class".to_owned()),
    ];
    about.extend(
        entry
            .projection_error
            .iter()
            .map(|error| (error.clone(), "Why it failed".to_owned())),
    );
    list("Names", String::new(), "", about);
    for (name, values) in [
        ("Inputs", &entry.boundary_inputs),
        ("Outputs", &entry.boundary_outputs),
        ("Source roots", &entry.source_roots),
    ] {
        list(name, values.len().to_string(), "", plain(values));
    }
    if entry.units.is_empty() {
        let components = entry
            .component_paths
            .iter()
            .map(|path| (generated_source::path_leaf(path).to_owned(), path.clone()))
            .collect();
        let count = entry.component_paths.len().to_string();
        list("Components", count, "", components);
    }
    for unit in &entry.units {
        let members = unit
            .members
            .iter()
            .map(|member| {
                let source = entry.members.iter().find(|(path, ..)| path == member);
                match source {
                    Some((_, asset, class)) => (
                        generated_source::member_display_name(member, class),
                        format!("{member} from {asset}"),
                    ),
                    None => (
                        generated_source::path_leaf(member).to_owned(),
                        member.clone(),
                    ),
                }
            })
            .collect();
        list(
            &generated_source::unit_display_name(unit),
            unit.members.len().to_string(),
            &format!("Modelica class {}", unit.name),
            members,
        );
    }
    let telemetry = entry
        .member_output_aliases
        .iter()
        .map(|(member, output, alias)| {
            (
                generated_source::member_output_display_name(member, output),
                format!("{member}.outputs:{output} as {alias}"),
            )
        })
        .collect();
    let count = entry.member_output_aliases.len().to_string();
    list("Promoted telemetry", count, "", telemetry);
}

fn act_on_generated(world: &mut World, key: &str, act: TreeAct) {
    let Some(uri) = key.strip_prefix(GENERATED) else {
        if act == TreeAct::Press {
            toggle_row(world, key);
        }
        return;
    };
    let source = match act {
        TreeAct::Press => false,
        TreeAct::Menu(item) => item == "source",
        _ => return,
    };
    let entry = world
        .resource::<GeneratedModelicaSources>()
        .entries
        .iter()
        .find(|entry| entry.uri == uri)
        .filter(|entry| !entry.document.is_unassigned() && !entry.source.is_empty());
    let Some(entry) = entry else {
        return;
    };
    let (qualified_path, view) = if source {
        (entry.model_name.clone(), LoadedClassView::Text)
    } else {
        (
            generated_network_open_class(entry),
            LoadedClassView::Diagram,
        )
    };
    let doc_id = entry.document.raw();
    world
        .resource_mut::<BrowserActions>()
        .push(BrowserAction::OpenLoadedClass {
            doc_id,
            qualified_path,
            view: Some(view),
        });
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

/// Select the useful first view for a generated network.
///
/// The synthesized root is still the authoritative Modelica wrapper and is
/// intentionally kept in the document. A single-unit network, however, has
/// no useful topology at the wrapper level: its diagram is one legitimate
/// unit instance. Opening the unit class here lets the normal Modelica canvas
/// show the actual composed members while preserving the root for source,
/// interface, and multi-unit navigation.
fn generated_network_open_class(entry: &GeneratedModelicaSourceEntry) -> String {
    if entry.units.len() == 1 {
        entry.units[0].name.clone()
    } else {
        entry.model_name.clone()
    }
}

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
        assert!(matches!(cs[0].kind, ClassKind::Model));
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
        assert!(matches!(cs[0].kind, ClassKind::Package));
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
        let kinds: Vec<&ClassKind> = cs.iter().map(|c| &c.kind).collect();
        // Order is the browser's display sort (`browser_sort_group`), not the
        // source order: sub-packages first, then Model/Block/Connector/Record/
        // Function leaves.
        assert!(matches!(
            kinds.as_slice(),
            [
                ClassKind::Package,
                ClassKind::Model,
                ClassKind::Block,
                ClassKind::Connector,
                ClassKind::Record,
                ClassKind::Function,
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
        assert!(matches!(cs[0].kind, ClassKind::Package));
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
