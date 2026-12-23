//! Dismissible HUDs: their visibility commands and View-menu entries.

use super::*;

/// Set whether a dismissible HUD in the current scene may be displayed.
#[lunco_core::Command(default, window)]
pub struct SetRuntimeHudVisibility {
    /// Surface id from InspectRuntimeHuds.
    pub id: String,
    /// True or false overrides the authored visibility setting; omission resets to automatic.
    pub visible: Option<bool>,
}

/// Inspect user permission, current eligibility and actual retained HUD visibility.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeHuds {}

pub(crate) fn dismissible_hud(surface: &RuntimeUiSurfaceDefinition) -> bool {
    surface.user_dismissible
        && surface.owner != RuntimeUiSurfaceOwner::System
        && !surface.modal
        && !matches!(
            &surface.placement,
            RuntimeUiPlacementDefinition::DockPanel { .. }
                | RuntimeUiPlacementDefinition::Panel { .. }
        )
}

#[derive(Event)]
pub(crate) struct RuntimeHudMenuSelection {
    pub(crate) id: String,
    pub(crate) visible: Option<bool>,
    pub(crate) revision: Option<u64>,
    pub(crate) twin: Option<TwinId>,
}

pub(crate) fn set_runtime_hud_visibility(
    event: On<RuntimeHudMenuSelection>,
    mut state: ResMut<RuntimeUiManifestState>,
) {
    if state.applied == event.revision && state.selected == event.twin {
        let _ = state.set_hud_visibility(&event.id, event.visible);
    }
}

#[lunco_core::on_command(SetRuntimeHudVisibility)]
pub(crate) fn on_set_runtime_hud_visibility(
    trigger: On<SetRuntimeHudVisibility>,
    mut state: ResMut<RuntimeUiManifestState>,
) -> Result<Ack, lunco_command_contracts::Reject> {
    state.set_hud_visibility(&trigger.event().id, trigger.event().visible)?;
    Ok(Ack::default())
}

pub(crate) fn set_all_runtime_hud_visibility(
    event: On<lunco_workbench_core::SetAllHudVisibility>,
    mut state: ResMut<RuntimeUiManifestState>,
) {
    state.hud_visibility_overrides = state
        .manifest()
        .into_iter()
        .flat_map(|manifest| manifest.surfaces.iter())
        .filter(|surface| dismissible_hud(surface))
        .map(|surface| (surface.id.clone(), event.0))
        .collect();
}

pub(crate) fn register_runtime_hud_menu(world: &mut World) {
    let Some(mut menus) = world.get_resource_mut::<lunco_workbench_core::WorkbenchMenuRegistry>()
    else {
        return;
    };
    for group in [
        lunco_workbench_core::HudMenuGroup::BuiltIn,
        lunco_workbench_core::HudMenuGroup::Twin,
    ] {
        menus.register_hud_menu(group, move |ui, ctx| {
            let Some(state) = ctx.resource::<RuntimeUiManifestState>() else {
                return;
            };
            let revision = state.applied;
            let twin = state.selected;
            let layout = ctx.resource::<WorkbenchSnapshot>();
            let gates = ctx.resource::<RuntimeUiGates>();
            let workspace = ctx.resource::<WorkspaceResource>();
            let exposures = ctx.resource::<EngineExposures>();
            let rows: Vec<_> = state
                .menu_surfaces(group, workspace)
                .map(|surface| {
                    let visibility = exposures
                        .filter(|_| state.hud_admitted(&surface.id))
                        .map_or(
                            lunco_workbench_core::HudVisibility {
                                enabled: state.hud_enabled(
                                    &surface.id,
                                    surface.setting.as_deref(),
                                    surface.setting_default,
                                    workspace,
                                ),
                                available: false,
                            },
                            |exposures| {
                                state.hud_visibility(surface, exposures, layout, gates, workspace)
                            },
                        );
                    (
                        surface.id.clone(),
                        surface.title.clone().unwrap_or_else(|| surface.id.clone()),
                        visibility,
                        state.hud_visibility_overrides.get(&surface.id).copied(),
                        state.hud_admitted(&surface.id),
                    )
                })
                .collect();
            for (id, title, visibility, preference, admitted) in rows {
                let row = ui.push_id(&id, |ui| {
                    ui.add_enabled_ui(admitted, |ui| visibility.menu_row(ui, title, preference))
                        .inner
                });
                let rect = row.response.rect.intersect(ui.clip_rect());
                if rect.is_positive() {
                    ctx.landmark(format!("hud.runtime.{id}"), rect);
                }
                for (key, rect) in [
                    ("auto", row.inner.automatic),
                    ("show", row.inner.show),
                    ("hide", row.inner.hide),
                ] {
                    let rect = rect.intersect(ui.clip_rect());
                    if rect.is_positive() {
                        ctx.landmark(format!("hud.runtime.{id}.{key}"), rect);
                    }
                }
                if let Some(visible) = row.inner.choice {
                    ctx.trigger(RuntimeHudMenuSelection {
                        id,
                        visible,
                        revision,
                        twin,
                    });
                }
            }
        });
    }
}

