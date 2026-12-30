//! Package Browser — Dymola-style library tree.

use crate::class_ref::{ClassRef, Library};
use crate::ui::document_context::ModelicaDocuments;
use bevy::prelude::*;
use std::path::PathBuf;

// The egui-free package-tree backend (data types, scanner, cache,
// library-tree builder) lives in the ungated `crate::package_tree` module
// so the headless/server build can resolve packages without egui. The Modelica
// view of the Twin panel shows it; this module owns loading and opening.
use crate::package_tree::PackageTreeCache;
use lunco_modelica_index::package_tree::types::PackageNode;
use lunco_modelica_library::source_library::LibraryEditorIndexState;

/// Open a class selected in the Modelica Twin-Browser section through the
/// normal asynchronous document/tab loader.
#[derive(Event)]
pub(crate) struct OpenPackageClassRequested {
    pub(crate) tree_id: String,
    pub(crate) pinned: bool,
}

pub(crate) fn on_open_package_class_requested(
    trigger: On<OpenPackageClassRequested>,
    mut commands: Commands,
) {
    let tree_id = trigger.tree_id.clone();
    let pinned = trigger.pinned;
    commands.queue(move |world: &mut World| {
        let class = ClassRef::parse_tree_id(&tree_id).or_else(|| resolve_mem_id(world, &tree_id));
        if let Some(class) = class {
            open_class(world, class, pinned);
        } else {
            bevy::log::warn!("[PackageBrowser] unparseable tree id `{tree_id}`");
        }
    });
}

// The cache resource and its loading systems are registered directly by the
// Modelica UI plugin because the cache must be seeded from the active source
// provider, not `Default`.

/// Reconcile package roots after the source store becomes ready. On native,
/// roots include engine Modelica assets and the optional configured source
/// library; on web, the fetched parsed bundle can add roots unavailable at startup.
pub fn reconcile_library_roots_on_ready(
    mut cache: ResMut<PackageTreeCache>,
    state: Option<Res<lunco_assets_runtime::library::LibraryLoadState>>,
) {
    if cache.library_roots_synced {
        return;
    }
    if !matches!(
        state.as_deref(),
        Some(lunco_assets_runtime::library::LibraryLoadState::Ready { .. })
    ) {
        return;
    }
    cache.reconcile_library_roots();
}

/// Observer fired exactly once per session by [`crate::engine_resource::SourceBundleBecameReady`]
/// (emitted from `drive_source_bundle_bootstrap` the frame source library is installed into the engine).
///
/// Does three things on that single frame:
///
/// 1. **Re-projects** all open canvas tabs so standard-library component icons
///    — shown as blank boxes when projected before source library was available — resolve
///    correctly. Gated on the *engine install* event (not `LibraryLoadState::Ready`)
///    because `icon_for` reads the engine session.
///
/// 2. **Rebuilds the bundled examples tree** if it was empty at boot. On web the
///    `library_index.json` isn't available when `PackageTreeCache::new()` runs (the
///    bundle hasn't been fetched yet), so `library_bundled_nodes()` returns an empty
///    slice and the 📦 LunCo Examples root shows nothing. Once the bundle lands
///    and the engine is bootstrapped, we replace the children of `bundled_root`
///    with the now-available node tree.
///
/// 3. **Reconciles library roots** so any third-party libs carried inside the
///    parsed bundle (web only) appear in the tree at the same time.
pub fn on_source_bundle_became_ready(
    _trigger: On<crate::engine_resource::SourceBundleBecameReady>,
    canvas: Option<ResMut<crate::ui::panels::canvas_diagram::CanvasDiagramState>>,
    mut cache: ResMut<PackageTreeCache>,
) {
    // ── 1. Canvas re-projection ───────────────────────────────────────
    if let Some(mut canvas) = canvas {
        canvas.request_reproject_all();
        bevy::log::info!(
            "[PackageBrowser] SourceBundleBecameReady: triggered reproject_all for open canvas tabs"
        );
    } else {
        bevy::log::debug!(
            "[PackageBrowser] SourceBundleBecameReady: no canvas state yet — skipping force_reproject"
        );
    }

    // ── 2. Rebuild bundled examples tree ──────────────────────────────
    // On web the source bundle (and therefore `library_index.json`, which backs
    // `library_bundled_nodes`) isn't resident when `PackageTreeCache::new()` runs,
    // so the 📦 LunCo Examples root is empty at boot. Now that the engine
    // bootstrap has made the index resident, fill it in.
    refresh_bundled_tree(&mut cache, "SourceBundleBecameReady");

    // ── 3. Reconcile library roots ────────────────────────────────────
    cache.reconcile_library_roots();
}

