//! Raycast wheel axle state and its presentation.
//!
//! A raycast wheel has no rigid body: its roll, steering and suspension travel
//! are mobility state, not a body pose. [`publish_wheel_axle`] publishes that
//! state once per fixed tick as [`PhysicsWheelAxle`], which the simulation
//! snapshot carries to every World that presents the wheel. Every World poses
//! the wheel's children from that one component through [`pose_wheel_parts`]:
//! a child turns and travels with the hub, as it would on a physical wheel's
//! body, unless it is a [`WheelPart`] of the suspension.

use avian3d::prelude::RayHits;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_physics::PhysicsWheelAxle;

use crate::{Suspension, WheelRaycast, strut_offset};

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

/// The authored geometry that turns a wheel's axle state into part poses.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct WheelPartRig {
    /// Authored wheel-local axle the hub rolls about.
    pub axle_axis: DVec3,
    /// Suspension length without load, m.
    pub rest_length: f64,
    pub wheel_radius: f64,
}

/// How a child of a raycast wheel moves under the wheel's probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelPartMotion {
    /// Rolls about the axle and travels with the hub.
    Hub,
    /// Travels with the hub and does not roll.
    Piston,
    /// Spans the hub and the fixed strut top.
    Spring,
}

/// A child of a raycast wheel that [`pose_wheel_parts`] poses.
///
/// The rest pose is the pose something else gave the child: its projection, a
/// live edit or an animation sample. A field of the `Transform` that differs
/// from the last pose set here is a new rest value.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct WheelPart {
    motion: WheelPartMotion,
    rest: Transform,
    posed: Option<Transform>,
}

impl WheelPart {
    pub fn new(motion: WheelPartMotion) -> Self {
        Self {
            motion,
            rest: Transform::IDENTITY,
            posed: None,
        }
    }

    fn adopt_rest(&mut self, current: &Transform) {
        let Some(posed) = self.posed else {
            self.rest = *current;
            return;
        };
        if current.translation != posed.translation {
            self.rest.translation = current.translation;
        }
        if current.rotation != posed.rotation {
            self.rest.rotation = current.rotation;
        }
        if current.scale != posed.scale {
            self.rest.scale = current.scale;
        }
    }

