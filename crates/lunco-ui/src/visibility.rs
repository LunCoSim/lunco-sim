//! Host gates, Twin settings and perspective rules that decide whether a surface shows.

use super::*;

/// Which surfaces the host draws now. A picture of a take has no operator, so it
/// shows no controls unless the take asks for the Twin's interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RuntimeUiAudience {
    /// Someone at the window: each surface follows its own rules.
    #[default]
    Operator,
    /// A picture of the scene alone. The system layer, which must stay reachable,
    /// is still drawn.
    Scene,
    /// A picture of the scene with the Twin's own surfaces, as they stand beside
    /// it: named gates are open, and a host without a workbench counts as showing
    /// this perspective.
    SceneWithTwin { perspective: &'static str },
    /// A picture of the scene with the surfaces made for it: those that name
    /// [`PRESENTATION_PERSPECTIVE`]. No menu, notice or panel of the
    /// application or of the Twin is drawn, whatever a server sends.
    Presentation,
}

/// The perspective a surface names to be shown in a presentation, and there only.
pub const PRESENTATION_PERSPECTIVE: &str = "presentation";

/// Generic named visibility gates supplied by the host application.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct RuntimeUiGates {
    pub(crate) values: HashMap<String, bool>,
    pub audience: RuntimeUiAudience,
    /// Which interface an operator sees.
    pub interface: RuntimeUiInterface,
}

/// `run_if` for what is painted over the scene as part of the interface, such as
/// the labels of prims.
pub fn scene_annotations_shown(gates: Option<Res<RuntimeUiGates>>) -> bool {
    gates.is_none_or(|gates| {
        !matches!(
            gates.audience,
            RuntimeUiAudience::Scene | RuntimeUiAudience::Presentation
        )
    })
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
        SurfaceRules {
            owner: surface.owner,
            twin_authored: surface.twin_authored,
            replaced: surface.replaced,
            perspective: surface.visible_in_perspective.as_ref(),
            gate: surface.gate.as_deref(),
            interface: surface.interface,
        },
        layout,
        gates,
    )
}

/// What a surface declares about where it shows.
pub(crate) struct SurfaceRules<'a> {
    pub(crate) owner: RuntimeUiSurfaceOwner,
    pub(crate) twin_authored: bool,
    pub(crate) replaced: bool,
    pub(crate) perspective: Option<&'a RuntimeUiPerspectiveFilter>,
    pub(crate) gate: Option<&'a str>,
    pub(crate) interface: Option<RuntimeUiInterface>,
}

/// One authored visibility predicate for mounting, retained rendering and the
/// recording hook's candidate facts. Eligibility deliberately does not depend
/// on mounting or render acknowledgement: required visible surfaces must still
/// pass those later readiness fences before capture.
pub(crate) fn runtime_ui_visibility_allows(
    rules: SurfaceRules,
    layout: Option<&WorkbenchSnapshot>,
    gates: Option<&RuntimeUiGates>,
) -> bool {
    let active = layout.and_then(WorkbenchSnapshot::active_perspective);
    let active = active.as_ref().map(|active| active.as_str());
    let in_perspective = |active: Option<&str>| {
        rules
            .perspective
            .is_none_or(|required| required.allows(active))
    };
    let audience = gates.map(|gates| gates.audience).unwrap_or_default();
    match audience {
        // First of all rules: not even the system layer is drawn over it.
        RuntimeUiAudience::Presentation => {
            return rules
                .perspective
                .is_some_and(|named| named.allows(Some(PRESENTATION_PERSPECTIVE)));
        }
        _ if rules.owner == RuntimeUiSurfaceOwner::System => {}
        RuntimeUiAudience::Operator => {}
        RuntimeUiAudience::Scene => return false,
        RuntimeUiAudience::SceneWithTwin { perspective } => {
            return rules.twin_authored && in_perspective(active.or(Some(perspective)));
        }
    }
    let interface = gates.map(|gates| gates.interface).unwrap_or_default();
    !rules.replaced
        && in_perspective(active)
        && rules.interface.is_none_or(|only| only == interface)
        && rules
            .gate
            .is_none_or(|gate| gates.is_some_and(|gates| gates.allows(gate)))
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
            SurfaceRules {
                owner: surface.owner,
                twin_authored: surface.twin_authored,
                replaced: surface.replaced,
                perspective: surface.visible_in_perspective.as_ref(),
                gate: surface.gate.as_deref(),
                interface: surface.interface,
            },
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