/// Tree id of the bundled examples, which the editor index describes.
pub(crate) const BUNDLED_ROOT: &str = "bundled_root";

/// Show the editor index of the library on the bundled examples: that it is
/// still being prepared, its tree once it is ready, or why it failed. The flat
/// model inventory stays in place until the tree arrives.
///
/// The tree removes a problem when the user presses it, which asks for the
/// index again.
pub fn follow_library_editor_index(
    state: Option<Res<LibraryEditorIndexState>>,
    mut cache: ResMut<PackageTreeCache>,
    #[cfg(not(target_arch = "wasm32"))] mut asked: Local<bool>,
    #[cfg(not(target_arch = "wasm32"))] mut commands: Commands,
) {
    let Some(state) = state else {
        return;
    };
    if !state.is_changed() {
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(*state, LibraryEditorIndexState::Failed(_))
            && !*asked
            && !cache.scan_errors.contains_key(BUNDLED_ROOT)
        {
            *asked = true;
            commands.trigger(lunco_modelica_assets::native_library::RebuildModelicaLibraryIndex {});
        }
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        *asked = false;
    }
    match &*state {
        LibraryEditorIndexState::Failed(error) => {
            cache
                .scan_errors
                .insert(BUNDLED_ROOT.to_owned(), error.clone());
        }
        _ => {
            cache.scan_errors.remove(BUNDLED_ROOT);
        }
    }
    for root in &mut cache.roots {
        if let PackageNode::Category { id, is_loading, .. } = root
            && id == BUNDLED_ROOT
        {
            *is_loading = state.is_pending();
        }
    }
    if *state == LibraryEditorIndexState::Ready {
        refresh_bundled_tree(&mut cache, "editor index ready");
    }
}

fn refresh_bundled_tree(cache: &mut PackageTreeCache, source: &str) {
    if cache.bundled_tree_indexed {
        return;
    }
    let fresh = lunco_modelica_index::visual_diagram::library_bundled_nodes();
    if fresh.is_empty() {
        return;
    }
    for root in &mut cache.roots {
        if let PackageNode::Category { id, children, .. } = root {
            if id == BUNDLED_ROOT {
                *children = Some(fresh.to_vec());
                break;
            }
        }
    }
    cache.bundled_tree_indexed = true;
    bevy::log::info!(
        "[PackageBrowser] {source}: rebuilt bundled examples tree ({} nodes)",
        fresh.len()
    );
}

/// Re-project open diagrams after a source-root lifecycle change. A completed
/// load retries deferred projections; a failed load lets the projection owner
/// publish the terminal diagnostic.
pub fn on_source_root_changed(
    trigger: On<crate::engine_resource::SourceRootChanged>,
    canvas: Option<ResMut<crate::ui::panels::canvas_diagram::CanvasDiagramState>>,
) {
    if let Some(mut canvas) = canvas {
        canvas.end_source_root_waits(&trigger.event().root);
        canvas.request_reproject_all();
        bevy::log::debug!(
            "[PackageBrowser] source root `{}` changed: reprojected open diagrams",
            trigger.event().root
        );
    }
}

/// Show a refused source-root admission on the diagrams that wait for it.
pub fn on_source_roots_rejected(
    trigger: On<lunco_modelica_api::source_roots::ModelicaSourceRootsRejected>,
    canvas: Option<ResMut<crate::ui::panels::canvas_diagram::CanvasDiagramState>>,
) {
    let rejected = trigger.event();
    bevy::log::error!(
        "[CanvasDiagram] source dependencies rejected for {:?}: {}",
        rejected.doc,
        rejected.error
    );
    if let Some(mut canvas) = canvas {
        canvas.reject_source_root_wait(rejected.doc, rejected.generation, &rejected.error);
    }
}

