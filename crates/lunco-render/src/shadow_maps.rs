//! How many shadow maps the renderer drew in its most recent frame.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use bevy::prelude::Resource;

/// Shadow maps drawn and kept in the most recent frame that was rendered.
///
/// The renderer keeps a map whose light and casters did not change. It runs in
/// its own world and on its own thread, so both worlds hold a clone of this.
#[derive(Resource, Clone, Default)]
pub struct ShadowMapWork(Arc<AtomicU64>);

impl ShadowMapWork {
    /// Replace the counts. Only the renderer calls this.
    pub fn publish(&self, drawn: u32, kept: u32) {
        self.0
            .store(u64::from(drawn) << 32 | u64::from(kept), Ordering::Release);
    }

    /// The maps that were drawn, and the maps that were kept.
    pub fn counts(&self) -> (u32, u32) {
        let counts = self.0.load(Ordering::Acquire);
        ((counts >> 32) as u32, counts as u32)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn both_worlds_see_one_pair_of_counts() {
        let work = super::ShadowMapWork::default();
        let reader = work.clone();
        work.publish(3, u32::MAX);
        assert_eq!(reader.counts(), (3, u32::MAX));
    }
}
