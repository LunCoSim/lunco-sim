//! Pivot camera: a mouse-first view that looks at a point.
//!
//! The camera sits `distance` metres from a pivot point at a yaw and pitch, and
//! always looks at the pivot. Operators orbit with the look intent, pan with
//! the pan intent or the movement keys, and zoom with the wheel toward the point
//! under the cursor. Commands set the goal view directly or fly to it over a
//! duration. This one rig covers plan and design views (a city-builder or
//! house-builder camera) and object inspection; authored policy chooses the
//! limits and when to enter it.
//!
//! The view is expressed in the active physics frame, the same frame as
//! `world_pos`, `SetCameraLookAt` and spawn commands. The math here is pure;
//! the avatar camera adapter owns input collection and the BigSpace writer.

use bevy::math::{DQuat, DVec2, DVec3};
use bevy::prelude::*;

use crate::{CameraRig, CameraZoomInput};

/// Lowest pitch magnitude kept away from the poles, in radians.
const POLE_MARGIN: f64 = 1.0e-3;

/// One pivot view: where the camera looks and from how far.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
pub struct PivotView {
    /// Point the camera looks at, metres in the active physics frame.
    pub pivot: DVec3,
    /// Heading of the camera around the vertical axis, radians.
    pub yaw: f64,
    /// Elevation of the view, radians; negative looks down.
    pub pitch: f64,
    /// Distance from the camera to the pivot, metres.
    pub distance: f64,
}

impl PivotView {
    /// Camera orientation looking at the pivot (`-Z` forward, `+Y` up).
    pub fn rotation(&self) -> DQuat {
        DQuat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0)
    }

    /// Camera position for this view.
    pub fn eye(&self) -> DVec3 {
        self.pivot + self.rotation() * DVec3::Z * self.distance
    }

    /// The view that sees `pivot` from `eye`; `None` for coincident points.
    pub fn from_eye(eye: DVec3, pivot: DVec3) -> Option<Self> {
        let arm = eye - pivot;
        let distance = arm.length();
        if !distance.is_finite() || distance < 1.0e-6 {
            return None;
        }
        let direction = arm / distance;
        Some(Self {
            pivot,
            yaw: direction.x.atan2(direction.z),
            pitch: (-direction.y).clamp(-1.0, 1.0).asin(),
            distance,
        })
    }

    /// This view with its eye raised to `min_eye_y` when it lies lower, still
    /// looking at the pivot.
    pub fn raised_to(&self, min_eye_y: f64) -> Self {
        let eye = self.eye();
        if eye.y >= min_eye_y {
            return *self;
        }
        Self::from_eye(DVec3::new(eye.x, min_eye_y, eye.z), self.pivot).unwrap_or(*self)
    }

    /// Whether every field is finite and the distance positive.
    pub fn is_valid(&self) -> bool {
        self.pivot.is_finite()
            && self.yaw.is_finite()
            && self.pitch.is_finite()
            && self.distance.is_finite()
            && self.distance > 0.0
    }

    /// Blend toward `to` by `t` in `[0, 1]`, turning yaw the short way round.
    pub fn lerp(&self, to: &Self, t: f64) -> Self {
        let t = t.clamp(0.0, 1.0);
        if t >= 1.0 {
            return *to;
        }
        let yaw_step = wrap_angle(to.yaw - self.yaw);
        Self {
            pivot: self.pivot.lerp(to.pivot, t),
            yaw: self.yaw + yaw_step * t,
            pitch: self.pitch + (to.pitch - self.pitch) * t,
            // Distance blends geometrically so zooming feels even at any scale.
            distance: self.distance * (to.distance / self.distance).powf(t),
        }
    }
}

/// Map an angle into `(-pi, pi]`.
pub fn wrap_angle(angle: f64) -> f64 {
    let wrapped = angle.rem_euclid(std::f64::consts::TAU);
    if wrapped > std::f64::consts::PI {
        wrapped - std::f64::consts::TAU
    } else {
        wrapped
    }
}

