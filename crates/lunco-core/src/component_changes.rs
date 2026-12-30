//! One change signal for a component that many systems watch.
//!
//! `Query<(), Changed<C>>` compares the change tick of every entity that has
//! `C`, for each reader and in each frame. An immutable component changes only
//! when it is inserted or removed, so an observer can record that once for all
//! readers, and a frame without a change costs each of them one comparison.

use bevy::ecs::component::Immutable;
use bevy::prelude::*;
use std::marker::PhantomData;

/// Changes whenever `C` is inserted, replaced or removed on any entity.
///
/// Read it with [`DetectChanges::is_changed`] or `resource_changed`. Install it
/// with [`ComponentChangesAppExt::track_component_changes`].
#[derive(Resource)]
pub struct ComponentChanges<C: Component<Mutability = Immutable>>(PhantomData<C>);

/// Installs [`ComponentChanges`].
pub trait ComponentChangesAppExt {
    /// Track `C`. Every plugin whose systems read the signal calls this; the
    /// first call installs it.
    fn track_component_changes<C: Component<Mutability = Immutable>>(&mut self) -> &mut Self;
}

impl ComponentChangesAppExt for App {
    fn track_component_changes<C: Component<Mutability = Immutable>>(&mut self) -> &mut Self {
        if self.world().contains_resource::<ComponentChanges<C>>() {
            return self;
        }
        self.insert_resource(ComponentChanges::<C>(PhantomData))
            .add_observer(
                |_: On<Insert<C>>, mut changes: ResMut<ComponentChanges<C>>| {
                    changes.set_changed();
                },
            )
            .add_observer(
                |_: On<Remove<C>>, mut changes: ResMut<ComponentChanges<C>>| {
                    changes.set_changed();
                },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Component)]
    #[component(immutable)]
    struct Label(#[allow(dead_code)] u32);

    #[derive(Resource, Default)]
    struct Seen(u32);

    #[test]
    fn every_kind_of_change_is_seen_once() {
        let mut app = App::new();
        app.track_component_changes::<Label>()
            .track_component_changes::<Label>()
            .init_resource::<Seen>()
            .add_systems(
                Update,
                (|mut seen: ResMut<Seen>| seen.0 += 1)
                    .run_if(resource_changed::<ComponentChanges<Label>>),
            );
        let mut expect = |app: &mut App, what: &str, count: u32| {
            app.update();
            app.update();
            assert_eq!(app.world().resource::<Seen>().0, count, "{what}");
        };
        expect(&mut app, "installation", 1);
        let entity = app.world_mut().spawn(Label(1)).id();
        expect(&mut app, "a new component", 2);
        app.world_mut().entity_mut(entity).insert(Label(2));
        expect(&mut app, "a replaced component", 3);
        app.world_mut().spawn(Name::new("other"));
        expect(&mut app, "an entity without the component", 3);
        app.world_mut().entity_mut(entity).remove::<Label>();
        expect(&mut app, "a removed component", 4);
        let entity = app.world_mut().spawn(Label(3)).id();
        expect(&mut app, "a second entity", 5);
        app.world_mut().despawn(entity);
        expect(&mut app, "a despawned entity", 6);
    }
}
