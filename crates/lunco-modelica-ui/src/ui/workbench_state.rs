//! Ephemeral state owned by the Modelica editor presentation.

use bevy::prelude::*;

/// What the panels of the Modelica editor share.
#[derive(Resource, Default)]
pub struct WorkbenchState {
    /// Entity currently shown by the Modelica panels.
    pub selected_entity: Option<Entity>,
}