pub fn handle_package_loading_tasks(mut cache: ResMut<PackageTreeCache>) {
    use bevy::tasks::futures_lite::future;

    if cache.tasks.is_empty() {
        return;
    }
    let mut finished_results = Vec::new();
    cache.tasks.retain_mut(|task| {
        if let Some(result) = future::block_on(future::poll_once(task)) {
            finished_results.push(result);
            false
        } else {
            true
        }
    });

    for result in finished_results {
        match result.children {
            Ok(children) => {
                cache.scan_errors.remove(&result.parent_id);
                find_and_update_node(&mut cache.roots, &result.parent_id, Some(children));
            }
            Err(error) => {
                bevy::log::warn!("[PackageBrowser] {}: {error}", result.parent_id);
                if find_and_update_node(&mut cache.roots, &result.parent_id, None) {
                    cache.scan_errors.insert(result.parent_id, error);
                }
            }
        }
    }
}

fn find_and_update_node(
    nodes: &mut [PackageNode],
    parent_id: &str,
    children: Option<Vec<PackageNode>>,
) -> bool {
    for node in nodes {
        if let PackageNode::Category {
            id,
            children: node_children,
            is_loading,
            ..
        } = node
        {
            if id == parent_id {
                *node_children = children;
                *is_loading = false;
                return true;
            }
            if let Some(sub_children) = node_children {
                if find_and_update_node(sub_children, parent_id, children.clone()) {
                    return true;
                }
            }
        }
    }
    false
}

/// Start reading the packages that the Twin panel shows and that were not read
/// yet: those that are open, and while the user searches all of every library
/// whose name does not already match.
pub(crate) fn load_shown_packages(
    world: &mut World,
    search: &str,
    is_open: impl Fn(&World, &str) -> bool,
) {
    fn wanted(node: &PackageNode, is_open: &impl Fn(&str) -> bool, found: &mut Vec<String>) {
        let PackageNode::Category {
            id,
            children,
            is_loading,
            ..
        } = node
        else {
            return;
        };
        if !is_open(id) {
            return;
        }
        match children {
            Some(children) => children
                .iter()
                .for_each(|child| wanted(child, is_open, found)),
            None if !is_loading => found.push(id.clone()),
            None => {}
        }
    }
    let needle = search.trim().to_lowercase();
    let cache = world.resource::<PackageTreeCache>();
    let mut found = Vec::new();
    for root in &cache.roots {
        let PackageNode::Category {
            id,
            name,
            package_path,
            children,
            is_loading,
        } = root
        else {
            continue;
        };
        let named = |text: &str| text.to_lowercase().contains(&needle);
        let unread = children
            .as_deref()
            .is_none_or(package_tree_has_unscanned_nodes);
        let loading = *is_loading
            || children
                .as_deref()
                .is_some_and(package_tree_has_loading_nodes);
        if needle.is_empty() {
            wanted(root, &|id: &str| is_open(world, id), &mut found);
        } else if unread && !loading && !named(name) && !named(package_path) {
            found.push(id.clone());
        }
    }
    found.retain(|id| !cache.scan_errors.contains_key(id));
    if found.is_empty() {
        return;
    }
    let complete = !needle.is_empty();
    let mut cache = world.resource_mut::<PackageTreeCache>();
    for parent_id in found {
        let Some((is_loading, package_path)) =
            find_category_scan_target(&mut cache.roots, &parent_id)
        else {
            continue;
        };
        *is_loading = true;
        let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
            let library_tree = crate::package_tree::library_tree::library_tree();
            let children = if complete {
                library_tree.complete_tree(&package_path)
            } else {
                library_tree.children(&package_path)
            };
            crate::package_tree::cache::ScanResult {
                parent_id,
                children,
            }
        });
        cache.tasks.push(task);
    }
}

fn package_tree_has_unscanned_nodes(nodes: &[PackageNode]) -> bool {
    nodes.iter().any(|node| match node {
        PackageNode::Category {
            children,
            is_loading,
            ..
        } => {
            children.is_none()
                || *is_loading
                || children
                    .as_deref()
                    .is_some_and(package_tree_has_unscanned_nodes)
        }
        PackageNode::Model { .. } => false,
    })
}

fn package_tree_has_loading_nodes(nodes: &[PackageNode]) -> bool {
    nodes.iter().any(|node| match node {
        PackageNode::Category {
            children,
            is_loading,
            ..
        } => {
            *is_loading
                || children
                    .as_deref()
                    .is_some_and(package_tree_has_loading_nodes)
        }
        PackageNode::Model { .. } => false,
    })
}

