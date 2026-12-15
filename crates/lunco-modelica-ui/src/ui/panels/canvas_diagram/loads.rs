//! Drill-in: open a library class read-only. The workbench reserves a doc
//! id, opens its Canvas tab and sends `LoadModelicaDocument` with the class
//! slice; the engine installs it and the tab binds on
//! `ModelicaDocumentLoaded` (see [`crate::ui::document_openings`]).

use crate::ui::document_context::ModelicaDocuments;
use crate::ui::document_openings::{DocumentOpenings, OpeningState};
use bevy::prelude::*;

/// Open a Modelica class selected in a canvas node through the asynchronous
/// domain loader. The panel only carries the qualified class name.
#[derive(Event)]
pub(crate) struct DrillIntoClassRequested {
    pub(crate) qualified: String,
}

pub(crate) fn on_drill_into_class_requested(
    trigger: On<DrillIntoClassRequested>,
    mut commands: Commands,
) {
    let qualified = trigger.qualified.clone();
    commands.queue(move |world: &mut World| {
        drill_into_class(world, &qualified);
    });
}

/// Open the Modelica class with `qualified` name in a new tab. The tab
/// appears immediately with a "Loading…" overlay; the engine reads the class
/// and the content lands when it is installed.
pub fn drill_into_class(world: &mut World, qualified: &str) {
    // Opening a Modelica class is a workbench navigation action, not merely a
    // tab allocation. A generated network can be opened from the simulation
    // Build perspective; switch to the Modelica perspective before creating
    // the tab so the user lands on the diagram instead of the 3D viewport.
    // The concrete workbench shell is extracted while egui panels render, so
    // navigation must use the workbench's deferred command boundary rather than touching
    // the resource directly. The workbench drains perspective requests before
    // tab requests, preserving this ordering even when the gesture originated
    // inside a panel render.
    world
        .commands()
        .trigger(lunco_workbench_core::commands::ActivatePerspective {
            id: "modelica_analyze".into(),
        });

    // On web the source library *source* tar is unpacked lazily: the fast-path bundle
    // install registers only the parsed AST (`GLOBAL_PARSED_SOURCE_BUNDLE`), leaving
    // the source files stashed compressed. The path resolvers below query
    // `global_library_sources()`, which is empty for source files until that
    // unpack runs — so without this, clicking any source library class in the library
    // tree (or a canvas drill-in) silently no-ops on web. Unpack now;
    // it's idempotent and one-time. Native already has the sources on disk.
    #[cfg(target_arch = "wasm32")]
    if let Err(message) = lunco_modelica_library::source_library::ensure_library_source_unpacked() {
        bevy::log::warn!("{message}");
        world.commands().trigger(lunco_core::RuntimeError {
            name: "source-library-unpack-failed".into(),
            message,
        });
        return;
    }

    // Try source library paths first (resolves Modelica.* and any other source library-rooted
    // qualified path). Fallback: scan the open document registry for a
    // doc whose AST contains the requested class — handles non-source library
    // user-opened files (e.g. `assets/models/AnnotatedRocketStage.mo`)
    // where the qualified name lives only in a workspace document.
    let file_path = lunco_modelica_library::package_paths::resolve_class_path_indexed(qualified)
        .or_else(|| lunco_modelica_library::package_paths::locate_library_file(qualified));
    if let Some(file_path) = file_path {
        open_drill_in_tab(world, qualified, &file_path);
        return;
    }
    // Open-document fallback: find a host whose parsed AST resolves the
    // qualified path. Reuse its tab + just set the drill-in class. Shares
    // the "which open doc owns this class" rule with the by-name source
    // resolver (duplicate) via the one helper.
    let target_doc = crate::ui::class_source::find_open_doc_with_class(world, qualified);
    if let Some(doc_id) = target_doc {
        // Allocate (or focus) a tab dedicated to this `(doc, class)`.
        // Distinct sibling classes from the same `.mo` file get their
        // own tabs — that's the whole point of keying ModelTabs by
        // TabId rather than DocumentId.
        let tab_id = {
            let mut tabs = world.resource_mut::<crate::model_tabs::ModelTabs>();
            // Drill-in is a deliberate navigation gesture (canvas
            // double-click), so the tab is pinned via ensure_for —
            // not the preview slot. Same-class re-drill focuses;
            // sibling drills still get their own tabs.
            let tab_id = tabs.ensure_for(doc_id, Some(qualified.to_string()));
            if let Some(tab) = tabs.get_mut(tab_id) {
                tab.view_mode = crate::model_tabs_types::ModelViewMode::Canvas;
            }
            tab_id
        };
        // `ensure_for(doc_id, Some(qualified))` immediately above
        // already wrote it.
        if let Some(mut workspace) = world.get_resource_mut::<lunco_workspace::WorkspaceResource>()
        {
            workspace.active_document = Some(doc_id);
        }
        world
            .commands()
            .trigger(lunco_workbench_core::commands::OpenTab {
                kind: crate::ui::MODEL_VIEW_KIND.as_str().to_owned(),
                instance: tab_id,
            });
        bevy::log::info!(
            "[CanvasDiagram] drill-in: opened tab #{tab_id} for `{}` on existing doc",
            qualified,
        );
        return;
    }
    // External example: a LunCoSim model in the asset library
    // (`assets/models/*.mo`). This
    // is the third `SourceRootKind` (`Bundled`), so routing it here means
    // `OpenClass{qualified}` resolves the WHOLE schema — source library, open workspace
    // docs, AND bundled demos — through one command instead of the Welcome
    // panel owning a separate bundled opener. Match the top-level qualified
    // segment against a bundled model's filename stem and open it in-memory.
    let parts = lunco_modelica_ast::modelica_path_parts(qualified);
    let stem = parts.first().map(String::as_str).unwrap_or(qualified);
    if crate::models::bundled_models().is_ok_and(|models| {
        models
            .iter()
            .any(|m| m.filename.trim_end_matches(".mo") == stem)
    }) {
        bevy::log::info!("[CanvasDiagram] drill-in: opening bundled `{stem}`");
        crate::ui::panels::package_browser::open_class(
            world,
            crate::class_ref::ClassRef::bundled([stem]),
            true,
        );
        return;
    }
    bevy::log::warn!(
        "[CanvasDiagram] drill-in: could not locate `{}` (no source library match, no open doc, no bundled model)",
        qualified
    );
}

