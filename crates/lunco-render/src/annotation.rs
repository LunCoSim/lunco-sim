//! Engineering annotations a scene asks for: an orbit's path and a part's axes.
//!
//! Only the intent lives here. `lunco-render-bevy` draws the lines, so a
//! headless host carries the components and links no render pipeline.

use bevy::prelude::*;

/// Draw the orbit this entity is on, as one full revolution through it.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component)]
pub struct OrbitPathLook {
    pub color: LinearRgba,
}

/// Draw this entity's local X, Y and Z axes in red, green and blue.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component)]
pub struct FrameAxesLook {
    /// Length of each axis, metres.
    pub length_m: f32,
}
