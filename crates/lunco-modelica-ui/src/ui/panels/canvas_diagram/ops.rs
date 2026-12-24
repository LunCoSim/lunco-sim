//! Turns what the user does in a diagram into edits of the source, and applies
//! edits to a document.

use bevy::prelude::*;

use crate::ui::commands::AutoArrangeDiagram;
use crate::ui::document_context::ModelicaDocuments;
use lunco_modelica_ast::ModelicaDefinitionExt;
use lunco_modelica_ast::pretty::{self, Placement};
use lunco_modelica_document::ModelicaOp;

use super::coords::{ModelicaPos, canvas_to_modelica};
use super::{CanvasDiagramState, active_doc_from_world};

/// Apply canvas-authored operations after the panel has finished painting.
#[derive(Event)]
pub(crate) struct ApplyOpsRequested {
    pub(crate) doc: lunco_doc::DocumentId,
    pub(crate) ops: Vec<ModelicaOp>,
}

pub(crate) fn on_apply_ops_requested(trigger: On<ApplyOpsRequested>, mut commands: Commands) {
    let doc = trigger.doc;
    let ops = trigger.ops.clone();
    commands.queue(move |world: &mut World| {
        apply_ops_public(world, doc, ops);
    });
}

/// The class of a tab's diagram, which its edits go to.
pub(super) fn edited_class(
    world: &World,
    tab: crate::model_tabs_types::TabId,
    doc: lunco_doc::DocumentId,
) -> Option<String> {
    let documents = world.resource::<ModelicaDocuments>();
    let ast = documents.host(doc)?.document().strict_ast()?;
    let shown = world.resource::<CanvasDiagramState>().tab(tab)?;
    let class = shown
        .last_seen_target
        .clone()
        .or_else(|| lunco_modelica_ast::ast_extract::extract_model_name_from_ast(&ast))?;
    ast.qualified_class_name(&class)
}

