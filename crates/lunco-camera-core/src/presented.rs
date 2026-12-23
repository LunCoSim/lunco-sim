//! The scene camera a window shows, as data a World without that camera reads.
//!
//! On a split host the window World owns the scene camera and its pivot rig,
//! while simulation scripts ask for viewport rays and the pivot view. The
//! window sends what it shows with the simulation-owned
//! [`PresentSceneCamera`](crate::PresentSceneCamera) command; the simulation
//! keeps it in [`PresentedSceneCamera`]. A single-World host reads its own
//! camera into the same [`SceneCameraView`], so both answer with one ray math.

use bevy::math::{DQuat, DVec3, Mat4, Vec2};
use bevy::prelude::*;

use crate::PivotView;

/// What a scene camera shows, in the active physics frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCameraView {
    /// Eye position, metres in the active physics frame.
    pub eye: DVec3,
    /// Camera orientation in the active physics frame (`-Z` forward).
    pub rotation: DQuat,
    /// Size of the camera's logical viewport, pixels.
    pub viewport_size: Vec2,
    /// The camera's projection.
    pub clip_from_view: Mat4,
}

impl SceneCameraView {
    /// The ray through a point of the viewport, `(origin, unit direction)`.
    ///
    /// `position` is in logical pixels from the viewport's top-left corner,
    /// the coordinates of the pointer and drag contexts. The ray leaves from
    /// the eye. `None` for a point that is not finite, an empty viewport or a
    /// projection that gives no direction.
    pub fn ray(&self, position: Vec2) -> Option<(DVec3, DVec3)> {
        if !position.is_finite() || !(self.viewport_size.cmpgt(Vec2::ZERO).all()) {
            return None;
        }
        let mut ndc = position / self.viewport_size * 2.0 - Vec2::ONE;
        ndc.y = -ndc.y;
        let view_from_clip = self.clip_from_view.inverse();
        // Bevy's reverse-Z: the near plane is at 1, the far one towards 0.
        let near = view_from_clip.project_point3(ndc.extend(1.0));
        let far = view_from_clip.project_point3(ndc.extend(f32::EPSILON));
        let direction = (self.rotation * (far - near).as_dvec3()).normalize_or_zero();
        (self.eye.is_finite() && direction != DVec3::ZERO && direction.is_finite())
            .then_some((self.eye, direction))
    }

    /// The viewport position of a physics-frame point, the inverse of [`ray`].
    ///
    /// `None` for a point that is not in front of the camera or an empty
    /// viewport. A point outside the viewport keeps its outside coordinates.
    ///
    /// [`ray`]: Self::ray
    pub fn project(&self, point: DVec3) -> Option<Vec2> {
        if !(self.viewport_size.cmpgt(Vec2::ZERO).all()) {
            return None;
        }
        let in_view = (self.rotation.inverse() * (point - self.eye)).as_vec3();
        if !in_view.is_finite() || in_view.z >= 0.0 {
            return None;
        }
        let mut ndc = self.clip_from_view.project_point3(in_view).truncate();
        ndc.y = -ndc.y;
        let position = (ndc + Vec2::ONE) * 0.5 * self.viewport_size;
        position.is_finite().then_some(position)
    }
}

/// A pivot rig's state: the view shown, the goal and whether a timed move runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PivotRigState {
    /// View shown this frame.
    pub current: PivotView,
    /// View the operator or a command asked for.
    pub goal: PivotView,
    /// Whether a timed move toward `goal` is running.
    pub flying: bool,
}

/// The window's scene camera as the simulation World last received it.
///
/// Present only in a World that does not show the scene itself: its readers
/// use it instead of a local camera. `view` is `None` while the window shows
/// no scene camera; `pivot` is `None` outside the pivot mode.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct PresentedSceneCamera {
    /// The shown scene camera.
    pub view: Option<SceneCameraView>,
    /// The local pivot rig.
    pub pivot: Option<PivotRigState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centre_ray_looks_forward_and_corners_spread() {
        let view = SceneCameraView {
            eye: DVec3::new(1.0, 2.0, 3.0),
            rotation: DQuat::IDENTITY,
            viewport_size: Vec2::new(800.0, 600.0),
            clip_from_view: Mat4::perspective_infinite_reverse_rh(1.0, 800.0 / 600.0, 0.1),
        };
        let (origin, centre) = view.ray(Vec2::new(400.0, 300.0)).unwrap();
        assert_eq!(origin, view.eye);
        assert!((centre - DVec3::NEG_Z).length() < 1e-5, "{centre}");
        let (_, top_left) = view.ray(Vec2::ZERO).unwrap();
        assert!(top_left.x < 0.0 && top_left.y > 0.0, "{top_left}");
        assert!(view.ray(Vec2::new(f32::NAN, 0.0)).is_none());

        let pixel = Vec2::new(610.0, 130.0);
        let (eye, direction) = view.ray(pixel).unwrap();
        let back = view.project(eye + direction * 25.0).unwrap();
        assert!((back - pixel).length() < 1e-2, "{back}");
        assert!(view.project(eye - direction).is_none());
    }
}
