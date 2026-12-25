//! What a class draws in its diagram besides its components: the graphics of
//! its `Diagram` annotation, its texts and its plots.

use lunco_modelica_ast::ModelicaDefinitionExt;

/// Emit canvas Nodes for every interactive item in the active
/// class's diagram. Two sources, intentionally split:
///
///   * Static `Text` entries in `Diagram(graphics=…)` → `lunco.modelica.text`
///     (editable label). DynamicSelect text remains in the background layer.
///   * `LunCoAnnotations.PlotNode(...)` records in
///     `annotation(__LunCo(plotNodes=…))` → `lunco.viz.plot`
///     (live signal tile). Lunica-only feature: each tile binds a
///     runtime `signal=` and paints a real-time graph on top of the
///     placeholder `Rectangle` the source carries for OMEdit's
///     benefit. OMEdit shows the rectangle; Lunica covers it with
///     the live plot. Same source, two valid renderings.
///
/// Each emitted Node carries a stable `origin` marker derived from
/// the annotation's position in the source (`text:<idx>` or
/// `plot:<idx>:<signal>`) so the canvas-edit pipeline recognises it
/// as source-backed and the carry-over filter doesn't double-insert.
/// Returns the set of emitted origin keys.
pub(super) fn emit_diagram_decorations(
    scene: &mut lunco_canvas::scene::Scene,
    graphics: &[lunco_modelica_ast::annotations::GraphicItem],
    plot_nodes: &[lunco_modelica_ast::annotations::LunCoPlotNode],
    doc_id: Option<lunco_doc::DocumentId>,
) -> std::collections::HashSet<String> {
    use lunco_modelica_ast::annotations::GraphicItem;
    let mut origins: std::collections::HashSet<String> = Default::default();
    let mut text_idx: usize = 0;
    for item in graphics.iter() {
        if let GraphicItem::Text(t) = item {
            // Rumoca has decoded the label. Skip source-library substitutions
            // and empty strings when exposing editable diagram callouts.
            let raw = t.text_string.as_str();
            if t.text_string_dynamic.is_some() || raw.is_empty() || raw.starts_with('%') {
                text_idx += 1;
                continue;
            }
            let payload = crate::ui::text_node::TextNodeData {
                text: raw.to_string(),
                font_size: t.font_size,
                color: t.text_color.map(|c| [c.r, c.g, c.b]),
            };
            let data: lunco_canvas::NodeData = std::sync::Arc::new(payload);
            let origin = format!("text:{text_idx}");
            origins.insert(origin.clone());
            let id = scene.alloc_node_id();
            // Same Y-flip + corner-normalize the plot path uses.
            // Modelica `extent` is +Y up, canvas world is +Y down.
            let x1 = t.extent.p1.x as f32;
            let x2 = t.extent.p2.x as f32;
            let y1 = -(t.extent.p1.y as f32);
            let y2 = -(t.extent.p2.y as f32);
            let rect = lunco_canvas::Rect::from_min_max(
                lunco_canvas::Pos::new(x1.min(x2), y1.min(y2)),
                lunco_canvas::Pos::new(x1.max(x2), y1.max(y2)),
            );
            scene.insert_node(lunco_canvas::scene::Node {
                id,
                rect,
                kind: crate::ui::text_node::TEXT_NODE_KIND.into(),
                data,
                ports: Vec::new(),
                label: String::new(),
                origin: Some(origin),
                resizable: true,
                visual_rect: None,
            });
            text_idx += 1;
        }
    }
    // Live plot tiles — emitted *after* texts so they sit on top in
    // canvas draw order. The tile visual is opaque and covers the
    // placeholder Rectangle/Text from `graphics`, giving Lunica
    // users a real-time graph where OMEdit shows a labelled region.
    for (idx, plot) in plot_nodes.iter().enumerate() {
        // Source-backed tiles use the Doc binding: resolved to the
        // document's current sim entity every frame via the
        // snapshot's `doc_to_entity` table. Falls back to a Pinned
        // unbound state (`entity = 0`) if there's no document
        // context — defensive, doesn't happen in practice since
        // projection is always doc-scoped.
        let binding = match doc_id {
            Some(d) => lunco_viz::kinds::canvas_plot_node::PlotBinding::Doc { doc_id: d.raw() },
            None => lunco_viz::kinds::canvas_plot_node::PlotBinding::Pinned { entity: 0 },
        };
        let payload = lunco_viz::kinds::canvas_plot_node::PlotNodeData {
            binding,
            signal_path: plot.signal.clone(),
            title: plot.title.clone(),
        };
        let data: lunco_canvas::NodeData = std::sync::Arc::new(payload);
        let origin = format!("plot:{idx}:{}", plot.signal);
        origins.insert(origin.clone());
        let id = scene.alloc_node_id();
        // Modelica `extent={{x1,y1},{x2,y2}}` is +Y up and doesn't
        // enforce corner ordering. Flip Y per corner, normalise so
        // `from_min_max` sees `min < max`, otherwise the tile lands
        // far above the icons or shrinks to a zero-area rect.
        let x1 = plot.extent.p1.x as f32;
        let x2 = plot.extent.p2.x as f32;
        let y1 = -(plot.extent.p1.y as f32);
        let y2 = -(plot.extent.p2.y as f32);
        let rect = lunco_canvas::Rect::from_min_max(
            lunco_canvas::Pos::new(x1.min(x2), y1.min(y2)),
            lunco_canvas::Pos::new(x1.max(x2), y1.max(y2)),
        );
        scene.insert_node(lunco_canvas::scene::Node {
            id,
            rect,
            kind: lunco_viz::kinds::canvas_plot_node::PLOT_NODE_KIND.into(),
            data,
            ports: Vec::new(),
            label: String::new(),
            origin: Some(origin),
            resizable: true,
            visual_rect: None,
        });
    }
    origins
}

