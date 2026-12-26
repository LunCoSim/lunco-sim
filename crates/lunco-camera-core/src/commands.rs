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
    /// Focus height along surface or orbital up, or world Y in a flat grid.
    pub height_m: Option<f64>,
    /// Orbit yaw offset in radians.
    pub yaw_rad: Option<f64>,
    /// View tilt in radians, strictly between -pi/2 and pi/2.
    pub pitch_rad: Option<f64>,
    /// stabilized (external frame), heading (surface yaw), or body (all axes).
    /// The external frame is the ground's where there is ground, and the local
    /// orbital frame for a spacecraft: yaw 0 looks along its motion, the planet
    /// is below.
    pub mode: Option<String>,
    /// Native exponential easing damping, in [0,1).
    pub damping: Option<f64>,
}

/// Put a camera rig in the pivot mode and set the view it looks at.
///
/// The rig keeps its current pose when it enters the mode: an omitted field
/// keeps the current value, and a missing pivot is the point the camera now
/// looks at, `distance_m` ahead (or the current distance). Positions are metres
/// in the active physics frame. A positive duration flies there with easing;
/// otherwise the view eases at the rig's response rate.
///
/// A command for the local rig that arrives before the scene's avatar camera
/// can be posed (a Twin program starting with its scene) stays pending and runs,
/// in order with the other held pivot commands, once the avatar can be posed; a
/// scene that closes first fails it.
#[Command(default, window)]
pub struct SetPivotCamera {
    /// The camera rig, when the caller does not use the local presentation rig.
    #[sync_local]
    #[serde(default)]
    #[reflect(default)]
    pub camera: Option<Entity>,
    /// Point to look at, metres in the active physics frame.
    pub pivot: Option<[f64; 3]>,
    /// Heading around the vertical axis, degrees.
    pub yaw_deg: Option<f64>,
    /// Elevation, degrees; negative looks down.
    pub pitch_deg: Option<f64>,
    /// Distance from the camera to the pivot, metres.
    pub distance_m: Option<f64>,
    /// Flight time, seconds. Omitted or zero eases at the response rate.
    pub duration_s: Option<f64>,
}

/// Tune the limits and responses of a pivot camera rig.
///
/// Omitted fields keep their value. `clear_bounds` removes the pivot box.
///
/// A command for the local rig that arrives before the scene's avatar camera
/// can be posed (a Twin program starting with its scene) stays pending and runs,
/// in order with the other held pivot commands, once the avatar can be posed; a
/// scene that closes first fails it.
#[Command(default, window)]
pub struct SetPivotCameraLimits {
    /// The camera rig, when the caller does not use the local presentation rig.
    #[sync_local]
    #[serde(default)]
    #[reflect(default)]
    pub camera: Option<Entity>,
    /// Closest distance to the pivot, metres.
    pub min_distance_m: Option<f64>,
    /// Farthest distance from the pivot, metres.
    pub max_distance_m: Option<f64>,
    /// Lowest pitch, degrees.
    pub min_pitch_deg: Option<f64>,
    /// Highest pitch, degrees.
    pub max_pitch_deg: Option<f64>,
    /// Lower corner of the box the pivot stays in, active physics frame.
    pub bounds_min: Option<[f64; 3]>,
    /// Upper corner of the box the pivot stays in, active physics frame.
    pub bounds_max: Option<[f64; 3]>,
    /// Remove the pivot box.
    pub clear_bounds: bool,
    /// Rate at which the view follows its goal, per second.
    pub response_hz: Option<f64>,
    /// Keyboard pan speed, view distances per second.
    pub key_pan_speed: Option<f64>,
    /// Keyboard rotation speed, degrees per second.
    pub key_rotate_deg_s: Option<f64>,
    /// Fraction of the distance one wheel line zooms, in (0, 1).
    pub zoom_step: Option<f64>,
    /// Whether wheel zoom moves toward the point under the cursor.
    pub zoom_to_cursor: Option<bool>,
    /// Least height of the camera above the terrain under it, metres.
    pub ground_clearance_m: Option<f64>,
}

/// The scene camera the window shows, for a simulation World that has none.
///
/// A split window sends it whenever what it shows changes; the simulation
/// keeps it as [`PresentedSceneCamera`](crate::PresentedSceneCamera), which
/// its scripts' viewport rays and pivot reads use. Positions are metres and
/// angles radians in the active physics frame. A pivot view is
/// `[x, y, z, yaw, pitch, distance]`.
///
/// The same frame's viewport positions of the entities the simulation asked
/// for travel with it and answer
/// [`ViewportPositionRequests`](crate::ViewportPositionRequests). They are
/// logical pixels of the window, as `Camera::world_to_viewport` gives them.
#[Command(default, simulation)]
pub struct PresentSceneCamera {
    /// Whether a scene camera is shown; the view fields are ignored otherwise.
    pub shown: bool,
    /// Eye position.
    pub eye: [f64; 3],
    /// Camera orientation, quaternion `[x, y, z, w]`.
    pub rotation: [f64; 4],
    /// Logical viewport size, pixels.
    pub viewport_size: [f32; 2],
    /// Projection matrix, column major.
    pub clip_from_view: Vec<f32>,
    /// The pivot rig's shown view, when the camera is in the pivot mode.
    pub pivot_current: Option<[f64; 6]>,
    /// The pivot rig's goal view, when the camera is in the pivot mode.
    pub pivot_goal: Option<[f64; 6]>,
    /// Whether a timed pivot move runs.
    pub pivot_flying: bool,
    /// The simulation's request set the viewport positions answer.
    pub positions_revision: u64,
    /// API ids of the requested entities this frame drew in front of the
    /// camera.
    pub position_ids: Vec<u64>,
    /// Their viewport positions, `x, y` for each of `position_ids`.
    pub positions: Vec<f32>,
}

/// Leave the pivot mode for free flight, keeping the current view.
#[Command(default, window)]
pub struct ReleasePivotCamera {
    /// The camera rig, when the caller does not use the local presentation rig.
    #[sync_local]
    #[serde(default)]
    #[reflect(default)]
    pub camera: Option<Entity>,
}
