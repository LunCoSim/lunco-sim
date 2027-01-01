//! The meshes under each pointer, for clicks, drags and hovering in the scene.
//!
//! A cast looks at every mesh of the scene, and `bevy_picking` wants the hits
//! again in every frame. So the backend casts at once when a pointer moves, presses
//! or scrolls. Under a still pointer only the scene can move: it casts
//! [`STILL_POINTER_CASTS_PER_SECOND`] times a second and repeats the hits in
//! between. A camera without render layers, as those of the interface are, shows no
//! mesh and gets no cast.

use std::time::Duration;

use bevy::camera::visibility::RenderLayers;
use bevy::picking::PickingSystems;
use bevy::picking::backend::ray::{RayId, RayMap};
use bevy::picking::backend::{HitData, PointerHits};
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use bevy::picking::pointer::PointerInput;
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::time::Real;
use lunco_render::MergedPiece;

const STILL_POINTER_CASTS_PER_SECOND: f64 = 30.0;

pub(super) fn install(app: &mut App) {
    app.add_systems(PreUpdate, emit_mesh_hits.in_set(PickingSystems::Backend));
}

#[derive(Default)]
struct LastCast {
    at: Option<Duration>,
    rays: HashSet<RayId>,
    hits: Vec<PointerHits>,
}