/// Resolve the canvas background decorations for the target class:
/// the standard `Diagram(graphics=…)` shapes AND the LunCo
/// `__LunCo(plotNodes=…)` live tiles, extracted *independently*.
///
/// The two are orthogonal annotations (see [`lunco_modelica_ast::annotations::Diagram`]):
/// a model can have diagram graphics, plot tiles, both, or neither.
/// We therefore never gate one on the other — a pure behaviour model
/// with only plot tiles (no `Diagram` block) still returns its tiles.
/// Returns `None` only when the class isn't found or carries neither.
pub(super) fn diagram_annotation_for_target(
    ast: &rumoca_compile::parsing::ast::StoredDefinition,
    target: Option<&str>,
) -> Option<(
    lunco_modelica_ast::annotations::CoordinateSystem,
    Vec<lunco_modelica_ast::annotations::GraphicItem>,
    Vec<lunco_modelica_ast::annotations::LunCoPlotNode>,
)> {
    // The canonical class lookup respects qualified segment boundaries.
    // With no selected target, preview the first non-package declaration.
    let class = if let Some(qualified) = target {
        ast.class_by_path(qualified)
    } else {
        use lunco_modelica_ast::ClassType;
        ast.classes
            .iter()
            .find(|(_, c)| !matches!(c.class_type, ClassType::Package))
            .map(|(_, c)| c)
    };
    let class = class?;
    // Two orthogonal sources, extracted independently so neither
    // gates the other:
    //   * standard `Diagram(graphics=…)` → background shapes
    //   * `__LunCo(plotNodes=…)`          → live signal tiles
    let diagram = lunco_modelica_ast::annotations::extract_diagram(&class.annotation);
    let plot_nodes = lunco_modelica_ast::annotations::extract_lunco_plot_nodes(&class.annotation);
    if diagram.is_none() && plot_nodes.is_empty() {
        return None;
    }
    let (coordinate_system, graphics) = diagram
        .map(|d| (d.coordinate_system, d.graphics))
        .unwrap_or_default();
    Some((coordinate_system, graphics, plot_nodes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_modelica_ast::annotations::{DynExpr, Extent, GraphicItem, Point, Text};

    #[test]
    fn dynamic_diagram_text_keeps_its_expression_instead_of_a_static_node() {
        let label = Text {
            extent: Extent {
                p1: Point { x: -10.0, y: -10.0 },
                p2: Point { x: 10.0, y: 10.0 },
            },
            text_string: "Run model".into(),
            font_size: 12.0,
            text_color: None,
            origin: Point { x: 0.0, y: 0.0 },
            rotation: 0.0,
            text_string_dynamic: Some(DynExpr::StringCall(Box::new(DynExpr::Var(
                "pressure".into(),
            )))),
        };
        let mut static_label = label.clone();
        static_label.text_string_dynamic = None;
        static_label.text_string = "Pressure".into();
        let graphics = [GraphicItem::Text(label), GraphicItem::Text(static_label)];
        let mut scene = lunco_canvas::Scene::new();
        let origins = emit_diagram_decorations(&mut scene, &graphics, &[], None);
        assert_eq!(origins, std::collections::HashSet::from(["text:1".into()]));
    }
}
