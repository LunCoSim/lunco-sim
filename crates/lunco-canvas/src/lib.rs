//! The generic model of an editable diagram: nodes with ports, and wires.
//!
//! - [`scene::Scene`]: what there is and where;
//! - [`viewport::Viewport`]: what part of it is looked at;
//! - [`selection::Selection`];
//! - [`tool::Tool`]: turns [`event::InputEvent`]s into changes of the scene and
//!   reports them as [`event::SceneEvent`]s. [`tool::DefaultTool`] selects,
//!   moves, resizes, connects, bends and deletes;
//! - [`route`]: the bends of wires.
//!
//! It draws nothing and knows no domain. The `<diagram>` element of `lunco-ui`
//! draws a scene and feeds the tool; domain crates make scenes from their
//! documents.

pub mod event;
pub mod geometry;
pub mod route;
pub mod scene;
pub mod selection;
pub mod tool;
pub mod viewport;

pub use event::{ContextTarget, InputEvent, Modifiers, MouseButton, SceneEvent};
pub use route::{PortDir, port_edge_dir, route_feedback_over_nodes, route_orthogonal};
pub use scene::{
    Edge, EdgeHitKind, EdgeId, Node, NodeData, NodeHitKind, NodeId, Port, PortId, PortRef, Pos,
    Rect, Scene, edge_keys, empty_node_data,
};
pub use selection::{SelectItem, Selection};
pub use tool::{CanvasOps, DefaultTool, SnapSettings, Tool, ToolOutcome};
pub use viewport::{Viewport, ViewportConfig};
