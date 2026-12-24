//! Semantic zoom: a component large enough on screen shows its own diagram, or
//! its source. Both are prepared off the main thread, with the projection.
use super::pictures::{self, Look, add, card, color, shape};
use super::{edge::ConnectionEdgeData, node::IconNodeData};
use crate::ui::panels::canvas_projection::DiagramAutoLayoutSettings;
use bevy::math::{Rect as Area, Vec2, vec2};
use bevy::text::Justify;
use lunco_canvas::{Node, Pos, Rect, Scene, route_orthogonal};
use lunco_ui::{DiagramOutline, RuntimeUiPicture, RuntimeUiPictureText};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
pub(super) struct ResidentSource {
    pub document: lunco_doc::DocumentId,
    pub source: Arc<str>,
    pub ast: Arc<rumoca_compile::parsing::ast::StoredDefinition>,
}
type Sources = std::collections::HashMap<
    String,
    (
        Arc<rumoca_compile::parsing::ast::StoredDefinition>,
        Arc<str>,
    ),
>;
const MAX_DEPTH: usize = 8;
/// A component of this size, in logical pixels, shows what is in it.
const REVEAL_SIZE: f32 = 320.0;
/// The parts of a component that shows its diagram, for one of the size
/// [`REVEAL_SIZE`]: they grow with it.
const RADIUS: f32 = 6.0;
const TITLE: f32 = 15.0;
const TITLE_AT: Vec2 = Vec2::new(10.0, 16.0);
const MESSAGE: f32 = 14.0;
const INSET: [f32; 3] = [14.0, 34.0, 14.0];
/// Free space around the inner diagram, in its units.
const MARGIN: f32 = 24.0;
/// Width and line height of a letter of the source, relative to its size.
const LETTER: Vec2 = Vec2::new(0.62, 1.25);