/// Whether the package `id` is being read, and its path.
fn find_category_scan_target<'a>(
    nodes: &'a mut [PackageNode],
    id: &str,
) -> Option<(&'a mut bool, String)> {
    for node in nodes {
        if let PackageNode::Category {
            id: node_id,
            package_path,
            children,
            is_loading,
            ..
        } = node
        {
            if node_id == id {
                return Some((is_loading, package_path.clone()));
            }
            if let Some(children) = children
                && let Some(found) = find_category_scan_target(children, id)
            {
                return Some(found);
            }
        }
    }
    None
}

/// Single entry point for "open a Modelica class in the workbench".
///
/// Uses one dispatch on [`Library`]. Every UI
/// gesture (tree click, palette drop, typed command, session
/// restore) translates its intent into a [`ClassRef`] and calls
/// this function — there is no second code path that can disagree
/// about how a given `ClassRef` should load, dedupe, or drill in.
///
/// Loading strategy by library:
/// - [`Library::Source`]: slim-slice load via
///   [`drill_into_class`]. Extracts the target class (~5–10 KB)
///   instead of parsing the wrapper package file (often 100+ KB),
///   so the canvas paints in well under a second.
/// - [`Library::Bundled`]: in-memory source from
///   [`crate::models::get_model`]; cheap, eager whole-file load
///   because bundled files are small by design.
/// - [`Library::UserFile`]: full file read; the user's source is
///   the canvas of authority, slim slices would lose context for
///   sibling-class references.
/// - [`Library::Untitled`]: focus the existing tab for the doc id;
///   there's no source to load.
pub(crate) fn open_class(world: &mut World, class: ClassRef, pinned: bool) {
    let _ = pinned; // VS Code preview/pin semantics — wired through later.
    match &class.library {
        Library::Source { .. } => {
            // The slim-slice drill-in path is exactly what we need
            // for system libraries: it owns the file lookup, the
            // class-slice extraction, the tab plumbing, and the
            // `DocumentOpenings` busy state. Pass the absolute qualified
            // name so its `package_paths::resolve_class_path_indexed`
            // can find the owning .mo file.
            crate::ui::panels::canvas_diagram::drill_into_class(world, &class.qualified());
        }
        Library::Bundled => {
            open_bundled_class(world, &class);
        }
        Library::UserFile { path } => {
            open_user_file_class(world, path.clone(), &class);
        }
        Library::Untitled(doc_id) => {
            focus_existing_doc_tab(world, *doc_id, class.qualified());
        }
    }
}

/// Resolve an in-memory tree id to a [`ClassRef`] by
/// consulting [`PackageTreeCache::in_memory_models`]. Lives here
/// rather than in [`ClassRef::parse_tree_id`] because the mapping
/// from name → `DocumentId` requires world state the parser doesn't
/// own.
pub(crate) fn resolve_mem_id(world: &World, id: &str) -> Option<ClassRef> {
    let mem_name = id.strip_prefix("mem://")?;
    let entry = world
        .resource::<PackageTreeCache>()
        .in_memory_models
        .iter()
        .find(|e| e.id == id || e.display_name == mem_name)?;
    Some(ClassRef::untitled(entry.doc, [mem_name.to_string()]))
}

fn open_bundled_class(world: &mut World, class: &ClassRef) {
    use crate::ui::MODEL_VIEW_KIND;

    let filename = match class.path.first() {
        Some(stem) => format!("{stem}.mo"),
        None => return, // Library root click — no class to open.
    };
    let drilled_for_tab = (class.path.len() > 1).then(|| class.qualified());

    // Dedup: same bundled file already loaded → reuse the doc, just
    // ensure a tab keyed on the new drill target.
    let already_open = world
        .resource::<ModelicaDocuments>()
        .find_bundled(&filename);
    if let Some(doc) = already_open {
        let tab_id = world
            .resource_mut::<crate::model_tabs::ModelTabs>()
            .ensure_for(doc, drilled_for_tab);
        world
            .commands()
            .trigger(lunco_workbench_core::commands::OpenTab {
                kind: MODEL_VIEW_KIND.as_str().to_owned(),
                instance: tab_id,
            });
        return;
    }

    let reserved_doc_id = world.resource_mut::<ModelicaDocuments>().reserve_id();
    let tab_id = world
        .resource_mut::<crate::model_tabs::ModelTabs>()
        .ensure_for(reserved_doc_id, drilled_for_tab);
    world
        .commands()
        .trigger(lunco_workbench_core::commands::OpenTab {
            kind: MODEL_VIEW_KIND.as_str().to_owned(),
            instance: tab_id,
        });

    let display_name = class.short_name().to_string();
    begin_document_load(
        world,
        reserved_doc_id,
        display_name,
        lunco_modelica_api::load::ModelicaLoadSource::Bundled { filename },
    );
}

