//! The scene camera a window shows, as data a World without that camera reads.
//!
//! On a split host the window World owns the scene camera and its pivot rig,
//! while simulation scripts ask for viewport rays, the pivot view and where an
//! entity is drawn. The window sends what it shows with the simulation-owned
//! [`PresentSceneCamera`](crate::PresentSceneCamera) command; the simulation
//! keeps the camera in [`PresentedSceneCamera`] and the drawn positions, with
//! the requests they answer, in [`ViewportPositionRequests`]. The window holds
//! the requested entities in [`RequestedViewportPositions`]. A single-World
//! host reads its own camera into the same [`SceneCameraView`], so both answer
//! with one ray math.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use bevy::math::{DQuat, DVec3, Mat4, Vec2};
use bevy::prelude::*;
use lunco_core::{GlobalEntityId, SceneResource};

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

/// One requested entity: how long no read has asked, and where it was drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ViewportPositionRequest {
    idle_updates: u32,
    position: Option<Vec2>,
}

/// The entities whose drawn viewport positions scripts ask the window for.
///
/// Present only in a World that does not show the scene itself. A read
/// [`renew`](Self::renew)s the entity's request and returns the position the
/// window last reported for it. The window projects exactly the requested
/// entities in each frame it draws and names the [`revision`](Self::revision)
/// of the request set it answered, so a report for another set, such as one
/// sent before a scene change, is not applied. A request no read renews for
/// more than `retire_after_updates` updates is dropped with its position.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct ViewportPositionRequests {
    /// Updates of this World a request stays without a read.
    pub retire_after_updates: u32,
    revision: u64,
    requests: BTreeMap<u64, ViewportPositionRequest>,
}

impl Default for ViewportPositionRequests {
    fn default() -> Self {
        Self {
            retire_after_updates: 300,
            revision: 0,
            requests: BTreeMap::new(),
        }
    }
}

impl ViewportPositionRequests {
    /// Ask for an entity's drawn position and read the one last reported.
    ///
    /// `None` until the window has reported a frame drawn for a request set
    /// that holds the entity, and while the entity is hidden, has no pose or
    /// is not in front of the camera.
    pub fn renew(&mut self, id: GlobalEntityId) -> Option<Vec2> {
        match self.requests.entry(id.get()) {
            Entry::Occupied(mut held) => {
                let request = held.get_mut();
                request.idle_updates = 0;
                request.position
            }
            Entry::Vacant(slot) => {
                slot.insert(ViewportPositionRequest::default());
                self.revision += 1;
                None
            }
        }
    }

    /// Count one update of this World and drop the requests no read renewed.
    pub fn retire_idle(&mut self) {
        let limit = self.retire_after_updates;
        let held = self.requests.len();
        self.requests.retain(|_, request| {
            request.idle_updates = request.idle_updates.saturating_add(1);
            request.idle_updates <= limit
        });
        if self.requests.len() != held {
            self.revision += 1;
        }
    }

    /// Apply the positions the window drew for the request set `revision`.
    ///
    /// A requested entity the report leaves out has no position. A report for
    /// another request set changes nothing and returns `false`.
    pub fn report(
        &mut self,
        revision: u64,
        drawn: impl IntoIterator<Item = (GlobalEntityId, Vec2)>,
    ) -> bool {
        if revision != self.revision {
            return false;
        }
        for request in self.requests.values_mut() {
            request.position = None;
        }
        for (id, position) in drawn {
            if let Some(request) = self.requests.get_mut(&id.get()) {
                request.position = Some(position);
            }
        }
        true
    }

    /// Identity of the current request set; it changes with every entity
    /// added or dropped.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether no entity is requested.
    pub fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    /// The requested entities, in identity order.
    pub fn ids(&self) -> impl Iterator<Item = GlobalEntityId> + '_ {
        self.requests.keys().copied().map(GlobalEntityId::from_raw)
    }
}

impl SceneResource for ViewportPositionRequests {
    /// Drop the scene's requests under a new revision, so a report the window
    /// sent for them is not applied to the next scene.
    fn clear_scene(&mut self) {
        if !self.requests.is_empty() {
            self.requests.clear();
            self.revision += 1;
        }
    }
}

/// The entities a window World projects into its viewport for the simulation.
///
/// The simulation sends its request set; the World's identity owner names this
/// World's entity for each requested identity it holds. The camera owner
/// projects those entities in every frame and answers with `revision`.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct RequestedViewportPositions {
    /// The simulation's request set these entities belong to.
    pub revision: u64,
    /// The requested entities.
    pub ids: Vec<GlobalEntityId>,
    /// This World's entity for each requested identity bound here.
    pub entities: Vec<(GlobalEntityId, Entity)>,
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
    }

    #[test]
    fn a_position_answers_only_the_request_set_it_was_drawn_for() {
        let id = GlobalEntityId::from_raw;
        let at = Vec2::new(12.0, 34.0);
        let mut requests = ViewportPositionRequests {
            retire_after_updates: 2,
            ..Default::default()
        };
        assert_eq!(requests.renew(id(7)), None, "nothing is drawn yet");
        let first = requests.revision();
        assert!(requests.report(first, [(id(7), at), (id(9), at)]));
        assert_eq!(requests.renew(id(7)), Some(at));
        assert_eq!(requests.revision(), first, "a renewal keeps the set");

        assert_eq!(requests.renew(id(8)), None);
        assert!(
            !requests.report(first, [(id(7), Vec2::ZERO)]),
            "a report for the earlier set is not applied"
        );
        assert_eq!(requests.renew(id(7)), Some(at));
        assert!(requests.report(requests.revision(), [(id(8), at)]));
        assert_eq!(requests.renew(id(7)), None, "the frame did not draw it");

        // Only 8 is read again; 7 outlives two updates and leaves on the third.
        for _ in 0..3 {
            requests.retire_idle();
            requests.renew(id(8));
        }
        assert_eq!(requests.ids().collect::<Vec<_>>(), [id(8)]);
        let before_teardown = requests.revision();
        requests.clear_scene();
        assert!(requests.is_empty());
        assert_ne!(requests.revision(), before_teardown);
        assert!(!requests.report(before_teardown, [(id(8), at)]));
        assert_eq!(
            requests.renew(id(8)),
            None,
            "the next scene starts unanswered"
        );
    }
}
