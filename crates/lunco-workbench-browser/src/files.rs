//! The files of the active Twin, and the open documents that are in none.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_doc_bevy::rename::RenameOpenDocument;
use lunco_twin::DocumentKindRegistry;
use lunco_ui::{TreeAct, TreeMenuItem, TreeRow, TreeText};
use lunco_workbench_core::source::{OpenTwinSource, SourceDragPayload, is_source_only_text_path};
use lunco_workspace::rename::RenameTwinEntry;
use lunco_workspace::{DocumentEntry, WorkspaceResource};

use crate::{
    BrowserAction, BrowserActions, BrowserRows, BrowserSection, library, path_tree, toggle_row,
};

pub const FILES_SECTION_ID: &str = "lunco.workbench.files";

const DOCUMENT: &str = "doc:";
const DIRECTORY: &str = "dir:";
const FILE: &str = "file:";
const TWIN: &str = "twin:";

pub(crate) const SECTION: BrowserSection = BrowserSection {
    id: FILES_SECTION_ID,
    title: "Files",
    order: 0,
    menus: &[
        TreeMenuItem {
            list: "entry",
            key: "rename",
            label: "Rename",
        },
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
    ],
    changed: |world| world.is_resource_changed::<WorkspaceResource>(),
    rows,
    act,
};

/// A path as text that is the same whichever separator it was written with.
fn path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The key of the row of the file at this absolute path.
pub(crate) fn file_key(path: &Path) -> String {
    format!("{FILE}{}", path_text(path))
}

/// The name of an open document, with the extension of its kind when it is a draft
/// without one.
fn document_name(entry: &DocumentEntry) -> String {
    let name = entry.origin.display_name();
    let extension = match entry.kind.as_str() {
        "modelica" => ".mo",
        "usd" => ".usda",
        _ => "",
    };
    if name.contains('.') {
        name
    } else {
        name + extension
    }
}

fn rows(world: &mut World, _search: &str) -> BrowserRows {
    let mut found = BrowserRows::default();
    let Some(workspace) = world.get_resource::<WorkspaceResource>() else {
        return found;
    };
    let twin = workspace.active_twin.and_then(|id| workspace.twin(id));
    // What is open among the Twin's files, and whether it has unsaved changes.
    let mut open: HashMap<String, bool> = HashMap::new();
    for entry in workspace.documents() {
        if !workspace.document_is_in_active_scope(entry) {
            continue;
        }
        let unsaved = entry.has_unsaved_changes();
        let path = entry.origin.canonical_path();
        let in_twin = path.filter(|path| twin.is_some_and(|twin| path.starts_with(&twin.root)));
        let key = if let Some(path) = in_twin {
            let key = file_key(path);
            open.insert(key.clone(), unsaved);
            key
        } else {
            let key = format!("{DOCUMENT}{}", entry.id.raw());
            if entry.origin.is_writable() || entry.origin.is_untitled() {
                let name = document_name(entry);
                found.rows.push(TreeRow {
                    note: if unsaved { "unsaved" } else { "" }.to_owned(),
                    hint: path.map(path_text).unwrap_or_default(),
                    menu: "document",
                    rename: name.split('.').next().unwrap_or(&name).to_owned(),
                    search: entry.kind.to_string(),
                    ..TreeRow::leaf(key.clone(), 0, name)
                });
            }
            key
        };
        if workspace.active_document == Some(entry.id) {
            found.selected = vec![key];
        }
    }
    let Some(twin) = twin else {
        if found.rows.is_empty() {
            found.text = TreeText {
                empty_title: "No Twin open".to_owned(),
                empty_note: "Open a Twin to browse its files.".to_owned(),
                empty_action: Some(("Open Twin…", "twin.choose")),
                ..default()
            };
        } else {
            found.text.note = "No Twin is open. These documents are in none.".to_owned();
        }
        return found;
    };
    let root = path_text(&twin.root);
    found.rows.push(TreeRow {
        note: if twin.manifest.is_some() {
            ""
        } else {
            "temporary"
        }
        .to_owned(),
        hint: root.clone(),
        ..TreeRow::branch(format!("{TWIN}{root}"), 0, twin.display_name())
    });
    if twin.files().is_empty() {
        found.text.note = "This Twin has no files yet.".to_owned();
    }
    path_tree::push_rows(
        &mut found.rows,
        1,
        twin.files().iter().map(|file| (&file.relative_path, file)),
        |path, depth, name| TreeRow {
            branch: Some(false),
            menu: "entry",
            rename: name.to_owned(),
            ..TreeRow::branch(format!("{DIRECTORY}{path}"), depth, name)
        },
        |file, depth, name| {
            let key = file_key(&twin.root.join(&file.relative_path));
            TreeRow {
                note: match open.get(&key) {
                    Some(true) => "unsaved",
                    Some(false) => "open",
                    None => "",
                }
                .to_owned(),
                menu: "entry",
                rename: name.to_owned(),
                drag: true,
                search: path_text(&file.relative_path),
                ..TreeRow::leaf(key, depth, name)
            }
        },
    );
    found
}