    /// The part's pose under the wheel probe, which itself carries the
    /// steering. Returns `None` for a degenerate axle. This is the rendering
    /// boundary: the f64 axle state narrows to the f32 `Transform` here.
    fn pose(&self, axle: &PhysicsWheelAxle, rig: &WheelPartRig) -> Option<Transform> {
        if !axle.travel.is_finite() {
            return None;
        }
        let travel = Vec3::Y * axle.travel as f32;
        let mut pose = self.rest;
        match self.motion {
            WheelPartMotion::Hub => {
                let axis = rig.axle_axis.normalize_or_zero();
                if axis == DVec3::ZERO || !axis.is_finite() || !axle.roll_angle.is_finite() {
                    return None;
                }
                let roll = DQuat::from_axis_angle(axis, -axle.roll_angle).as_quat();
                pose.translation = travel + roll * self.rest.translation;
                pose.rotation = (roll * self.rest.rotation).normalize();
            }
            WheelPartMotion::Piston => pose.translation += travel,
            WheelPartMotion::Spring => {
                // The strut top is fixed and the hub rises towards it.
                let rest_length = strut_offset(rig.rest_length, rig.wheel_radius);
                if rest_length > 1e-4 {
                    let length = (rest_length - axle.travel).max(0.0);
                    pose.scale.y *= (length / rest_length) as f32;
                    pose.translation.y = ((axle.travel + rest_length) / 2.0) as f32;
                }
            }
        }
        Some(pose)
    }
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

/// Pose this World's raycast wheel parts from their published axle state.
pub fn pose_wheel_parts(
    wheels: Query<(Ref<PhysicsWheelAxle>, Ref<WheelPartRig>)>,
    mut parts: Query<(&ChildOf, &mut WheelPart, &mut Transform)>,
) {
    for (parent, mut part, mut transform) in &mut parts {
        let Ok((axle, rig)) = wheels.get(parent.parent()) else {
            continue;
        };
        if !axle.is_changed() && !rig.is_changed() && !transform.is_changed() && !part.is_added() {
            continue;
        }
        part.adopt_rest(&transform);
        let Some(pose) = part.pose(&axle, &rig) else {
            continue;
        };
        part.posed = Some(pose);
        transform.set_if_neq(pose);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIG: WheelPartRig = WheelPartRig {
        axle_axis: DVec3::Z,
        rest_length: 0.7,
        wheel_radius: 0.4,
    };

    fn axle(roll_angle: f64, travel: f64) -> PhysicsWheelAxle {
        PhysicsWheelAxle {
            heading: DQuat::IDENTITY,
            roll_angle,
            roll_rate: 0.0,
            travel,
        }
    }

    fn posed(motion: WheelPartMotion, rest: Transform, axle: PhysicsWheelAxle) -> Transform {
        let mut part = WheelPart::new(motion);
        part.adopt_rest(&rest);
        part.pose(&axle, &RIG).unwrap()
    }

    #[test]
    fn a_hub_part_rolls_about_the_axle_and_rises_with_travel() {
        let rest = Transform::from_xyz(0.4, 0.0, 0.1)
            .with_rotation(Quat::from_rotation_arc(Vec3::Y, Vec3::Z));
        let quarter = axle(std::f64::consts::FRAC_PI_2, 0.05);
        let pose = posed(WheelPartMotion::Hub, rest, quarter);
        // A quarter roll takes the part from in front of the axle to below it.
        assert!(
            pose.translation
                .abs_diff_eq(Vec3::new(0.0, -0.35, 0.1), 1e-6)
        );
        // The cylinder axis stays on the axle while the tread rolls.
        assert!((pose.rotation * Vec3::Y).abs_diff_eq(Vec3::Z, 1e-6));
        assert!(pose.rotation.angle_between(rest.rotation) > 1.5);

        let mut part = WheelPart::new(WheelPartMotion::Hub);
        part.adopt_rest(&rest);
        let no_axle = WheelPartRig {
            axle_axis: DVec3::ZERO,
            ..RIG
        };
        assert!(part.pose(&quarter, &no_axle).is_none());
    }

    #[test]
    fn suspension_parts_travel_and_do_not_roll() {
        let rest = Transform::from_xyz(0.0, 0.1, 0.0);
        let state = axle(1.0, 0.06);
        let piston = posed(WheelPartMotion::Piston, rest, state);
        assert_eq!(piston.rotation, rest.rotation);
        assert!((piston.translation.y - 0.16).abs() < 1e-6);
        let spring = posed(WheelPartMotion::Spring, rest, state);
        assert_eq!(spring.rotation, rest.rotation);
        assert!((spring.scale.y - 0.8).abs() < 1e-6);
        assert!((spring.translation.y - 0.18).abs() < 1e-6);
    }

    #[test]
    fn a_live_edit_becomes_the_rest_pose_and_keeps_the_roll() {
        let mut app = App::new();
        app.add_systems(Update, pose_wheel_parts);
        let wheel = app.world_mut().spawn((axle(1.0, 0.05), RIG)).id();
        let part = app
            .world_mut()
            .spawn((
                WheelPart::new(WheelPartMotion::Hub),
                Transform::from_xyz(0.0, 0.0, 0.1),
                ChildOf(wheel),
            ))
            .id();
        let pose = |app: &App| *app.world().get::<Transform>(part).unwrap();
        app.update();
        let first = pose(&app);
        app.update();
        assert_eq!(pose(&app), first, "an unchanged wheel keeps its pose");

        app.world_mut()
            .get_mut::<Transform>(part)
            .unwrap()
            .translation = Vec3::new(0.0, 0.0, 0.2);
        app.update();
        let edited = pose(&app);
        assert!(
            edited
                .translation
                .abs_diff_eq(Vec3::new(0.0, 0.05, 0.2), 1e-6)
        );
        assert!(edited.rotation.abs_diff_eq(first.rotation, 1e-6));
    }
}
