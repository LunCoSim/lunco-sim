//! Simulator-wide continuous-collision defaults.
//!
//! A body's standard `physxRigidBody:enableCCD` and
//! `physxRigidBody:enableSpeculativeCCD` win, then its scene's
//! `LunCoPhysicsSceneAPI` defaults; these apply when neither authors a choice.

use bevy::prelude::*;
use lunco_settings::SettingsSection;
use serde::{Deserialize, Serialize};

/// Simulator defaults for bodies and scenes that author no continuous-collision choice.
#[derive(Resource, Reflect, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[reflect(Resource)]
#[serde(default)]
pub struct ContinuousCollisionSettings {
    /// Speculative contacts for every moving body: cheap, and they stop most
    /// tunnelling at ordinary speeds.
    pub speculative_contacts: bool,
    /// Swept CCD for every moving body: exact against thin or fast geometry,
    /// at a per-step cost.
    pub swept_ccd: bool,
}

impl Default for ContinuousCollisionSettings {
    fn default() -> Self {
        Self {
            speculative_contacts: true,
            swept_ccd: false,
        }
    }
}

impl SettingsSection for ContinuousCollisionSettings {
    const KEY: &'static str = "continuous_collision";
}