fn act(world: &mut World, key: &str, act: TreeAct) {
    if let Some(id) = key.strip_prefix(DOCUMENT) {
        if let Ok(id) = id.parse() {
            act_on_document(world, DocumentId::new(id), act);
        }
        return;
    }
    let root = world
        .get_resource::<WorkspaceResource>()
        .and_then(|workspace| workspace.twin(workspace.active_twin?))
        .map(|twin| twin.root.clone());
    let (Some(root), false) = (root, key.starts_with(TWIN)) else {
        if act == TreeAct::Press {
            toggle_row(world, key);
        }
        return;
    };
    let directory = key.strip_prefix(DIRECTORY);
    let relative: Option<PathBuf> = match (directory, key.strip_prefix(FILE)) {
        (Some(path), _) => Some(Path::new(path).components().collect()),
        (_, Some(path)) => Path::new(path)
            .strip_prefix(path_text(&root))
            .ok()
            .map(|path| path.components().collect()),
        _ => None,
    };
    let Some(relative) = relative else {
        return;
    };
    match act {
        TreeAct::Press if directory.is_some() => toggle_row(world, key),
        TreeAct::Press if directory.is_none() => open_file(world, &root, &relative, false),
        TreeAct::Open if directory.is_none() => open_file(world, &root, &relative, true),
        TreeAct::Drag if directory.is_none() => {
            library::drag_source(world, SourceDragPayload::Native(root.join(&relative)));
        }
        TreeAct::Rename(new_name)
            if relative
                .file_name()
                .is_none_or(|name| name != new_name.as_str()) =>
        {
            world.trigger(RenameTwinEntry {
                twin_root: root.to_string_lossy().into_owned(),
                relative_path: relative.to_string_lossy().into_owned(),
                new_name,
            });
        }
        _ => {}
    }
}

fn act_on_document(world: &mut World, doc_id: DocumentId, act: TreeAct) {
    match act {
        TreeAct::Rename(new_name) => world.trigger(RenameOpenDocument { doc_id, new_name }),
        TreeAct::Menu(item) if item == "close" => world
            .resource_mut::<BrowserActions>()
            .push(BrowserAction::CloseDoc { doc: doc_id }),
        _ => {}
    }
}

/// Open a file of the Twin at `root` in the editor of its kind, or as text. A
/// file that is not `pinned` gives its tab to the next one.
pub(crate) fn open_file(world: &mut World, root: &Path, relative: &Path, pinned: bool) {
    let kinds = world.get_resource::<DocumentKindRegistry>();
    if should_open_as_document(relative, kinds, pinned) {
        // The absolute path keeps the file with the Twin that listed it.
        world
            .resource_mut::<BrowserActions>()
            .push(BrowserAction::OpenFile {
                relative_path: root.join(relative),
            });
        return;
    }
    lunco_workbench_core::trigger_command_with_origin(
        world,
        OpenTwinSource {
            twin_root: root.to_string_lossy().into_owned(),
            relative_path: relative.to_string_lossy().into_owned(),
            pinned,
            focus: None,
            line: None,
        },
        lunco_core::CommandOrigin::LocalUser {
            session_id: lunco_command_contracts::SessionId::LOCAL,
        },
    );
}

/// A USD file has a native preview and therefore opens on the first click.
/// Other domain editors still require a deliberate double-click. Every
/// document route remains gated on the host's registry so standalone Lunica
/// keeps its source-viewer behaviour for unclaimed files.
pub(crate) fn should_open_as_document(
    relative_path: &std::path::Path,
    registry: Option<&lunco_twin::DocumentKindRegistry>,
    pinned: bool,
) -> bool {
    let registered = registry.is_some_and(|registry| registry.classify(relative_path).is_some());
    let is_usd = relative_path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "usd" | "usda" | "usdc"
            )
        });
    registered && !is_source_only_text_path(relative_path) && (pinned || is_usd)
}

#[cfg(test)]
mod tests {
    use super::should_open_as_document;
    use lunco_twin::{DocumentKindId, DocumentKindMeta, DocumentKindRegistry};
    use std::path::Path;

    fn usd_registry() -> DocumentKindRegistry {
        let mut registry = DocumentKindRegistry::default();
        registry.register(
            DocumentKindId::new("usd"),
            DocumentKindMeta {
                display_name: "USD".into(),
                extensions: vec!["usd", "usda", "usdc"],
                ..Default::default()
            },
        );
        registry
    }

    #[test]
    fn double_click_routes_a_registered_usd_document() {
        assert!(should_open_as_document(
            Path::new("scenes/rover.usda"),
            Some(&usd_registry()),
            true,
        ));
    }

    #[test]
    fn single_click_routes_a_registered_usd_document() {
        for path in ["scenes/rover.usda", "scenes/rover.usd", "scenes/rover.usdc"] {
            assert!(should_open_as_document(
                Path::new(path),
                Some(&usd_registry()),
                false,
            ));
        }
    }

    #[test]
    fn single_click_keeps_modelica_on_the_source_viewer() {
        let mut registry = DocumentKindRegistry::default();
        registry.register(
            DocumentKindId::new("modelica"),
            DocumentKindMeta {
                display_name: "Modelica".into(),
                extensions: vec!["mo"],
                ..Default::default()
            },
        );
        assert!(!should_open_as_document(
            Path::new("models/rover.mo"),
            Some(&registry),
            false,
        ));
    }

    #[test]
    fn an_unclaimed_usd_file_stays_openable_as_source() {
        let registry = DocumentKindRegistry::default();
        assert!(!should_open_as_document(
            Path::new("scenes/rover.usda"),
            Some(&registry),
            true,
        ));
    }

    #[test]
    fn source_only_text_always_uses_the_source_viewer() {
        let mut registry = DocumentKindRegistry::default();
        registry.register(
            DocumentKindId::new("shader"),
            DocumentKindMeta {
                display_name: "Shader".into(),
                extensions: vec!["wesl"],
                ..Default::default()
            },
        );
        registry.register(
            DocumentKindId::new("rhai"),
            DocumentKindMeta {
                display_name: "Rhai".into(),
                extensions: vec!["rhai"],
                ..Default::default()
            },
        );
        assert!(!should_open_as_document(
            Path::new("shaders/terrain.wesl"),
            Some(&registry),
            true,
        ));
        assert!(!should_open_as_document(
            Path::new("scripts/teleop_policy.rhai"),
            Some(&registry),
            true,
        ));
    }
}
