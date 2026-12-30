//! Surfaces that are dock panels.
//!
//! A surface with `panel` placement declares a workbench panel. This module
//! publishes the declarations through [`AuthoredPanels`], refuses ids that a
//! compiled panel owns, and reports how far each panel body has got. The dock
//! host owns tabs, layout and the body text shown while a surface is absent.

use super::*;
use lunco_workbench_core::{AuthoredPanel, AuthoredPanelBody, AuthoredPanels, PerspectiveId};

/// A panel surface has one home, its dock tab, so window behaviour and a second
/// visibility switch are contradictions rather than options.
pub(super) fn validate(surface: &RuntimeUiSurfaceDefinition) -> Result<(), String> {
    let RuntimeUiPlacementDefinition::Panel { perspective, .. } = &surface.placement else {
        return Ok(());
    };
    if surface.title.is_none() {
        return Err(format!(
            "panel surface `{}` needs a title for its tab",
            surface.id
        ));
    }
    if let Some(perspective) = perspective {
        require_non_empty("panel perspective", perspective)?;
    }
    for (declared, field) in [
        (surface.overlay, "overlay"),
        (surface.setting.is_some(), "setting"),
        (surface.gate.is_some(), "gate"),
        (surface.interface.is_some(), "interface"),
        (
            surface.visible_in_perspective.is_some(),
            "visible_in_perspective",
        ),
        (surface.dismiss_action.is_some(), "dismiss_action"),
        (surface.built_in_hud, "built_in_hud"),
    ] {
        if declared {
            return Err(format!(
                "panel surface `{}` cannot declare `{field}`; its dock tab decides when it shows",
                surface.id
            ));
        }
    }
    Ok(())
}

/// Reject a composed manifest that takes the id of a compiled panel.
pub(super) fn refuse_compiled_ids(
    manifest: &RuntimeUiManifest,
    panels: &AuthoredPanels,
) -> Result<(), String> {
    for panel in declarations(manifest) {
        if panels.compiled().contains(&panel.id) {
            return Err(format!(
                "panel surface `{}` takes the id of a built-in panel; choose another id",
                panel.id.as_str()
            ));
        }
    }
    Ok(())
}

/// Dock panels a manifest declares, in authored order.
pub(super) fn declarations(manifest: &RuntimeUiManifest) -> Vec<AuthoredPanel> {
    manifest
        .surfaces
        .iter()
        .filter_map(|surface| {
            let RuntimeUiPlacementDefinition::Panel {
                slot,
                group,
                perspective,
                closable,
                ..
            } = &surface.placement
            else {
                return None;
            };
            Some(AuthoredPanel {
                id: PanelId::intern(&surface.id),
                title: surface.title.clone()?,
                slot: *slot,
                menu_group: *group,
                perspective: perspective.as_deref().map(PerspectiveId::new),
                closable: *closable,
            })
        })
        .collect()
}

/// Tell the dock host what each panel body shows.
pub(super) fn publish_panel_bodies(
    manifest_state: Res<RuntimeUiManifestState>,
    exposures: Res<EngineExposures>,
    diagnostics: Res<RuntimeUiDiagnostics>,
    workspace: Option<Res<WorkspaceResource>>,
    roots: Query<(&RuntimeUiSurface, &Visibility)>,
    mut panels: ResMut<AuthoredPanels>,
) {
    let Some(manifest) = manifest_state.manifest() else {
        return;
    };
    for surface in &manifest.surfaces {
        if !matches!(
            surface.placement,
            RuntimeUiPlacementDefinition::Panel { .. }
        ) {
            continue;
        }
        let shown = roots.iter().any(|(root, visibility)| {
            root.layout_id == surface.id
                && root.mounted
                && root.has_projected_exposure
                && root.applied_placement.is_some()
                && *visibility == Visibility::Visible
        });
        let body = if shown {
            AuthoredPanelBody::Shown
        } else if let Some(reason) = diagnostics.unavailable(&surface.id) {
            AuthoredPanelBody::Failed(reason.to_owned())
        } else if exposures
            .surfaces
            .get(diagnostics::mounted_namespace(
                surface,
                workspace.as_deref(),
            ))
            .is_some_and(|exposure| exposure.visible)
        {
            AuthoredPanelBody::Preparing
        } else {
            AuthoredPanelBody::AwaitingData
        };
        let id = PanelId::intern(&surface.id);
        if *panels.body(id) != body {
            panels.set_body(id, body);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_workbench_core::{PanelMenuGroup, PanelSlot};

    fn manifest(fields: &str) -> Result<RuntimeUiManifest, String> {
        parse_runtime_ui_manifest(
            "test manifest",
            &format!(
                r#"{{"kind":"lunco.runtime-ui-manifest.v1","surfaces":[
                {{"id":"notes","namespace":"notes","template":"a.html","stylesheet":"a.css",{fields}}}]}}"#
            ),
        )
    }

    #[test]
    fn a_panel_surface_declares_its_dock_home() {
        let parsed = manifest(
            r#""title":"Notes","placement":{"mode":"panel","slot":"right_bottom","group":"analysis","perspective":"analysis"}"#,
        )
        .unwrap();
        let declared = declarations(&parsed);
        assert_eq!(declared.len(), 1);
        assert_eq!(declared[0].id, PanelId::intern("notes"));
        assert_eq!(declared[0].slot, PanelSlot::RightInspectorBottom);
        assert_eq!(declared[0].menu_group, PanelMenuGroup::Analysis);
        assert!(declared[0].closable);

        let mut panels = AuthoredPanels::default();
        assert!(refuse_compiled_ids(&parsed, &panels).is_ok());
        panels.set_compiled([PanelId::intern("notes")].into());
        assert!(refuse_compiled_ids(&parsed, &panels).is_err());
    }

    #[test]
    fn a_panel_surface_rejects_contradicting_declarations() {
        for fields in [
            r#""placement":{"mode":"panel","slot":"right"}"#,
            r#""title":"Notes","placement":{"mode":"panel","slot":"middle"}"#,
            r#""title":"Notes","overlay":true,"placement":{"mode":"panel","slot":"right"}"#,
            r#""title":"Notes","setting":"ui.notes","placement":{"mode":"panel","slot":"right"}"#,
            r#""title":"Notes","draggable":true,"placement":{"mode":"panel","slot":"right"}"#,
        ] {
            assert!(manifest(fields).is_err(), "{fields}");
        }
    }
}
