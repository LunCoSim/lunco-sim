//! Camera poses a window has received and does not show yet.
//!
//! A split window shows each pose with the tick it was set in, some ticks after
//! it arrived. A script that cuts to another camera places that camera and
//! selects it together. The selection must wait for the pose, or the picture
//! flashes the camera's old place.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;

/// Ticks of the poses on their way, per camera. Empty in a World that shows its
/// own simulation.
#[derive(Resource, Default, Debug)]
pub struct ArrivingCameraPoses(HashMap<Entity, Arrival>);

#[derive(Clone, Copy, Debug)]
struct Arrival {
    received: u64,
    /// The last tick whose pose is shown.
    shown: Option<u64>,
}

impl ArrivingCameraPoses {
    pub fn receive(&mut self, camera: Entity, tick: u64) {
        self.0
            .entry(camera)
            .and_modify(|arrival| arrival.received = tick)
            .or_insert(Arrival {
                received: tick,
                shown: None,
            });
    }

    pub fn show(&mut self, camera: Entity, tick: u64) {
        if let Some(arrival) = self.0.get_mut(&camera) {
            arrival.shown = Some(tick);
        }
    }

    /// Tick of the camera's newest pose, if that is not shown yet.
    pub fn awaited(&self, camera: Entity) -> Option<u64> {
        let arrival = self.0.get(&camera)?;
        (arrival.shown < Some(arrival.received)).then_some(arrival.received)
    }

    /// Whether the camera shows its pose of `tick` or a later one.
    pub fn shows(&self, camera: Entity, tick: u64) -> bool {
        self.0
            .get(&camera)
            .is_none_or(|arrival| arrival.shown >= Some(tick))
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_is_awaited_until_its_newest_pose_is_shown() {
        let camera = Entity::from_raw_u32(3).unwrap();
        let mut poses = ArrivingCameraPoses::default();
        assert_eq!(poses.awaited(camera), None, "nothing is on its way");
        poses.receive(camera, 7);
        poses.receive(camera, 8);
        assert_eq!(poses.awaited(camera), Some(8));
        poses.show(camera, 7);
        assert!(!poses.shows(camera, 8));
        // Later poses do not prolong the wait for this one.
        poses.receive(camera, 9);
        poses.show(camera, 8);
        assert!(poses.shows(camera, 8));
        poses.show(camera, 9);
        assert_eq!(poses.awaited(camera), None);
    }
}
