//! Component Properties: the parameters of the component selected on a diagram,
//! the signal and title of a selected plot, or the words of a selected text.
//!
//! The panel is a [`lunco_ui::property_panel`]. It follows the active model's
//! diagram or the model it is pinned to. A parameter edit goes through
//! [`ApplyModelicaOps`], the command an API caller uses.

use bevy::prelude::*;
use lunco_canvas::SelectItem;
use lunco_modelica_api::edit::{ApiOp, ApplyModelicaOps};
use lunco_ui::property_panel::{Rows, publish_property_panel};
use lunco_viz::kinds::canvas_plot_node::{PLOT_NODE_KIND, PlotNodeData};
use lunco_workbench_core::PanelCtx;

use crate::ui::doc_pin::{PinKind, pin_rows, resolved_inspector_doc};
use crate::ui::document_context::ModelicaDocuments;
use crate::ui::panels::canvas_diagram::CanvasDiagramState;

/// Panel id, exposure namespace and form id.
const PROPERTIES: &str = "modelica_diagram_inspector";

#[derive(Event, Clone, Debug)]
pub(crate) struct PlotBindingRequested {
    doc: lunco_doc::DocumentId,
    node: lunco_canvas::NodeId,
    entity_bits: u64,
    path: String,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct PlotTitleRequested {
    doc: lunco_doc::DocumentId,
    node: lunco_canvas::NodeId,
    title: String,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct DiagramTextRequested {
    doc: lunco_doc::DocumentId,
    node: lunco_canvas::NodeId,
    index: usize,
    text: String,
}

pub(crate) fn on_plot_binding_requested(trigger: On<PlotBindingRequested>, mut commands: Commands) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        apply_plot_binding(
            world,
            request.doc,
            request.node,
            request.entity_bits,
            &request.path,
        );
    });
}

pub(crate) fn on_plot_title_requested(trigger: On<PlotTitleRequested>, mut commands: Commands) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        apply_plot_title(world, request.doc, request.node, &request.title);
    });
}

pub(crate) fn on_diagram_text_requested(trigger: On<DiagramTextRequested>, mut commands: Commands) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        apply_diagram_text_string(
            world,
            request.doc,
            request.node,
            request.index,
            &request.text,
        );
    });
}

pub(crate) fn install(app: &mut App) {
    app.add_observer(on_plot_binding_requested)
        .add_observer(on_plot_title_requested)
        .add_observer(on_diagram_text_requested)
        .add_systems(
            Update,
            publish_properties
                .run_if(super::panel_visible(PROPERTIES))
                .run_if(lunco_exposure_core::publication_due()),
        );
}

/// The first selected item of the document's diagram.
fn selection(world: &World, doc: lunco_doc::DocumentId) -> Option<SelectItem> {
    world
        .get_resource::<CanvasDiagramState>()?
        .get_for_doc(doc)?
        .canvas
        .selection
        .primary()
}

fn publish_properties(world: &mut World) {
    let doc = resolved_inspector_doc(world).filter(|doc| {
        world
            .get_resource::<ModelicaDocuments>()
            .is_some_and(|documents| documents.host(*doc).is_some())
    });
    let selected = doc.and_then(|doc| selection(world, doc));
    let subject = match (doc, &selected) {
        (Some(doc), Some(SelectItem::Node(node))) => format!("{}.{}", doc.raw(), node.0),
        (Some(doc), _) => doc.raw().to_string(),
        _ => "none".to_owned(),
    };
    publish_property_panel(world, PROPERTIES, subject, |rows, ctx| {
        pin_rows(rows, ctx, PinKind::Inspector);
        let Some(doc) = doc else {
            super::no_model_rows(
                rows,
                "Open or create a model to edit its components' parameters.",
            );
            return;
        };
        match selected {
            Some(SelectItem::Node(node)) => node_rows(rows, ctx, doc, node),
            Some(SelectItem::Edge(_)) => rows.note("Wires have no properties to edit here."),
            None => nothing_selected(rows),
        }
    });
}

fn nothing_selected(rows: &mut Rows) {
    rows.heading("No component selected");
    rows.note("Click a component on the diagram canvas to edit its parameters.");
}

fn node_rows(
    rows: &mut Rows,
    ctx: &PanelCtx,
    doc: lunco_doc::DocumentId,
    id: lunco_canvas::NodeId,
) {
    let Some(node) = ctx
        .resource::<CanvasDiagramState>()
        .and_then(|state| state.get_for_doc(doc)?.canvas.scene.node(id))
    else {
        return nothing_selected(rows);
    };
    match node.kind.as_str() {
        PLOT_NODE_KIND => {
            let plot = node
                .data
                .downcast_ref::<PlotNodeData>()
                .cloned()
                .unwrap_or_default();
            plot_rows(rows, ctx, doc, id, &plot);
        }
        crate::ui::text_node::TEXT_NODE_KIND => text_rows(rows, doc, id, node),
        _ => match &node.origin {
            Some(instance) => component_rows(rows, ctx, doc, instance),
            None => nothing_selected(rows),
        },
    }
}

