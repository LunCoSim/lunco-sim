//! Completed-tick simulation snapshot.
//!
//! The simulation publishes one immutable [`SimSnapshot`] after each integrated
//! fixed cycle, in `FixedLast` after [`lunco_time::FixedCycleVerificationSet`].
//! Presentation reads simulation state from [`SimSnapshots`] instead of
//! querying Avian components. Body, solved joint-reaction and raycast-wheel
//! axle rows carry canonical f64 state keyed by
//! [`GlobalEntityId`]; raw `Entity` values never appear in a snapshot, so the
//! same contract serves a window World on another thread.
//!
//! [`SimSnapshots`] keeps the previous and latest snapshot. When no reader
//! still holds the previous `Arc`, publication reuses its row allocation.
//! [`SnapshotCost`] records the measured publication cost per tick.

use avian3d::dynamics::integrator::VelocityIntegrationData;
use avian3d::prelude::{
    AngularVelocity, ComputedMass, JointForces, LinearVelocity, PhysicsTime, Position, RigidBody,
    Rotation,
};
use bevy::math::{DQuat, DVec3};
use bevy::platform::time::Instant;
use bevy::prelude::*;
use lunco_core::GlobalEntityId;
use std::sync::Arc;
use std::time::Duration;

/// Canonical state of one rigid body at the end of a tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodySample {
    /// Stable identity shared by every World that projects the body.
    pub id: GlobalEntityId,
    /// Position in the active physics frame, metres.
    pub position: DVec3,
    /// Orientation in the active physics frame, widened from Avian's solver
    /// quaternion.
    pub rotation: DQuat,
    /// Linear velocity in the active physics frame, metres per second, widened
    /// from Avian's solver vector.
    pub linear_velocity: DVec3,
    /// Angular velocity in the active physics frame, radians per second.
    pub angular_velocity: DVec3,
    /// Computed mass, kilograms. Zero for bodies without a computed mass.
    pub mass: f64,
    /// Velocity change integrated from applied forces during the tick, m/s.
    /// Zero for bodies without integration data.
    pub linear_increment: DVec3,
}

/// Solved reaction of one joint at the end of a tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointSample {
    /// Stable identity of the joint.
    pub id: GlobalEntityId,
    /// Solved reaction force, newtons, widened from Avian's solver vector.
    pub force: DVec3,
    /// Solved reaction torque, newton-metres, widened from Avian's solver vector.
    pub torque: DVec3,
}

/// Axle state of one raycast wheel at the end of a tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelSample {
    /// Stable identity of the wheel.
    pub id: GlobalEntityId,
    /// Roll, steering and suspension travel of the wheel's axle.
    pub axle: crate::PhysicsWheelAxle,
}

/// Identity of the active physics frame, which another World resolves to its
/// own frame entity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SnapshotFrame {
    /// No frame is active.
    #[default]
    None,
    /// The persistent world shell's `WorldGrid`.
    WorldGrid,
    /// A frame entity with a stable identity.
    Identified(GlobalEntityId),
    /// A frame entity without a stable identity; another World cannot
    /// resolve it.
    Unidentified,
}

/// The active physics frame as another World can name it, readable before any
/// tick has been integrated.
#[derive(bevy::ecs::system::SystemParam)]
pub struct ActiveSnapshotFrame<'w, 's> {
    active: Option<Res<'w, lunco_spatial::ActivePhysicsFrame>>,
    frames: Query<
        'w,
        's,
        (
            Has<lunco_spatial::WorldGrid>,
            Option<&'static GlobalEntityId>,
        ),
    >,
}

impl ActiveSnapshotFrame<'_, '_> {
    /// Identity of the frame that is active now.
    pub fn identity(&self) -> SnapshotFrame {
        self.active.as_ref().map_or(SnapshotFrame::None, |frame| {
            match self.frames.get(frame.0) {
                Ok((true, _)) => SnapshotFrame::WorldGrid,
                Ok((false, Some(id))) => SnapshotFrame::Identified(*id),
                _ => SnapshotFrame::Unidentified,
            }
        })
    }
}

