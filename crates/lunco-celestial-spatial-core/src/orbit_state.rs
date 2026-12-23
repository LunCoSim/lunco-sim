//! Declaration of a body whose orbital motion a connected model owns.

use bevy::prelude::{Component, Reflect, ReflectComponent};

/// A body whose orbit comes from a state vector supplied through its ports.
///
/// The connected model owns the motion. Each state it publishes carries the
/// celestial time it belongs to, and the orbit owner turns it into the body's
/// `KeplerOrbit`, which carries the body on between states.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Reflect)]
#[reflect(Component)]
pub struct OrbitState {
    /// NAIF id of the central body.
    pub body: i32,
}