/// Limits and responses of a pivot camera, set by authored policy.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component)]
pub struct PivotCameraLimits {
    /// Closest distance to the pivot, metres.
    pub min_distance: f64,
    /// Farthest distance from the pivot, metres.
    pub max_distance: f64,
    /// Lowest pitch, radians (most downward look).
    pub min_pitch: f64,
    /// Highest pitch, radians.
    pub max_pitch: f64,
    /// Lower corner of the box the pivot stays in, when set.
    pub bounds_min: Option<DVec3>,
    /// Upper corner of the box the pivot stays in, when set.
    pub bounds_max: Option<DVec3>,
    /// Rate at which the shown view follows the goal, per second.
    pub response_hz: f64,
    /// Keyboard pan speed, in view distances per second.
    pub key_pan_speed: f64,
    /// Keyboard rotation speed, radians per second.
    pub key_rotate_speed: f64,
    /// Fraction of the distance one wheel line zooms.
    pub zoom_step: f64,
    /// Whether zoom moves toward the point under the cursor.
    pub zoom_to_cursor: bool,
    /// Least height of the camera above the terrain under it, metres.
    pub ground_clearance: f64,
}

impl Default for PivotCameraLimits {
    fn default() -> Self {
        Self {
            min_distance: 1.0,
            max_distance: 2_000.0,
            min_pitch: -89.0_f64.to_radians(),
            max_pitch: -5.0_f64.to_radians(),
            bounds_min: None,
            bounds_max: None,
            response_hz: 14.0,
            key_pan_speed: 0.8,
            key_rotate_speed: 1.6,
            zoom_step: 0.12,
            zoom_to_cursor: true,
            ground_clearance: 0.25,
        }
    }
}

impl PivotCameraLimits {
    /// Reject inconsistent limits.
    pub fn validate(&self) -> Result<(), String> {
        let finite = [
            self.min_distance,
            self.max_distance,
            self.min_pitch,
            self.max_pitch,
            self.response_hz,
            self.key_pan_speed,
            self.key_rotate_speed,
            self.zoom_step,
            self.ground_clearance,
        ];
        if finite.iter().any(|value| !value.is_finite()) {
            return Err("pivot camera limits must be finite".into());
        }
        if self.min_distance <= 0.0 || self.max_distance < self.min_distance {
            return Err("pivot camera distances need 0 < min <= max".into());
        }
        let pole = std::f64::consts::FRAC_PI_2 - POLE_MARGIN;
        if self.min_pitch < -pole || self.max_pitch > pole || self.max_pitch < self.min_pitch {
            return Err("pivot camera pitch needs -90° < min <= max < 90°".into());
        }
        if self.response_hz <= 0.0 {
            return Err("pivot camera response must be positive".into());
        }
        if self.key_pan_speed < 0.0 || self.key_rotate_speed < 0.0 {
            return Err("pivot camera key speeds must not be negative".into());
        }
        if !(0.0..1.0).contains(&self.zoom_step) || self.zoom_step == 0.0 {
            return Err("pivot camera zoom step must be in (0, 1)".into());
        }
        if self.ground_clearance < 0.0 {
            return Err("pivot camera ground clearance must not be negative".into());
        }
        match (self.bounds_min, self.bounds_max) {
            (None, None) => {}
            (Some(min), Some(max)) => {
                if !min.is_finite() || !max.is_finite() || min.cmpgt(max).any() {
                    return Err("pivot camera bounds need finite min <= max corners".into());
                }
            }
            _ => return Err("pivot camera bounds need both corners".into()),
        }
        Ok(())
    }

    /// Bring a view inside these limits.
    pub fn clamp(&self, view: PivotView) -> PivotView {
        let mut pivot = view.pivot;
        if let (Some(min), Some(max)) = (self.bounds_min, self.bounds_max) {
            pivot = pivot.clamp(min, max);
        }
        PivotView {
            pivot,
            yaw: wrap_angle(view.yaw),
            pitch: view.pitch.clamp(self.min_pitch, self.max_pitch),
            distance: view.distance.clamp(self.min_distance, self.max_distance),
        }
    }
}

/// A timed flight from one view to another, eased in and out.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
pub struct PivotFlight {
    /// View at the start of the flight.
    pub from: PivotView,
    /// Flight length, seconds.
    pub duration: f64,
    /// Time flown so far, seconds.
    pub elapsed: f64,
}

impl PivotFlight {
    /// Eased progress in `[0, 1]`.
    pub fn progress(&self) -> f64 {
        if self.duration <= 0.0 {
            return 1.0;
        }
        smoothstep((self.elapsed / self.duration).clamp(0.0, 1.0))
    }
}

