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
//! A drawn position is a grid cell and an offset in it, and the two are one
//! value: changing the cell alone must not move the picture. A pose in another
//! cell therefore first takes the shown pose into that cell and eases there,
//! and every eased frame writes the cell with the offset, because `big_space`
//! may file a long offset under another cell in between. A fast spacecraft
//! crosses a cell on every tick; without this it is never eased.
//!
//! `bevy_transform_interpolation` cannot ease these poses: it drops the easing
//! of an entity whose `Transform` something else writes, and the orbit places
//! its spacecraft every frame.

use std::collections::VecDeque;

use bevy::prelude::*;
use big_space::prelude::{CellCoord, Grid};
use lunco_api::registry::ApiEntityRegistry;
use lunco_core::GlobalEntityId;
use lunco_core_runtime::SimTick;
use lunco_spatial::coords::grid_local_in_cell;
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

/// A position between two ticks. Both ends are offsets in `cell`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct EasedPosition {
    start: Vec3,
    end: Vec3,
    cell: Option<CellCoord>,
}

/// A live pose between the previous presented tick and the current one.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
struct EasedPose {
    position: Option<EasedPosition>,
    rotation: Option<(Quat, Quat)>,
}

impl EasedPose {
    fn settled(self) -> Self {
        Self {
            position: self.position.map(|position| EasedPosition {
                start: position.end,
                ..position
            }),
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
    if let Some((end, cell)) = pose.position {
        // Where the shown and the start offsets are, seen from the new cell.
        let shown_cell = entity.get::<CellCoord>().copied();
        let grid = entity
            .get::<ChildOf>()
            .and_then(|parent| entity.world().get::<Grid>(parent.parent()));
        let here = |offset: Vec3, from: Option<CellCoord>| match (from, cell) {
            (from, to) if from == to => Some(offset),
            (Some(from), Some(to)) => {
                grid.map(|grid| grid_local_in_cell(grid, &from, offset, &to).as_vec3())
            }
            _ => None,
        };
        let shown_here = here(shown.translation, shown_cell);
        let start = match eased.position {
            Some(position) => here(position.start, position.cell),
            None => shown_here,
        };
        // A place without a common grid, or too far for an offset, has no
        // line to ease along.
        let (start, now) = match (ease, start, shown_here) {
            (true, Some(start), Some(now)) if start.is_finite() && now.is_finite() => (start, now),
            _ => (end, end),
        };
        next.translation = now;
        eased.position = Some(EasedPosition { start, end, cell });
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
    mut poses: Query<(Ref<EasedPose>, &mut Transform, Option<&mut CellCoord>)>,
) {
    let phase = presentation.interpolation.clamp(0.0, 1.0) as f32;
    for (pose, mut transform, shown_cell) in &mut poses {
        // Once at rest the entity belongs to whoever moves it next.
        if *pose == pose.settled() && !pose.is_changed() {
            continue;
        }
        let mut next = *transform;
        if let Some(EasedPosition { start, end, cell }) = pose.position {
            // Exact at both ends, also for a start many cells away.
            next.translation = start * (1.0 - phase) + end * phase;
            if let (Some(mut shown_cell), Some(cell)) = (shown_cell, cell) {
                shown_cell.set_if_neq(cell);
            }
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

    use bevy::math::DVec3;

    const EDGE: f32 = 2000.0;

    /// Fly objects along +X, `step` metres a tick, and return for each drawn
    /// frame the drawn time in ticks and every object's distance from the origin.
    /// `refile` stands for `big_space`, which may move a long offset to the
    /// cell it reaches into.
    fn fly(starts: &[f64], step: f64, refile: bool) -> Vec<(f64, Vec<f64>)> {
        let mut app = App::new();
        app.init_resource::<SimTick>()
            .init_resource::<SimulationPresentationTime>()
            .init_resource::<ApiEntityRegistry>()
            .init_resource::<WaitingPoses>();
        let grid = Grid::new(EDGE, 100.0);
        let root = app.world_mut().spawn(grid.clone()).id();
        let place = |x: f64| grid.translation_to_grid(DVec3::X * x);
        let crafts: Vec<Entity> = starts
            .iter()
            .enumerate()
            .map(|(index, &start)| {
                let id = GlobalEntityId::from_raw(7 + index as u64);
                let (cell, offset) = place(start);
                let craft = app
                    .world_mut()
                    .spawn((Transform::from_translation(offset), cell, id, ChildOf(root)))
                    .id();
                app.world_mut()
                    .resource_mut::<ApiEntityRegistry>()
                    .assign(craft, id);
                craft
            })
            .collect();
        for tick in 1..=40u64 {
            for (index, &start) in starts.iter().enumerate() {
                let (cell, offset) = place(start + step * tick as f64);
                app.world_mut()
                    .resource_mut::<WaitingPoses>()
                    .0
                    .push_back(WaitingPose {
                        tick,
                        target: GlobalEntityId::from_raw(7 + index as u64),
                        pose: LivePose {
                            target: crafts[index],
                            position: Some((offset, Some(cell))),
                            rotation: None,
                        },
                    });
            }
        }
        let settle = app.world_mut().register_system(settle_poses);
        let ease = app.world_mut().register_system(ease_poses);
        let mut drawn = Vec::new();
        for frame in 0..100u32 {
            let world = app.world_mut();
            world.run_system(ease).unwrap();
            let read = |world: &World| -> Vec<f64> {
                crafts
                    .iter()
                    .map(|&craft| {
                        let cell = world.get::<CellCoord>(craft).unwrap();
                        let offset = world.get::<Transform>(craft).unwrap().translation;
                        cell.x as f64 * f64::from(EDGE) + f64::from(offset.x)
                    })
                    .collect()
            };
            let places = read(world);
            if frame > 0 {
                drawn.push((1.0 + f64::from(frame - 1) * 0.37, places.clone()));
            }
            if refile {
                for (&craft, &x) in crafts.iter().zip(&places) {
                    let (cell, offset) = place(x);
                    world.entity_mut(craft).insert(cell);
                    world.get_mut::<Transform>(craft).unwrap().translation = offset;
                }
            }
            let before = read(world);
            let now = 1.0 + f64::from(frame) * 0.37;
            while world.resource::<SimTick>().0 < now.ceil() as u64 {
                world.run_system(settle).unwrap();
                world.resource_mut::<SimTick>().0 += 1;
                show_presented_ticks(world);
            }
            // Taking a tick changes the cell, never the picture.
            for (after, before) in read(world).iter().zip(&before) {
                assert!((after - before).abs() < 0.02, "{before} became {after}");
            }
            let tick = world.resource::<SimTick>().0;
            world
                .resource_mut::<SimulationPresentationTime>()
                .interpolation = now - (tick - 1) as f64;
        }
        drawn
    }

    /// Slower than a cell a tick, faster, and many cells a tick, far from the origin.
    #[test]
    fn a_position_is_eased_across_cells() {
        for step in [16.7, 53.0, 2_340.0, 150_000.0] {
            for refile in [false, true] {
                for (time, places) in fly(&[5.0e6], step, refile) {
                    let expected = 5.0e6 + step * time;
                    assert!(
                        (places[0] - expected).abs() < 0.05,
                        "{step} m a tick, at tick {time}: {} is not {expected}",
                        places[0]
                    );
                }
            }
        }
    }

    /// Two stages that fly together cross a border on different ticks and stay together.
    #[test]
    fn objects_that_fly_together_stay_together() {
        for (time, places) in fly(&[900.0, 967.3], 53.0, false) {
            let apart = places[1] - places[0];
            assert!(
                (apart - 67.3).abs() < 1.0e-2,
                "{apart} m apart at tick {time}"
            );
        }
    }
}
