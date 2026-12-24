//! The ports of a component: their kind, their place without an authored
//! `Placement`, and their icons.

/// Serialise a [`PortKind`](lunco_modelica_index::visual_diagram::PortKind) into the
/// short name of a port in the scene and in the legend.
pub(super) fn port_kind_str(kind: lunco_modelica_index::visual_diagram::PortKind) -> &'static str {
    match kind {
        lunco_modelica_index::visual_diagram::PortKind::Input => "input",
        lunco_modelica_index::visual_diagram::PortKind::Output => "output",
        lunco_modelica_index::visual_diagram::PortKind::Acausal => "acausal",
    }
}

/// Where the port of this index goes on an icon of this size: down the left and
/// the right side in turn.
pub(super) fn port_fallback_offset_for_size(
    index: usize,
    _total: usize,
    icon_w: f32,
    icon_h: f32,
) -> (f32, f32) {
    let side_left = index.is_multiple_of(2);
    let row = index / 2;
    let cy = icon_h * 0.5 - (row as f32) * (icon_h * 0.25);
    let cx = if side_left { 0.0 } else { icon_w };
    (cx, cy.clamp(0.0, icon_h))
}

/// Read the icon for the exact Rumoca-resolved connector identity.
/// Projection has already warmed these icons in the shared engine snapshot;
/// without an engine the ports carry no icon.
pub(super) fn resolve_port_icons(
    mut engine: Option<&mut crate::engine::ModelicaEngine>,
    ports: &[lunco_modelica_index::visual_diagram::PortDef],
) -> Vec<Option<lunco_modelica_ast::annotations::Icon>> {
    ports
        .iter()
        .map(|port| {
            engine
                .as_deref_mut()
                .and_then(|engine| engine.cached_icon_for(&port.library_path).flatten())
        })
        .collect()
}