/// `path` as load-command text. A path that is not UTF-8 text is reported
/// and yields `None`.
pub(crate) fn load_path_text(world: &mut World, path: &std::path::Path) -> Option<String> {
    let text = path.to_str().map(str::to_owned);
    if text.is_none() {
        let message = format!("Modelica source `{}` has a non-UTF-8 path", path.display());
        bevy::log::warn!("[ModelicaOpen] {message}");
        world.commands().trigger(lunco_core::RuntimeError {
            name: "modelica-file-open-failed".into(),
            message,
        });
    }
    text
}

/// Record a load the engine will announce for `document`, and send it.
pub(crate) fn begin_document_load(
    world: &mut World,
    document: lunco_doc::DocumentId,
    display_name: String,
    source: lunco_modelica_api::load::ModelicaLoadSource,
) {
    // Mint the `StatusBus` handle before the load so the canvas overlay
    // sees the document as busy from the first frame after the click.
    let busy = world
        .resource_mut::<lunco_status_core::status_bus::StatusBus>()
        .begin(
            lunco_status_core::status_bus::BusyScope::Document(document.0),
            "opening",
            format!("Loading {display_name}…"),
        );
    world
        .resource_mut::<crate::ui::document_openings::DocumentOpenings>()
        .insert(
            document,
            crate::ui::document_openings::OpeningState::FileLoad { display_name, busy },
        );
    world
        .commands()
        .trigger(lunco_modelica_api::load::LoadModelicaDocument {
            doc: document,
            source,
        });
}

fn open_user_file_class(world: &mut World, path: PathBuf, class: &ClassRef) {
    use crate::model_tabs_types::ModelViewMode;
    use crate::ui::MODEL_VIEW_KIND;

    let Some(path_text) = load_path_text(world, &path) else {
        return;
    };
    let drilled = if class.path.is_empty() {
        None
    } else {
        Some(class.qualified())
    };
    // Non-`.mo` files have no Modelica classes to render in Canvas
    // mode — default the tab to Text mode so the user sees the raw
    // file contents instead of an empty diagram.
    let initial_mode = if path
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| e.eq_ignore_ascii_case("mo"))
        .unwrap_or(false)
    {
        None
    } else {
        Some(ModelViewMode::Text)
    };
    let reserved_doc_id = world
        .resource::<ModelicaDocuments>()
        .iter()
        .find_map(|(id, host)| {
            (host.document().origin().canonical_path() == Some(path.as_path())).then_some(id)
        })
        .unwrap_or_else(|| world.resource::<ModelicaDocuments>().reserve_id());
    let tab_id = world
        .resource_mut::<crate::model_tabs::ModelTabs>()
        .ensure_for(reserved_doc_id, drilled);
    if let Some(mode) = initial_mode {
        world
            .resource_mut::<crate::model_tabs::ModelTabs>()
            .set_view_mode(tab_id, mode);
    }
    world
        .commands()
        .trigger(lunco_workbench_core::commands::OpenTab {
            kind: MODEL_VIEW_KIND.as_str().to_owned(),
            instance: tab_id,
        });

    let display_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Opened")
        .to_string();
    begin_document_load(
        world,
        reserved_doc_id,
        display_name,
        lunco_modelica_api::load::ModelicaLoadSource::File { path: path_text },
    );
}

fn focus_existing_doc_tab(world: &mut World, doc: lunco_doc::DocumentId, qualified: String) {
    use crate::ui::MODEL_VIEW_KIND;
    let drilled = if qualified.is_empty() {
        None
    } else {
        Some(qualified)
    };
    let tab_id = world
        .resource_mut::<crate::model_tabs::ModelTabs>()
        .ensure_for(doc, drilled);
    world
        .commands()
        .trigger(lunco_workbench_core::commands::OpenTab {
            kind: MODEL_VIEW_KIND.as_str().to_owned(),
            instance: tab_id,
        });
}
