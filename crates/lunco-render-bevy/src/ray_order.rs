//! A fixed order for the path tracer's lights and media.
//!
//! Which light a random number picks depends on the light's place in the list.
//! The place comes from the prim path, not from the order in which entities
//! were made, so two runs of one take have the same noise.

use bevy::prelude::*;
use bevy::solari::scene::{RaytracingLight, RaytracingMedium, RaytracingMesh3d, RaytracingOrder};
use lunco_usd_bevy_scene::UsdPrimPath;

/// What names an entity: its prim, else its name and its parent.
type Named = (
    Option<&'static UsdPrimPath>,
    Option<&'static Name>,
    Option<&'static ChildOf>,
);

/// The prim path of an entity, or of the nearest ancestor that has one followed
/// by the names below it. An entity without either has no key.
fn order_key(entity: Entity, subjects: &Query<Named>) -> Option<String> {
    let mut names = Vec::new();
    let mut at = Some(entity);
    let mut prim = None;
    while let Some((path, name, parent)) = at.and_then(|entity| subjects.get(entity).ok()) {
        if let Some(path) = path {
            prim = Some(path.path.as_str());
            break;
        }
        names.extend(name.map(Name::as_str));
        at = parent.map(ChildOf::parent);
    }
    let mut parts: Vec<&str> = prim.into_iter().collect();
    parts.extend(names.into_iter().rev());
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Write the keys of traced objects that have none, or whose own name changed.
pub(crate) fn order_ray_scene(
    unordered: Query<
        (Entity, Option<&RaytracingOrder>),
        (
            Or<(
                With<RaytracingMesh3d>,
                With<RaytracingLight>,
                With<RaytracingMedium>,
                With<DirectionalLight>,
            )>,
            Or<(
                Without<RaytracingOrder>,
                Changed<UsdPrimPath>,
                Changed<Name>,
                Changed<ChildOf>,
            )>,
        ),
    >,
    subjects: Query<Named>,
    mut commands: Commands,
) {
    for (entity, current) in &unordered {
        let Some(key) = order_key(entity, &subjects) else {
            continue;
        };
        if current.is_none_or(|current| current.0 != key) {
            commands.entity(entity).try_insert(RaytracingOrder(key));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_is_ordered_by_its_prim_and_the_names_below_it() {
        let mut app = App::new();
        app.add_systems(Update, order_ray_scene);
        let prim = app
            .world_mut()
            .spawn(UsdPrimPath {
                stage_handle: default(),
                path: "/World/Lamp".into(),
            })
            .id();
        let holder = app.world_mut().spawn(ChildOf(prim)).id();
        let light = app
            .world_mut()
            .spawn((RaytracingLight, Name::new("Bulb"), ChildOf(holder)))
            .id();
        let nameless = app.world_mut().spawn(RaytracingLight).id();
        app.update();

        let key = |app: &App, entity| {
            app.world()
                .get::<RaytracingOrder>(entity)
                .map(|order| order.0.clone())
        };
        assert_eq!(key(&app, light).as_deref(), Some("/World/Lamp/Bulb"));
        assert_eq!(key(&app, nameless), None);

        app.world_mut().entity_mut(light).insert(Name::new("Tube"));
        app.update();
        assert_eq!(key(&app, light).as_deref(), Some("/World/Lamp/Tube"));
    }
}
