//! What a component of the diagram stands for.

/// Typed payload carried in `lunco_canvas::Node.data` for every
/// `"modelica.icon"` node; [`super::pictures`] draws it.
#[derive(Clone, Debug, Default)]
pub struct IconNodeData {
    pub(super) semantic: Option<std::sync::Arc<super::semantic::SemanticDiagram>>,
    /// Runtime path is independent of the local authored label.
    pub value_instance: String,
    /// Fully-qualified type name (e.g. `SampleLibrary.Electrical.Resistor`).
    pub qualified_type: String,
    /// Modelica partial class, rendered with a dashed border.
    pub partial: bool,
    /// `expandable connector` (MLS §9.1.3) — accent dashed border.
    pub expandable_connector: bool,
    /// Decoded `Icon(graphics={...})` annotation merged across the
    /// `extends` chain. `None` only when the class has literally no
    /// Icon in inheritance — then the visual falls back to a label box.
    pub icon_graphics: Option<lunco_modelica_ast::annotations::Icon>,
    /// Shared resolver state. Missing/loading classes render a diagnostic
    /// card rather than an indistinguishable generic component.
    pub resolution: lunco_modelica_index::index::ClassResolutionState,
    pub resolution_message: Option<String>,
    /// Decoded `Diagram(graphics={...})` annotation, populated only
    /// for connector classes that author one. When set the renderer
    /// uses this instead of `icon_graphics` — source library signal connectors
    /// (RealInput, RealOutput, …) put the `%name` text label and
    /// the larger filled triangle in their Diagram annotation, while
    /// keeping a stripped-down Icon for use as a port marker.
    pub diagram_graphics: Option<lunco_modelica_ast::annotations::Diagram>,
    /// Per-instance rotation (degrees CCW, Modelica convention).
    pub rotation_deg: f32,
    /// Mirror flags applied before rotation (MLS Annex D order).
    pub mirror_x: bool,
    pub mirror_y: bool,
    /// Instance name — drives `%name` text substitution.
    pub instance_name: String,
    /// Pre-formatted `(param_name, value)` for `%paramName` text
    /// substitution. Class defaults today; instance modifications
    /// follow.
    pub parameters: Vec<(String, String)>,
    /// Per-port connector-icon descriptors: `(port_name,
    /// connector_class_qualified_path, size_x, size_y, rotation_deg)`.
    /// The painter renders each connector class's authored `Icon` at
    /// the port location, sized + rotated per the port's authored
    /// `Placement(transformation(extent=..., rotation=...))`. Empty
    /// path falls back to the generic per-shape marker.
    pub port_connector_paths: Vec<(String, String, f32, f32, f32)>,
    /// Pre-resolved `Icon` for each port's connector class, indexed
    /// parallel to `port_connector_paths`. Resolved off-thread in
    /// `project_scene` so the painter never holds the engine lock —
    /// inline resolution previously locked 30+ times per frame on
    /// PID-class diagrams. `None` when the connector class has no
    /// Icon in its inheritance chain or hasn't been indexed yet.
    pub port_connector_icons: Vec<Option<lunco_modelica_ast::annotations::Icon>>,
    /// Conditional component (`Component X if <cond>`). Renderer
    /// halves opacity so users can see it's design-time visible but
    /// runtime-conditional — matches OMEdit/Dymola convention.
    pub is_conditional: bool,
}