/// Immutable state published after one integrated fixed cycle.
#[derive(Clone, Debug, Default)]
pub struct SimSnapshot {
    /// The completed simulation tick.
    pub tick: u64,
    /// Scene generation that owns the published bodies: the active scene
    /// transaction, or the latest committed scene outside a transition.
    /// `None` before any scene has been admitted.
    pub scene_generation: Option<u64>,
    /// The active physics frame the body rows are expressed in.
    pub physics_frame: SnapshotFrame,
    /// Elapsed physics time at the end of the tick, seconds.
    pub physics_secs: f64,
    /// Fixed timestep the tick was stepped at, seconds.
    pub step_secs: f64,
    /// Whether the physics clock is paused.
    pub physics_paused: bool,
    /// Active physics hold reasons, in their stable order.
    pub holds: Vec<&'static str>,
    /// Whether a runtime fault is active.
    pub faulted: bool,
    /// Rigid bodies with a stable identity, sorted by id.
    bodies: Vec<BodySample>,
    /// Joints with a stable identity and solved reactions, sorted by id.
    joints: Vec<JointSample>,
    /// Raycast wheels with a stable identity, sorted by id.
    wheels: Vec<WheelSample>,
}

impl SimSnapshot {
    /// Every raycast wheel row, sorted by id.
    pub fn wheels(&self) -> &[WheelSample] {
        &self.wheels
    }

    /// The row for one raycast wheel, if it was published in this tick.
    pub fn wheel(&self, id: GlobalEntityId) -> Option<&WheelSample> {
        self.wheels
            .binary_search_by_key(&id.get(), |wheel| wheel.id.get())
            .ok()
            .map(|index| &self.wheels[index])
    }

    /// Every body row, sorted by id.
    pub fn bodies(&self) -> &[BodySample] {
        &self.bodies
    }

    /// Every joint row, sorted by id.
    pub fn joints(&self) -> &[JointSample] {
        &self.joints
    }

    /// The solved reaction of one joint, if it was published in this tick.
    pub fn joint(&self, id: GlobalEntityId) -> Option<&JointSample> {
        self.joints
            .binary_search_by_key(&id.get(), |joint| joint.id.get())
            .ok()
            .map(|index| &self.joints[index])
    }

    /// The row for one body, if it was published in this tick.
    pub fn body(&self, id: GlobalEntityId) -> Option<&BodySample> {
        self.bodies
            .binary_search_by_key(&id.get(), |body| body.id.get())
            .ok()
            .map(|index| &self.bodies[index])
    }
}

/// Measured publication cost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SnapshotCost {
    /// Cost of the latest publication.
    pub last: Duration,
    /// Largest publication cost since the resource was created.
    pub max: Duration,
    /// Sum of every publication cost.
    pub total: Duration,
    /// Number of publications.
    pub count: u64,
    /// Body rows in the latest publication.
    pub bodies: usize,
}

impl SnapshotCost {
    /// Mean publication cost, or zero before the first publication.
    pub fn mean(&self) -> Duration {
        if self.count == 0 {
            Duration::ZERO
        } else {
            self.total / u32::try_from(self.count).unwrap_or(u32::MAX)
        }
    }

    fn record(&mut self, cost: Duration, bodies: usize) {
        self.last = cost;
        self.max = self.max.max(cost);
        self.total += cost;
        self.count += 1;
        self.bodies = bodies;
    }
}

/// The latest two published snapshots and their measured cost.
#[derive(Resource, Default)]
pub struct SimSnapshots {
    previous: Option<Arc<SimSnapshot>>,
    latest: Option<Arc<SimSnapshot>>,
    cost: SnapshotCost,
}

