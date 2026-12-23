//! Runs the interface's layout and stacking only on frames that change them.
//!
//! Bevy walks every node of the interface in `UiSystems::Layout` and again in
//! `UiSystems::Stack` each frame. The result depends only on the components and
//! resources watched here, and most frames change none of them: published values
//! arrive a few times a second. A system added to one of these sets must have its
//! inputs added here.

use super::*;
use bevy::ecs::system::SystemParam;
use bevy::text::RemSize;
use bevy::ui::{
    ComputedUiRenderTargetInfo, ContentSize, FixedNode, IgnoreScroll, LayoutConfig, UiSystems,
};
use bevy_ui_widgets::popover::Popover;
use bevy_ui_widgets::{Scrollbar, ScrollbarThumb};

pub(crate) fn install(app: &mut App) {
    app.configure_sets(
        PostUpdate,
        (
            UiSystems::Layout.run_if(layout_inputs_changed),
            UiSystems::Stack.run_if(stack_inputs_changed),
        ),
    );
}

type LayoutInput = Or<(
    Changed<Node>,
    Changed<Children>,
    Changed<ContentSize>,
    Changed<bevy::text::EmSize>,
    Changed<ComputedUiRenderTargetInfo>,
    Changed<UiTransform>,
    Changed<ScrollPosition>,
    Changed<IgnoreScroll>,
    Changed<LayoutConfig>,
    Changed<Outline>,
    Changed<FixedNode>,
    // The widgets that place themselves after the layout.
    Changed<Popover>,
    Changed<Scrollbar>,
    Changed<ScrollbarThumb>,
)>;

#[derive(SystemParam)]
struct RemovedLayoutInputs<'w, 's> {
    nodes: RemovedComponents<'w, 's, Node>,
    children: RemovedComponents<'w, 's, Children>,
    scroll: RemovedComponents<'w, 's, ScrollPosition>,
    ignore_scroll: RemovedComponents<'w, 's, IgnoreScroll>,
    config: RemovedComponents<'w, 's, LayoutConfig>,
    outlines: RemovedComponents<'w, 's, Outline>,
    fixed: RemovedComponents<'w, 's, FixedNode>,
}

fn layout_inputs_changed(
    changed: Query<(), (With<Node>, LayoutInput)>,
    mut removed: RemovedLayoutInputs,
    rem_size: Res<RemSize>,
) -> bool {
    // Every reader is read, so that a removal counts once.
    let removals = removed.nodes.read().count()
        + removed.children.read().count()
        + removed.scroll.read().count()
        + removed.ignore_scroll.read().count()
        + removed.config.read().count()
        + removed.outlines.read().count()
        + removed.fixed.read().count();
    removals > 0 || rem_size.is_changed() || !changed.is_empty()
}

fn stack_inputs_changed(
    changed: Query<
        (),
        (
            With<Node>,
            Or<(
                Added<Node>,
                Changed<Children>,
                Changed<ZIndex>,
                Changed<GlobalZIndex>,
            )>,
        ),
    >,
    mut nodes: RemovedComponents<Node>,
    mut children: RemovedComponents<Children>,
    mut z_index: RemovedComponents<ZIndex>,
    mut global_z_index: RemovedComponents<GlobalZIndex>,
) -> bool {
    let removals = nodes.read().count()
        + children.read().count()
        + z_index.read().count()
        + global_z_index.read().count();
    removals > 0 || !changed.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource, Default)]
    struct Ran {
        layout: u32,
        stack: u32,
    }

    /// An app that counts the passes, with a parent and its child laid out.
    fn app() -> (App, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<Ran>()
            .init_resource::<RemSize>()
            .add_systems(
                PostUpdate,
                (
                    (|mut ran: ResMut<Ran>| ran.layout += 1).in_set(UiSystems::Layout),
                    (|mut ran: ResMut<Ran>| ran.stack += 1).in_set(UiSystems::Stack),
                ),
            );
        install(&mut app);
        let parent = app.world_mut().spawn(Node::default()).id();
        let child = app
            .world_mut()
            .spawn((Node::default(), ScrollPosition::default(), ChildOf(parent)))
            .id();
        app.update();
        (app, parent, child)
    }

    /// Whether the next frame lays out and stacks.
    fn next(app: &mut App) -> (bool, bool) {
        *app.world_mut().resource_mut::<Ran>() = default();
        app.update();
        let ran = app.world().resource::<Ran>();
        (ran.layout == 1, ran.stack == 1)
    }

    #[test]
    fn a_frame_without_changes_runs_neither_pass() {
        let (mut app, ..) = app();
        assert_eq!(next(&mut app), (false, false));
        assert_eq!(next(&mut app), (false, false));
    }

    #[test]
    fn every_kind_of_change_runs_its_pass_once() {
        type Change = fn(&mut World, Entity, Entity);
        let changes: [(&str, Change, (bool, bool)); 11] = [
            (
                "style",
                |world, _, child| world.get_mut::<Node>(child).unwrap().width = px(1.0),
                (true, false),
            ),
            (
                "scroll",
                |world, _, child| world.get_mut::<ScrollPosition>(child).unwrap().y = 5.0,
                (true, false),
            ),
            (
                "transform",
                |world, _, child| world.get_mut::<UiTransform>(child).unwrap().set_changed(),
                (true, false),
            ),
            (
                "content",
                |world, _, child| world.get_mut::<ContentSize>(child).unwrap().set_changed(),
                (true, false),
            ),
            (
                "target",
                |world, _, child| {
                    world
                        .get_mut::<ComputedUiRenderTargetInfo>(child)
                        .unwrap()
                        .set_changed()
                },
                (true, false),
            ),
            (
                "rem",
                |world, _, _| world.resource_mut::<RemSize>().set_changed(),
                (true, false),
            ),
            (
                "outline",
                |world, _, child| {
                    world.entity_mut(child).insert(Outline::default());
                },
                (true, false),
            ),
            (
                "no outline",
                |world, _, child| {
                    world.entity_mut(child).remove::<Outline>();
                },
                (true, false),
            ),
            (
                "order",
                |world, _, child| {
                    world.entity_mut(child).insert(GlobalZIndex(3));
                },
                (false, true),
            ),
            (
                "a new node",
                |world, parent, _| {
                    world.spawn((Node::default(), ChildOf(parent)));
                },
                (true, true),
            ),
            (
                "a node less",
                |world, _, child| {
                    world.entity_mut(child).despawn();
                },
                (true, true),
            ),
        ];
        let (mut app, parent, child) = app();
        next(&mut app);
        for (what, change, expected) in changes {
            change(app.world_mut(), parent, child);
            assert_eq!(next(&mut app), expected, "{what}");
            assert_eq!(next(&mut app), (false, false), "after {what}");
        }
    }
}