fn smoothstep(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

/// The pivot camera rig: a goal view, its easing and the view shown.
///
/// Operator input and commands edit `goal`; the adapter eases `current`
/// toward it each frame, or follows `flight` when a timed move is running.
/// `shown` is `current` held above the terrain. The hold never changes the goal
/// or the easing, so the view comes back down as soon as the ground allows.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component)]
#[require(CameraRig, CameraZoomInput, CameraPanInput, PivotCameraLimits)]
pub struct PivotCamera {
    /// View the operator or a command asked for.
    pub goal: PivotView,
    /// Eased view on its way to `goal`.
    pub current: PivotView,
    /// View the camera has this frame.
    pub shown: PivotView,
    /// Timed move toward `goal`, when one is running.
    pub flight: Option<PivotFlight>,
}

impl PivotCamera {
    /// A rig at rest at `view`.
    pub fn at(view: PivotView) -> Self {
        Self {
            goal: view,
            current: view,
            shown: view,
            flight: None,
        }
    }

    /// Set a new goal, flying there over `duration` seconds when positive.
    pub fn go_to(&mut self, goal: PivotView, duration: f64) {
        self.goal = goal;
        self.flight = (duration > 0.0).then_some(PivotFlight {
            from: self.current,
            duration,
            elapsed: 0.0,
        });
    }

    /// Advance the eased view by `dt` seconds.
    pub fn advance(&mut self, dt: f64, response_hz: f64) {
        if let Some(mut flight) = self.flight {
            flight.elapsed += dt.max(0.0);
            self.current = flight.from.lerp(&self.goal, flight.progress());
            self.flight = (flight.elapsed < flight.duration).then_some(flight);
            return;
        }
        let alpha = 1.0 - (-response_hz * dt.max(0.0)).exp();
        let next = self.current.lerp(&self.goal, alpha);
        let settled = next.pivot.distance(self.goal.pivot) <= 1.0e-4 * self.goal.distance
            && wrap_angle(next.yaw - self.goal.yaw).abs() <= 1.0e-5
            && (next.pitch - self.goal.pitch).abs() <= 1.0e-5
            && (next.distance - self.goal.distance).abs() <= 1.0e-5 * self.goal.distance;
        self.current = if settled { self.goal } else { next };
    }

    /// Whether operator input should stop a running flight.
    pub fn cancel_flight(&mut self) {
        if self.flight.take().is_some() {
            self.goal = self.current;
        }
    }
}

/// Pointer pan accumulated between camera steps, in logical pixels.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct CameraPanInput {
    /// Pointer travel since the last camera step.
    pub delta: Vec2,
}

/// Move a goal by a pointer drag so the ground follows the pointer.
///
/// `metres_per_pixel` converts screen travel at the pivot's depth into metres.
/// The pivot moves on the horizontal plane: across along the camera's right
/// axis, and along the ground-projected forward axis, stretched by the view's
/// slant so the ground under the pointer stays under it.
pub fn pan_by_pointer(view: &mut PivotView, delta_px: Vec2, metres_per_pixel: f64) {
    let (right, forward) = ground_axes(view.yaw);
    let step = DVec2::new(f64::from(delta_px.x), f64::from(delta_px.y)) * metres_per_pixel;
    let slant = (-view.pitch).sin().max(MIN_PAN_SLANT);
    view.pivot += -right * step.x + forward * (step.y / slant);
}

/// Lowest view slant used to stretch forward panning, so a nearly level view
/// does not pan without bound.
const MIN_PAN_SLANT: f64 = 0.2;

/// Move a goal by keyboard input: `forward`/`side` in `[-1, 1]`, for `dt` s.
pub fn pan_by_keys(view: &mut PivotView, forward: f64, side: f64, speed: f64, dt: f64) {
    let (right, ahead) = ground_axes(view.yaw);
    let step = view.distance * speed * dt;
    view.pivot += (ahead * forward + right * side) * step;
}

/// Unit right and forward axes on the ground for a camera heading.
pub fn ground_axes(yaw: f64) -> (DVec3, DVec3) {
    let rotation = DQuat::from_rotation_y(yaw);
    (rotation * DVec3::X, rotation * DVec3::NEG_Z)
}

/// Zoom a goal by `lines` wheel lines (positive moves in).
///
/// With `toward` set, the pivot moves toward that point by the same fraction
/// as the distance shrinks, so the point under the cursor stays under it.
pub fn zoom(view: &mut PivotView, lines: f64, limits: &PivotCameraLimits, toward: Option<DVec3>) {
    let factor = (1.0 - limits.zoom_step).powf(lines);
    let distance = (view.distance * factor).clamp(limits.min_distance, limits.max_distance);
    let applied = distance / view.distance;
    if let Some(point) = toward {
        view.pivot += (point - view.pivot) * (1.0 - applied);
    }
    view.distance = distance;
}