fn emit_mesh_hits(
    time: Res<Time<Real>>,
    ray_map: Res<RayMap>,
    cameras: Query<(&Camera, Option<&RenderLayers>)>,
    objects: Query<(Option<&Pickable>, Option<&RenderLayers>)>,
    pieces: Query<&MergedPiece>,
    mut inputs: MessageReader<PointerInput>,
    mut ray_cast: MeshRayCast,
    mut output: MessageWriter<PointerHits>,
    mut last: Local<LastCast>,
) {
    let acted = inputs.read().count() > 0;
    let rays: HashSet<RayId> = ray_map
        .map
        .keys()
        .filter(|ray| {
            cameras
                .get(ray.camera)
                .is_ok_and(|(_, layers)| layers != Some(&RenderLayers::none()))
        })
        .copied()
        .collect();

    let interval = Duration::from_secs_f64(1.0 / STILL_POINTER_CASTS_PER_SECOND);
    let due = last.at.is_none_or(|at| time.elapsed() >= at + interval);
    if acted || due || rays != last.rays {
        last.hits.clear();
        for ray in &rays {
            let Ok((camera, camera_layers)) = cameras.get(ray.camera) else {
                continue;
            };
            let camera_layers = camera_layers.cloned().unwrap_or_default();
            let settings = MeshRayCastSettings {
                visibility: RayCastVisibility::VisibleInView,
                filter: &|entity| {
                    objects.get(entity).is_ok_and(|(pickable, layers)| {
                        pickable.is_none_or(|pickable| pickable.is_hoverable)
                            && camera_layers.intersects(layers.unwrap_or_default())
                    })
                },
                early_exit_test: &|entity| {
                    objects.get(entity).is_ok_and(|(pickable, _)| {
                        pickable.is_some_and(|pickable| pickable.should_block_lower)
                    })
                },
            };
            let picks: Vec<_> = ray_cast
                .cast_ray(ray_map.map[ray], &settings)
                .iter()
                .map(|(entity, hit)| {
                    // A merged piece stands for the part that owns the triangle.
                    let part = pieces
                        .get(*entity)
                        .ok()
                        .and_then(|piece| piece.part_at(hit.triangle_index?));
                    let entity = part.unwrap_or(*entity);
                    let (point, normal) = (Some(hit.point), Some(hit.normal));
                    let hit = HitData::new(ray.camera, hit.distance, point, normal);
                    (entity, hit)
                })
                .collect();
            if !picks.is_empty() {
                let order = camera.order as f32;
                last.hits.push(PointerHits::new(ray.pointer, picks, order));
            }
        }
        last.at = Some(time.elapsed());
        last.rays = rays;
    } else {
        // An object may have left the scene since the cast.
        for hits in &mut last.hits {
            hits.picks.retain(|(entity, _)| objects.contains(*entity));
        }
        last.hits.retain(|hits| !hits.picks.is_empty());
    }
    output.write_batch(last.hits.iter().cloned());
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::{Assets, RenderAssetUsages};
    use bevy::camera::NormalizedRenderTarget;
    use bevy::camera::primitives::Aabb;
    use bevy::camera::visibility::{InheritedVisibility, ViewVisibility};
    use bevy::mesh::{Indices, PrimitiveTopology};
    use bevy::picking::pointer::{Location, PointerAction, PointerId};

    fn hit_entities(app: &mut App) -> Vec<Entity> {
        app.world_mut()
            .resource_mut::<Messages<PointerHits>>()
            .clear();
        app.update();
        let hits = app.world().resource::<Messages<PointerHits>>();
        hits.iter_current_update_messages()
            .flat_map(|hits| hits.picks.iter().map(|(entity, _)| *entity))
            .collect()
    }

    fn pass(app: &mut App, seconds: f64) {
        let mut time = app.world_mut().resource_mut::<Time<Real>>();
        time.update_with_duration(Duration::from_secs_f64(seconds));
    }

    #[test]
    fn a_still_pointer_repeats_its_hits_and_an_input_casts_at_once() {
        let mut app = App::new();
        app.add_plugins(bevy::app::TaskPoolPlugin::default())
            .init_resource::<Assets<Mesh>>()
            .init_resource::<RayMap>()
            .init_resource::<Time<Real>>()
            .add_message::<PointerHits>()
            .add_message::<PointerInput>();
        install(&mut app);
        // The clock only starts with its first update.
        pass(&mut app, 0.0);
        let mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::MAIN_WORLD,
        )
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
        )
        .with_inserted_indices(Indices::U32(vec![0, 1, 2]));
        let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
        let world = app.world_mut();
        let object = world
            .spawn((
                Mesh3d(mesh),
                Aabb::from_min_max(Vec3::new(-1., -1., -0.01), Vec3::new(1., 1., 0.01)),
                GlobalTransform::IDENTITY,
                InheritedVisibility::VISIBLE,
                ViewVisibility::VISIBLE,
            ))
            .id();
        let scene = world.spawn(Camera::default()).id();
        let interface = world.spawn((Camera::default(), RenderLayers::none())).id();
        let ray = Ray3d::new(Vec3::Z * 5.0, Dir3::NEG_Z);
        let map = &mut world.resource_mut::<RayMap>().map;
        map.insert(RayId::new(interface, PointerId::Mouse), ray);
        assert!(
            hit_entities(&mut app).is_empty(),
            "no mesh for the interface"
        );
        let world = app.world_mut();
        let map = &mut world.resource_mut::<RayMap>().map;
        map.insert(RayId::new(scene, PointerId::Mouse), ray);
        assert_eq!(hit_entities(&mut app), [object]);

        let part = app.world_mut().spawn_empty().id();
        let piece = MergedPiece {
            parts: vec![(0, part)],
        };
        app.world_mut().entity_mut(object).insert(piece);
        pass(&mut app, 0.05);
        assert_eq!(hit_entities(&mut app), [part], "a piece names its part");
        app.world_mut().entity_mut(object).remove::<MergedPiece>();
        pass(&mut app, 0.05);
        assert_eq!(hit_entities(&mut app), [object]);

        let away = GlobalTransform::from_xyz(9.0, 0.0, 0.0);
        *app.world_mut().get_mut(object).unwrap() = away;
        pass(&mut app, 0.01);
        assert_eq!(hit_entities(&mut app), [object], "repeated");
        pass(&mut app, 0.03);
        assert!(hit_entities(&mut app).is_empty(), "cast again");

        *app.world_mut().get_mut(object).unwrap() = GlobalTransform::IDENTITY;
        assert!(hit_entities(&mut app).is_empty(), "repeated");
        app.world_mut().write_message(PointerInput::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 1,
                    height: 1,
                },
                position: Vec2::ZERO,
            },
            PointerAction::Press(PointerButton::Primary),
        ));
        assert_eq!(hit_entities(&mut app), [object], "a press casts at once");

        app.world_mut().despawn(object);
        assert!(
            hit_entities(&mut app).is_empty(),
            "a removed object is gone"
        );
    }
}
