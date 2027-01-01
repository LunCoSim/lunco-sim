//! Which bodies can move.
//!
//! A scene holds many more static bodies than moving ones. A system that works on the
//! moving ones in every step filters by [`MovableBody`], so that it does not visit the rest.

use avian3d::prelude::RigidBody;
use bevy::prelude::*;

/// A dynamic or kinematic [`RigidBody`], also while it sleeps or is disabled.
///
/// [`MovableBodyPlugin`] alone writes it. `RigidBody` is immutable, so every change of the
/// body type is an insertion, and the marker cannot fall behind.
#[derive(Component, Debug, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
pub struct MovableBody;

/// Keeps [`MovableBody`]. Each plugin whose systems filter by it adds this one.
pub struct MovableBodyPlugin;

impl MovableBodyPlugin {
    /// Add the plugin unless another consumer already has.
    pub fn require(app: &mut App) {
        if !app.is_plugin_added::<Self>() {
            app.add_plugins(Self);
        }
    }
}

impl Plugin for MovableBodyPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<MovableBody>()
            .add_observer(mark)
            .add_observer(unmark);
    }
}

fn mark(
    event: On<Insert<RigidBody>>,
    bodies: Query<(&RigidBody, Has<MovableBody>)>,
    mut commands: Commands,
) {
    let Ok((body, marked)) = bodies.get(event.entity) else {
        return;
    };
    match (*body != RigidBody::Static, marked) {
        (true, false) => {
            commands.entity(event.entity).try_insert(MovableBody);
        }
        (false, true) => {
            commands.entity(event.entity).try_remove::<MovableBody>();
        }
        _ => {}
    }
}

fn unmark(event: On<Remove<RigidBody>>, mut commands: Commands) {
    commands.entity(event.entity).try_remove::<MovableBody>();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_follows_the_body_type() {
        let mut app = App::new();
        MovableBodyPlugin::require(&mut app);
        MovableBodyPlugin::require(&mut app);
        let world = app.world_mut();
        let body = world.spawn(RigidBody::Static).id();
        let marked = |world: &World| world.get::<MovableBody>(body).is_some();
        assert!(!marked(world));
        for (kind, expected) in [
            (RigidBody::Dynamic, true),
            (RigidBody::Kinematic, true),
            (RigidBody::Static, false),
            (RigidBody::Dynamic, true),
        ] {
            world.entity_mut(body).insert(kind);
            assert_eq!(marked(world), expected, "{kind:?}");
        }
        world.entity_mut(body).remove::<RigidBody>();
        assert!(!marked(world));
    }
}
