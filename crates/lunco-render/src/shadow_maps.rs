//! The shadow maps of the renderer: a limit that several owners need, and what was
//! done in the most recent frame.

use std::sync::{Arc, Mutex, PoisonError};

use bevy::prelude::Resource;

/// The most layers of the Sun's shadow texture that the maps of spot lights share.
/// Each map is as large as the views need and at most one layer.
pub const SPOT_SHADOW_LAYERS: u32 = 8;

/// What the renderer did with the shadow maps in one frame.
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
}

/// The shadow maps of the most recent frame that was rendered.
///
/// The renderer runs in its own world and on its own thread, so both worlds hold a
/// clone of this.
#[derive(Resource, Clone, Default)]
pub struct ShadowMapWork(Arc<Mutex<ShadowMapCounts>>);

impl ShadowMapWork {
    /// Replace the counts. Only the renderer calls this.
    pub fn publish(&self, counts: ShadowMapCounts) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = counts;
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
        };
        work.publish(counts.clone());
        assert_eq!(reader.counts(), counts);
    }
}
