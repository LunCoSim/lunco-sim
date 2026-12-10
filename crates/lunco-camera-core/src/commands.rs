//! Generic typed camera commands.

use bevy::prelude::*;
use lunco_core::Command;

/// Focus a camera rig on a target without taking control of it.
#[Command(window)]
pub struct FocusTarget {
    /// The camera rig, when the caller does not use the local presentation rig.
    #[sync_local]
    #[serde(default)]
    #[reflect(default)]
    pub camera: Option<Entity>,
    /// The entity to focus on.
    pub target: Entity,
}

/// Follow a target with a chase camera without taking control of it.
#[Command(window)]
pub struct FollowTarget {
    /// The camera rig, when the caller does not use the local presentation rig.
    #[sync_local]
    #[serde(default)]
    #[reflect(default)]
    pub camera: Option<Entity>,
    /// The entity to follow.
    pub target: Entity,
}

/// Return a camera rig from celestial orbit to its saved camera state.
#[Command(window)]
pub struct ReturnFromOrbit {
    /// The camera rig returning from orbit view.
    pub camera: Entity,
}

/// Animate an existing celestial orbit camera to a new direction at its current radius.
#[Command(window)]
pub struct AnimateOrbitCameraDirection {
    /// The camera rig, when the caller does not use the local presentation rig.
    #[sync_local]
    #[serde(default)]
    #[reflect(default)]
    pub camera: Option<Entity>,
    /// Orbit yaw in radians.
    pub yaw_rad: f64,
    /// Orbit pitch in radians.
    pub pitch_rad: f64,
    /// Duration of the camera movement in seconds. Zero applies the direction immediately.
    pub duration_s: f64,
}

/// Tune pointer-to-camera response while the application is running.
#[Command(default, window)]
pub struct SetCameraInput {
    /// Camera radians per pointer-motion unit.
    pub look_radians_per_pointer_unit: Option<f32>,
    /// Lower bound for orbital rotation at the body's surface, in `[0, 1]`.
    pub orbit_surface_min_scale: Option<f64>,
    /// Positive altitude-curve exponent for orbital rotation response.
    pub orbit_look_altitude_curve_exponent: Option<f64>,
    /// Positive clearance above the body's reference radius where orbital rotation reaches full speed, in metres.
    pub orbit_look_full_speed_altitude_m: Option<f64>,
    /// Non-negative clearance in metres above covered DEM terrain (or the body's reference radius) where surface mode engages;
    /// must be less than `surface_mode_disengage_altitude_m`.
    pub surface_mode_engage_altitude_m: Option<f64>,
    /// Clearance in metres above covered DEM terrain (or the body's reference radius) where surface mode disengages; must be
    /// greater than `surface_mode_engage_altitude_m`.
    pub surface_mode_disengage_altitude_m: Option<f64>,
    /// Positive finite default duration for authored orbit-direction animations, in seconds.
    pub orbit_direction_animation_duration_s: Option<f64>,
    /// Positive duration for returning from orbit to the saved local camera view, in seconds.
    pub orbit_return_transition_duration_s: Option<f64>,
}

/// Aim a camera from one point at another in the active presentation frame.
///
/// Camera adapters validate the addressed camera and realize the pose in their
/// owning spatial frame. Keeping the command contract here lets authored,
/// inspection, avatar, and cinematic camera adapters share one reflected API.
#[Command(window)]
pub struct SetCameraLookAt {
    /// Camera entity to pose.
    pub camera: Entity,
    /// Camera position in the active physics frame, metres.
    pub eye: Vec3,
    /// Camera look-at point in the active physics frame, metres.
    pub target: Vec3,
}

/// Move the local avatar to another camera's position and view, then observe it.
///
/// The avatar keeps the destination pose as its interactive free-flight or
/// surface view. A control relationship held by the avatar is released.
#[Command(default, window)]
pub struct MoveAvatarToCamera {
    /// Source camera. Omitted selects the active viewport camera.
    #[sync_local]
    #[serde(default)]
    #[reflect(default)]
    pub camera: Option<Entity>,
}

/// Atomically tune a live subject-follow rig without rebinding its subject.
#[Command(default, window)]
pub struct SetCameraFollow {
    #[sync_local]
    #[serde(default)]
    #[reflect(default)]
    /// Local follow camera; omitted selects the current local embodiment.
    pub camera: Option<Entity>,
    /// Positive requested boom distance in metres; scene obstruction may shorten it.
    pub distance_m: Option<f64>,
    /// Focus height along surface up, or world Y in a flat grid.
    pub height_m: Option<f64>,
    /// Orbit yaw offset in radians.
    pub yaw_rad: Option<f64>,
    /// View tilt in radians, strictly between -pi/2 and pi/2.
    pub pitch_rad: Option<f64>,
    /// stabilized (external frame), heading (surface yaw), or body (all axes).
    pub mode: Option<String>,
    /// Native exponential easing damping, in [0,1).
    pub damping: Option<f64>,
}
