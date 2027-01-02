//! The shadow maps of the renderer: a limit that several owners need, and what was
//! done in the most recent frame.

use std::sync::{Arc, Mutex, PoisonError};

use bevy::prelude::{Component, Resource};

/// The most layers of the Sun's shadow texture that the maps of spot lights share.
/// Each map is as large as the views need and at most one layer.
pub const SPOT_SHADOW_LAYERS: u32 = 8;

/// How far a vertex of this ground can move at most while the camera moves by a metre,
/// because its tiles change their shape with the distance. The owner of the tiles sets
/// it. Shadow maps with such ground stay only while that shift can't be seen.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct LodMorphSlope(pub f32);

/// What the renderer did with the shadow maps in one frame, and in all frames so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShadowMapCounts {
    /// Maps that were drawn.
    pub drawn: u32,
    /// Maps that were kept, because their light and casters did not change.
    pub kept: u32,
    /// Those of the drawn maps that began with a copy of the casters at rest.
    pub drawn_on_copy: u32,
    /// The side of the map of each spot light in texels, the largest first.
    pub spot_sizes: Vec<u32>,
    /// Maps that were drawn in all frames so far. The difference between two reads
    /// covers every frame between them.
    pub drawn_in_total: u64,
    /// Those of them that began with a copy of the casters at rest.
    pub drawn_on_copy_in_total: u64,
}

/// The shadow maps of the most recent frame that was rendered.
///
/// The renderer runs in its own world and on its own thread, so both worlds hold a
/// clone of this.
#[derive(Resource, Clone, Default)]
pub struct ShadowMapWork(Arc<Mutex<ShadowMapCounts>>);

impl ShadowMapWork {
    /// Replace the counts of the frame, and add them to the totals. Only the renderer
    /// calls this.
    pub fn publish(&self, frame: ShadowMapCounts) {
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *counts = ShadowMapCounts {
            drawn_in_total: counts.drawn_in_total + u64::from(frame.drawn),
            drawn_on_copy_in_total: counts.drawn_on_copy_in_total + u64::from(frame.drawn_on_copy),
            ..frame
        };
    }

    pub fn counts(&self) -> ShadowMapCounts {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::{ShadowMapCounts, ShadowMapWork};

    #[test]
    fn both_worlds_see_the_same_counts() {
        let work = ShadowMapWork::default();
        let reader = work.clone();
        let counts = ShadowMapCounts {
            drawn: 3,
            kept: 4,
            drawn_on_copy: 1,
            spot_sizes: vec![1024, 512],
            ..Default::default()
        };
        work.publish(counts.clone());
        work.publish(counts.clone());
        assert_eq!(
            reader.counts(),
            ShadowMapCounts {
                drawn_in_total: 6,
                drawn_on_copy_in_total: 2,
                ..counts
            }
        );
    }
}
