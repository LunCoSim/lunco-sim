//! Live poses the physics snapshot does not carry.
//!
//! A command or a script may turn or move an entity that is no rigid body: a
//! gimbal, a person, a spacecraft on a computed orbit. The simulation sends
//! such a pose with the tick it was written in. The window shows it when it
//! presents that tick, and eases it over the tick at the phase of
//! [`SimulationPresentationTime`]. The clock tree resolves from the same
//! sample at the start of the frame and places the orbits with it, so the
//! easing runs beside it: a sample later, a spacecraft would swing against its
//! own orbit.
//! A pose shown on arrival would run ahead of the presented tick by however
//! many ticks are waiting, and swing against everything around it.
//!
//! `bevy_transform_interpolation` cannot ease these poses: it drops the easing
//! of an entity whose `Transform` something else writes, and the orbit places
//! its spacecraft every frame.

use std::collections::VecDeque;

use bevy::prelude::*;
use big_space::prelude::CellCoord;
use lunco_api::registry::ApiEntityRegistry;
use lunco_core::GlobalEntityId;
use lunco_core_runtime::SimTick;
use lunco_time::{DomainResolveSet, SimulationPresentationTime};

use super::{MirrorSystems, MirroredBody, presents_completed_tick, take_newest_snapshot};

/// The parts of an entity's parent-relative pose that were set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LivePose {
    /// The entity, in the World that set the pose.
    pub target: Entity,
    /// New position with its grid cell, for an entity that is on a grid.
    pub position: Option<(Vec3, Option<CellCoord>)>,
    pub rotation: Option<Quat>,
}

struct WaitingPose {
    tick: u64,
    target: GlobalEntityId,
    pose: LivePose,
}

/// Poses of ticks the window does not present yet, in the order they were set.
#[derive(Resource, Default)]
struct WaitingPoses(VecDeque<WaitingPose>);

/// A live pose between the previous presented tick and the current one.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
struct EasedPose {
    position: Option<(Vec3, Vec3)>,
    rotation: Option<(Quat, Quat)>,
}

impl EasedPose {
    fn settled(self) -> Self {
        Self {
            position: self.position.map(|(_, end)| (end, end)),
            rotation: self.rotation.map(|(_, end)| (end, end)),
        }
    }
}

/// Send the live pose of every `E` to the window; see the module's text.
pub fn forward_live_pose_to_presentation<E: Event>(app: &mut App, pose: fn(&E) -> LivePose) {
    app.add_observer(
        move |event: On<E>,
              ids: Query<&GlobalEntityId>,
              tick: Res<SimTick>,
              time: Res<Time<Virtual>>,
              mut feed: ResMut<super::PresentationFeed>| {
            let pose = pose(event.event());
            let Ok(&target) = ids.get(pose.target) else {
                warn!(
                    "Live pose target {:?} has no stable identity; the window cannot show it",
                    pose.target
                );
                return;
            };
            let waiting = WaitingPose {
                tick: tick.0,
                target,
                pose,
            };
            // A paused simulation completes no further tick to wait for.
            let at_once = time.is_paused();
            feed.events
                .push(super::FeedApply(Box::new(move |world: &mut World| {
                    let mut poses = world.resource_mut::<WaitingPoses>();
                    poses.0.push_back(waiting);
                    if at_once {
                        let due = std::mem::take(&mut poses.0);
                        for waiting in due {
                            show(world, waiting, false);
                        }
                    }
                })));
        },
    );
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<WaitingPoses>()
        .add_systems(
            lunco_core::SceneTeardown,
            |mut poses: ResMut<WaitingPoses>| poses.0.clear(),
        )
        .add_systems(FixedFirst, settle_poses)
        .add_systems(
            FixedUpdate,
            show_presented_ticks
                .after(MirrorSystems::Take)
                .before(MirrorSystems::Pose),
        )
        .add_systems(
            PreUpdate,
            show_presented_ticks
                .after(take_newest_snapshot)
                .run_if(presents_completed_tick),
        )
        .add_systems(
            PreUpdate,
            ease_poses
                .in_set(DomainResolveSet)
                .before(show_presented_ticks),
        );
}

/// A new step starts where the last one ended.
fn settle_poses(mut poses: Query<&mut EasedPose>) {
    for mut pose in &mut poses {
        let settled = pose.settled();
        pose.set_if_neq(settled);
    }
}

fn show_presented_ticks(world: &mut World) {
    let presented = world.resource::<SimTick>().0;
    loop {
        let mut poses = world.resource_mut::<WaitingPoses>();
        if poses
            .0
            .front()
            .is_none_or(|waiting| waiting.tick > presented)
        {
            return;
        }
        if let Some(waiting) = poses.0.pop_front() {
            show(world, waiting, true);
        }
    }
}