/// The source edits for what happened in a scene.
pub(super) fn build_ops(
    scene: &lunco_canvas::Scene,
    events: &[lunco_canvas::SceneEvent],
    class: &str,
) -> Vec<ModelicaOp> {
    use lunco_canvas::SceneEvent;
    let mut ops: Vec<ModelicaOp> = Vec::new();

    for ev in events {
        match ev {
            SceneEvent::NodeMoved { id, new_min, .. } => {
                let Some(node) = scene.node(*id) else {
                    continue;
                };
                // Plot tiles are vendor-annotation rows in
                // `Diagram(graphics)`, not component placements. They
                // round-trip through `SetPlotNodeExtent` keyed by
                // signal path; the on-screen rect is taken straight
                // from `node.rect` (canvas world coords match the
                // Modelica diagram coord system). Identification:
                // origin format is `"plot:<idx>:<signal>"` — split
                // off the signal to use as the op key.
                if node.kind == lunco_viz::kinds::canvas_plot_node::PLOT_NODE_KIND {
                    let signal = node
                        .origin
                        .as_deref()
                        .and_then(|o| o.strip_prefix("plot:"))
                        .and_then(|rest| rest.split_once(':').map(|(_, s)| s.to_string()))
                        .or_else(|| {
                            // Unbound plot nodes have no source origin;
                            // use their live payload as the signal key.
                            node.data
                                .downcast_ref::<lunco_viz::kinds::canvas_plot_node::PlotNodeData>()
                                .map(|d| d.signal_path.clone())
                        });
                    let Some(signal_path) = signal.filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let w = node.rect.width().max(1.0);
                    let h = node.rect.height().max(1.0);
                    ops.push(ModelicaOp::SetPlotNodeExtent {
                        class: class.to_string(),
                        signal_path,
                        x1: new_min.x,
                        y1: new_min.y,
                        x2: new_min.x + w,
                        y2: new_min.y + h,
                    });
                    continue;
                }
                if node.kind == crate::ui::text_node::TEXT_NODE_KIND {
                    let Some(idx) = node
                        .origin
                        .as_deref()
                        .and_then(|o| o.strip_prefix("text:"))
                        .and_then(|n| n.parse::<usize>().ok())
                    else {
                        continue;
                    };
                    let w = node.rect.width().max(1.0);
                    let h = node.rect.height().max(1.0);
                    // Canvas → Modelica: negate Y so the source
                    // sees +Y up and the round-trip is stable
                    // (re-projection emits the same screen rect).
                    ops.push(ModelicaOp::SetDiagramTextExtent {
                        class: class.to_string(),
                        index: idx,
                        x1: new_min.x,
                        y1: -new_min.y,
                        x2: new_min.x + w,
                        y2: -(new_min.y + h),
                    });
                    continue;
                }
                // The `origin` we set during projection carries the
                // Modelica instance name. Skip if missing (shouldn't
                // happen — projection always sets it).
                let Some(name) = node.origin.clone() else {
                    continue;
                };
                // Use the node's actual icon extent — `Placement::at`
                // hardcodes 20×20, which silently shrinks (or grows)
                // every dragged component back to the default size on
                // re-projection. Read the live `node.rect` instead so
                // the new placement preserves whatever size the icon
                // already has on screen (canvas world coords are 1:1
                // with Modelica units, just Y-flipped).
                let icon_w = node.rect.width().max(1.0);
                let icon_h = node.rect.height().max(1.0);
                let m = super::coords::canvas_min_to_modelica_center(*new_min, icon_w, icon_h);
                ops.push(ModelicaOp::SetPlacement {
                    class: class.to_string(),
                    name,
                    placement: Placement {
                        x: m.x,
                        y: m.y,
                        width: icon_w,
                        height: icon_h,
                    },
                });
                // Rubber-band: incident *authored* wires get their
                // port-side interior waypoint slid by the node's
                // delta so hand-routed bends still meet the moved
                // port. Auto-routed wires (`waypoints_authored=false`)
                // skip — re-projection re-runs A* with the new port
                // positions, no annotation persistence needed.
                let old_min = match ev {
                    SceneEvent::NodeMoved { old_min, .. } => *old_min,
                    _ => continue,
                };
                let dx = new_min.x - old_min.x;
                let dy = new_min.y - old_min.y;
                if dx.abs() < 0.001 && dy.abs() < 0.001 {
                    // no-op move (snap-back) — skip
                } else {
                    let moved_node_id = *id;
                    let incident: Vec<(lunco_canvas::EdgeId, bool, bool)> = scene
                        .edges()
                        .filter_map(|(eid, e)| {
                            if !e.waypoints_authored || e.waypoints.is_empty() {
                                return None;
                            }
                            if e.kind.as_str() != "modelica.connection" {
                                return None;
                            }
                            let is_from = e.from.node == moved_node_id;
                            let is_to = e.to.node == moved_node_id;
                            if is_from || is_to {
                                Some((*eid, is_from, is_to))
                            } else {
                                None
                            }
                        })
                        .collect();
                    for (eid, is_from, is_to) in incident {
                        let Some(edge) = scene.edge(eid) else {
                            continue;
                        };
                        let mut pts = edge.waypoints.clone();
                        if is_from && !pts.is_empty() {
                            pts[0] = lunco_canvas::Pos::new(pts[0].x + dx, pts[0].y + dy);
                        }
                        if is_to && !pts.is_empty() {
                            let last = pts.len() - 1;
                            pts[last] = lunco_canvas::Pos::new(pts[last].x + dx, pts[last].y + dy);
                        }
                        let Some(from_node) = scene.node(edge.from.node) else {
                            continue;
                        };
                        let Some(to_node) = scene.node(edge.to.node) else {
                            continue;
                        };
                        let Some(from_instance) = from_node.origin.clone() else {
                            continue;
                        };
                        let Some(to_instance) = to_node.origin.clone() else {
                            continue;
                        };
                        let modelica_points: Vec<(f32, f32)> =
                            pts.iter().map(|p| (p.x, -p.y)).collect();
                        ops.push(ModelicaOp::SetConnectionLine {
                            class: class.to_string(),
                            from: pretty::PortRef::new(&from_instance, edge.from.port.as_str()),
                            to: pretty::PortRef::new(&to_instance, edge.to.port.as_str()),
                            points: modelica_points,
                        });
                    }
                }
            }
            SceneEvent::NodeResized { id, new_rect, .. } => {
                let Some(node) = scene.node(*id) else {
                    continue;
                };
                if node.kind == lunco_viz::kinds::canvas_plot_node::PLOT_NODE_KIND {
                    let signal = node
                        .origin
                        .as_deref()
                        .and_then(|o| o.strip_prefix("plot:"))
                        .and_then(|rest| rest.split_once(':').map(|(_, s)| s.to_string()))
                        .or_else(|| {
                            node.data
                                .downcast_ref::<lunco_viz::kinds::canvas_plot_node::PlotNodeData>()
                                .map(|d| d.signal_path.clone())
                        });
                    let Some(signal_path) = signal.filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    ops.push(ModelicaOp::SetPlotNodeExtent {
                        class: class.to_string(),
                        signal_path,
                        x1: new_rect.min.x,
                        y1: new_rect.min.y,
                        x2: new_rect.max.x,
                        y2: new_rect.max.y,
                    });
                    continue;
                }
                if node.kind == crate::ui::text_node::TEXT_NODE_KIND {
                    let Some(idx) = node
                        .origin
                        .as_deref()
                        .and_then(|o| o.strip_prefix("text:"))
                        .and_then(|n| n.parse::<usize>().ok())
                    else {
                        continue;
                    };
                    ops.push(ModelicaOp::SetDiagramTextExtent {
                        class: class.to_string(),
                        index: idx,
                        x1: new_rect.min.x,
                        y1: -new_rect.min.y,
                        x2: new_rect.max.x,
                        y2: -new_rect.max.y,
                    });
                    continue;
                }
                // Component icon resize → `SetPlacement` keeping
                // the node's centre fixed but adopting the new
                // width/height. Lets users tighten oversized library
                // icons on the canvas without writing source by hand.
                let Some(name) = node.origin.clone() else {
                    continue;
                };
                let w = new_rect.width().max(1.0);
                let h = new_rect.height().max(1.0);
                let m = super::coords::canvas_min_to_modelica_center(new_rect.min, w, h);
                ops.push(ModelicaOp::SetPlacement {
                    class: class.to_string(),
                    name,
                    placement: Placement {
                        x: m.x,
                        y: m.y,
                        width: w,
                        height: h,
                    },
                });
            }
            SceneEvent::EdgeCreated { from, to, points } => {
                // Resolve canvas port refs → Modelica (instance,
                // port) pairs via node.origin + port.id.
                let Some(from_node) = scene.node(from.node) else {
                    continue;
                };
                let Some(to_node) = scene.node(to.node) else {
                    continue;
                };
                let Some(from_instance) = from_node.origin.clone() else {
                    continue;
                };
                let Some(to_instance) = to_node.origin.clone() else {
                    continue;
                };
                // Click-to-bend during creation → annotation(Line(...))
                // with the captured points (Y-flipped into Modelica
                // coords). Empty list = quick drag, no annotation,
                // domain layer auto-routes.
                let line = if points.is_empty() {
                    None
                } else {
                    Some(pretty::Line {
                        points: points.iter().map(|p| (p.x, -p.y)).collect(),
                    })
                };
                ops.push(ModelicaOp::AddConnection {
                    class: class.to_string(),
                    eq: pretty::ConnectEquation {
                        from: pretty::PortRef::new(&from_instance, from.port.as_str()),
                        to: pretty::PortRef::new(&to_instance, to.port.as_str()),
                        line,
                    },
                });
            }
            SceneEvent::EdgeDeleted { id } => {
                if let Some(op) = op_remove_edge_inner(scene, *id, class) {
                    ops.push(op);
                }
            }
            SceneEvent::NodeDeleted { id, orphaned_edges } => {
                // Orphan edge RemoveConnection ops must go in
                // BEFORE the RemoveComponent so rumoca still sees
                // the edges while resolving the connect(...) spans.
                for eid in orphaned_edges {
                    if let Some(op) = op_remove_edge_inner(scene, *eid, class) {
                        ops.push(op);
                    }
                }
                if let Some(op) = op_remove_node_inner(scene, *id, class) {
                    ops.push(op);
                }
            }
            SceneEvent::EdgeWaypointsChanged { id, points } => {
                let Some(edge) = scene.edge(*id) else {
                    continue;
                };
                if edge.kind.as_str() != "modelica.connection" {
                    continue;
                }
                let Some(from_node) = scene.node(edge.from.node) else {
                    continue;
                };
                let Some(to_node) = scene.node(edge.to.node) else {
                    continue;
                };
                let Some(from_instance) = from_node.origin.clone() else {
                    continue;
                };
                let Some(to_instance) = to_node.origin.clone() else {
                    continue;
                };
                // Modelica diagram Y increases up, and canvas Y increases down.
                let modelica_points: Vec<(f32, f32)> = points.iter().map(|p| (p.x, -p.y)).collect();
                ops.push(ModelicaOp::SetConnectionLine {
                    class: class.to_string(),
                    from: pretty::PortRef::new(&from_instance, edge.from.port.as_str()),
                    to: pretty::PortRef::new(&to_instance, edge.to.port.as_str()),
                    points: modelica_points,
                });
            }
            _ => {}
        }
    }
    ops
}

