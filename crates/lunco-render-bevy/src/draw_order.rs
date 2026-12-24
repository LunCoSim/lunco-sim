//! Draws see-through surfaces in the order that their looks ask for.
//!
//! Bevy sorts transparent meshes back to front by the view depth of their
//! centres. [`SurfaceDrawOrder`] comes before that: surfaces of one order keep
//! Bevy's sorting among themselves. The order is not part of a material, so
//! surfaces that differ only in it still share one.

use bevy::core_pipeline::core_3d::Transparent3d;
use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use bevy::render::render_phase::{ViewSortedRenderPhases, sort_phase_system};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use lunco_materials::ShaderLook;
use lunco_render::{PbrLook, SurfaceDrawOrder};

/// Surfaces that do not have the normal order. Extracted when it changes.
#[derive(Resource, Clone, Default)]
struct DrawOrders(EntityHashMap<SurfaceDrawOrder>);

pub(super) fn build(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render
        .init_resource::<DrawOrders>()
        .add_systems(ExtractSchedule, extract_orders)
        .add_systems(
            Render,
            apply_orders
                .in_set(RenderSystems::PhaseSort)
                .after(sort_phase_system::<Transparent3d>),
        );
    app.init_resource::<DrawOrders>()
        .add_systems(PostUpdate, collect_orders);
}

fn collect_orders(
    changed: Query<Entity, Or<(Changed<PbrLook>, Changed<ShaderLook>)>>,
    mut removed_pbr: RemovedComponents<PbrLook>,
    mut removed_shader: RemovedComponents<ShaderLook>,
    looks: Query<(Option<&PbrLook>, Option<&ShaderLook>)>,
    mut orders: ResMut<DrawOrders>,
) {
    for entity in changed
        .iter()
        .chain(removed_pbr.read())
        .chain(removed_shader.read())
    {
        let order = looks
            .get(entity)
            .map_or(SurfaceDrawOrder::Normal, |look| match look {
                (_, Some(look)) => look.draw_order,
                (Some(look), None) => look.draw_order,
                (None, None) => SurfaceDrawOrder::Normal,
            });
        let known = orders.0.get(&entity).copied().unwrap_or_default();
        if order == known {
            continue;
        }
        if order == SurfaceDrawOrder::Normal {
            orders.0.remove(&entity);
        } else {
            orders.0.insert(entity, order);
        }
    }
}

fn extract_orders(main: Extract<Res<DrawOrders>>, mut orders: ResMut<DrawOrders>) {
    if main.is_changed() {
        orders.0.clone_from(&main.0);
    }
}

fn apply_orders(
    orders: Res<DrawOrders>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
) {
    if orders.0.is_empty() {
        return;
    }
    for phase in phases.0.values_mut() {
        // Stable, so the depth order holds within one draw order.
        phase
            .items
            .sort_by_key(|(_, entity), _| orders.0.get(&entity.id()).copied().unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A look can be replaced by the other kind, and an entity can go away.
    #[test]
    fn orders_follow_the_look_that_an_entity_has() {
        let mut app = App::new();
        app.init_resource::<DrawOrders>()
            .add_systems(Update, collect_orders);
        let behind = PbrLook {
            draw_order: SurfaceDrawOrder::Behind,
            ..default()
        };
        let entity = app.world_mut().spawn(behind).id();
        app.update();
        let order = |app: &App| app.world().resource::<DrawOrders>().0.get(&entity).copied();
        assert_eq!(order(&app), Some(SurfaceDrawOrder::Behind));

        let mut front = ShaderLook::new("s.wesl");
        front.draw_order = SurfaceDrawOrder::Front;
        app.world_mut()
            .entity_mut(entity)
            .remove::<PbrLook>()
            .insert(front);
        app.update();
        assert_eq!(order(&app), Some(SurfaceDrawOrder::Front));

        app.world_mut().despawn(entity);
        app.update();
        assert_eq!(order(&app), None);
    }
}
