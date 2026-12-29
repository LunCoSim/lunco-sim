//! Pure camera math shared by camera runtimes.
//!
//! These functions operate on camera contracts and engine math types only.
//! They do not select an avatar, read a scene, or apply a product-specific
//! input policy; callers provide those decisions at their own boundary.

use bevy::math::{Mat3, Quat, Vec3};
use bevy::prelude::Transform;

const ZOOM_FACTOR_MIN: f64 = 0.75;
const ZOOM_FACTOR_MAX: f64 = 1.25;

const CAMERA_NEAR_SURFACE_RATIO: f64 = 0.001;
const CAMERA_NEAR_MAX_M: f64 = 10_000.0;
/// The near plane stays at this fraction of the distance to the subject the
/// camera follows, so a small spacecraft framed from metres away is not
/// clipped by a plane sized for the planet below it.
const CAMERA_NEAR_SUBJECT_RATIO: f64 = 0.05;

/// Explicit f64 source/adaptation to f32 rendering boundary. Round upward when
/// needed so either clipping plane retains its source floor after conversion.
pub fn projection_clip_range(near_m: f64, far_m: f64) -> Option<(f32, f32)> {
    if !near_m.is_finite() || !far_m.is_finite() || near_m <= 0.0 || far_m <= near_m {
        return None;
    }
    let upward = |value: f64| {
        let native = value as f32;
        if f64::from(native) < value {
            native.next_up()
        } else {
            native
        }
    };
    let near = upward(near_m);
    let far = upward(far_m);
    (near.is_finite() && far.is_finite() && near > 0.0 && far > near).then_some((near, far))
}

/// Derive perspective precision above the camera's valid source clipping floors.
/// No celestial bodies is the explicit (positive infinity, zero) empty extent;
/// it retains the source range. Invalid bounds reject adaptation visibly.
/// `subject_distance_m` is the distance to the followed subject, when the
/// camera follows one; it caps the near plane, never below the source floor.
pub fn adaptive_clip_planes(
    nearest_surface_distance_m: f64,
    farthest_body_distance_m: f64,
    subject_distance_m: Option<f64>,
    source: &crate::AdaptiveNearPlane,
) -> Option<(f32, f32)> {
    if subject_distance_m.is_some_and(|distance| !distance.is_finite() || distance < 0.0) {
        return None;
    }
    projection_clip_range(source.source_near_m, source.source_far_m)?;
    if nearest_surface_distance_m == f64::INFINITY && farthest_body_distance_m == 0.0 {
        return projection_clip_range(source.source_near_m, source.source_far_m);
    }
    if !nearest_surface_distance_m.is_finite()
        || !farthest_body_distance_m.is_finite()
        || farthest_body_distance_m <= 0.0
    {
        return None;
    }
    let subject_cap = subject_distance_m.map_or(f64::INFINITY, |d| d * CAMERA_NEAR_SUBJECT_RATIO);
    let near = (nearest_surface_distance_m * CAMERA_NEAR_SURFACE_RATIO)
        .min(CAMERA_NEAR_MAX_M)
        .min(subject_cap)
        .max(source.source_near_m);
    let far = (farthest_body_distance_m * 1.05).max(source.source_far_m);
    projection_clip_range(near, far)
}

/// Resolve the shared camera decay rate from an authored base rate and
/// per-camera damping.
#[inline]
pub fn camera_decay_rate(rate: f32, damping: f32) -> f32 {
    rate * (1.0 - damping)
}

/// Return the frame-rate-independent interpolation alpha for camera motion.
#[inline]
pub fn camera_decay_alpha(rate: f32, damping: f32, dt: f32) -> f64 {
    f64::from(1.0 - (-camera_decay_rate(rate, damping) * dt).exp())
}

/// Retract immediately to a collision boundary; ease only the outward recovery.
#[inline]
pub fn resolve_camera_arm_length(current_len: f64, target_len: f64, recovery_alpha: f64) -> f64 {
    if current_len >= target_len || current_len < 1e-3 {
        return target_len;
    }
    current_len + (target_len - current_len) * recovery_alpha
}