/// Pick the next free instance name in `scene` for `comp`. First
/// letter of the short class name + smallest unused integer (`R1`,
/// `R2`, …).
pub(super) fn pick_add_instance_name(
    comp: &lunco_modelica_index::index::ClassEntry,
    scene: &lunco_canvas::Scene,
) -> String {
    let prefix = comp.name.chars().next().unwrap_or('X').to_ascii_uppercase();
    let mut n: u32 = 1;
    loop {
        let candidate = format!("{prefix}{n}");
        let taken = scene
            .nodes()
            .any(|(_, node)| node.origin.as_deref() == Some(candidate.as_str()));
        if !taken {
            return candidate;
        }
        n += 1;
    }
}

/// Build an `AddComponent` op at a world-space position with a
/// caller-chosen instance name. Carries the component's default
/// parameter values and a `Placement` annotation so the new node
/// lands at the right spot in both the source and any downstream
/// re-projection.
pub(super) fn op_add_component_with_name(
    comp: &lunco_modelica_index::index::ClassEntry,
    instance_name: &str,
    at_world: lunco_canvas::Pos,
    class: &str,
) -> ModelicaOp {
    let ModelicaPos { x: mx, y: my } = canvas_to_modelica(at_world);
    ModelicaOp::AddComponent {
        class: class.to_string(),
        decl: pretty::ComponentDecl {
            type_name: comp.name.clone(),
            name: instance_name.to_string(),
            modifications: comp
                .parameters
                .iter()
                .filter(|p| !p.default.is_empty())
                .map(|p| (p.name.clone(), p.default.clone()))
                .collect(),
            placement: Some(Placement::at(mx, my)),
        },
    }
}

