//! Host gates, Twin settings and perspective rules that decide whether a surface shows.

use super::*;

/// Generic named visibility gates supplied by the host application.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct RuntimeUiGates {
    pub(crate) values: HashMap<String, bool>,
}

impl RuntimeUiGates {
    pub fn set(&mut self, name: impl Into<String>, value: bool) {
        self.values.insert(name.into(), value);
    }

    pub(crate) fn allows(&self, name: &str) -> bool {
        self.values.get(name).copied().unwrap_or(false)
    }
}

pub(crate) fn runtime_ui_is_allowed(
    surface: &RuntimeUiSurface,
    layout: Option<&WorkbenchSnapshot>,
    gates: Option<&RuntimeUiGates>,
) -> bool {
    runtime_ui_visibility_allows(
        surface.visible_in_perspective.as_ref(),
        surface.gate.as_deref(),
        layout,
        gates,
    )
}

/// One authored visibility predicate for mounting, retained rendering and the
/// recording hook's candidate facts. Eligibility deliberately does not depend
/// on mounting or render acknowledgement: required visible surfaces must still
/// pass those later readiness fences before capture.
pub(crate) fn runtime_ui_visibility_allows(
    perspective: Option<&RuntimeUiPerspectiveFilter>,
    gate: Option<&str>,
    layout: Option<&WorkbenchSnapshot>,
    gates: Option<&RuntimeUiGates>,
) -> bool {
    let perspective_visible = perspective.is_none_or(|required| required.allows(layout));
    let gate_visible = gate.is_none_or(|gate| gates.is_some_and(|gates| gates.allows(gate)));
    perspective_visible && gate_visible
}

pub(crate) fn runtime_surface_available(
    surface: &RuntimeUiSurfaceDefinition,
    exposures: &EngineExposures,
    layout: Option<&WorkbenchSnapshot>,
    gates: Option<&RuntimeUiGates>,
    workspace: Option<&lunco_workspace::WorkspaceResource>,
) -> bool {
    let namespace = surface
        .workspace
        .as_ref()
        .and_then(|workspace_definition| {
            selected_workspace_page_definition(workspace_definition, workspace)
        })
        .map(|page| page.namespace.as_str())
        .unwrap_or(surface.namespace.as_str());
    exposures
        .surfaces
        .get(namespace)
        .is_some_and(|exposure| exposure.visible)
        && runtime_ui_visibility_allows(
            surface.visible_in_perspective.as_ref(),
            surface.gate.as_deref(),
            layout,
            gates,
        )
}

pub(crate) fn active_twin_setting_is_true(
    workspace: Option<&lunco_workspace::WorkspaceResource>,
    key: &str,
    default: bool,
) -> bool {
    let Some(workspace) = workspace else {
        return default;
    };
    let Some(twin_id) = workspace.active_twin else {
        return default;
    };
    match workspace
        .twin(twin_id)
        .and_then(|twin| twin.manifest.as_ref())
        .and_then(|manifest| manifest.setting(key))
    {
        Some(lunco_twin::TwinSettingValue::Bool(value)) => *value,
        Some(_) => false,
        None => default,
    }
}

pub(crate) fn active_twin_setting_value(
    workspace: Option<&lunco_workspace::WorkspaceResource>,
    key: &str,
) -> Option<bool> {
    let workspace = workspace?;
    let twin_id = workspace.active_twin?;
    match workspace
        .twin(twin_id)
        .and_then(|twin| twin.manifest.as_ref())
        .and_then(|manifest| manifest.setting(key))
    {
        Some(lunco_twin::TwinSettingValue::Bool(value)) => Some(*value),
        _ => None,
    }
}

pub(crate) fn active_twin_setting_text(
    workspace: Option<&WorkspaceResource>,
    key: &str,
) -> Option<String> {
    let workspace = workspace?;
    let twin_id = workspace.active_twin?;
    match workspace
        .twin(twin_id)
        .and_then(|twin| twin.manifest.as_ref())
        .and_then(|manifest| manifest.setting(key))
    {
        Some(lunco_twin::TwinSettingValue::Text(value)) => Some(value.clone()),
        _ => None,
    }
}
