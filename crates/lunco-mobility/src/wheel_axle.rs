//! Raycast wheel axle state and its presentation.
//!
//! A raycast wheel has no rigid body: its roll, steering and suspension travel
//! are mobility state, not a body pose. [`publish_wheel_axle`] publishes that
//! state once per fixed tick as [`PhysicsWheelAxle`], which the simulation
//! snapshot carries to every World that presents the wheel. Every World poses
//! the wheel's visual from that one component through [`wheel_visual_pose`].

use avian3d::prelude::RayHits;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_physics::PhysicsWheelAxle;

use crate::{Suspension, WheelRaycast};

/// Hub displacement along the suspension axis from the unloaded mount, m.
///
/// The nearest hit with a finite, non-degenerate normal sets the hub; a hit at
/// or beyond the rest length leaves the suspension unloaded.
pub(crate) fn suspension_travel(suspension: &Suspension, hits: &RayHits) -> f64 {
    hits.iter_sorted()
        .find(|hit| hit.normal.is_finite() && hit.normal.length_squared() > 1.0e-12)
        .map_or(0.0, |hit| {
            (suspension.rest_length - f64::from(hit.distance)).max(0.0)
        })
}

/// Local pose of a raycast wheel's visual under its probe: suspension travel
/// along the probe's Y axis, roll about the authored axle, then the visual's
/// rest basis. The probe itself carries the steering rotation.
///
/// Returns `None` for a degenerate axle. This is the rendering boundary: the
/// f64 axle state narrows to the f32 `Transform` here.
pub fn wheel_visual_pose(
    axle: &PhysicsWheelAxle,
    axle_axis: DVec3,
    base_rotation: Quat,
) -> Option<(Vec3, Quat)> {
    let axis = axle_axis.normalize_or_zero();
    if axis == DVec3::ZERO || !axis.is_finite() || !axle.roll_angle.is_finite() {
        return None;
    }
    let roll = DQuat::from_axis_angle(axis, -axle.roll_angle).as_quat();
    let rotation = (roll * base_rotation).normalize();
    let translation = Vec3::new(0.0, axle.travel as f32, 0.0);
    Some((translation, rotation))
}

/// Publish each raycast wheel's axle state after the physics step, from this
/// tick's heading and spin and the rays cast against the stepped bodies.
pub(crate) fn publish_wheel_axle(
    mut commands: Commands,
    mut wheels: Query<(
        Entity,
        &WheelRaycast,
        &Suspension,
        &RayHits,
        Option<&mut PhysicsWheelAxle>,
    )>,
) {
    for (entity, wheel, suspension, hits, published) in &mut wheels {
        let axle = PhysicsWheelAxle {
            heading: wheel.heading_rotation,
            roll_angle: wheel.spin_angle,
            roll_rate: wheel.spin_velocity,
            travel: suspension_travel(suspension, hits),
        };
        match published {
            Some(mut published) => {
                published.set_if_neq(axle);
            }
            None => {
                commands.entity(entity).insert(axle);
            }
        }
    }
}

/// Pose this World's raycast wheel visuals from their published axle state.
pub(crate) fn pose_wheel_visuals(
    wheels: Query<(&WheelRaycast, &PhysicsWheelAxle), Changed<PhysicsWheelAxle>>,
    mut visuals: Query<&mut Transform, Without<WheelRaycast>>,
) {
    for (wheel, axle) in &wheels {
        let Some(visual) = wheel.visual_entity else {
            continue;
        };
        let Some((translation, rotation)) =
            wheel_visual_pose(axle, wheel.axle_axis, wheel.visual_base_rotation)
        else {
            continue;
        };
        let Ok(mut transform) = visuals.get_mut(visual) else {
            continue;
        };
        if transform.translation.y != translation.y {
            transform.translation.y = translation.y;
        }
        if transform.rotation != rotation {
            transform.rotation = rotation;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_pose_rolls_about_the_axle_and_rises_with_travel() {
        let base = Quat::from_rotation_arc(Vec3::Y, Vec3::Z);
        let axle = PhysicsWheelAxle {
            heading: DQuat::IDENTITY,
            roll_angle: std::f64::consts::FRAC_PI_2,
            roll_rate: 0.0,
            travel: 0.05,
        };
        let (translation, rotation) = wheel_visual_pose(&axle, DVec3::Z, base).unwrap();
        assert_eq!(translation, Vec3::new(0.0, 0.05, 0.0));
        // The cylinder axis stays on the axle while the tread rolls.
        assert!((rotation * Vec3::Y).abs_diff_eq(Vec3::Z, 1e-6));
        assert!(rotation.angle_between(base) > 1.5);
        assert!(wheel_visual_pose(&axle, DVec3::ZERO, base).is_none());
    }
}