fn op_remove_node_inner(
    scene: &lunco_canvas::Scene,
    id: lunco_canvas::NodeId,
    class: &str,
) -> Option<ModelicaOp> {
    let node = scene.node(id)?;
    // Plot tiles delete via `RemovePlotNode` keyed by signal path,
    // not `RemoveComponent` which targets a Modelica component
    // declaration. Same dispatch shape as the move handler above.
    if node.kind == lunco_viz::kinds::canvas_plot_node::PLOT_NODE_KIND {
        let signal_path = node
            .origin
            .as_deref()
            .and_then(|o| o.strip_prefix("plot:"))
            .and_then(|rest| rest.split_once(':').map(|(_, s)| s.to_string()))
            .or_else(|| {
                node.data
                    .downcast_ref::<lunco_viz::kinds::canvas_plot_node::PlotNodeData>()
                    .map(|d| d.signal_path.clone())
            })
            .filter(|s| !s.is_empty())?;
        return Some(ModelicaOp::RemovePlotNode {
            class: class.to_string(),
            signal_path,
        });
    }
    if node.kind == crate::ui::text_node::TEXT_NODE_KIND {
        let idx = node
            .origin
            .as_deref()
            .and_then(|o| o.strip_prefix("text:"))
            .and_then(|n| n.parse::<usize>().ok())?;
        return Some(ModelicaOp::RemoveDiagramText {
            class: class.to_string(),
            index: idx,
        });
    }
    let name = node.origin.clone()?;
    Some(ModelicaOp::RemoveComponent {
        class: class.to_string(),
        name,
    })
}

