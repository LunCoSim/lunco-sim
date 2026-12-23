//! TDD for [`CaptureFromCamera`] — the typed command a `science::take_photo`
//! tool fires. The load-bearing case is the B3 fix: when `target: Some(vessel)`
//! and the vessel has NO `Camera3d` descendant, the observer must NOT silently
//! capture the primary window (that would photograph the wrong viewport);
//! it reports a structured error and no-ops.

use bevy::prelude::*;
use bevy::render::view::screenshot::Screenshot;
use lunco_capture::screenshot::CaptureFromCamera;

/// Wire just the capture observers (no full `WorkbenchPlugin` — keeps the test
/// focused + fast, and avoids standing up egui/winit).
fn wire(app: &mut App) {
    app.init_resource::<lunco_capture::screenshot::OfflineRecordingState>();
    lunco_capture::screenshot::register_all_commands(app);
}

#[test]
fn vessel_with_no_camera_does_not_capture() {
    // B3: a vessel with no Camera3d descendant → no Screenshot spawned (would
    // otherwise photograph the wrong viewport — incorrect data for a science
    // instrument).
    let mut app = App::new();
    wire(&mut app);
    let vessel = app.world_mut().spawn_empty().id(); // no Camera3d child
    app.world_mut().trigger(CaptureFromCamera {
        target: Some(vessel),
    });
    app.world_mut().flush();
    let screenshots = app
        .world_mut()
        .query::<&Screenshot>()
        .iter(app.world())
        .count();
    assert_eq!(
        screenshots, 0,
        "vessel with no camera must not spawn a Screenshot"
    );
}

#[test]
fn no_target_without_an_active_viewport_camera_does_not_capture() {
    // No active viewport camera is an invalid presentation contract. The
    // capture must not substitute the primary window.
    let mut app = App::new();
    wire(&mut app);
    app.world_mut().trigger(CaptureFromCamera { target: None });
    app.world_mut().flush();
    let screenshots = app
        .world_mut()
        .query::<&Screenshot>()
        .iter(app.world())
        .count();
    assert_eq!(screenshots, 0, "missing active camera must refuse capture");
}
