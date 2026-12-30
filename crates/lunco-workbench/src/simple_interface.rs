//! The interface for a new user: the scene, the few controls that a surface
//! declares for it (`"interface": "simple"`) and a button that brings every tool.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command};
use lunco_settings::{AppSettingsExt, SettingsSection};
use lunco_workbench_core::commands::ActivatePerspective;
use lunco_workbench_core::{TwinInterface, VIEW_PERSPECTIVE_ID};
use serde::{Deserialize, Serialize};

/// Whether the user sees the simple interface. Stored under the
/// `"simple_interface"` key of `settings.json`.
#[derive(Resource, Serialize, Deserialize, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct SimpleInterface {
    /// The user's choice; `None` until they make one.
    #[serde(default)]
    chosen: Option<bool>,
    /// The page or program that started the session offers it.
    #[serde(skip)]
    offered: bool,
}

impl SettingsSection for SimpleInterface {
    const KEY: &'static str = "simple_interface";
}

impl SimpleInterface {
    /// The user's choice, or else what the session offers.
    pub fn shown(&self) -> bool {
        self.chosen.unwrap_or(self.offered)
    }
}

/// Show only the scene and a few controls, or every tool. The choice is kept
/// for later sessions.
#[Command(default, window)]
pub struct ShowSimpleInterface {
    pub simple: bool,
}

/// Begin with the simple interface, unless the user has chosen before.
#[Command(default, window)]
pub struct OfferSimpleInterface {}

pub(crate) fn install(app: &mut App) {
    app.register_settings_section::<SimpleInterface>()
        .add_systems(Update, show_scene_view.run_if(interface_changed));
    __register_on_show_simple_interface(app);
    __register_on_offer_simple_interface(app);
}

fn interface_changed(simple: Res<SimpleInterface>, twin: Res<TwinInterface>) -> bool {
    simple.is_changed() || twin.is_changed()
}

#[on_command(ShowSimpleInterface)]
fn on_show_simple_interface(
    trigger: On<ShowSimpleInterface>,
    mut interface: ResMut<SimpleInterface>,
) -> Result<Ack, String> {
    let chosen = SimpleInterface {
        chosen: Some(trigger.event().simple),
        ..*interface
    };
    interface.set_if_neq(chosen);
    Ok(Ack::new(OpId::new()))
}

#[on_command(OfferSimpleInterface)]
fn on_offer_simple_interface(
    _trigger: On<OfferSimpleInterface>,
    mut interface: ResMut<SimpleInterface>,
) -> Result<Ack, String> {
    let offered = SimpleInterface {
        offered: true,
        ..*interface
    };
    interface.set_if_neq(offered);
    Ok(Ack::new(OpId::new()))
}

/// Whether the workbench leaves the whole window to the scene: in the simple
/// interface, and in a Twin that brings an interface of its own.
pub(crate) fn scene_has_window(world: &World) -> bool {
    world.resource::<SimpleInterface>().shown() || world.resource::<TwinInterface>().0
}

/// Without tabs the interface begins at the scene.
fn show_scene_view(
    interface: Res<SimpleInterface>,
    twin: Res<TwinInterface>,
    mut shown: Local<bool>,
    mut commands: Commands,
) {
    let scene_only = interface.shown() || twin.0;
    if scene_only && !*shown {
        commands.trigger(ActivatePerspective {
            id: VIEW_PERSPECTIVE_ID.to_owned(),
        });
    }
    *shown = scene_only;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_of_the_user_outlives_the_offer_of_a_session() {
        let offered = SimpleInterface {
            offered: true,
            ..Default::default()
        };
        assert!(!SimpleInterface::default().shown());
        assert!(offered.shown());
        let chosen = SimpleInterface {
            chosen: Some(false),
            ..offered
        };
        assert!(!chosen.shown());
        let stored = serde_json::to_string(&chosen).unwrap();
        let later: SimpleInterface = serde_json::from_str(&stored).unwrap();
        assert_eq!(later.chosen, Some(false));
        assert!(!later.offered);
    }
}