impl SimSnapshots {
    /// The latest completed tick, if any tick has completed.
    pub fn latest(&self) -> Option<&Arc<SimSnapshot>> {
        self.latest.as_ref()
    }

    /// The tick completed before [`Self::latest`].
    pub fn previous(&self) -> Option<&Arc<SimSnapshot>> {
        self.previous.as_ref()
    }

    /// The latest solved reaction of one joint.
    pub fn joint(&self, id: GlobalEntityId) -> Option<&JointSample> {
        self.latest.as_ref()?.joint(id)
    }

    /// The latest row for one body.
    pub fn body(&self, id: GlobalEntityId) -> Option<&BodySample> {
        self.latest.as_ref()?.body(id)
    }

    /// Measured publication cost.
    pub fn cost(&self) -> SnapshotCost {
        self.cost
    }

    /// Record a snapshot published by another World, in publication order.
    /// A presentation World's replica receives the simulation's snapshots
    /// here; it measures no publication cost.
    pub fn receive(&mut self, snapshot: Arc<SimSnapshot>) {
        self.previous = self.latest.replace(snapshot);
    }

    /// Drop the received snapshots, when the followed scene changes.
    pub fn clear(&mut self) {
        self.previous = None;
        self.latest = None;
    }

    fn publish(&mut self, snapshot: SimSnapshot, cost: Duration) {
        let bodies = snapshot.bodies.len();
        self.previous = self.latest.replace(Arc::new(snapshot));
        self.cost.record(cost, bodies);
    }

    /// Take the retiring snapshot's row allocation when no reader holds it.
    fn reusable_rows(&mut self) -> (Vec<BodySample>, Vec<JointSample>, Vec<WheelSample>) {
        let retiring = if self.latest.is_some() {
            self.previous.take()
        } else {
            None
        };
        retiring
            .and_then(|snapshot| Arc::try_unwrap(snapshot).ok())
            .map(|snapshot| {
                let (mut bodies, mut joints, mut wheels) =
                    (snapshot.bodies, snapshot.joints, snapshot.wheels);
                bodies.clear();
                joints.clear();
                wheels.clear();
                (bodies, joints, wheels)
            })
            .unwrap_or_default()
    }
}

/// Ordering anchor: readers of the current tick's snapshot run after this set.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimSnapshotSet;

type BodyRow<'a> = (
    &'a GlobalEntityId,
    &'a Position,
    &'a Rotation,
    Option<&'a LinearVelocity>,
    Option<&'a AngularVelocity>,
    Option<&'a ComputedMass>,
    Option<&'a VelocityIntegrationData>,
);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<SimSnapshots>().add_systems(
        FixedLast,
        publish_sim_snapshot
            .in_set(SimSnapshotSet)
            .after(lunco_time::FixedCycleVerificationSet)
            .run_if(lunco_time::fixed_cycle_integrated),
    );
}