/// Convert normalized scroll input into a bounded multiplicative zoom factor.
#[inline]
pub fn zoom_factor(scroll_delta: f32, sensitivity: f32) -> f64 {
    (-f64::from(scroll_delta) * f64::from(sensitivity) * 0.01)
        .exp()
        .clamp(ZOOM_FACTOR_MIN, ZOOM_FACTOR_MAX)
}

/// Apply an accumulated scroll delta to a camera arm and consume the delta.
pub fn apply_scroll_zoom(
    distance: &mut f64,
    scroll_delta: &mut f32,
    sensitivity: f32,
    min_distance: f64,
    max_distance: f64,
) {
    if *scroll_delta != 0.0 {
        *distance =
            (*distance * zoom_factor(*scroll_delta, sensitivity)).clamp(min_distance, max_distance);
        *scroll_delta = 0.0;
    }
}

/// Build a surface-relative camera orientation from an ENU frame.
pub fn surface_camera_rotation(
    east: Vec3,
    north: Vec3,
    up: Vec3,
    heading: f32,
    pitch: f32,
) -> Quat {
    let (_, north, up) = orthonormal_surface_axes(east, north, up);
    let heading_q = Quat::from_axis_angle(up, heading);
    let forward = heading_q.mul_vec3(north);
    let right = forward.cross(up).normalize();
    let base_rot = Quat::from_mat3(&Mat3::from_cols(right, up, -forward));
    let pitch_q = Quat::from_axis_angle(right, pitch);
    (pitch_q * base_rot).normalize()
}

/// Compose a camera-relative movement vector using an explicit vertical axis.
pub fn camera_move_direction(
    transform: &Transform,
    forward: f32,
    side: f32,
    elevation: f32,
    up_direction: Vec3,
) -> Vec3 {
    let up_direction = up_direction.normalize_or_zero();
    let up_direction = if up_direction == Vec3::ZERO {
        Vec3::Y
    } else {
        up_direction
    };
    let direction =
        *transform.forward() * forward + *transform.right() * side + up_direction * elevation;
    let length_squared = direction.length_squared();
    if length_squared > 1.0 {
        direction / length_squared.sqrt()
    } else {
        direction
    }
}

/// Decompose a camera rotation into surface-frame heading and pitch.
pub fn surface_camera_angles(east: Vec3, north: Vec3, up: Vec3, rotation: Quat) -> (f32, f32) {
    let (east, north, up) = orthonormal_surface_axes(east, north, up);
    let forward = rotation * Vec3::NEG_Z;
    let pitch = forward.dot(up).clamp(-1.0, 1.0).asin();
    let tangent_forward = (forward - up * forward.dot(up)).normalize_or(north);
    let heading = (-tangent_forward.dot(east)).atan2(tangent_forward.dot(north));
    (heading, pitch)
}

