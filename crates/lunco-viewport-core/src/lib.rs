//! Renderer-independent measured viewport geometry.
//!
//! [`PanelRect`] is the physical-pixel footprint of a scene or panel inside a
//! window. The Workbench records collections of these footprints, while
//! render-free scene and camera contracts can carry one without importing
//! egui, a dock implementation, or a renderer.

use bevy::platform::time::Instant;
use bevy::prelude::{Camera, Entity, GlobalTransform, Ray3d, Resource, SystemSet, UVec2, Vec2};

/// One panel's footprint inside the window, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelRect {
    /// Top-left of the panel rect inside the window framebuffer.
    pub origin: UVec2,
    /// Width × height of the rect. It is never zero.
    pub size: UVec2,
}

/// The main presentation's 3D viewport: its explicit camera binding,
/// visibility, and optional physical-pixel sub-rect. A host may present it in a
/// window or an offscreen image; secondary previews do not select this binding.
#[derive(Resource, Debug, Clone)]
pub struct SceneViewport {
    /// The camera bound to the main scene output. `None` is an intentional no-camera
    /// state and is never replaced by an implicit camera choice.
    pub active_camera: Option<Entity>,
    /// The camera that is shown next. What is made for a single view is made for
    /// it too, so that a cut to it starts from a complete picture.
    pub standby_camera: Option<Entity>,
    /// Whether the host layout requests the main scene view.
    pub visible: bool,
    /// Monotonic start of initial scene preparation while the workbench covers
    /// the main view.
    pub loading_since: Option<Instant>,
    /// The cover stays up until the view's first complete frame, and the
    /// selected camera renders behind it. Until the host sets this, the camera
    /// stays inactive.
    pub rendering_behind_cover: bool,
    /// Physical `(position, size)` sub-rect inside the window, or `None` for
    /// the full window.
    pub rect: Option<(UVec2, UVec2)>,
}

impl Default for SceneViewport {
    fn default() -> Self {
        Self {
            active_camera: None,
            standby_camera: None,
            visible: true,
            loading_since: None,
            rendering_behind_cover: false,
            rect: None,
        }
    }
}

impl SceneViewport {
    pub fn is_loading(&self) -> bool {
        self.loading_since.is_some()
    }

    /// Whether the selected camera renders: the host shows the main view and
    /// no scene preparation keeps it idle behind the cover.
    pub fn renders_scene(&self) -> bool {
        self.visible && (!self.is_loading() || self.rendering_behind_cover)
    }

    /// Main-view interaction and screen-space overlays use the exposed view,
    /// never the camera bound behind the loading backdrop.
    pub fn exposed_camera(&self) -> Option<Entity> {
        if self.visible && !self.is_loading() {
            self.active_camera
        } else {
            None
        }
    }
}

/// Ordering boundary for the main presentation viewport.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SceneViewportSet {
    /// Publish visibility and layout data into [`SceneViewport`].
    Publish,
    /// Reconcile the explicit binding into render-camera state.
    Reconcile,
}

/// Camera ray for a discrete scene click.
pub fn scene_click_ray(
    pointer_blocked: bool,
    camera: &Camera,
    cam_gtf: &GlobalTransform,
    cursor: Vec2,
) -> Option<Ray3d> {
    if pointer_blocked {
        return None;
    }
    let local = camera
        .logical_viewport_rect()
        .map_or(cursor, |rect| cursor - rect.min);
    camera.viewport_to_world(cam_gtf, local).ok()
}
