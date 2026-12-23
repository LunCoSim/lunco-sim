//! Data of the Command Deck panel: the selection and its control authority.
//!
//! Programs are authored Twin content and run through the generic Rhai program
//! surface. The panel therefore reports only selection and possession; it does
//! not classify a selected object as a rover, waypoint, or autopilot.
//! [`publish_command_deck`] fills the `command_deck` namespace that
//! `assets/ui/command_deck.html` shows. Its buttons reach `AcquireControl` and
//! `ReleaseControlSource` through the `runtime_ui` action policy.

use bevy::prelude::*;
use lunco_control_core::ControlLink;
use lunco_core::GlobalEntityId;
use lunco_embodiment_core::roles::TheLocalEmbodiment;
use lunco_exposure_core::EngineExposures;
use lunco_scene_selection::SelectedEntities;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

/// Panel id and exposure namespace.
const COMMAND_DECK: &str = "command_deck";

pub(super) fn command_deck_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(COMMAND_DECK)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn publish_command_deck(
    mut exposures: ResMut<EngineExposures>,
    selected: Res<SelectedEntities>,
    local_avatar: Res<TheLocalEmbodiment>,
    q_link: Query<&ControlLink>,
    q_name: Query<&Name>,
    q_callsign: Query<&lunco_core::markers::Callsign>,
    q_catalog_id: Query<&lunco_core::CatalogEntryId>,
    q_gid: Query<&GlobalEntityId>,
    q_roles: Query<&lunco_avatar::PossessionRole>,
    q_parents: Query<&ChildOf>,
    q_preview: Query<(), With<lunco_usd_bevy_scene::UsdPreviewOnly>>,
    sessions: Res<lunco_core_session::SessionRegistry>,
) {
    let selection = selected.primary();
    let label = selection
        .map(|entity| {
            lunco_core::entity_display_name(
                q_name.get(entity).ok(),
                q_callsign.get(entity).ok(),
                q_catalog_id.get(entity).ok(),
            )
        })
        .filter(|label| !label.is_empty())
        .or_else(|| {
            selection
                .and_then(|entity| q_gid.get(entity).ok())
                .map(|id| format!("entity #{}", id.get()))
        })
        .unwrap_or_else(|| "(unnamed)".into());
    let driving = match (selection, local_avatar.0) {
        (Some(target), Some(avatar)) => q_link.get(avatar).is_ok_and(|link| link.target == target),
        _ => false,
    };
    let can_request = selection.is_some_and(|target| {
        q_roles.get(target).is_ok_and(|role| role.endpoint)
            && !lunco_usd_bevy_scene::is_preview_only(target, &q_parents, &q_preview)
    });
    let control: String = if driving {
        "Controlled by you".into()
    } else if !can_request {
        "No live writable control endpoint".into()
    } else if let Some(owner) = selection
        .and_then(|target| q_gid.get(target).ok())
        .and_then(|id| sessions.owner_of(id.get()))
    {
        format!("Owned by session {}, request subject to authority", owner.0)
    } else {
        "Not controlled locally, request subject to authority".into()
    };
    let id = |entity: Option<Entity>| {
        entity
            .and_then(|entity| q_gid.get(entity).ok())
            .map(|id| id.get().to_string())
            .unwrap_or_default()
    };
    let state = match selection {
        None => "nothing_selected",
        Some(_) if driving => "controlled",
        Some(_) if can_request => "available",
        Some(_) => "no_inputs",
    };

    exposures.retain_across_scenes(COMMAND_DECK);
    let mut surface = exposures.writer(COMMAND_DECK);
    surface.property("state", state);
    surface.property("selected", label);
    surface.property("control", control);
    surface.property("target", id(selection));
    surface.property("avatar", id(local_avatar.0));
    surface.visible(true);
}
