//! Places in an HTML surface that something outside it needs to know.
//!
//! `tag:ui_anchor="key"` makes an element a landmark of the workbench under that
//! key, so a lesson can point its spotlight at it. Several keys are parted by
//! spaces. `tag:ui_tab_strip="true"`
//! marks the content of a strip above the page of a tab: the dock leaves as much
//! height as the content takes, see [`tab_page::leave_strip`].

use super::*;
use bevy::ui::UiSystems;
use bevy_egui::EguiPrimaryContextPass;
use lunco_workbench_core::presentation::HelpAnchors;
use lunco_workbench_core::{ApplicationOverlayRenderSet, WorkbenchRenderSet};

#[derive(Component)]
pub(super) struct Anchor(pub(super) String);

#[derive(Component)]
struct StripContent;

pub(super) fn install(app: &mut App) {
    app.init_resource::<tab_page::TabStrips>()
        .add_systems(
            Update,
            mark_elements.after(crate::sync_runtime_ui_html_classes),
        )
        .add_systems(PostUpdate, measure_strips.after(UiSystems::Layout))
        .add_systems(
            EguiPrimaryContextPass,
            publish_anchors
                .after(WorkbenchRenderSet)
                .before(ApplicationOverlayRenderSet)
                .run_if(resource_exists::<HelpAnchors>),
        );
}

fn mark_elements(
    mut commands: Commands,
    elements: Query<
        (Entity, &Tags, Has<Anchor>, Has<StripContent>),
        // A menu row brings its landmark along.
        (Changed<Tags>, Without<bevy_ui_widgets::MenuItem>),
    >,
) {
    for (entity, tags, anchored, strip) in &elements {
        match tags.tags().get("ui_anchor") {
            Some(key) => {
                commands.entity(entity).try_insert(Anchor(key.clone()));
            }
            None if anchored => {
                commands.entity(entity).try_remove::<Anchor>();
            }
            None => {}
        }
        if !strip && tags.tags().contains_key("ui_tab_strip") {
            commands.entity(entity).try_insert(StripContent);
        }
    }
}

/// The dock forgets its landmarks at the start of each pass.
fn publish_anchors(
    mut landmarks: ResMut<HelpAnchors>,
    elements: Query<(
        &Anchor,
        &ComputedNode,
        &UiGlobalTransform,
        &InheritedVisibility,
    )>,
) {
    for (anchor, node, transform, visible) in &elements {
        if visible.get()
            && let Some(rect) = runtime_ui_input_rect(node, transform)
        {
            for key in anchor.0.split_whitespace() {
                landmarks.set(key, rect);
            }
        }
    }
}

fn measure_strips(
    contents: Query<(Entity, &ComputedNode), (With<StripContent>, Changed<ComputedNode>)>,
    parents: Query<&ChildOf>,
    surfaces: Query<&RuntimeUiSurface>,
    mut strips: ResMut<tab_page::TabStrips>,
    mut contexts: Query<&mut bevy_egui::EguiContext>,
) {
    for (entity, node) in &contents {
        let surface = parents
            .iter_ancestors(entity)
            .find_map(|parent| surfaces.get(parent).ok());
        let height = node.size().y * node.inverse_scale_factor();
        if let Some(surface) = surface
            && height > 0.0
            && strips.set(&surface.layout_id, height)
        {
            for mut context in &mut contexts {
                context.get_mut().request_repaint();
            }
        }
    }
}