/// The modifications of one component of the shown class.
fn component_rows(rows: &mut Rows, ctx: &PanelCtx, doc: lunco_doc::DocumentId, instance: &str) {
    let Some(document) = ctx
        .resource::<ModelicaDocuments>()
        .and_then(|documents| documents.host(doc))
        .map(|host| host.document())
    else {
        return;
    };
    // The class the user went into, else the one a run would simulate.
    let Some(class) = crate::ui::context::drilled_class_for_doc(ctx, doc)
        .or_else(|| crate::ui::context::default_simulation_class(ctx, doc))
    else {
        rows.problem("The document has no class to show.");
        return;
    };
    let index = document.index();
    let Some(component) = index.find_component(&class, instance) else {
        let short = class.rsplit('.').next().unwrap_or(&class);
        rows.problem(format!("`{instance}` is not declared in `{short}`."));
        return;
    };
    rows.heading(&component.name);
    rows.note(&component.type_name);
    if !component.description.is_empty() {
        rows.note(&component.description);
    }
    let read_only = document.is_read_only();
    if read_only {
        rows.problem("Read-only library class: duplicate it to the workspace to edit.");
    }
    if component.modifications.is_empty() {
        rows.note("No modifications declared.");
        return;
    }
    if !rows.section("modifications", "Modifications", true) {
        return;
    }
    let descriptions = super::telemetry::type_param_descriptions(index, &component.type_name);
    let mut modifications: Vec<_> = component.modifications.iter().collect();
    modifications.sort();
    for (param, value) in modifications {
        rows.hint(descriptions.get(param).map_or("", String::as_str));
        if read_only {
            rows.value(param, param, value);
            continue;
        }
        let (class, component, name) = (class.clone(), instance.to_owned(), param.clone());
        let shown = value.clone();
        rows.text(param, param, value, move |ctx, value| {
            if value == shown {
                return;
            }
            ctx.trigger(ApplyModelicaOps {
                doc_id: doc,
                ops: vec![ApiOp::SetParameter {
                    class: class.clone(),
                    component: component.clone(),
                    param: name.clone(),
                    value: value.to_owned(),
                }],
                parent_generation: None,
            });
        });
    }
}

/// The signal and title of a plot on the diagram.
fn plot_rows(
    rows: &mut Rows,
    ctx: &PanelCtx,
    doc: lunco_doc::DocumentId,
    node: lunco_canvas::NodeId,
    plot: &PlotNodeData,
) {
    rows.heading("Plot");
    if plot.signal_path.is_empty() {
        rows.note("Choose the signal to plot.");
    } else {
        rows.value("bound", "Signal", &plot.signal_path);
        let shown = plot.title.clone();
        rows.text("title", "Title", &plot.title, move |ctx, title| {
            if title != shown {
                ctx.trigger(PlotTitleRequested {
                    doc,
                    node,
                    title: title.to_owned(),
                });
            }
        });
        rows.action("unbind", "Unbind", move |ctx| {
            ctx.trigger(PlotBindingRequested {
                doc,
                node,
                entity_bits: 0,
                path: String::new(),
            });
        });
    }
    let mut signals: Vec<_> = ctx
        .resource::<lunco_viz::SignalRegistry>()
        .map(|registry| {
            registry
                .iter_scalar()
                .map(|(signal, _)| (signal.path.clone(), signal.entity.to_bits()))
                .collect()
        })
        .unwrap_or_default();
    if signals.is_empty() {
        rows.note("No signals yet: run a simulation to choose one.");
        return;
    }
    signals.sort();
    let key = |entity: u64, path: &str| format!("{entity} {path}");
    let chosen = plot
        .binding
        .pinned_entity()
        .map(|entity| key(entity, &plot.signal_path))
        .unwrap_or_default();
    rows.choice(
        "signal",
        "Plot signal",
        &chosen,
        signals
            .into_iter()
            .map(|(path, entity)| (key(entity, &path), path)),
        move |ctx, chosen| {
            if let Some((entity, path)) = chosen.split_once(' ')
                && let Ok(entity_bits) = entity.parse()
            {
                ctx.trigger(PlotBindingRequested {
                    doc,
                    node,
                    entity_bits,
                    path: path.to_owned(),
                });
            }
        },
    );
}

