//! What a wire of the diagram stands for.

use bevy_egui::egui;
use lunco_canvas::PortDir;

/// Typed payload for `"modelica.connection"` edges. Same purpose as
/// [`IconNodeData`](super::IconNodeData).
#[derive(Clone, Debug, Default)]
pub struct ConnectionEdgeData {
    pub connector_type: String,
    pub from_dir: PortDir,
    pub to_dir: PortDir,
    pub icon_color: Option<egui::Color32>,
    pub source_path: String,
    pub target_path: String,
    pub kind: lunco_modelica_index::visual_diagram::PortKind,
    pub flow_vars: Vec<lunco_modelica_index::visual_diagram::FlowVarMeta>,
    /// True when the source `Line` annotation carried
    /// `smooth=Smooth.Bezier`: the wire is a curve through its points.
    pub smooth_bezier: bool,
    /// `Line(thickness=…)` override from source. `1.0` stands for the
    /// Modelica default of 0.25, and the drawn width is multiplied by it.
    pub thickness_scale: f32,
}