fn orthonormal_surface_axes(east: Vec3, north: Vec3, up: Vec3) -> (Vec3, Vec3, Vec3) {
    let east = east.normalize_or(Vec3::X);
    let up = up.normalize_or(Vec3::Y);
    let north = up.cross(east).normalize_or(north.normalize_or(Vec3::NEG_Z));
    (east, north, up)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_surface_approach_retains_the_declared_near_floor() {
        let source = crate::AdaptiveNearPlane::new(0.01, 1_000_000.0).unwrap();
        let (near, far) = adaptive_clip_planes(5.0, 1_000_000.0, None, &source).unwrap();
        assert!(f64::from(near) >= source.source_near_m && near < 0.011);
        assert!(f64::from(far) >= 1_050_000.0);
        let source = crate::AdaptiveNearPlane::new(0.5, 2_000_000.0).unwrap();
        let (near, far) = adaptive_clip_planes(5.0, 1_000_000.0, None, &source).unwrap();
        assert_eq!((near, far), (0.5, 2_000_000.0));
    }

    #[test]
    fn orbital_adaptation_keeps_its_ceiling_and_larger_source_floors() {
        let source = crate::AdaptiveNearPlane::new(0.01, 1_000_000.0).unwrap();
        let (near, _) = adaptive_clip_planes(5_000_000.0, 100_000_000.0, None, &source).unwrap();
        assert_eq!(near, 5_000.0);
        let (near, _) = adaptive_clip_planes(20_000_000.0, 100_000_000.0, None, &source).unwrap();
        assert_eq!(near, CAMERA_NEAR_MAX_M as f32);
        let source = crate::AdaptiveNearPlane::new(20_000.0, 200_000_000.0).unwrap();
        assert_eq!(
            adaptive_clip_planes(20_000_000.0, 100_000_000.0, None, &source),
            Some((20_000.0, 200_000_000.0))
        );
    }

    #[test]
    fn a_followed_subject_caps_the_orbital_near_plane() {
        let source = crate::AdaptiveNearPlane::new(0.1, 1_000_000.0).unwrap();
        // 550 km above the surface, 15 m behind a small satellite.
        let (near, _) = adaptive_clip_planes(550_000.0, 13_000_000.0, Some(15.0), &source).unwrap();
        assert_eq!(near, 0.75);
        // The source floor still holds for a subject at the lens.
        let (near, _) = adaptive_clip_planes(550_000.0, 13_000_000.0, Some(0.5), &source).unwrap();
        assert_eq!(f64::from(near), 0.1_f32 as f64);
        // A distant subject leaves the surface-derived plane alone.
        let (near, _) = adaptive_clip_planes(550_000.0, 13_000_000.0, Some(1e9), &source).unwrap();
        assert_eq!(near, 550.0);
        assert_eq!(
            adaptive_clip_planes(550_000.0, 13_000_000.0, Some(f64::NAN), &source),
            None
        );
    }

    #[test]
    fn bodyless_invalid_and_unrepresentable_ranges_are_explicit() {
        let source = crate::AdaptiveNearPlane::new(0.01, 1_000_000.0).unwrap();
        assert_eq!(
            adaptive_clip_planes(f64::INFINITY, 0.0, None, &source),
            projection_clip_range(0.01, 1_000_000.0)
        );
        assert_eq!(adaptive_clip_planes(f64::NAN, 1_000.0, None, &source), None);
        assert_eq!(
            adaptive_clip_planes(1.0, f64::INFINITY, None, &source),
            None
        );
        assert_eq!(adaptive_clip_planes(1.0, 0.0, None, &source), None);
        let floored = source.with_nearest(0.1);
        assert_eq!(
            adaptive_clip_planes(5.0, 1_000_000.0, Some(0.5), &floored),
            Some((0.1, 1_050_000.0))
        );
        assert_eq!(source.with_nearest(0.0), source);
        assert!(crate::AdaptiveNearPlane::new(0.0, 1.0).is_none());
        assert!(crate::AdaptiveNearPlane::new(1.0, f64::MAX).is_none());
        let (near, far) = projection_clip_range(0.010000000123, 1_000_000.000123).unwrap();
        assert!(f64::from(near) >= 0.010000000123 && f64::from(far) >= 1_000_000.000123);
    }

    #[test]
    fn scroll_zoom_limits_one_frame_to_a_safe_factor() {
        let mut distance = 100.0;
        let mut delta = -10_000.0;
        apply_scroll_zoom(&mut distance, &mut delta, 5.0, 1.0, 1_000.0);
        assert_eq!(distance, 125.0);

        let mut distance = 100.0;
        let mut delta = 10_000.0;
        apply_scroll_zoom(&mut distance, &mut delta, 5.0, 1.0, 1_000.0);
        assert_eq!(distance, 75.0);
        assert_eq!(delta, 0.0);
    }

    #[test]
    fn clear_follow_ray_eases_outward_recovery() {
        let final_len =
            resolve_camera_arm_length(47.0, 50.0, camera_decay_alpha(30.0, 0.1, 1.0 / 60.0));
        assert!(final_len > 47.0 && final_len < 50.0);
    }

    #[test]
    fn obstruction_retracts_before_the_camera_enters_geometry() {
        let final_len =
            resolve_camera_arm_length(50.0, 20.0, camera_decay_alpha(30.0, 0.1, 1.0 / 60.0));
        assert_eq!(final_len, 20.0);
    }

    #[test]
    fn pitched_movement_keeps_forward_and_vertical_components() {
        let transform =
            Transform::from_rotation(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_4));
        let direction = camera_move_direction(&transform, 1.0, 0.0, -1.0, Vec3::Y);

        assert!(direction.z < -0.3);
        assert!(direction.y < -0.5);
        assert!(direction.length() <= 1.0 + 1e-6);
    }
}
