//! The user's choice to see the application's own interface in a Twin.

use bevy::prelude::Resource;

/// The Twin whose surfaces, layouts and theme are set aside. Only the system
/// layer writes it, so a Twin cannot undo the user's choice.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultInterface(pub Option<u64>);

impl DefaultInterface {
    /// Whether `twin` is shown with the application's interface.
    pub fn covers(&self, twin: Option<u64>) -> bool {
        twin.is_some() && self.0 == twin
    }
}

/// The active Twin's manifest replaces the application's interface
/// (`"mode": "replace"`): the workbench leaves the whole window to the scene and
/// the Twin's surfaces. The runtime UI derives it from the manifest in use, so it
/// is false while [`DefaultInterface`] covers the Twin or its manifest is refused.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwinInterface(pub bool);