pub(super) struct SemanticDiagram {
    scene: Scene,
    bounds: Rect,
    source: String,
    diagnostic: Option<String>,
}
impl std::fmt::Debug for SemanticDiagram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SemanticDiagram")
            .field("nodes", &self.scene.node_count())
            .field("diagnostic", &self.diagnostic)
            .finish()
    }
}
pub(super) fn prepare(
    scene: &mut Scene,
    engine: &mut crate::engine::ModelicaEngine,
    max_nodes: usize,
    layout: &DiagramAutoLayoutSettings,
    cancel: &AtomicBool,
    documents: &[ResidentSource],
) -> Result<(), String> {
    let sources: Sources = documents
        .iter()
        .map(|d| {
            (
                engine.uri_for(d.document),
                (d.ast.clone(), d.source.clone()),
            )
        })
        .collect();
    let mut remaining = max_nodes.saturating_sub(scene.node_count());
    enrich(
        scene,
        engine,
        layout,
        cancel,
        &mut remaining,
        &mut Vec::new(),
        "",
        &sources,
    )
}
fn enrich(
    scene: &mut Scene,
    engine: &mut crate::engine::ModelicaEngine,
    layout: &DiagramAutoLayoutSettings,
    cancel: &AtomicBool,
    remaining: &mut usize,
    ancestry: &mut Vec<String>,
    prefix: &str,
    sources: &Sources,
) -> Result<(), String> {
    let nodes: Vec<_> = scene
        .nodes()
        .filter_map(|(id, n)| {
            n.data
                .downcast_ref::<IconNodeData>()
                .map(|d| (*id, d.clone()))
        })
        .collect();
    for (id, mut data) in nodes {
        if cancel.load(Ordering::Relaxed) {
            return Err("Diagram preparation cancelled".into());
        }
        data.value_instance = if prefix.is_empty() {
            data.instance_name.clone()
        } else {
            format!("{prefix}.{}", data.instance_name)
        };
        let definition = lunco_modelica_ast::rumoca_adapter::class_definition(
            engine.session_mut(),
            &data.qualified_type,
        );
        let Some(definition) = definition else {
            continue;
        };
        if !matches!(
            definition.class_type,
            lunco_modelica_ast::ClassType::Model
                | lunco_modelica_ast::ClassType::Block
                | lunco_modelica_ast::ClassType::Class
        ) {
            continue;
        }
        let mut diagnostic = if ancestry.contains(&data.qualified_type) {
            Some("Recursive class: double-click to inspect this definition".to_string())
        } else if ancestry.len() >= MAX_DEPTH || *remaining == 0 {
            Some("Preview limit reached: double-click to inspect this definition".to_string())
        } else {
            None
        };
        // Rumoca owns class-to-document identity. A nested class may live in a different file.
        let owner_uri =
            crate::diagram::class_source_uri(engine.session_mut(), &data.qualified_type);
        let mut child = Scene::new();
        let mut excerpt = String::new();
        if diagnostic.is_none() {
            let owner = owner_uri.ok().and_then(|uri| {
                if let Some(resident) = sources.get(&uri) {
                    return Some(resident.clone());
                }
                let session = engine.session_mut();
                let ast = session.get_document(&uri)?.parsed()?.clone();
                Some((Arc::new(ast), session.document_source_text(&uri)?))
            });
            if let Some((ast, source)) = owner {
                // Complete parser span preserves both equations and algorithms.
                excerpt = source
                    .get(definition.location.start as usize..definition.location.end as usize)
                    .ok_or_else(|| format!("Invalid source span for {}", data.qualified_type))?
                    .to_string();
                let snapshot = engine.diagram_snapshot(
                    &data.qualified_type,
                    crate::diagram::DiagramScope::ComponentGraph,
                )?;
                match crate::ui::panels::canvas_projection::import_model_to_diagram_from_ast(
                    ast.clone(),
                    &source,
                    Arc::new(snapshot),
                    *remaining,
                    layout,
                ) {
                    Ok(diagram) => {
                        child = super::projection::project_scene(&diagram, Some(&mut *engine)).0;
                        if child.node_count() > *remaining {
                            diagnostic = Some(
                                "Preview node limit reached; open this component to inspect".into(),
                            );
                            child = Scene::new();
                        } else {
                            *remaining -= child.node_count();
                            ancestry.push(data.qualified_type.clone());
                            enrich(
                                &mut child,
                                engine,
                                layout,
                                cancel,
                                remaining,
                                ancestry,
                                &data.value_instance,
                                sources,
                            )?;
                            ancestry.pop();
                            if let Some((_, graphics, plots)) =
                                super::decorations::diagram_annotation_for_target(
                                    &ast,
                                    Some(&data.qualified_type),
                                )
                            {
                                super::decorations::emit_diagram_decorations(
                                    &mut child, &graphics, &plots, None,
                                );
                            }
                        }
                    }
                    Err(error) => diagnostic = Some(error),
                }
            } else {
                diagnostic = Some(format!("Source for {} is not loaded", data.qualified_type));
            }
        }
        let bounds = child
            .bounds()
            .unwrap_or_else(|| Rect::from_min_size(Pos::new(0.0, 0.0), 400.0, 200.0));
        data.semantic = Some(Arc::new(SemanticDiagram {
            scene: child,
            bounds,
            source: excerpt,
            diagnostic,
        }));
        if let Some(node) = scene.node_mut(id) {
            node.data = Arc::new(data);
        }
    }
    if !prefix.is_empty() {
        let edges: Vec<_> = scene
            .edges()
            .filter_map(|(id, e)| {
                e.data
                    .downcast_ref::<ConnectionEdgeData>()
                    .map(|d| (*id, d.clone()))
            })
            .collect();
        for (id, mut data) in edges {
            data.source_path = format!("{prefix}.{}", data.source_path);
            data.target_path = format!("{prefix}.{}", data.target_path);
            if let Some(edge) = scene.edge_mut(id) {
                edge.data = Arc::new(data);
            }
        }
    }
    Ok(())
}
impl SemanticDiagram {
    /// The component with what is in it, or `None` while it is small on screen.
    pub(super) fn picture(
        &self,
        node: &Node,
        data: &IconNodeData,
        look: &Look,
    ) -> Option<RuntimeUiPicture> {
        let size = vec2(node.rect.width(), node.rect.height());
        let zoom = look.zoom?;
        if size.min_element() * zoom < REVEAL_SIZE {
            return None;
        }
        let tokens = &look.theme.tokens;
        let scale = size.min_element() / REVEAL_SIZE;
        let fill = color(look.theme.schematic.canvas_card);
        let mut picture = RuntimeUiPicture {
            size,
            shapes: vec![card(size, RADIUS * scale, fill, color(tokens.accent), 1.0)],
            ..Default::default()
        };
        let line = |text: &str, ink, center: Vec2, font: f32, width: f32| RuntimeUiPictureText {
            text: text.to_owned(),
            color: ink,
            center,
            justify: Justify::Center,
            axis: Vec2::X,
            font,
            width: Some(width),
        };
        let ink = color(tokens.text);
        let title = vec2(size.x * 0.5, TITLE_AT.y * scale);
        let room = size.x - 2.0 * TITLE_AT.x * scale;
        let title = line(&data.value_instance, ink, title, TITLE * scale, room);
        picture.texts.push(title);
        let [side, top, bottom] = INSET.map(|inset| inset * scale);
        let inner = Area::new(side, top, size.x - side, size.y - bottom);
        if let Some(message) = &self.diagnostic {
            let at = vec2(inner.center().x, inner.min.y + MESSAGE * scale);
            let ink = color(tokens.warning);
            let message = line(message, ink, at, MESSAGE * scale, inner.width());
            picture.texts.push(message);
            return Some(picture);
        }
        let mut nodes = self.scene.nodes().map(|(_, node)| node);
        let has_parts = nodes.any(|node| {
            let part = node.data.downcast_ref::<IconNodeData>();
            part.is_some_and(|part| part.semantic.is_some())
        });
        if has_parts {
            let bounds = self.bounds;
            let space = vec2(bounds.width() + MARGIN, bounds.height() + MARGIN);
            let scale = (inner.size() / space).min_element();
            let corner = vec2(bounds.min.x, bounds.min.y) - MARGIN * 0.5;
            let inside = self.parts(corner, space, &look.at_zoom(zoom * scale));
            if let Some(inside) = inside.fitted(inner) {
                add(&mut picture, inside);
            }
        } else {
            let lines = self.source.lines().count().max(1) as f32;
            let letters = self.source.lines().map(|line| line.chars().count()).max();
            let letters = letters.unwrap_or(1).max(1) as f32;
            let font = (inner.size() / (vec2(letters, lines) * LETTER)).min_element();
            let mut source = line(&self.source, ink, inner.center(), font, inner.width());
            source.justify = Justify::Left;
            picture.texts.push(source);
        }
        Some(picture)
    }

