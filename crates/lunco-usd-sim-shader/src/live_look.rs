//! Appearance edits made while a scene runs.
//!
//! The simulation World owns an interactive appearance edit: it changes the
//! entity's look and records the result as [`LiveLook`]. A presentation World
//! resolves its own looks from USD, so it receives the recorded look and puts
//! it on its copy of the entity. Authored material facts replace an edit: a
//! new look from any other owner retires the record in the simulation, and the
//! presentation World follows its own USD projection again.

use bevy::prelude::*;
use lunco_materials::ShaderLook;
use lunco_render::PbrLook;

/// The look an interactive edit gave this entity.
#[derive(Component, Clone, Debug, PartialEq)]
pub enum LiveLook {
    /// A physically based surface.
    Pbr(PbrLook),
    /// A custom shader with its parameters.
    Shader(ShaderLook),
}

impl LiveLook {
    /// Give `entity` this look and record it as a live edit. An entity carries
    /// one look, because each kind is drawn by its own material binder.
    pub fn commit(self, entity: &mut EntityWorldMut) {
        match &self {
            Self::Pbr(look) => entity.remove::<ShaderLook>().insert(look.clone()),
            Self::Shader(look) => entity.remove::<PbrLook>().insert(look.clone()),
        };
        // Inserting the look retired the previous record.
        entity.insert(self);
    }
}

/// Retire a live edit when another owner gives its entity a new look.
pub(crate) fn retire_replaced<L: Component>(
    look: On<Insert<L>>,
    live: Query<(), With<LiveLook>>,
    mut commands: Commands,
) {
    if live.contains(look.entity) {
        commands.entity(look.entity).try_remove::<LiveLook>();
    }
}

/// Put the simulation's live looks on a presentation World's entities, also
/// when that World resolves the entity's look after the edit arrived.
pub(crate) fn apply_live_looks(
    edits: Query<
        (Entity, &LiveLook, Option<&PbrLook>, Option<&ShaderLook>),
        Or<(Changed<LiveLook>, Added<PbrLook>, Added<ShaderLook>)>,
    >,
    mut commands: Commands,
) {
    for (entity, live, pbr, shader) in &edits {
        let mut entity = commands.entity(entity);
        match live {
            LiveLook::Pbr(look) if pbr != Some(look) || shader.is_some() => {
                entity.try_remove::<ShaderLook>().try_insert(look.clone());
            }
            LiveLook::Shader(look) if shader != Some(look) || pbr.is_some() => {
                entity.try_remove::<PbrLook>().try_insert(look.clone());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_materials::ParamValue;

    fn shader(value: f32) -> ShaderLook {
        ShaderLook::new("lunco://shaders/test.wesl")
            .with_values([("glow".to_owned(), ParamValue::F32(value))].into())
    }

    #[test]
    fn an_authored_look_retires_the_live_edit_it_replaces() {
        let mut world = World::new();
        world.add_observer(retire_replaced::<PbrLook>);
        world.add_observer(retire_replaced::<ShaderLook>);
        let mut entity = world.spawn(PbrLook::default());
        LiveLook::Shader(shader(1.0)).commit(&mut entity);
        assert_eq!(entity.get::<ShaderLook>(), Some(&shader(1.0)));
        assert!(!entity.contains::<PbrLook>());
        LiveLook::Shader(shader(2.0)).commit(&mut entity);
        assert_eq!(
            entity.get::<LiveLook>(),
            Some(&LiveLook::Shader(shader(2.0)))
        );
        entity.insert(shader(3.0));
        assert!(!entity.contains::<LiveLook>());
    }

    #[test]
    fn a_presentation_look_resolved_after_the_edit_still_shows_the_edit() {
        let mut app = App::new();
        app.add_systems(Update, apply_live_looks);
        let entity = app.world_mut().spawn(LiveLook::Shader(shader(2.0))).id();
        app.update();
        app.world_mut()
            .entity_mut(entity)
            .remove::<ShaderLook>()
            .insert(PbrLook::default());
        app.update();
        assert_eq!(app.world().get::<ShaderLook>(entity), Some(&shader(2.0)));
        assert!(app.world().get::<PbrLook>(entity).is_none());
    }
}