/// Open a tab for the `qualified` class on a reserved document identity and
/// ask the engine to load the class slice into it.
///
/// The user sees:
///  1. Instant: a new tab titled with the class short name.
///  2. Immediately: an "Loading…" overlay on the canvas.
///  3. A moment later: the real source + diagram populates.
///
/// If a tab for the same file path is already open (from a
/// previous drill-in), we focus it instead of making a second.
fn open_drill_in_tab(world: &mut World, qualified: &str, file_path: &std::path::Path) {
    let Some(path) = crate::ui::panels::package_browser::load_path_text(world, file_path) else {
        return;
    };
    // Find or allocate the doc. Reuse an existing one only if the
    // same `(file, drilled-in class)` was opened before — keying on
    // file alone collapsed sibling source library classes (e.g. `Integrator`
    // and `Derivative` both in `Continuous.mo`) onto one tab, so a
    // second drill silently focused the first tab instead of
    // showing the requested class.
    let existing_doc = {
        let registry = world.resource::<ModelicaDocuments>();
        let tabs = world.resource::<crate::model_tabs::ModelTabs>();
        // A tab whose `(doc.file, drilled_class)` matches the new
        // request — re-focus it instead of allocating a duplicate.
        tabs.iter().find_map(|(_id, state)| {
            if state.drilled_class.as_deref() != Some(qualified) {
                return None;
            }
            let same_file = registry
                .host(state.doc)
                .and_then(|h| match h.document().origin() {
                    lunco_doc::DocumentOrigin::File { path, .. } => Some(path == file_path),
                    _ => None,
                })
                .unwrap_or(false);
            same_file.then_some(state.doc)
        })
    };
    if let Some(document) = existing_doc {
        let replication = lunco_core_session::current_replication_owner_in(world);
        let workspace = world
            .get_resource::<lunco_workspace::WorkspaceResource>()
            .map(|workspace| &workspace.0);
        let live = lunco_workspace::PinnedDocumentRuntimeOwner::for_document(document, workspace)
            .is_ok_and(|pin| pin.is_current(workspace, replication.as_ref()));
        if !live {
            let message = format!(
                "Library document {document} belongs to a retired runtime owner; reopen its source explicitly"
            );
            warn!("{message}");
            world.commands().trigger(lunco_core::RuntimeError {
                name: "modelica-file-open-failed".into(),
                message,
            });
            return;
        }
    }
    let (doc_id, needs_load) = if let Some(id) = existing_doc {
        (id, false)
    } else {
        // Reserve a doc id; the engine installs the class slice under it.
        // Until then panels render the "Loading resource…" overlay from the
        // `(Document, "drill-in")` bus entry.
        let registry = world.resource_mut::<ModelicaDocuments>();
        let id = registry.reserve_id();
        (id, true)
    };

    if needs_load {
        let busy = world
            .resource_mut::<lunco_status_core::status_bus::StatusBus>()
            .begin(
                lunco_status_core::status_bus::BusyScope::Document(doc_id.0),
                "drill-in",
                format!("Loading {qualified}"),
            );
        world.resource_mut::<DocumentOpenings>().insert(
            doc_id,
            OpeningState::DrillIn {
                qualified: qualified.to_string(),
                busy,
            },
        );
        world
            .commands()
            .trigger(lunco_modelica_api::load::LoadModelicaDocument {
                doc: doc_id,
                source: lunco_modelica_api::load::ModelicaLoadSource::LibraryClass {
                    path: path.clone(),
                    qualified: qualified.to_string(),
                },
            });
    }
    // Register the tab + land the user in Canvas view (they
    // drilled FROM a canvas, so the canvas is what they expect
    // to see). Default `view_mode` is Text for newly-created
    // scratch models; drill-in is a different use case.
    let tab_id = {
        let mut model_tabs = world.resource_mut::<crate::model_tabs::ModelTabs>();
        let tab_id = model_tabs.ensure_for(doc_id, Some(qualified.to_string()));
        if let Some(tab) = model_tabs.get_mut(tab_id) {
            tab.view_mode = crate::model_tabs_types::ModelViewMode::Canvas;
        }
        tab_id
    };
    world
        .commands()
        .trigger(lunco_workbench_core::commands::OpenTab {
            kind: crate::ui::MODEL_VIEW_KIND.as_str().to_owned(),
            instance: tab_id,
        });

    bevy::log::info!(
        "[CanvasDiagram] drill-in: opened placeholder tab for `{}` (file: `{}`) — loading in background",
        qualified,
        file_path.display()
    );
}
