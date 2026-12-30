//! Easing endpoints of bodies at rest.
//!
//! The easing plugin writes the `Transform` of every body that has endpoints,
//! in each step and in each frame. A written `Transform` counts as a move, and
//! each move recomputes the positions of all parts below the body.

use bevy::ecs::query::QueryFilter;
use bevy::prelude::*;
use bevy_transform_interpolation::{RotationEasingState, ScaleEasingState, TranslationEasingState};

/// Release the easing endpoints of the bodies in `F` that did not move in this
/// step. Runs in `FixedLast`, after the endpoints of the step are complete.
pub fn rest_unmoved_bodies<F: QueryFilter + 'static>(
    mut bodies: Query<
        (
            &mut TranslationEasingState,
            &mut RotationEasingState,
            Option<&mut ScaleEasingState>,
        ),
        F,
    >,
) {
    for (mut translation, mut rotation, scale) in &mut bodies {
        if translation.end.is_some() && translation.start == translation.end {
            (translation.start, translation.end) = (None, None);
        }
        if rotation.end.is_some() && rotation.start == rotation.end {
            (rotation.start, rotation.end) = (None, None);
        }
        if let Some(mut scale) = scale
            && scale.end.is_some()
            && scale.start == scale.end
        {
            (scale.start, scale.end) = (None, None);
        }
    }
}