/// The words of a text on the diagram. The one-line field shows a line break as
/// `\n` and a backslash as `\\`.
fn text_rows(
    rows: &mut Rows,
    doc: lunco_doc::DocumentId,
    id: lunco_canvas::NodeId,
    node: &lunco_canvas::Node,
) {
    rows.heading("Text");
    let index = node
        .origin
        .as_deref()
        .and_then(|origin| origin.strip_prefix("text:"))
        .and_then(|index| index.parse::<usize>().ok());
    let Some(index) = index else {
        rows.note("Save the document first to edit this text.");
        return;
    };
    let shown = node
        .data
        .downcast_ref::<crate::ui::text_node::TextNodeData>()
        .map(|data| data.text.clone())
        .unwrap_or_default();
    rows.hint("Write \\n for a line break").text(
        "text",
        "Text",
        &one_line(&shown),
        move |ctx, value| {
            let text = with_line_breaks(value);
            if text != shown {
                ctx.trigger(DiagramTextRequested {
                    doc,
                    node: id,
                    index,
                    text,
                });
            }
        },
    );
}

fn one_line(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n")
}

/// Undo [`one_line`].
fn with_line_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(char) = chars.next() {
        match (char, char == '\\') {
            (_, true) => match chars.next() {
                Some('n') => out.push('\n'),
                Some('\\') | None => out.push('\\'),
                Some(other) => out.extend(['\\', other]),
            },
            _ => out.push(char),
        }
    }
    out
}

fn apply_plot_title(
    world: &mut World,
    doc_id: lunco_doc::DocumentId,
    node_id: lunco_canvas::NodeId,
    title: &str,
) {
    use lunco_modelica_document::ModelicaOp;
    use lunco_viz::kinds::canvas_plot_node::PlotNodeData;

    // Snapshot the plot's signal path — that's the op key. Skip
    // when the node isn't a plot or has no binding (no source row
    // to update).
    let signal_path = {
        let state = world.resource::<crate::ui::panels::canvas_diagram::CanvasDiagramState>();
        let Some(docstate) = state.get_for_doc(doc_id) else {
            return;
        };
        let scene = &docstate.canvas.scene;
        let Some(node) = scene.node(node_id) else {
            return;
        };
        if node.kind != lunco_viz::kinds::canvas_plot_node::PLOT_NODE_KIND {
            return;
        }
        node.data
            .downcast_ref::<PlotNodeData>()
            .map(|d| d.signal_path.clone())
            .unwrap_or_default()
    };
    if signal_path.is_empty() {
        return;
    }
    // Optimistic in-memory update — visual reflects the title now,
    // before the source rewrite + reproject completes.
    {
        let mut state =
            world.resource_mut::<crate::ui::panels::canvas_diagram::CanvasDiagramState>();
        let Some(docstate) = state.get_mut_for_doc(doc_id) else {
            return;
        };
        if let Some(node) = docstate.canvas.scene.node_mut(node_id) {
            if let Some(prev) = node.data.downcast_ref::<PlotNodeData>() {
                let updated = PlotNodeData {
                    title: title.to_string(),
                    ..prev.clone()
                };
                node.data = std::sync::Arc::new(updated);
            }
        }
    }
    let class = crate::sim_default::drilled_class_for_doc(world, doc_id)
        .or_else(|| {
            world
                .get_resource::<crate::ui::workbench_state::WorkbenchState>()
                .and_then(|_s| crate::sim_default::default_simulation_class(world, doc_id))
        })
        .unwrap_or_default();
    if class.is_empty() {
        return;
    }
    crate::ui::panels::canvas_diagram::apply_ops_public(
        world,
        doc_id,
        vec![ModelicaOp::SetPlotNodeTitle {
            class,
            signal_path,
            title: title.to_string(),
        }],
    );
}

