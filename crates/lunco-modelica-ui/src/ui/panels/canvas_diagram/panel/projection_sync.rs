//! Projection task management and polling.

use super::super::projection::{
    ProjectedScene, project_scene, projection_relevant_source_hash, target_unit_instance,
};
use super::super::{
    CanvasDiagramState, DiagramProjectionLimits, ProjectionDependencyWait, ProjectionOutcome,
    ProjectionTask, active_doc_from_world_ctx, decorations, render_target_ctx,
};
use crate::model_tabs::ModelTabs;
use crate::ui::document_context::ModelicaDocuments;
use bevy_egui::egui;
use lunco_canvas::Scene;
use lunco_doc::Document;
use lunco_modelica_ast::ModelicaDefinitionExt;
use lunco_workbench_core::PanelCtx;

pub(crate) fn poll_and_swap_projection(
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
    state: &mut CanvasDiagramState,
    render_tab_id: Option<crate::model_tabs_types::TabId>,
) {
    let active_doc = active_doc_from_world_ctx(ctx);
    let current_gen_for_deadline = active_doc.and_then(|d| {
        ctx.resource::<ModelicaDocuments>()
            .and_then(|r| r.host(d))
            .map(|h| h.document().generation())
    });

    let docstate = state.get_mut_for_render(render_tab_id, active_doc);
    let is_initial_projection = docstate.last_seen_gen == 0;

    if docstate.projection_wait.as_ref().is_some_and(|wait| {
        Some(wait.doc) != active_doc || Some(wait.generation) != current_gen_for_deadline
    }) {
        docstate.projection_wait = None;
        docstate.projection_error = None;
        docstate.force_reproject = true;
    }

    if let Some(wait) = docstate.projection_wait.as_ref() {
        let remaining = wait.deadline.saturating_sub(wait.started_at.elapsed());
        if !remaining.is_zero() {
            ui.ctx()
                .request_repaint_after(remaining.min(std::time::Duration::from_millis(250)));
        }
    }

    let timed_out = docstate
        .projection_task
        .as_ref()
        .map(|t| t.spawned_at.elapsed() > t.deadline)
        .unwrap_or(false);
    if timed_out {
        use std::sync::atomic::Ordering;
        if let Some(t) = docstate.projection_task.as_ref() {
            t.cancel.store(true, Ordering::Relaxed);
            bevy::log::warn!(
                "[CanvasDiagram] projection exceeded {:.1}s deadline — cancelled.",
                t.deadline.as_secs_f32()
            );
            docstate.projection_error = Some(format!(
                "diagram projection exceeded its {:.1}s time limit; the source may be too large or unresolved",
                t.deadline.as_secs_f32()
            ));
        }
        if let Some(task) = docstate.projection_task.take() {
            docstate.last_seen_target = task.target_at_spawn;
            docstate.last_seen_source_hash = task.source_hash;
        }
        if let Some(g) = current_gen_for_deadline {
            docstate.last_seen_gen = g;
        }
    }

    let dependency_wait_timed_out = docstate
        .projection_wait
        .as_ref()
        .is_some_and(|wait| wait.started_at.elapsed() > wait.deadline);
    if dependency_wait_timed_out {
        if let Some(wait) = docstate.projection_wait.take() {
            let error = format!(
                "Modelica source roots did not become available before the diagram projection deadline: {}",
                wait.roots.join(", ")
            );
            bevy::log::warn!("[CanvasDiagram] {error}");
            docstate.projection_error = Some(error);
        }
        ui.ctx().request_repaint();
    }

    if docstate.projection_task.as_ref().is_some_and(|task| {
        task.semantic_epoch
            .is_some_and(|epoch| epoch != lunco_modelica_ast::source_memo::source_epoch())
    }) {
        if let Some(task) = docstate.projection_task.take() {
            task.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        ui.ctx().request_repaint();
        return;
    }
    let done_task = docstate.projection_task.as_mut().and_then(|t| {
        t.task.poll_once().map(|projected| {
            (
                t.gen_at_spawn,
                t.doc_at_spawn,
                t.target_at_spawn.clone(),
                t.source_hash,
                projected,
            )
        })
    });

    let done_task = done_task.and_then(|(r#gen, doc, target, source_hash, projected)| {
        if r#gen < docstate.canvas_acked_gen {
            docstate.projection_task = None;
            None
        } else {
            Some((r#gen, doc, target, source_hash, projected))
        }
    });

    if let Some((r#gen, task_doc, target, source_hash, projected)) = done_task {
        let projected = match projected {
            Ok(ProjectionOutcome::Ready(projected)) => projected,
            Ok(ProjectionOutcome::WaitingForSourceRoots(roots)) => {
                // Every outcome below belongs to this request. Recording it keeps
                // a terminal dependency error from being respawned each frame.
                docstate.last_seen_gen = r#gen;
                docstate.last_seen_target = target.clone();
                docstate.last_seen_source_hash = source_hash;
                let Some(handle) = ctx
                    .resource::<crate::engine_resource::ModelicaEngineHandle>()
                    .cloned()
                else {
                    docstate.projection_error = Some(
                        "the Modelica engine is unavailable while resolving source dependencies"
                            .to_owned(),
                    );
                    docstate.projection_task = None;
                    ui.ctx().request_repaint();
                    return;
                };
                let unresolved_roots = if let Some(mut engine) = handle.try_lock() {
                    roots
                        .into_iter()
                        .filter(|root| !engine.has_class(root))
                        .collect::<Vec<_>>()
                } else {
                    roots
                };
                let admission_result = ctx
                    .resource_scope::<lunco_modelica_source_roots::SourceRootRegistry, _>(
                        |ctx, registry| {
                            let Some(channels) =
                                ctx.resource::<lunco_modelica_runtime::ModelicaChannels>()
                            else {
                                return Err("Modelica worker channel is unavailable".to_owned());
                            };
                            lunco_modelica_source_roots::admit_compile_roots(
                                registry,
                                unresolved_roots.iter().cloned(),
                                channels,
                            )
                        },
                    );
                let Some(admission_result) = admission_result else {
                    docstate.projection_task = None;
                    docstate.projection_wait = None;
                    docstate.projection_error =
                        Some("Modelica source-root registry is unavailable".to_owned());
                    ui.ctx().request_repaint();
                    return;
                };
                let admitted_roots = match admission_result {
                    Ok(roots) => roots,
                    Err(error) => {
                        bevy::log::error!(
                            "[CanvasDiagram] source dependencies rejected for target {target:?}: {error}"
                        );
                        docstate.projection_task = None;
                        docstate.projection_wait = None;
                        docstate.projection_error = Some(format!(
                            "Modelica source dependencies could not be admitted: {error}"
                        ));
                        ui.ctx().request_repaint();
                        return;
                    }
                };
                let mirror_failures = handle.try_lock().map(|engine| {
                    admitted_roots
                        .iter()
                        .filter_map(|root| {
                            engine
                                .admitted_source_set_failure(root)
                                .map(|error| format!("{root}: {error}"))
                        })
                        .collect::<Vec<_>>()
                });
                if let Some(failures) = mirror_failures.filter(|failures| !failures.is_empty()) {
                    docstate.projection_task = None;
                    docstate.projection_wait = None;
                    docstate.projection_error = Some(format!(
                        "Modelica authoring source mirrors failed: {}",
                        failures.join("; ")
                    ));
                    ui.ctx().request_repaint();
                    return;
                }
                let pending_roots = unresolved_roots;
                if pending_roots.is_empty() {
                    docstate.projection_task = None;
                    docstate.projection_wait = None;
                    docstate.force_reproject = true;
                    ui.ctx().request_repaint();
                    return;
                }
                let deadline = ctx
                    .resource::<DiagramProjectionLimits>()
                    .map(|limits| limits.max_duration)
                    .unwrap_or(std::time::Duration::from_secs(60));
                let label = format!("Waiting for Modelica sources: {}", pending_roots.join(", "));
                let busy =
                    ctx.resource_scope::<lunco_status_core::status_bus::StatusBus, _>(|_, bus| {
                        bus.begin(
                            lunco_status_core::status_bus::BusyScope::Document(task_doc.0),
                            "projection",
                            label,
                        )
                    });
                docstate.projection_task = None;
                docstate.projection_error = None;
                docstate.projection_wait = busy.map(|busy| {
                    ProjectionDependencyWait::new(
                        task_doc,
                        r#gen,
                        target.clone(),
                        source_hash,
                        pending_roots,
                        deadline,
                        busy,
                    )
                });
                if docstate.projection_wait.is_none() {
                    docstate.projection_error = Some(
                        "status reporting is unavailable while Modelica sources load".to_owned(),
                    );
                }
                ui.ctx().request_repaint();
                return;
            }
            Err(error) => {
                bevy::log::error!(
                    "[CanvasDiagram] projection failed for target {:?}: {}",
                    target,
                    error
                );
                docstate.projection_task = None;
                docstate.projection_wait = None;
                docstate.target_unit_instance = None;
                docstate.projection_error = Some(error);
                docstate.canvas.scene = Scene::new();
                docstate.canvas.selection.clear();
                docstate.last_seen_gen = r#gen;
                docstate.last_seen_target = target;
                docstate.last_seen_source_hash = source_hash;
                ui.ctx().request_repaint();
                return;
            }
        };
        let ProjectedScene {
            scene,
            target_unit_instance: projected_target_unit_instance,
        } = projected;
        bevy::log::info!(
            "[CanvasDiagram] poll_done gen={} target={:?} new_scene_nodes={} old_scene_nodes={}",
            r#gen,
            target,
            scene.node_count(),
            docstate.canvas.scene.node_count(),
        );
        docstate.projection_task = None;
        docstate.projection_wait = None;
        docstate.target_unit_instance = projected_target_unit_instance;
        docstate.projection_error = None;
        let preserved_origins: std::collections::HashSet<String> = docstate
            .canvas
            .selection
            .iter()
            .filter_map(|sid| match sid {
                lunco_canvas::SelectItem::Node(nid) => docstate
                    .canvas
                    .scene
                    .node(*nid)
                    .and_then(|n| n.origin.clone()),
                _ => None,
            })
            .collect();

        let old_origin_to_id: std::collections::HashMap<String, lunco_canvas::NodeId> = docstate
            .canvas
            .scene
            .nodes()
            .filter_map(|(id, n)| n.origin.clone().map(|o| (o, *id)))
            .collect();
        let new_origin_to_id: std::collections::HashMap<String, lunco_canvas::NodeId> = scene
            .nodes()
            .filter_map(|(id, n)| n.origin.clone().map(|o| (o, *id)))
            .collect();
        let id_remap: std::collections::HashMap<lunco_canvas::NodeId, lunco_canvas::NodeId> =
            old_origin_to_id
                .iter()
                .filter_map(|(origin, old_id)| {
                    new_origin_to_id
                        .get(origin)
                        .map(|new_id| (*old_id, *new_id))
                })
                .collect();
        docstate
            .canvas
            .tool
            .remap_node_ids(&|old: lunco_canvas::NodeId| id_remap.get(&old).copied());

        let mut scene = scene;
        let (bg_graphics, bg_plot_nodes): (Vec<_>, Vec<_>) = docstate
            .background_diagram
            .read()
            .ok()
            .and_then(|g| {
                g.as_ref()
                    .map(|(_, gfx, plots)| (gfx.clone(), plots.clone()))
            })
            .unwrap_or_default();
        // Tag source-backed plot tiles with the doc this task was
        // spawned for — *not* the world's current active doc. The
        // task may have started in tab A and completed after the
        // user duplicated / switched to tab B; using the live
        // active doc would bind tile resolution to the wrong sim.
        let source_backed_origins = decorations::emit_diagram_decorations(
            &mut scene,
            &bg_graphics,
            &bg_plot_nodes,
            Some(task_doc),
        );

        let scene_only_nodes: Vec<lunco_canvas::scene::Node> = docstate
            .canvas
            .scene
            .nodes()
            .filter(|(_, n)| {
                n.kind == lunco_viz::kinds::canvas_plot_node::PLOT_NODE_KIND
                    && n.origin
                        .as_deref()
                        .map(|o| !source_backed_origins.contains(o))
                        .unwrap_or(true)
            })
            .map(|(_, n)| n.clone())
            .collect();
        for mut node in scene_only_nodes {
            node.id = scene.alloc_node_id();
            scene.insert_node(node);
        }

        docstate.canvas.scene = scene;
        docstate.canvas.selection.clear();
        if !preserved_origins.is_empty() {
            let new_ids: Vec<lunco_canvas::NodeId> = docstate
                .canvas
                .scene
                .nodes()
                .filter_map(|(nid, n)| {
                    n.origin
                        .as_deref()
                        .filter(|o| preserved_origins.contains(*o))
                        .map(|_| *nid)
                })
                .collect();
            for id in new_ids {
                docstate
                    .canvas
                    .selection
                    .add(lunco_canvas::SelectItem::Node(id));
            }
        }
        docstate.last_seen_gen = r#gen;
        docstate.last_seen_target = target;
        docstate.last_seen_source_hash = source_hash;

        if is_initial_projection {
            if let Some(saved) = docstate.pending_view.take() {
                // Hot-exit restore: honour the saved camera instead of
                // fitting, so a reopened diagram looks exactly as at exit.
                docstate.canvas.viewport.snap_to(saved.center, saved.zoom);
            } else {
                // Defer the first fit until `render_diagram_canvas` has
                // produced the actual canvas response rectangle. The panel
                // UI may have a toolbar, split, or overlay above it, so the
                // pre-widget `Ui::available_size()` is not a reliable camera
                // viewport.
                docstate.pending_fit = true;
            }
        }
        ui.ctx().request_repaint();
    } else if docstate.projection_task.is_some() {
        ui.ctx().request_repaint();
    }
}

pub(crate) fn trigger_projection_if_needed(
    ui: &mut egui::Ui,
    ctx: &mut PanelCtx,
    state: &mut CanvasDiagramState,
    render_tab_id: Option<crate::model_tabs_types::TabId>,
) {
    let Some(doc_id) = active_doc_from_world_ctx(ctx) else {
        return;
    };
    let r#gen = ctx
        .resource::<ModelicaDocuments>()
        .and_then(|r| r.host(doc_id))
        .map(|h| h.document().generation())
        .unwrap_or(0);

    let current_source = ctx
        .resource::<ModelicaDocuments>()
        .and_then(|r| r.host(doc_id))
        .map(|h| h.document().source_arc())
        .unwrap_or_else(|| std::sync::Arc::<str>::from(""));
    let current_source_hash = projection_relevant_source_hash(&current_source);
    let live_target = render_target_ctx(ctx)
        .filter(|(d, _)| *d == doc_id)
        .and_then(|(_, drilled)| drilled)
        .or_else(|| {
            ctx.resource::<ModelTabs>()
                .and_then(|t| t.drilled_class_for_doc(doc_id))
        })
        .or_else(|| crate::ui::context::default_simulation_class(ctx, doc_id));

    {
        let docstate = state.get_mut_for_render(render_tab_id, Some(doc_id));
        if docstate.projection_wait.as_ref().is_some_and(|wait| {
            wait.doc != doc_id
                || wait.generation != r#gen
                || wait.target != live_target
                || wait.source_hash != current_source_hash
        }) {
            docstate.projection_wait = None;
            docstate.projection_error = None;
            docstate.force_reproject = true;
        }
    }

    let needs_project = {
        let docstate = state.get_for_render(render_tab_id, Some(doc_id));
        // Don't respawn while a projection is already in flight —
        // otherwise every frame cancels and re-spawns the task,
        // it never gets to complete, and the canvas stays blank.
        let task_in_flight = docstate.projection_task.is_some();
        let first_render = !match render_tab_id {
            Some(t) => state.has_entry_for_tab(t),
            None => state.has_entry(doc_id),
        };
        let gen_advanced = r#gen != docstate.last_seen_gen && r#gen > docstate.canvas_acked_gen;
        let target_changed = live_target != docstate.last_seen_target;
        let ast_stale = ctx
            .resource::<ModelicaDocuments>()
            .and_then(|r| r.host(doc_id))
            .map(|h| h.document().ast_is_stale())
            .unwrap_or(false);
        if ast_stale {
            ui.ctx().request_repaint();
        }
        // One-shot re-projection requested when source library became resident — forces a
        // re-project so standard-library icons resolve, independent of gen/target.
        let dependency_changed = docstate.semantic_mode
            && docstate.semantic_epoch != lunco_modelica_ast::source_memo::source_epoch();
        let forced = dependency_changed
            || docstate.force_reproject
            || docstate.semantic_mode
                != ctx
                    .resource::<lunco_theme::DiagramPresentationSettings>()
                    .is_some_and(|s| s.semantic_zoom);

        !task_in_flight
            && (first_render
                || target_changed
                || forced
                || (!ast_stale && gen_advanced && {
                    current_source_hash != docstate.last_seen_source_hash
                }))
    };

    if needs_project {
        spawn_projection_task(ctx, state, doc_id, r#gen, render_tab_id);
    } else {
        let docstate = state.get_mut_for_render(render_tab_id, Some(doc_id));
        if r#gen != docstate.last_seen_gen
            && r#gen > docstate.canvas_acked_gen
            && current_source_hash == docstate.last_seen_source_hash
        {
            docstate.last_seen_gen = r#gen;
        }
    }
}

/// Source roots the session still needs before `ast` can be projected. Names in
/// a `within` file may be relative to the enclosing packages, so the package root
/// must be resident before those references can be classified as external.
fn missing_source_roots(
    engine: &mut crate::engine::ModelicaEngine,
    ast: &rumoca_compile::parsing::ast::StoredDefinition,
) -> Vec<String> {
    let within = ast
        .within
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let package_root = lunco_modelica_ast::modelica_path_parts(&within)
        .into_iter()
        .next()
        .filter(|root| !root.is_empty());
    if let Some(root) = package_root
        && !engine.has_class(&root)
    {
        return vec![root];
    }
    lunco_modelica_ast::source_dependencies::required_source_roots(ast)
        .into_iter()
        .filter(|root| {
            lunco_modelica_ast::rumoca_adapter::resolve_class_in_scope(
                engine.session_mut(),
                &within,
                root,
            )
            .is_none()
        })
        .collect()
}

fn spawn_projection_task(
    ctx: &mut PanelCtx,
    state: &mut CanvasDiagramState,
    doc_id: lunco_doc::DocumentId,
    r#gen: u64,
    render_tab_id: Option<crate::model_tabs_types::TabId>,
) {
    let resolved = {
        let registry = match ctx.resource::<ModelicaDocuments>() {
            Some(r) => r,
            None => return,
        };
        registry
            .host(doc_id)
            // Reject a STALE AST. A freshly-opened doc starts life with a
            // `SyntaxCache::empty(gen 0)` placeholder while `generation` is
            // already 1 — and that placeholder has no parse errors, so
            // `strict_ast()` hands back `Some(empty StoredDefinition)`. The
            // very first canvas render (`first_render`) bypasses the
            // `ast_stale` guard in `trigger_projection_if_needed` and would
            // otherwise project this empty AST → 0 nodes → `last_seen_gen`
            // pinned to the current generation. The async parse then lands at
            // the SAME generation (parse install doesn't bump it), so
            // `gen_advanced` is false and the diagram never re-projects —
            // leaving the model stuck on the "no diagram" card (the
            // RocketStage-opened-after-source library-ready bug). Treating a stale AST as
            // "not ready" routes us into the early-return below, which leaves
            // `last_seen_gen` untouched so the real parse triggers a proper
            // re-projection.
            .filter(|host| !host.document().ast_is_stale())
            .and_then(|host| {
                host.document()
                    .strict_ast()
                    .map(|ast| (host.document().source_arc(), ast))
            })
    };
    let (source, ast_arc) = match resolved {
        Some(v) => v,
        None => {
            // Parsing is tracked by the document owner; projection waits for a current AST.
            // Consume the one-shot source library-ready reprojection request too. If we
            // leave `force_reproject` set, `trigger_projection_if_needed`
            // re-enters every frame (forced=true) and we spin here until the
            // AST lands — wasted work each frame. Safe to drop: when the
            // async parse completes it bumps the generation, and
            // first_render/gen_advanced re-spawns the projection with source library now
            // resident, so standard-library icons still resolve.
            let docstate = state.get_mut_for_render(render_tab_id, Some(doc_id));
            docstate.force_reproject = false;
            return;
        }
    };
    let (max_nodes, max_duration) = ctx
        .resource::<DiagramProjectionLimits>()
        .map(|l| (l.max_nodes, l.max_duration))
        .unwrap_or((
            crate::ui::panels::canvas_projection::DEFAULT_MAX_DIAGRAM_NODES,
            std::time::Duration::from_secs(60),
        ));
    let target_class = render_target_ctx(ctx)
        .filter(|(d, _)| *d == doc_id)
        .and_then(|(_, drilled)| drilled)
        .or_else(|| {
            ctx.resource::<ModelTabs>()
                .and_then(|t| t.drilled_class_for_doc(doc_id))
        })
        .or_else(|| crate::ui::context::default_simulation_class(ctx, doc_id));
    let layout = ctx
        .resource::<crate::ui::panels::canvas_projection::DiagramAutoLayoutSettings>()
        .cloned()
        .unwrap_or_default();

    {
        let docstate = state.get_mut_for_render(render_tab_id, Some(doc_id));
        if docstate.last_seen_target != target_class {
            docstate.last_seen_gen = 0;
        }
        docstate.projection_error = None;
        docstate.projection_wait = None;

        let bg_handle = docstate.background_diagram.clone();
        let diag =
            decorations::diagram_annotation_for_target(ast_arc.as_ref(), target_class.as_deref());
        if let Ok(mut guard) = bg_handle.write() {
            *guard = diag;
        }

        if let Some(t) = docstate.projection_task.as_ref() {
            if t.gen_at_spawn != r#gen {
                t.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        docstate.projection_task = None;
    }

    let semantic_zoom = ctx
        .resource::<lunco_theme::DiagramPresentationSettings>()
        .is_some_and(|s| s.semantic_zoom);
    state
        .get_mut_for_render(render_tab_id, Some(doc_id))
        .semantic_mode = semantic_zoom;
    // Editor overlays own exact text; the compiler's parsed-only document
    // entries deliberately do not retain it. Freeze matching generations here.
    let resident_sources: Vec<_> = ctx
        .resource::<ModelicaDocuments>()
        .into_iter()
        .flat_map(|registry| registry.iter())
        .filter(|(_, host)| !host.document().ast_is_stale())
        .filter_map(|(document, host)| {
            host.document()
                .strict_ast()
                .map(|ast| super::super::semantic::ResidentSource {
                    document,
                    source: host.document().source_arc(),
                    ast,
                })
        })
        .collect();
    let semantic_epoch = lunco_modelica_ast::source_memo::source_epoch();
    state
        .get_mut_for_render(render_tab_id, Some(doc_id))
        .semantic_epoch = semantic_epoch;
    let spawned_at = web_time::Instant::now();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_for_task = std::sync::Arc::clone(&cancel);
    let target_for_log = target_class.clone();
    let source_hash = projection_relevant_source_hash(&source);
    let root_model_name = crate::ui::context::simulator_for(ctx, doc_id)
        .and_then(|entity| ctx.get::<lunco_modelica_runtime::ModelicaModel>(entity))
        .map(|model| model.model_name.clone())
        .or_else(|| lunco_modelica_ast::ast_extract::extract_model_name_from_ast(ast_arc.as_ref()));
    let engine_handle = ctx
        .resource::<crate::engine_resource::ModelicaEngineHandle>()
        .cloned();
    let label = match &target_class {
        Some(t) => format!("Projecting {t}"),
        None => "Projecting…".to_string(),
    };

    // Grab `&mut StatusBus` via a nested `resource_scope` of a
    // DIFFERENT resource (CanvasDiagramState is already scoped out at
    // the panel level; we hold the threaded `state` directly). The bus
    // and the canvas state are disjoint, so this is safe.
    let task = ctx.resource_scope::<lunco_status_core::status_bus::StatusBus, _>(|_ctx, bus| {
        lunco_status_core::tracked_task::spawn_tracked_cancellable_result(
            bus,
            lunco_status_core::status_bus::BusyScope::Document(doc_id.0),
            "projection",
            label,
            std::sync::Arc::clone(&cancel),
            async move {
                use std::sync::atomic::Ordering;
                if cancel_for_task.load(Ordering::Relaxed) {
                    return Ok(ProjectionOutcome::Ready(ProjectedScene {
                        scene: Scene::new(),
                        target_unit_instance: None,
                    }));
                }
                bevy::tasks::futures_lite::future::yield_now().await;
                let requested = target_for_log
                    .clone()
                    .or_else(|| {
                        lunco_modelica_ast::ast_extract::extract_model_name_from_ast(&ast_arc)
                    })
                    .ok_or_else(|| "the Modelica source contains no diagram target".to_owned())?;
                let target = ast_arc.qualified_class_name(&requested).ok_or_else(|| {
                    format!(
                        "Modelica diagram target `{requested}` is absent from the current source"
                    )
                })?;
                let handle = engine_handle
                    .as_ref()
                    .ok_or_else(|| "the Modelica engine is unavailable".to_owned())?;
                let (mut isolated, snapshot_result) = {
                    let mut shared = handle.lock();
                    let mut isolated = shared.isolated_for_document_diagram(doc_id, &ast_arc);
                    let engine = isolated.as_mut().unwrap_or(&mut shared);
                    let result = engine
                        .diagram_snapshot(&target, crate::diagram::DiagramScope::ComponentGraph)
                        .map(|snapshot| {
                            let unit_instance = root_model_name
                                .as_deref()
                                .filter(|root| *root != target)
                                .and_then(|root| {
                                    lunco_modelica_ast::rumoca_adapter::component_declarations(
                                        engine.session_mut(),
                                        root,
                                    )
                                    .map(std::sync::Arc::new)
                                })
                                .and_then(|members| target_unit_instance(&members, &target));
                            (snapshot, unit_instance)
                        });
                    (isolated, result)
                };
                let (snapshot, unit_instance) = match snapshot_result {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        let waiting = {
                            let mut engine = handle.lock();
                            missing_source_roots(&mut engine, &ast_arc)
                        };
                        if !waiting.is_empty() {
                            return Ok(ProjectionOutcome::WaitingForSourceRoots(waiting));
                        }
                        return Err(error);
                    }
                };
                let diagram =
                    crate::ui::panels::canvas_projection::import_model_to_diagram_from_ast(
                        ast_arc,
                        source.as_ref(),
                        std::sync::Arc::new(snapshot),
                        max_nodes,
                        &layout,
                    )?;
                bevy::tasks::futures_lite::future::yield_now().await;
                let (mut scene, _) = project_scene(&diagram, handle.try_lock().as_deref_mut());
                if semantic_zoom {
                    let mut shared;
                    let engine = match isolated.as_mut() {
                        Some(engine) => engine,
                        None => {
                            shared = handle.lock();
                            &mut *shared
                        }
                    };
                    super::super::semantic::prepare(
                        &mut scene,
                        engine,
                        max_nodes,
                        &layout,
                        &cancel_for_task,
                        &resident_sources,
                    )?;
                }
                Ok(ProjectionOutcome::Ready(ProjectedScene {
                    scene,
                    target_unit_instance: unit_instance,
                }))
            },
        )
    });
    let Some(task) = task else { return };

    let docstate = state.get_mut_for_render(render_tab_id, Some(doc_id));

    // Consume the one-shot source library-ready re-projection request (if any) — this
    // spawn satisfies it.
    docstate.force_reproject = false;
    docstate.projection_task = Some(ProjectionTask {
        gen_at_spawn: r#gen,
        semantic_epoch: semantic_zoom.then_some(semantic_epoch),
        doc_at_spawn: doc_id,
        target_at_spawn: target_class,
        spawned_at,
        deadline: max_duration,
        cancel,
        task,
        source_hash,
    });
}
