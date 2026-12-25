//! Editable diagram-text scene node.
//!
//! Modelica `Diagram(graphics={Text(...)})` annotations (callout
//! labels, section headings, etc.) are rendered as first-class
//! canvas Nodes so the user can drag, resize, delete, and rename
//! them with the same affordances component icons use. Source
//! round-trips through the `SetDiagramTextExtent` /
//! `SetDiagramTextString` / `RemoveDiagramText` ops that
//! `document.rs` defines.
//!
//! These are static labels: dynamic captions belong to icons.

/// Stable kind id used in `Node::kind`.
pub const TEXT_NODE_KIND: &str = "lunco.modelica.text";

/// Per-node payload for an editable diagram Text. `data: Arc<dyn
/// Any>` on a canvas Node is `Arc<TextNodeData>`.
#[derive(Debug, Clone, Default)]
pub struct TextNodeData {
    /// The literal string drawn inside the rect. `%name` and other
    /// Modelica substitutions are *not* resolved here — they're
    /// only meaningful in icon contexts, not on the diagram layer.
    pub text: String,
    /// Modelica `fontSize` arg in points. `0` means auto-fit (the
    /// MLS default — text scales to fill the extent height).
    pub font_size: f64,
    /// Text colour as RGB 0..255. `None` falls back to the theme's
    /// default text colour.
    pub color: Option<[u8; 3]>,
}
