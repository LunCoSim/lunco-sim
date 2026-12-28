//! BigSpace cell changes of eased entities.
//!
//! Between fixed ticks an eased entity's `Transform` is a presentation sample,
//! and its easing state holds the endpoints of the completed tick. Endpoints
//! are cell-local, so a cell change has to move them together with the sample.
//! Endpoints left in the old cell are dropped as stale, and the next tick then
//! takes the sample for an authored pose and loses the rest of that step.

use bevy::prelude::*;
use bevy_transform_interpolation::TranslationEasingState;
use big_space::prelude::{BigSpaceSystems, CellCoord, Grid};

/// Split eased entities into their next cell before BigSpace's own pass, which
/// then finds nothing left to split on them.
pub(crate) struct EasedRecenterPlugin;

impl Plugin for EasedRecenterPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            recenter_eased_transforms.before(BigSpaceSystems::RecenterLargeTransforms),
        );
    }
}

/// BigSpace's re-split, applied to the presented sample and both endpoints.
///
/// `Transform` keeps its change tick: the entity has not moved, and the tick is
/// how the easing plugin tells its own sample from a pose written outside the
/// fixed step. A teleport therefore still resets the easing.
fn recenter_eased_transforms(
    grids: Query<&Grid>,
    mut eased: Query<
        (
            &mut CellCoord,
            &mut Transform,
            &mut TranslationEasingState,
            &ChildOf,
        ),
        Changed<Transform>,
    >,
) {
    for (mut cell, mut transform, mut easing, parent) in &mut eased {
        if easing.start.is_none() && easing.end.is_none() {
            continue;
        }
        let Ok(grid) = grids.get(parent.parent()) else {
            continue;
        };
        let sample = transform.translation;
        if sample.abs().max_element() <= grid.maximum_distance_from_origin() {
            continue;
        }
        let (delta, translation) = grid.imprecise_translation_to_grid(sample);
        if delta == CellCoord::ZERO {
            continue;
        }
        let shift = grid.cell_to_float(&delta);
        // Cell-local render values: f32 by BigSpace's contract.
        let rebase = |endpoint: Vec3| (endpoint.as_dvec3() - shift).as_vec3();
        *cell += delta;
        transform.bypass_change_detection().translation = translation;
        easing.start = easing.start.map(rebase);
        easing.end = easing.end.map(rebase);
    }
}