fn op_remove_edge_inner(
    scene: &lunco_canvas::Scene,
    id: lunco_canvas::EdgeId,
    class: &str,
) -> Option<ModelicaOp> {
    let edge = scene.edge(id)?;
    let from_node = scene.node(edge.from.node)?;
    let to_node = scene.node(edge.to.node)?;
    let from_instance = from_node.origin.clone()?;
    let to_instance = to_node.origin.clone()?;
    Some(ModelicaOp::RemoveConnection {
        class: class.to_string(),
        from: pretty::PortRef::new(&from_instance, edge.from.port.as_str()),
        to: pretty::PortRef::new(&to_instance, edge.to.port.as_str()),
    })
}

/// Apply a batch of ops against the bound document. Ops that fail
/// (e.g. RemoveComponent when the instance isn't actually in source
/// — shouldn't happen, but defence in depth) are logged and
/// skipped. After success the doc's generation bumps, which the
/// next frame picks up via `last_seen_gen` and re-projects.
/// Commands such as `MoveComponent` use it too, so undo and source rewriting
/// are the same for the mouse and the API.
pub fn apply_ops_public(world: &mut World, doc_id: lunco_doc::DocumentId, ops: Vec<ModelicaOp>) {
    apply_ops(
        world,
        doc_id,
        ops,
        lunco_twin_journal::AuthorTag::local_user(),
    );
}

/// Apply edits in the World that owns the document.
pub(crate) fn apply_ops(
    world: &mut World,
    doc_id: lunco_doc::DocumentId,
    ops: Vec<ModelicaOp>,
    author: lunco_twin_journal::AuthorTag,
) {
    // Auto-pin every tab pointing at this doc — VS Code semantics:
    // any edit to a preview tab promotes it to a permanent tab so
    // the next browser click doesn't replace it. Cheap (one
    // HashMap walk over open tabs).
    world
        .resource_mut::<crate::model_tabs::ModelTabs>()
        .pin_all_for_doc(doc_id);
    // Stamp the GLOBAL frame-time probe so every Bevy Update tick
    // (not just canvas render) gets logged for the next 5 seconds —
    // catches main-thread blocks anywhere in the schedule.
    crate::frame_time_probe_stamp_edit(world);
    // A window World holds a mirror of the engine's documents: the edit is
    // sent to the engine, and the mirror publishes the result back.
    #[cfg(feature = "api")]
    if world.contains_resource::<lunco_core::LocalCommandRoute>() {
        lunco_modelica_api::edit::trigger_apply_ops(world, doc_id, ops);
        return;
    }
    // Core mutation (egui-free): batch deferral + per-op kernel + canonical
    // journal + read-only banner + mark_changed + source library preload. Shared with
    // the API / headless path (`crate::doc_ops::apply_ops_as`) so the canvas
    // and the API apply ops identically. The new generation makes every tab of
    // the document project again.
    crate::doc_ops::apply_ops_as(world, doc_id, ops, author);
}

/// Observer for [`crate::ui::commands::AutoArrangeDiagram`].
///
/// Assigns every component of the active class a grid position from
/// the current [`crate::ui::panels::canvas_projection::DiagramAutoLayoutSettings`]
/// `arrange_*` parameters and emits a batch of `SetPlacement` ops.
///
/// Iterates the canvas scene (not the AST) so the order matches what
/// the user sees. Each op is separately undo-able via Ctrl+Z.
#[lunco_core::on_command(AutoArrangeDiagram)]
pub fn on_auto_arrange_diagram(trigger: On<AutoArrangeDiagram>, mut commands: Commands) {
    let raw = trigger.event().doc_id;
    commands.queue(move |world: &mut World| {
        // `doc_id = 0` = API / script default = "the tab the user is
        // looking at right now". Resolve from the registry-by-doc lookup
        // so the LunCo API can fire the command without tracking ids.
        let doc_id = if raw.is_unassigned() {
            match active_doc_from_world(world) {
                Some(d) => d,
                None => {
                    bevy::log::warn!("[CanvasDiagram] Auto-Arrange: no active doc");
                    return;
                }
            }
        } else {
            raw
        };
        auto_arrange_now(world, doc_id);
    });
}

