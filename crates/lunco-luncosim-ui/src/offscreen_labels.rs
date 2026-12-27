//! Billboard labels in the pictures of a host without a window.
//!
//! A label authored with `lunco:billboard` is painted by
//! [`billboard_overlay`](lunco_luncosim_edit_ui::ui::billboard_overlay) into
//! the egui context marked [`SceneOverlayEguiContext`]. The workbench gives
//! that context a camera of its own above the scene camera. A capture image has
//! one camera, the selected scene camera, so here the context lives on that
//! camera and moves with the selection. The labels are painted after tone
//! mapping and after the runtime UI, whose rectangles they leave free.

use bevy::prelude::*;
use bevy_egui::{EguiContext, EguiInput, EguiPostUpdateSet, EguiSchedule, egui};
use lunco_luncosim_edit_ui::ui::billboard_overlay;
use lunco_viewport_core::{SceneViewport, SceneViewportSet};
use lunco_workbench_core::{SceneOverlayContextPass, SceneOverlayEguiContext};

pub(crate) fn install(app: &mut App) {
    app.add_plugins(bevy_egui::EguiPlugin {
        ui_render_order: bevy_egui::UiRenderOrder::EguiAboveBevyUi,
        ..default()
    });
    // No context is primary: that one is the workbench's, and the runtime UI
    // binds to the workbench's camera where it exists.
    app.world_mut()
        .resource_mut::<bevy_egui::EguiGlobalSettings>()
        .auto_create_primary_context = false;
    app.init_schedule(SceneOverlayContextPass)
        .init_resource::<billboard_overlay::BillboardOcclusion>()
        .add_systems(
            SceneOverlayContextPass,
            (
                billboard_overlay::compute_billboard_occlusion,
                billboard_overlay::draw_billboard_overlay,
            )
                .chain()
                .run_if(lunco_ui::scene_annotations_shown),
        )
        .add_systems(
            PostUpdate,
            bind_labels_to_selected_camera
                .after(SceneViewportSet::Reconcile)
                .before(lunco_theme::ThemeApplySet),
        )
        // A picture is drawn once, so all of a label is in the frame that shows
        // it: painted at this frame's poses, before this frame's visibility is
        // recomputed, and with its glyphs announced to the renderer in time.
        .configure_sets(
            PostUpdate,
            (
                EguiPostUpdateSet::EndPass
                    .after(bevy::transform::TransformSystems::Propagate)
                    .before(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate),
                EguiPostUpdateSet::PostProcessOutput.before(bevy::asset::AssetEventSystems),
            ),
        );
}

/// Keep the label context on the camera that draws the picture. Each egui
/// context needs a schedule of its own, so the camera that is no longer
/// selected gives its context up.
fn bind_labels_to_selected_camera(
    viewport: Res<SceneViewport>,
    cameras: Query<&Camera, With<lunco_render::SceneCamera>>,
    bound: Query<Entity, With<SceneOverlayEguiContext>>,
    mut commands: Commands,
) {
    let selected = viewport
        .active_camera
        .filter(|camera| cameras.contains(*camera));
    for camera in &bound {
        if Some(camera) != selected {
            commands
                .entity(camera)
                .try_remove::<(SceneOverlayEguiContext, EguiSchedule)>()
                .queue_silenced(bevy::ecs::system::entity_command::remove_with_requires::<
                    EguiContext,
                >());
        }
    }
    let Some(selected) = selected.filter(|camera| !bound.contains(*camera)) else {
        return;
    };
    // bevy_egui measures a context at the start of a frame. This one is painted
    // in the frame that creates it, so it takes its size here.
    let screen_rect = cameras
        .get(selected)
        .ok()
        .and_then(Camera::physical_viewport_rect)
        .map(|rect| {
            egui::Rect::from_min_max(
                egui::pos2(rect.min.x as f32, rect.min.y as f32),
                egui::pos2(rect.max.x as f32, rect.max.y as f32),
            )
        });
    commands.entity(selected).try_insert((
        SceneOverlayEguiContext,
        EguiSchedule::new(SceneOverlayContextPass),
        EguiInput(egui::RawInput {
            screen_rect,
            ..default()
        }),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cut moves the label context; no camera keeps a second one, which
    /// bevy_egui refuses.
    #[test]
    fn the_label_context_follows_the_selected_camera() {
        let mut app = App::new();
        app.init_resource::<SceneViewport>()
            .add_systems(Update, bind_labels_to_selected_camera);
        let [first, second] = [(); 2].map(|()| {
            app.world_mut()
                .spawn((Camera3d::default(), lunco_render::SceneCamera::default()))
                .id()
        });
        for selected in [Some(first), Some(second), Some(first), None] {
            app.world_mut()
                .resource_mut::<SceneViewport>()
                .active_camera = selected;
            app.update();
            for camera in [first, second] {
                let entity = app.world().entity(camera);
                let bound = Some(camera) == selected;
                assert_eq!(entity.contains::<SceneOverlayEguiContext>(), bound);
                assert_eq!(entity.contains::<EguiSchedule>(), bound);
                assert_eq!(entity.contains::<EguiContext>(), bound);
                assert_eq!(entity.contains::<bevy_egui::EguiRenderOutput>(), bound);
            }
        }
    }
}