/// Metres covered by one logical pixel at the pivot's depth.
pub fn metres_per_pixel(distance: f64, vertical_fov: f64, viewport_height_px: f64) -> f64 {
    if viewport_height_px <= 0.0 {
        return 0.0;
    }
    2.0 * distance * (vertical_fov * 0.5).tan() / viewport_height_px
}

/// Where a ray meets the horizontal plane `y = height`, if it does ahead.
pub fn ray_plane_y(origin: DVec3, direction: DVec3, height: f64) -> Option<DVec3> {
    if direction.y.abs() < 1.0e-9 {
        return None;
    }
    let t = (height - origin.y) / direction.y;
    (t > 0.0 && t.is_finite()).then(|| origin + direction * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1.0e-9
    }

    #[test]
    fn eye_and_from_eye_agree() {
        let view = PivotView {
            pivot: DVec3::new(3.0, 1.0, -2.0),
            yaw: 0.7,
            pitch: -0.6,
            distance: 25.0,
        };
        let back = PivotView::from_eye(view.eye(), view.pivot).expect("distinct points");
        assert!(close(back.yaw, view.yaw) && close(back.pitch, view.pitch));
        assert!(close(back.distance, view.distance));
        // The camera looks at the pivot.
        let forward = view.rotation() * DVec3::NEG_Z;
        let to_pivot = (view.pivot - view.eye()).normalize();
        assert!(forward.distance(to_pivot) < 1.0e-9);
    }

    #[test]
    fn negative_pitch_puts_the_camera_above_the_pivot() {
        let view = PivotView {
            pivot: DVec3::ZERO,
            yaw: 0.0,
            pitch: -0.5,
            distance: 10.0,
        };
        assert!(view.eye().y > 0.0);
    }

    #[test]
    fn a_raised_view_keeps_its_pivot_and_a_high_one_is_untouched() {
        let view = PivotView {
            pivot: DVec3::new(2.0, -5.0, 1.0),
            yaw: 0.4,
            pitch: -0.1,
            distance: 20.0,
        };
        assert_eq!(view.raised_to(view.eye().y - 1.0), view);
        let raised = view.raised_to(view.eye().y + 3.0);
        assert_eq!(raised.pivot, view.pivot);
        assert!(close(raised.yaw, view.yaw));
        assert!(raised.eye().distance(view.eye() + DVec3::Y * 3.0) < 1.0e-9);
    }

    #[test]
    fn wheel_zoom_keeps_the_cursor_point_fixed_on_screen() {
        let limits = PivotCameraLimits::default();
        let mut view = PivotView {
            pivot: DVec3::ZERO,
            yaw: 0.3,
            pitch: -0.8,
            distance: 40.0,
        };
        let eye = view.eye();
        let target = DVec3::new(6.0, 0.0, -4.0);
        let before = (target - eye).normalize();
        zoom(&mut view, 2.0, &limits, Some(target));
        assert!(view.distance < 40.0);
        // The cursor point is still on the same ray from the new eye.
        let after = (target - view.eye()).normalize();
        assert!(before.distance(after) < 1.0e-9, "{before} vs {after}");
    }

    #[test]
    fn zoom_respects_distance_limits() {
        let limits = PivotCameraLimits {
            min_distance: 5.0,
            max_distance: 50.0,
            ..default()
        };
        let mut view = PivotView {
            pivot: DVec3::ZERO,
            yaw: 0.0,
            pitch: -0.5,
            distance: 6.0,
        };
        zoom(&mut view, 40.0, &limits, Some(DVec3::new(10.0, 0.0, 0.0)));
        assert!(close(view.distance, 5.0));
        // The pivot moved only by the zoom that was applied.
        assert!(close(view.pivot.x, 10.0 * (1.0 - 5.0 / 6.0)));
        zoom(&mut view, -400.0, &limits, None);
        assert!(close(view.distance, 50.0));
    }

    #[test]
    fn dragging_right_moves_the_ground_with_the_pointer() {
        let mut view = PivotView {
            pivot: DVec3::ZERO,
            yaw: 0.0,
            pitch: -1.0,
            distance: 10.0,
        };
        pan_by_pointer(&mut view, Vec2::new(10.0, 0.0), 0.1);
        // Content moves right with the pointer, so the pivot moves left.
        assert!(close(view.pivot.x, -1.0) && close(view.pivot.z, 0.0));
        pan_by_pointer(&mut view, Vec2::new(0.0, 10.0), 0.1);
        // Dragging down the screen pulls the far ground closer: pivot moves
        // forward (-Z at yaw 0), stretched by the slant of the view.
        assert!(close(view.pivot.z, -1.0 / 1.0_f64.sin()));
        assert!(close(view.pivot.y, 0.0));
    }

    #[test]
    fn keys_pan_along_the_heading_scaled_by_distance() {
        let mut view = PivotView {
            pivot: DVec3::ZERO,
            yaw: std::f64::consts::FRAC_PI_2,
            pitch: -0.7,
            distance: 20.0,
        };
        pan_by_keys(&mut view, 1.0, 0.0, 0.5, 1.0);
        // Heading +90° looks toward -X.
        assert!(close(view.pivot.x, -10.0) && view.pivot.z.abs() < 1.0e-9);
    }

    #[test]
    fn limits_clamp_pitch_distance_and_bounds() {
        let limits = PivotCameraLimits {
            bounds_min: Some(DVec3::new(-5.0, 0.0, -5.0)),
            bounds_max: Some(DVec3::new(5.0, 10.0, 5.0)),
            ..default()
        };
        limits.validate().expect("valid limits");
        let view = limits.clamp(PivotView {
            pivot: DVec3::new(9.0, -3.0, 2.0),
            yaw: 7.0,
            pitch: 0.4,
            distance: 1.0e6,
        });
        assert_eq!(view.pivot, DVec3::new(5.0, 0.0, 2.0));
        assert!(close(view.pitch, limits.max_pitch));
        assert!(close(view.distance, limits.max_distance));
        assert!(view.yaw.abs() <= std::f64::consts::PI);
    }

    #[test]
    fn invalid_limits_are_rejected() {
        let one_corner = PivotCameraLimits {
            bounds_min: Some(DVec3::ZERO),
            ..default()
        };
        assert!(one_corner.validate().is_err());
        let inverted = PivotCameraLimits {
            min_distance: 10.0,
            max_distance: 1.0,
            ..default()
        };
        assert!(inverted.validate().is_err());
        let vertical = PivotCameraLimits {
            min_pitch: -std::f64::consts::FRAC_PI_2,
            ..default()
        };
        assert!(vertical.validate().is_err());
    }

    #[test]
    fn a_flight_arrives_exactly_and_eases_in_between() {
        let start = PivotView {
            pivot: DVec3::ZERO,
            yaw: 3.0,
            pitch: -0.5,
            distance: 100.0,
        };
        let goal = PivotView {
            pivot: DVec3::new(10.0, 0.0, 0.0),
            yaw: -3.0,
            pitch: -1.0,
            distance: 10.0,
        };
        let mut rig = PivotCamera::at(start);
        rig.go_to(goal, 1.0);
        rig.advance(0.5, 10.0);
        let midway = rig.current;
        assert!(close(midway.pivot.x, 5.0));
        // Yaw turns the short way, through pi.
        assert!(midway.yaw.abs() > 3.0);
        assert!(close(midway.distance, (100.0_f64 * 10.0).sqrt()));
        rig.advance(0.6, 10.0);
        assert_eq!(rig.current, goal);
        assert!(rig.flight.is_none());
    }

    #[test]
    fn easing_settles_on_the_goal() {
        let mut rig = PivotCamera::at(PivotView {
            pivot: DVec3::ZERO,
            yaw: 0.0,
            pitch: -0.5,
            distance: 10.0,
        });
        let goal = PivotView {
            pivot: DVec3::new(1.0, 0.0, 1.0),
            ..rig.current
        };
        rig.go_to(goal, 0.0);
        for _ in 0..200 {
            rig.advance(1.0 / 60.0, 14.0);
        }
        assert_eq!(rig.current, goal);
    }

    #[test]
    fn rays_meet_the_floor_plane_only_ahead() {
        let hit = ray_plane_y(DVec3::new(0.0, 10.0, 0.0), DVec3::new(0.0, -1.0, -1.0), 2.0)
            .expect("downward ray hits");
        assert!(close(hit.y, 2.0) && close(hit.z, -8.0));
        assert!(ray_plane_y(DVec3::new(0.0, 10.0, 0.0), DVec3::Y, 2.0).is_none());
        assert!(ray_plane_y(DVec3::ZERO, DVec3::X, 2.0).is_none());
    }
}