fn auto_arrange_now(world: &mut World, doc_id: lunco_doc::DocumentId) {
    let Some(class) = active_class_for_doc(world, doc_id) else {
        bevy::log::warn!("[CanvasDiagram] Auto-Arrange: no class to arrange in doc {doc_id}");
        return;
    };
    let layout = world
        .get_resource::<crate::ui::panels::canvas_projection::DiagramAutoLayoutSettings>()
        .cloned()
        .unwrap_or_default();
    // Capture each node's `origin` (Modelica instance name) AND
    // its existing rect size so Auto-Arrange can preserve per-node
    // extents — the prior `Placement::at` form squashed every icon
    // back to the default 20×20, undoing the user's authored sizes.
    let mut named_with_size: Vec<(String, f32, f32)> = {
        let Some(tab_id) = crate::ui::commands::nav::visible_tab_for_doc(world, doc_id) else {
            bevy::log::warn!("[CanvasDiagram] Auto-Arrange: doc {doc_id} has no visible tab");
            return;
        };
        let Some(state) = world.get_resource::<CanvasDiagramState>() else {
            return;
        };
        let Some(docstate) = state.tab(tab_id) else {
            return;
        };
        docstate
            .canvas
            .scene
            .nodes()
            .filter_map(|(_, n)| {
                let origin = n.origin.clone()?;
                Some((origin, n.rect.width().max(1.0), n.rect.height().max(1.0)))
            })
            .collect()
    };
    // Stable sort + dedup by name: the original `dedup()` only
    // removed adjacent duplicates, which the unsorted scene order
    // didn't guarantee.
    named_with_size.sort_by(|a, b| a.0.cmp(&b.0));
    named_with_size.dedup_by(|a, b| a.0 == b.0);
    if named_with_size.is_empty() {
        bevy::log::warn!(
            "[CanvasDiagram] Auto-Arrange: the canvas of doc {doc_id} shows no components"
        );
        return;
    }

    let cols = layout.cols.max(1);
    let dx = layout.spacing_x;
    let dy = layout.spacing_y;
    let stagger = dx * layout.row_stagger;
    let ops: Vec<ModelicaOp> = named_with_size
        .into_iter()
        .enumerate()
        .map(|(idx, (name, w, h))| {
            let row = idx / cols;
            let col = idx % cols;
            let row_shift = if row % 2 == 1 { stagger } else { 0.0 };
            // Canvas world coords (+Y down). Convert to Modelica
            // centre (+Y up) via the shared helper so the ops emit
            // the same coord frame a drag would.
            let wx = col as f32 * dx + row_shift;
            let wy = row as f32 * dy;
            let m =
                super::coords::canvas_min_to_modelica_center(lunco_canvas::Pos::new(wx, wy), w, h);
            ModelicaOp::SetPlacement {
                class: class.clone(),
                name,
                placement: Placement {
                    x: m.x,
                    y: m.y,
                    width: w,
                    height: h,
                },
            }
        })
        .collect();
    if ops.is_empty() {
        return;
    }
    bevy::log::info!(
        "[CanvasDiagram] Auto-Arrange: emitting {} SetPlacement ops",
        ops.len()
    );
    apply_ops_public(world, doc_id, ops);
}

/// Resolve the active class name for an Auto-Arrange target. Prefers
/// the drilled-in class for source library tabs, then uses the shared
/// simulation-class selector.
pub fn active_class_for_doc(world: &mut World, doc_id: lunco_doc::DocumentId) -> Option<String> {
    // A document may have both its root tab and drilled-in class tabs. The
    // focused tab, not HashMap iteration order, owns the class that an edit
    // command such as Auto-Arrange must mutate.
    if let Some(tab_id) = crate::ui::commands::nav::visible_tab_for_doc(world, doc_id) {
        if let Some(class) = world
            .resource::<crate::model_tabs::ModelTabs>()
            .get(tab_id)
            .and_then(|tab| tab.drilled_class.clone())
        {
            return Some(class);
        }
    }
    crate::sim_default::default_simulation_class(world, doc_id)
}

/// `PanelCtx` sibling of [`active_class_for_doc`] — same precedence,
/// reading resources through the capability-narrowed panel context.
pub fn active_class_for_doc_ctx(
    ctx: &lunco_workbench_core::PanelCtx,
    doc_id: lunco_doc::DocumentId,
) -> Option<String> {
    if let Some(c) = crate::ui::context::drilled_class_for_doc(ctx, doc_id) {
        return Some(c);
    }
    crate::ui::context::default_simulation_class(ctx, doc_id)
}
