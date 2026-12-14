//! Package Browser — Dymola-style library tree.

use crate::class_ref::{ClassRef, Library};
use crate::ui::document_context::ModelicaDocuments;
use bevy::prelude::*;
use bevy_egui::egui;
use std::path::PathBuf;

mod render;

// The egui-free package-tree backend (data types, scanner, cache,
// library-tree builder) lives in the ungated `crate::package_tree` module
// so the headless/server build can resolve packages without egui. The Twin
// Browser renders that backend; this module owns loading and opening.
use crate::package_tree::PackageTreeCache;
use lunco_modelica_index::package_tree::types::PackageNode;
use lunco_workbench_browser::BrowserQuery;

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
    registry: Res<ModelicaDocuments>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    connection: Option<Res<lunco_core_session::ClientConnection>>,
    replica: Option<Res<lunco_core_session::ReplicatedScene>>,
) {
    let tree_id = trigger.tree_id.clone();
    let pinned = trigger.pinned;
    let replication =
        lunco_core_session::current_replication_owner(connection.as_deref(), replica.as_deref());
    let admission = crate::ui::document_openings::FileOpenAdmission::capture(
        &registry,
        workspace.as_deref().map(|workspace| &workspace.0),
        replication.as_ref(),
    );
    commands.queue(move |world: &mut World| {
        let class = ClassRef::parse_tree_id(&tree_id).or_else(|| resolve_mem_id(world, &tree_id));
        if let Some(class) = class {
            open_class(world, class, pinned, admission);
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

/// Refresh the bundled examples tree once the generated editor index arrives.
/// The runtime model inventory is already available at boot, so this update
/// only replaces its flat presentation with the richer authored tree.
pub fn on_library_editor_index_became_ready(
    _trigger: On<lunco_modelica_index::visual_diagram::LibraryEditorIndexBecameReady>,
    mut cache: ResMut<PackageTreeCache>,
) {
    refresh_bundled_tree(&mut cache, "LibraryEditorIndexBecameReady");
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
            if id == "bundled_root" {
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
        canvas.request_reproject_all();
        bevy::log::debug!(
            "[PackageBrowser] source root `{}` changed: reprojected open diagrams",
            trigger.event().root
        );
    }
}

pub fn handle_package_loading_tasks(mut cache: ResMut<PackageTreeCache>) {
    use bevy::tasks::futures_lite::future;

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

/// Render the children of one named root in [`PackageTreeCache::roots`]
/// inside the Twin panel's per-library section. Ordinary browsing scans one
/// package at a time; filtering completes each candidate source root in the
/// background so the query covers every package below it.
pub fn render_root_subtree(
    ui: &mut egui::Ui,
    ctx: &mut lunco_workbench_browser::BrowserCtx<'_, '_>,
    root_id: &str,
) {
    let query = ctx.resource::<BrowserQuery>().cloned().unwrap_or_default();
    let active_doc = ctx
        .resource::<lunco_workspace::WorkspaceResource>()
        .and_then(|ws| ws.active_document);
    let active_path_str = active_doc.and_then(|d| {
        ctx.resource::<ModelicaDocuments>()
            .and_then(|r| r.host(d))
            .map(|h| h.document().origin().display_name())
    });
    let active_path = active_path_str.as_deref();
    let theme = ctx
        .resource::<lunco_theme::Theme>()
        .cloned()
        .unwrap_or_else(lunco_theme::Theme::default);

    // Read-only render: read the cache, render the root's children, and
    // collect (1) any user action and (2) lazy-scan requests. Both are
    // dispatched through typed intents after the read borrow ends.
    let mut action: Option<render::PackageAction> = None;
    let mut load_out: Vec<(String, bool)> = Vec::new();
    if let Some(cache) = ctx.resource::<PackageTreeCache>() {
        if let Some(PackageNode::Category {
            name,
            package_path,
            children,
            is_loading,
            ..
        }) = cache
            .roots
            .iter()
            .find(|root| matches!(root, PackageNode::Category { id, .. } if id == root_id))
        {
            ui.set_max_width(ui.available_width());
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            let root_label_matches = query.matches(name) || query.matches(package_path);
            let tree_incomplete = children
                .as_deref()
                .is_none_or(package_tree_has_unscanned_nodes);
            let tree_loading = *is_loading
                || children
                    .as_deref()
                    .is_some_and(package_tree_has_loading_nodes);
            let search_pending = query.is_active() && !root_label_matches && tree_incomplete;
            if let Some(error) = cache.scan_errors.get(root_id) {
                ui.add(egui::Label::new(format!("Could not load package: {error}")).wrap());
                if ui.button("Retry").clicked() {
                    load_out.push((root_id.to_owned(), search_pending));
                }
            } else if search_pending {
                if !tree_loading {
                    load_out.push((root_id.to_owned(), true));
                }
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    ui.label("Searching source packages…");
                });
            } else if let Some(kids) = children {
                for kid in kids.iter() {
                    if let Some(a) = render::render_node_single_ro(
                        kid,
                        ui,
                        active_path,
                        None,
                        0,
                        &mut load_out,
                        &cache.scan_errors,
                        &theme,
                        &query,
                        root_label_matches,
                    ) {
                        action = Some(a);
                    }
                }
            } else {
                load_out.push((root_id.to_string(), false));
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    ui.label(
                        egui::RichText::new("⌛ Loading...")
                            .text_style(lunco_theme::TypographyRole::Body.text_style())
                            .italics()
                            .color(egui::Color32::GRAY),
                    );
                });
            }
        } else {
            return;
        }
    }

    // Resolve requested IDs through the current tree after the egui pass.
    for (id, complete) in load_out {
        let _ = ctx.resource_scope::<PackageTreeCache, _>(move |_, cache| {
            use bevy::tasks::AsyncComputeTaskPool;
            if complete {
                let mut affected = Vec::new();
                if let Some(root) = cache
                    .roots
                    .iter()
                    .find(|root| matches!(root, PackageNode::Category { id: root_id, .. } if root_id == &id))
                {
                    collect_package_tree_ids(root, &mut affected);
                }
                for affected_id in affected {
                    cache.scan_errors.remove(&affected_id);
                }
            } else {
                cache.scan_errors.remove(&id);
            }
            // Resolve the package_path for `id` from the live tree (the
            // read-only renderer only had the id for nested categories).
            if let Some((children, is_loading, package_path)) =
                find_category_scan_target(&mut cache.roots, &id)
            {
                if (children.is_none() || complete) && !*is_loading {
                    *is_loading = true;
                    let pool = AsyncComputeTaskPool::get();
                    let parent_id = id.clone();
                    let task = pool.spawn(async move {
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
        });
    }

    if let Some(render::PackageAction::Open(id, _name, _lib, pinned)) = action {
        ctx.trigger(OpenPackageClassRequested {
            tree_id: id,
            pinned,
        });
    } else if let Some(render::PackageAction::DragStart { library_path }) = action {
        if let Some(def) =
            lunco_modelica_index::visual_diagram::library_class_by_path(&library_path)
        {
            let _ = ctx.resource_scope::<crate::ui::panels::palette::ComponentDragPayload, _>(
                |_, payload| payload.def = Some(def),
            );
        }
    }
}

/// Whether a named library root should remain visible for the current query.
pub(crate) fn root_matches(cache: &PackageTreeCache, root_id: &str, query: &BrowserQuery) -> bool {
    if !query.is_active() {
        return true;
    }
    root_has_matching_content(cache, root_id, query) || root_has_unscanned_content(cache, root_id)
}

fn root_has_unscanned_content(cache: &PackageTreeCache, root_id: &str) -> bool {
    cache
        .roots
        .iter()
        .find_map(|root| match root {
            PackageNode::Category {
                id,
                children,
                is_loading,
                ..
            } if id == root_id => Some(
                children.is_none()
                    || *is_loading
                    || children
                        .as_deref()
                        .is_some_and(package_tree_has_unscanned_nodes),
            ),
            _ => None,
        })
        .unwrap_or(false)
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

pub(crate) fn root_has_matching_content(
    cache: &PackageTreeCache,
    root_id: &str,
    query: &BrowserQuery,
) -> bool {
    cache
        .roots
        .iter()
        .find_map(|root| match root {
            PackageNode::Category {
                id,
                name,
                package_path,
                children,
                ..
            } if id == root_id => Some(
                query.matches(name)
                    || query.matches(package_path)
                    || children.as_deref().is_some_and(|kids| {
                        kids.iter().any(|kid| render::node_matches(kid, query))
                    }),
            ),
            _ => None,
        })
        .unwrap_or(false)
}

/// Find the Category node identified by `id` anywhere in `nodes`,
/// returning mutable access to its `children`/`is_loading` plus its
/// `package_path`. Used by the deferred lazy-scan spawn in
/// [`render_root_subtree`].
fn find_category_scan_target<'a>(
    nodes: &'a mut [PackageNode],
    id: &str,
) -> Option<(&'a mut Option<Vec<PackageNode>>, &'a mut bool, String)> {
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
                let pp = package_path.clone();
                return Some((children, is_loading, pp));
            }
            if let Some(kids) = children {
                if let Some(found) = find_category_scan_target(kids, id) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn collect_package_tree_ids(node: &PackageNode, out: &mut Vec<String>) {
    if let PackageNode::Category { id, children, .. } = node {
        out.push(id.clone());
        if let Some(children) = children {
            for child in children {
                collect_package_tree_ids(child, out);
            }
        }
    }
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
pub(crate) fn capture_file_admission(
    world: &World,
) -> crate::ui::document_openings::FileOpenAdmission {
    let replication = lunco_core_session::current_replication_owner_in(world);
    crate::ui::document_openings::FileOpenAdmission::capture(
        world.resource::<ModelicaDocuments>(),
        world
            .get_resource::<lunco_workspace::WorkspaceResource>()
            .map(|workspace| &workspace.0),
        replication.as_ref(),
    )
}

pub(crate) fn open_class(
    world: &mut World,
    class: ClassRef,
    pinned: bool,
    admission: crate::ui::document_openings::FileOpenAdmission,
) {
    let _ = pinned; // VS Code preview/pin semantics — wired through later.
    match &class.library {
        Library::Source { .. } => {
            // The slim-slice drill-in path is exactly what we need
            // for system libraries: it owns the file lookup, the
            // class-slice extraction, the tab plumbing, and the
            // `DocumentOpenings` busy state. Pass the absolute qualified
            // name so its `package_paths::resolve_class_path_indexed`
            // can find the owning .mo file.
            crate::ui::panels::canvas_diagram::drill_into_class(
                world,
                &class.qualified(),
                admission.file,
            );
        }
        Library::Bundled => {
            open_bundled_class(world, &class);
        }
        Library::UserFile { path } => {
            open_user_file_class(world, path.clone(), &class, admission);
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
    use bevy::tasks::AsyncComputeTaskPool;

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
    let filename_for_task = filename;
    let task = AsyncComputeTaskPool::get().spawn(async move {
        let origin = lunco_doc::DocumentOrigin::Bundled {
            filename: filename_for_task.clone(),
        };
        let result = match crate::models::get_model(&filename_for_task) {
            Ok(Some(source_text)) => Ok((
                lunco_modelica_document::ModelicaDocument::with_origin(
                    reserved_doc_id,
                    source_text,
                    origin,
                ),
                lunco_workspace::DocumentRuntimeOwner::Application,
            )),
            Ok(None) => Err(format!("Bundled model not found: {filename_for_task}")),
            Err(error) => Err(error),
        };
        (
            crate::package_tree::cache::FileLoadResult {
                doc_id: reserved_doc_id,
                result,
            },
            None,
        )
    });
    // Mint a `StatusBus` handle BEFORE inserting into `DocumentOpenings`
    // so the canvas overlay sees the doc as busy from the very first
    // frame after the user clicked open. Handed off to the projection
    // stage by `drive_file_load_openings` (see that fn).
    let busy = world
        .resource_mut::<lunco_status_core::status_bus::StatusBus>()
        .begin(
            lunco_status_core::status_bus::BusyScope::Document(reserved_doc_id.0),
            "opening",
            format!("Loading {display_name}…"),
        );
    world
        .resource_mut::<crate::ui::document_openings::DocumentOpenings>()
        .insert(
            reserved_doc_id,
            crate::ui::document_openings::OpeningState::FileLoad {
                display_name,
                task,
                busy,
            },
        );
}

fn open_user_file_class(
    world: &mut World,
    path: PathBuf,
    class: &ClassRef,
    admission: crate::ui::document_openings::FileOpenAdmission,
) {
    use crate::model_tabs_types::ModelViewMode;
    use crate::ui::MODEL_VIEW_KIND;
    use bevy::tasks::AsyncComputeTaskPool;

    let drilled = if class.path.is_empty() {
        None
    } else {
        Some(class.qualified())
    };
    let read_only_library = lunco_assets_runtime::library::owns_filesystem_path(&path);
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
    let path_for_task = path;
    let mut admission = admission;
    let task = AsyncComputeTaskPool::get().spawn(async move {
        admission.resolve_residents();
        let file_admission = admission.file.clone();
        let result = lunco_modelica_runtime::source_asset::read_admitted_file(
            &path_for_task,
            file_admission,
        )
        .await
        .map(|(resolved, source_text)| {
            let origin = lunco_doc::DocumentOrigin::File {
                path: resolved.path,
                writable: !read_only_library,
            };
            (
                lunco_modelica_document::ModelicaDocument::with_origin(
                    reserved_doc_id,
                    source_text,
                    origin,
                ),
                resolved.runtime,
            )
        });
        (
            crate::package_tree::cache::FileLoadResult {
                doc_id: reserved_doc_id,
                result,
            },
            Some(admission),
        )
    });
    // Mint a `StatusBus` handle BEFORE inserting; handed off to the
    // projection stage in `drive_file_load_openings`. See the matching
    // block in `open_bundled_file_class`.
    let busy = world
        .resource_mut::<lunco_status_core::status_bus::StatusBus>()
        .begin(
            lunco_status_core::status_bus::BusyScope::Document(reserved_doc_id.0),
            "opening",
            format!("Loading {display_name}…"),
        );
    world
        .resource_mut::<crate::ui::document_openings::DocumentOpenings>()
        .insert(
            reserved_doc_id,
            crate::ui::document_openings::OpeningState::FileLoad {
                display_name,
                task,
                busy,
            },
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