fn apply_plot_binding(
    world: &mut World,
    doc_id: lunco_doc::DocumentId,
    node_id: lunco_canvas::NodeId,
    entity_bits: u64,
    signal_path: &str,
) {
    use lunco_modelica_document::ModelicaOp;
    use lunco_viz::kinds::canvas_plot_node::PlotNodeData;

    // Snapshot the previous binding, mode, and rect so we can build
    // the right op pair (remove old, add new), preserve the tile's
    // binding mode (Pinned vs Doc) across the rebind, and keep the
    // optimistic in-memory swap consistent with the source rewrite.
    let (prev_signal, prev_binding, rect, kind_is_plot) = {
        let state = world.resource::<crate::ui::panels::canvas_diagram::CanvasDiagramState>();
        let Some(docstate) = state.get_for_doc(doc_id) else {
            return;
        };
        let scene = &docstate.canvas.scene;
        let Some(node) = scene.node(node_id) else {
            return;
        };
        // Only a typed plot payload supplies an editable binding.
        let Some(prev_data) = node.data.downcast_ref::<PlotNodeData>() else {
            return;
        };
        let prev_sig = prev_data.signal_path.clone();
        let prev_bind = prev_data.binding.clone();
        let is_plot = node.kind == lunco_viz::kinds::canvas_plot_node::PLOT_NODE_KIND;
        (prev_sig, prev_bind, node.rect, is_plot)
    };
    if !kind_is_plot {
        return;
    }
    // 1. Optimistic in-memory swap so the visual updates this frame.
    //    Preserve binding mode: a source-backed (Doc) tile stays
    //    Doc-bound after a signal rebind — only the signal path
    //    changes. A Telemetry-pinned tile updates its `entity` to
    //    the newly-chosen one. Without this, picking a new signal
    //    in the inspector silently demoted source-backed tiles to
    //    pinned mode, breaking the per-doc resolution policy.
    use lunco_viz::kinds::canvas_plot_node::PlotBinding;
    let binding = match prev_binding {
        PlotBinding::Doc { .. } => prev_binding,
        PlotBinding::Pinned { .. } => PlotBinding::Pinned {
            entity: entity_bits,
        },
    };
    let payload = PlotNodeData {
        binding,
        signal_path: signal_path.to_string(),
        title: String::new(),
    };
    let data: lunco_canvas::NodeData = std::sync::Arc::new(payload);
    {
        let mut state =
            world.resource_mut::<crate::ui::panels::canvas_diagram::CanvasDiagramState>();
        let Some(docstate) = state.get_mut_for_doc(doc_id) else {
            return;
        };
        if let Some(node) = docstate.canvas.scene.node_mut(node_id) {
            node.data = data;
        }
    }
    // 2. Source rewrite: rebinding is `Remove(old) + Add(new)` so
    //    the diagram annotation tracks the user's choice. Empty
    //    `signal_path` is "unbind" — only emit the Remove. Empty
    //    `prev_signal` is "first bind" — only emit the Add.
    let class = crate::sim_default::drilled_class_for_doc(world, doc_id)
        .or_else(|| {
            world
                .get_resource::<crate::ui::workbench_state::WorkbenchState>()
                .and_then(|_s| crate::sim_default::default_simulation_class(world, doc_id))
        })
        .unwrap_or_default();
    if class.is_empty() {
        return;
    }
    let mut ops: Vec<ModelicaOp> = Vec::new();
    if !prev_signal.is_empty() && prev_signal != signal_path {
        ops.push(ModelicaOp::RemovePlotNode {
            class: class.clone(),
            signal_path: prev_signal,
        });
    }
    if !signal_path.is_empty() {
        ops.push(ModelicaOp::AddPlotNode {
            class,
            plot: lunco_modelica_ast::pretty::LunCoPlotNodeSpec {
                x1: rect.min.x,
                y1: rect.min.y,
                x2: rect.max.x,
                y2: rect.max.y,
                signal: signal_path.to_string(),
                title: String::new(),
            },
        });
    }
    if !ops.is_empty() {
        crate::ui::panels::canvas_diagram::apply_ops_public(world, doc_id, ops);
    }
}

fn apply_diagram_text_string(
    world: &mut World,
    doc_id: lunco_doc::DocumentId,
    node_id: lunco_canvas::NodeId,
    index: usize,
    text: &str,
) {
    use crate::ui::text_node::TextNodeData;
    use lunco_modelica_document::ModelicaOp;

    // Optimistic in-memory swap so the visual updates this frame.
    {
        let mut state =
            world.resource_mut::<crate::ui::panels::canvas_diagram::CanvasDiagramState>();
        let Some(docstate) = state.get_mut_for_doc(doc_id) else {
            return;
        };
        if let Some(node) = docstate.canvas.scene.node_mut(node_id) {
            if let Some(prev) = node.data.downcast_ref::<TextNodeData>() {
                let updated = TextNodeData {
                    text: text.to_string(),
                    ..prev.clone()
                };
                node.data = std::sync::Arc::new(updated);
            }
        }
    }
    let class = crate::sim_default::drilled_class_for_doc(world, doc_id)
        .or_else(|| {
            world
                .get_resource::<crate::ui::workbench_state::WorkbenchState>()
                .and_then(|_s| crate::sim_default::default_simulation_class(world, doc_id))
        })
        .unwrap_or_default();
    if class.is_empty() {
        return;
    }
    crate::ui::panels::canvas_diagram::apply_ops_public(
        world,
        doc_id,
        vec![ModelicaOp::SetDiagramTextString {
            class,
            index,
            text: text.to_string(),
        }],
    );
}

#[cfg(test)]
mod tests {
    use super::{one_line, with_line_breaks};

    #[test]
    fn a_text_survives_its_one_line_field() {
        for text in ["plain", "two\nlines", "C:\\new", "end\\"] {
            assert!(!one_line(text).contains('\n'));
            assert_eq!(with_line_breaks(&one_line(text)), text);
        }
        assert_eq!(with_line_breaks("a\\b"), "a\\b");
    }
}