fn show(world: &mut World, WaitingPose { target, pose, .. }: WaitingPose, ease: bool) {
    let entity = world.resource::<ApiEntityRegistry>().resolve(&target);
    let Some(mut entity) = entity.and_then(|entity| world.get_entity_mut(entity).ok()) else {
        warn!("Live pose target {target:?} is not presented");
        return;
    };
    // The snapshot poses and eases a rigid body.
    let ease = ease && !entity.contains::<MirroredBody>();
    let mut eased = entity.get::<EasedPose>().copied().unwrap_or_default();
    let shown = entity.get::<Transform>().copied().unwrap_or_default();
    // An eased pose is written with the next drawn moment.
    let mut next = shown;
    if let Some((position, cell)) = pose.position {
        if !ease || entity.get::<CellCoord>() != cell.as_ref() {
            next.translation = position;
        }
        // Positions in two cells have no line between them in either.
        let start = (ease && entity.get::<CellCoord>() == cell.as_ref())
            .then(|| eased.position.map_or(shown.translation, |(start, _)| start));
        eased.position = Some((start.unwrap_or(position), position));
        match cell {
            Some(cell) => {
                entity.insert(cell);
            }
            None => {
                entity.remove::<CellCoord>();
            }
        }
    }
    if let Some(rotation) = pose.rotation {
        if !ease {
            next.rotation = rotation;
        }
        let start = ease.then(|| eased.rotation.map_or(shown.rotation, |(start, _)| start));
        eased.rotation = Some((start.unwrap_or(rotation), rotation));
    }
    entity.insert(next);
    if ease {
        entity.insert(eased);
    } else {
        entity.remove::<EasedPose>();
    }
}

fn ease_poses(
    presentation: Res<SimulationPresentationTime>,
    mut poses: Query<(Ref<EasedPose>, &mut Transform)>,
) {
    let phase = presentation.interpolation.clamp(0.0, 1.0) as f32;
    for (pose, mut transform) in &mut poses {
        // Once at rest the entity belongs to whoever moves it next.
        if *pose == pose.settled() && !pose.is_changed() {
            continue;
        }
        let mut next = *transform;
        if let Some((start, end)) = pose.position {
            next.translation = start.lerp(end, phase);
        }
        if let Some((start, end)) = pose.rotation {
            next.rotation = start.slerp(end, phase);
        }
        transform.set_if_neq(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spacecraft that turns a constant angle per tick, on an orbit that
    /// writes its position every frame, is drawn on the angle of the drawn
    /// time at every frame rate and with ticks waiting: the time the clock
    /// tree placed that orbit with.
    #[test]
    fn a_turning_spacecraft_follows_the_drawn_time() {
        const TURN: f32 = 0.02;
        let mut app = App::new();
        app.init_resource::<SimTick>()
            .init_resource::<SimulationPresentationTime>()
            .init_resource::<ApiEntityRegistry>()
            .init_resource::<WaitingPoses>();
        let id = GlobalEntityId::from_raw(7);
        let craft = app.world_mut().spawn((Transform::default(), id)).id();
        app.world_mut()
            .resource_mut::<ApiEntityRegistry>()
            .assign(craft, id);
        for tick in 1..=40u64 {
            app.world_mut()
                .resource_mut::<WaitingPoses>()
                .0
                .push_back(WaitingPose {
                    tick,
                    target: id,
                    pose: LivePose {
                        target: craft,
                        position: None,
                        rotation: Some(Quat::from_rotation_x(TURN * tick as f32)),
                    },
                });
        }
        let settle = app.world_mut().register_system(settle_poses);
        let ease = app.world_mut().register_system(ease_poses);
        for frame in 0..100u32 {
            let world = app.world_mut();
            // The frame begins at the moment the last one arrived at.
            world.run_system(ease).unwrap();
            let mut transform = world.get_mut::<Transform>(craft).unwrap();
            // The orbit places the spacecraft.
            transform.translation.x = frame as f32;
            if frame > 0 {
                let drawn = 1.0 + f64::from(frame - 1) * 0.37;
                let expected = Quat::from_rotation_x(TURN * drawn as f32);
                assert!(
                    transform.rotation.angle_between(expected) < 1.0e-3,
                    "frame {frame} at tick {drawn}: {:?} is not {expected:?}",
                    transform.rotation
                );
            }
            let drawn = 1.0 + f64::from(frame) * 0.37;
            while world.resource::<SimTick>().0 < drawn.ceil() as u64 {
                world.run_system(settle).unwrap();
                world.resource_mut::<SimTick>().0 += 1;
                show_presented_ticks(world);
            }
            let tick = world.resource::<SimTick>().0;
            world
                .resource_mut::<SimulationPresentationTime>()
                .interpolation = drawn - (tick - 1) as f64;
        }
        assert!(
            !app.world().resource::<WaitingPoses>().0.is_empty(),
            "later ticks still wait"
        );
    }
}