    /// The inner diagram from `corner`, in its own units.
    fn parts(&self, corner: Vec2, size: Vec2, look: &Look) -> RuntimeUiPicture {
        let mut all = RuntimeUiPicture {
            size,
            ..Default::default()
        };
        let place = |at: Pos| vec2(at.x, at.y) - corner;
        for (_, edge) in self.scene.edges() {
            let ends = self.scene.edge_endpoint_positions(edge);
            let Some(((from, to), data)) = ends.zip(edge.data.downcast_ref::<ConnectionEdgeData>())
            else {
                continue;
            };
            let bends = match edge.waypoints.as_slice() {
                [] => route_orthogonal(from, data.from_dir, to, data.to_dir, 2.0),
                points => points.to_vec(),
            };
            let points = [from].into_iter().chain(bends).chain([to]);
            let ink = data.icon_color.map(|color| look.palette.remap(color));
            let ink = color(ink.unwrap_or(look.theme.schematic.wire_unknown));
            let points = points.map(place).collect();
            all.shapes
                .push(shape(DiagramOutline::Line, points, ink, 1.0));
        }
        for (_, node) in self.scene.nodes() {
            let size = vec2(node.rect.width(), node.rect.height());
            let picture = if let Some(data) = node.data.downcast_ref::<IconNodeData>() {
                pictures::component(node, data, look)
            } else if let Some(data) = node.data.downcast_ref() {
                pictures::text(node, data, look)
            } else {
                let theme = look.theme;
                let fill = color(theme.schematic.canvas_card);
                RuntimeUiPicture {
                    size,
                    shapes: vec![card(size, 0.0, fill, color(theme.colors.overlay0), 1.0)],
                    ..Default::default()
                }
            };
            let corner = place(node.rect.min);
            let picture = RuntimeUiPicture { size, ..picture };
            if let Some(picture) = picture.fitted(Area::from_corners(corner, corner + size)) {
                add(&mut all, picture);
            }
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn resident(
        engine: &mut crate::engine::ModelicaEngine,
        id: u64,
        source: &str,
    ) -> ResidentSource {
        let document = lunco_doc::DocumentId::new(id);
        let ast = rumoca_phase_parse::parse_to_ast(source, &engine.uri_for(document)).unwrap();
        engine.upsert_document_with_ast(document, ast.clone());
        ResidentSource {
            document,
            source: Arc::from(source),
            ast: Arc::new(ast),
        }
    }
    #[test]
    fn semantic_zoom_projects_inherited_cross_file_hierarchy_and_scoped_connections() {
        let mut engine = crate::engine::ModelicaEngine::new();
        let parts = resident(
            &mut engine,
            1,
            r#"
package Parts
  connector Signal = Real;
  model Gain
    Signal u; Signal y;
  equation
    y=2*u;
  end Gain;
  model Pair
    Gain first annotation(Placement(transformation(extent={{-80,-20},{-40,20}})));
    Gain second annotation(Placement(transformation(extent={{40,-20},{80,20}})));
  equation
    connect(first.y,second.u);
  end Pair;
  model Base
    Pair unit;
  end Base;
end Parts;
"#,
        );
        let source = "model Derived extends Parts.Base; end Derived;";
        let root = resident(&mut engine, 2, source);
        let layout = DiagramAutoLayoutSettings::default();
        let snapshot = engine
            .diagram_snapshot("Derived", crate::diagram::DiagramScope::ComponentGraph)
            .unwrap();
        let ast = root.ast.clone();
        let diagram = crate::ui::panels::canvas_projection::import_model_to_diagram_from_ast(
            ast,
            root.source.as_ref(),
            Arc::new(snapshot),
            100,
            &layout,
        )
        .unwrap();
        let mut scene = super::super::projection::project_scene(&diagram, None).0;
        let cancel = AtomicBool::new(false);
        let sources = [parts, root];
        prepare(&mut scene, &mut engine, 100, &layout, &cancel, &sources).unwrap();
        let unit = scene
            .nodes()
            .find_map(|(_, n)| n.data.downcast_ref::<IconNodeData>())
            .unwrap();
        assert_eq!(unit.value_instance, "unit");
        let pair = unit.semantic.as_ref().unwrap();
        assert!(pair.diagnostic.is_none(), "{:?}", pair.diagnostic);
        assert_eq!(pair.scene.edge_count(), 1);
        let edge = pair
            .scene
            .edges()
            .next()
            .unwrap()
            .1
            .data
            .downcast_ref::<ConnectionEdgeData>()
            .unwrap();
        assert_eq!(edge.source_path, "unit.first.y");
        let first = pair
            .scene
            .nodes()
            .filter_map(|(_, n)| n.data.downcast_ref::<IconNodeData>())
            .find(|d| d.instance_name == "first")
            .unwrap();
        assert_eq!(first.value_instance, "unit.first");
        assert!(first.semantic.as_ref().unwrap().source.contains("y=2*u"));
        // A configured cap is visible at the node; cancellation rejects the job.
        prepare(&mut scene, &mut engine, 1, &layout, &cancel, &sources).unwrap();
        let limited = scene
            .nodes()
            .find_map(|(_, n)| n.data.downcast_ref::<IconNodeData>())
            .unwrap();
        assert!(
            limited
                .semantic
                .as_ref()
                .unwrap()
                .diagnostic
                .as_ref()
                .unwrap()
                .contains("limit")
        );
        cancel.store(true, Ordering::Relaxed);
        assert!(prepare(&mut scene, &mut engine, 100, &layout, &cancel, &sources).is_err());
        // Inherited equations are retained even when the root has none.
        engine
            .session_mut()
            .add_document(
                "derived-pair.mo",
                "model DerivedPair extends Parts.Pair; end DerivedPair;",
            )
            .unwrap();
        let inherited = engine
            .diagram_snapshot("DerivedPair", crate::diagram::DiagramScope::ComponentGraph)
            .unwrap();
        assert_eq!(inherited.equations.len(), 1);
    }
}