fn publish_sim_snapshot(
    tick: Option<Res<lunco_core_runtime::SimTick>>,
    scenes: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    frame: ActiveSnapshotFrame,
    physics: Res<Time<avian3d::prelude::Physics>>,
    fixed: Res<Time<Fixed>>,
    holds: Res<crate::PhysicsHolds>,
    faults: Res<lunco_core::RuntimeFaults>,
    bodies: Query<BodyRow, With<RigidBody>>,
    joints: Query<(&GlobalEntityId, &JointForces)>,
    wheels: Query<(&GlobalEntityId, &crate::PhysicsWheelAxle)>,
    mut snapshots: ResMut<SimSnapshots>,
) {
    let _span = bevy::log::info_span!("publish_sim_snapshot").entered();
    let started = Instant::now();
    let (mut rows, mut joint_rows, mut wheel_rows) = snapshots.reusable_rows();
    rows.extend(bodies.iter().map(
        |(id, position, rotation, linear, angular, mass, integration)| BodySample {
            id: *id,
            position: position.0,
            rotation: rotation.0.as_dquat(),
            linear_velocity: linear.map_or(DVec3::ZERO, |velocity| velocity.0.as_dvec3()),
            angular_velocity: angular.map_or(DVec3::ZERO, |velocity| velocity.0.as_dvec3()),
            mass: mass.map_or(0.0, |mass| f64::from(mass.value())),
            linear_increment:
                integration.map_or(DVec3::ZERO, |data| data.linear_increment.as_dvec3()),
        },
    ));
    rows.sort_unstable_by_key(|body| body.id.get());
    joint_rows.extend(joints.iter().map(|(id, forces)| JointSample {
        id: *id,
        force: forces.force().as_dvec3(),
        torque: forces.torque().as_dvec3(),
    }));
    joint_rows.sort_unstable_by_key(|joint| joint.id.get());
    wheel_rows.extend(wheels.iter().map(|(id, axle)| WheelSample {
        id: *id,
        axle: *axle,
    }));
    wheel_rows.sort_unstable_by_key(|wheel| wheel.id.get());
    let snapshot = SimSnapshot {
        tick: tick.map_or(0, |tick| tick.0),
        scene_generation: scenes.and_then(|scenes| scenes.lifecycle_generation()),
        physics_frame: frame.identity(),
        physics_secs: physics.elapsed_secs_f64(),
        step_secs: fixed.timestep().as_secs_f64(),
        physics_paused: physics.is_paused(),
        holds: holds.reasons().collect(),
        faulted: faults.active(),
        bodies: rows,
        joints: joint_rows,
        wheels: wheel_rows,
    };
    snapshots.publish(snapshot, started.elapsed());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: u64, x: f64) -> BodySample {
        BodySample {
            id: GlobalEntityId::from_raw(id),
            position: DVec3::new(x, 0.0, 0.0),
            rotation: DQuat::IDENTITY,
            linear_velocity: DVec3::ZERO,
            angular_velocity: DVec3::ZERO,
            mass: 1.0,
            linear_increment: DVec3::ZERO,
        }
    }

    #[test]
    fn publication_keeps_two_ticks_and_reuses_unheld_rows() {
        let mut snapshots = SimSnapshots::default();
        for tick in 1..=3 {
            let (mut rows, _, _) = snapshots.reusable_rows();
            rows.extend([sample(9, tick as f64), sample(4, -(tick as f64))]);
            rows.sort_unstable_by_key(|body| body.id.get());
            snapshots.publish(
                SimSnapshot {
                    tick,
                    bodies: rows,
                    ..default()
                },
                Duration::from_micros(tick),
            );
        }
        assert_eq!(snapshots.previous().unwrap().tick, 2);
        let latest = snapshots.latest().unwrap();
        assert_eq!(latest.tick, 3);
        assert_eq!(
            latest.body(GlobalEntityId::from_raw(9)).unwrap().position.x,
            3.0
        );
        assert_eq!(
            latest.body(GlobalEntityId::from_raw(4)).unwrap().position.x,
            -3.0
        );
        assert!(latest.body(GlobalEntityId::from_raw(5)).is_none());
        let cost = snapshots.cost();
        assert_eq!(cost.count, 3);
        assert_eq!(cost.max, Duration::from_micros(3));
        assert_eq!(cost.bodies, 2);

        // A reader holding the previous tick keeps it alive; publication
        // allocates fresh rows instead of mutating the held snapshot.
        let held = Arc::clone(snapshots.previous().unwrap());
        assert_eq!(snapshots.reusable_rows().0.capacity(), 0);
        assert_eq!(held.tick, 2);
        assert_eq!(held.bodies().len(), 2);

        snapshots.publish(
            SimSnapshot {
                tick: 4,
                ..default()
            },
            Duration::ZERO,
        );
        assert!(snapshots.reusable_rows().0.capacity() >= 2);
    }
}