#[lunco_core::on_command(InspectRuntimeHuds)]
pub(crate) fn on_inspect_runtime_huds(
    _: On<InspectRuntimeHuds>,
    state: Res<RuntimeUiManifestState>,
    exposures: Res<EngineExposures>,
    layout: Option<Res<WorkbenchSnapshot>>,
    gates: Option<Res<RuntimeUiGates>>,
    workspace: Option<Res<WorkspaceResource>>,
    anchors: Option<Res<lunco_workbench_core::presentation::HelpAnchors>>,
    ui_scale: Option<Res<UiScale>>,
    roots: Query<(
        &RuntimeUiSurface,
        &Visibility,
        Option<&ComputedUiRenderTargetInfo>,
    )>,
) -> Result<Ack, String> {
    let ui_scale = live_ui_scale(ui_scale.as_deref());
    let rows = [
        lunco_workbench_core::HudMenuGroup::BuiltIn,
        lunco_workbench_core::HudMenuGroup::Twin,
    ]
    .into_iter()
    .flat_map(|group| state.menu_surfaces(group, workspace.as_deref()))
    .map(|surface| {
        let mut visibility = state.hud_visibility(
            surface,
            &exposures,
            layout.as_deref(),
            gates.as_deref(),
            workspace.as_deref(),
        );
        visibility.available &= state.hud_admitted(&surface.id);
        let visible_root = roots.iter().find(|(root, rendered, _)| {
            root.layout_id == surface.id && root.mounted && **rendered == Visibility::Visible
        });
        let rect_value = |rect: egui::Rect| {
            HookValue::Array(
                [rect.min.x, rect.min.y, rect.width(), rect.height()]
                    .into_iter()
                    .map(|value| HookValue::Float(f64::from(value)))
                    .collect(),
            )
        };
        let rect = visible_root
            .and_then(|(root, _, _)| root.applied_placement)
            .map_or(HookValue::Unit, |placement| rect_value(placement.rect));
        // Physical pixels per retained-UI point: window scale × UiScale. The
        // physical rectangle is what a CaptureScreenshot `region` expects.
        let scale = visible_root
            .and_then(|(_, _, target)| target)
            .map(ComputedUiRenderTargetInfo::scale_factor)
            .filter(|scale| scale.is_finite() && *scale > 0.0);
        let physical_rect = visible_root
            .and_then(|(root, _, _)| root.applied_placement)
            .zip(scale)
            .map_or(HookValue::Unit, |(placement, scale)| {
                rect_value(placement_physical_rect(placement.rect, scale))
            });
        let menu = anchors
            .as_ref()
            .and_then(|anchors| anchors.get(&format!("hud.runtime.{}", surface.id)))
            .map_or(HookValue::Unit, |rect| {
                HookValue::Array(
                    [rect.min.x, rect.min.y, rect.width(), rect.height()]
                        .into_iter()
                        .map(|value| HookValue::Float(f64::from(value)))
                        .collect(),
                )
            });
        let control = |suffix: &str| {
            anchors
                .as_ref()
                .and_then(|anchors| anchors.get(&format!("hud.runtime.{}.{suffix}", surface.id)))
                .map_or(HookValue::Unit, |rect| {
                    HookValue::Array(
                        [rect.min.x, rect.min.y, rect.width(), rect.height()]
                            .into_iter()
                            .map(|value| HookValue::Float(f64::from(value)))
                            .collect(),
                    )
                })
        };
        HookValue::map([
            ("id", HookValue::str(&surface.id)),
            (
                "group",
                HookValue::str(if surface.built_in_hud {
                    "builtin"
                } else {
                    "twin"
                }),
            ),
            ("menu_auto", control("auto")),
            ("menu_show", control("show")),
            ("menu_hide", control("hide")),
            (
                "title",
                HookValue::str(surface.title.as_deref().unwrap_or("Scene HUD")),
            ),
            ("enabled", HookValue::Bool(visibility.enabled)),
            (
                "override",
                state
                    .hud_visibility_overrides
                    .get(&surface.id)
                    .map_or(HookValue::Unit, |value| HookValue::Bool(*value)),
            ),
            ("available", HookValue::Bool(visibility.available)),
            ("rendered", HookValue::Bool(visible_root.is_some())),
            ("rect", rect),
            ("physical_rect", physical_rect),
            (
                "scale",
                scale.map_or(HookValue::Unit, |scale| HookValue::Float(f64::from(scale))),
            ),
            ("menu", menu),
        ])
    })
    .collect();
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([
            ("huds", HookValue::Array(rows)),
            ("ui_scale", HookValue::Float(f64::from(ui_scale))),
        ]),
    ))
}
