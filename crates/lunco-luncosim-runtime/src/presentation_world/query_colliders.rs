//! The simulation's colliders, presented for the window's spatial queries.
//!
//! The window casts against the scene for its camera and its placement
//! tools through Avian's [`SpatialQuery`](avian3d::prelude::SpatialQuery),
//! which reads `Position`, `Rotation`, `Collider` and the [`ColliderTrees`].
//! The window runs no physics: the simulation sends each collider's shape,
//! layers and pose, and the window keeps Avian's trees itself through their
//! proxy API. A collider whose entity the window also builds (a prim, or a
//! content entity such as a celestial body) lands on that entity once its
//! [`GlobalEntityId`] binds; any other collider lands on an entity of its
//! own, under its body, so vessel filters that walk the hierarchy still
//! exclude it.
//!
//! A collider part the simulation keeps unregistered (an authored collider
//! child, a globe contact tile) stays unregistered: scripts, sensors and
//! contacts address its body. The mirror names such a part with an opaque
//! key of its own that only this boundary reads.

use super::{
    FeedApply, FeedMessage, PresentationFeed, held_rows::HeldRows, publish_presentation_feed,
};
use avian3d::collider_tree::{
    ColliderTree, ColliderTreeProxy, ColliderTreeProxyFlags, ColliderTreeProxyKey,
    ColliderTreeType, ColliderTrees,
};
use avian3d::prelude::{
    Collider, ColliderAabb, ColliderOf, CollisionLayers, Position, Rotation, SimpleCollider,
};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use lunco_core::{GlobalEntityId, Provenance};
use lunco_usd_bevy_scene::UsdPrimPath;

/// A collider's shape and membership, sent when it appears or changes.
#[derive(Clone)]
struct ColliderShapeRow {
    /// The body the collider is attached to, when the window builds no
    /// entity for the collider and the body is another entity: the window
    /// parents it there. Avian links a new collider to its body after the
    /// collider can already be queried, so this can appear later.
    parent: Option<GlobalEntityId>,
    /// The window builds the collider's entity itself (a prim, or a content
    /// entity) and binds its identity: the window waits for that entity.
    keyed: bool,
    tree: ColliderTreeType,
    layers: CollisionLayers,
    collider: Collider,
    position: Position,
    rotation: Rotation,
}

enum ColliderRow {
    Shape(ColliderShapeRow),
    Pose(Position, Rotation),
    Removed,
}

/// How a collider row names its collider across the boundary.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum ColliderKey {
    /// A registered collider entity.
    Registered(GlobalEntityId),
    /// An unregistered collider part, numbered by the simulation's mirror
    /// for as long as the part lives.
    Part(u64),
}

/// What the simulation last sent for one collider.
struct SentCollider {
    key: ColliderKey,
    tree: ColliderTreeType,
    parent: Option<GlobalEntityId>,
}

/// Present the simulation's colliders to the window's spatial queries.
pub fn mirror_query_colliders_to_presentation(app: &mut App) {
    app.add_systems(Last, send_query_colliders.before(publish_presentation_feed));
}

#[allow(clippy::type_complexity)]
fn send_query_colliders(
    colliders: Query<(
        Entity,
        Option<&GlobalEntityId>,
        Ref<Collider>,
        Ref<Position>,
        Ref<Rotation>,
        Ref<CollisionLayers>,
        Ref<ColliderTreeProxyKey>,
        Option<&ColliderOf>,
        Has<UsdPrimPath>,
        Option<&Provenance>,
    )>,
    ids: Query<&GlobalEntityId>,
    mut removed: RemovedComponents<Collider>,
    mut sent: Local<HashMap<Entity, SentCollider>>,
    mut next_part: Local<u64>,
    mut feed: ResMut<PresentationFeed>,
) {
    let mut rows: Vec<(ColliderKey, ColliderRow)> = Vec::new();
    for entity in removed.read() {
        if let Some(previous) = sent.remove(&entity) {
            rows.push((previous.key, ColliderRow::Removed));
        }
    }
    for (entity, id, collider, position, rotation, layers, proxy, body, prim, provenance) in
        &colliders
    {
        // A collider outside every tree is not queryable in the simulation
        // either.
        if *proxy == ColliderTreeProxyKey::PLACEHOLDER {
            if let Some(previous) = sent.remove(&entity) {
                rows.push((previous.key, ColliderRow::Removed));
            }
            continue;
        }
        let tree = proxy.tree_type();
        let previous = sent.get(&entity);
        let key = match (id, previous.map(|previous| previous.key)) {
            (Some(id), _) => ColliderKey::Registered(*id),
            (None, Some(part @ ColliderKey::Part(_))) => part,
            (None, _) => {
                *next_part += 1;
                ColliderKey::Part(*next_part)
            }
        };
        let keyed =
            id.is_some() && (prim || matches!(provenance, Some(Provenance::Content { .. })));
        let parent = body
            .map(|body| body.body)
            .filter(|body| *body != entity && !keyed)
            .and_then(|body| ids.get(body).ok().copied());
        let reshaped = match previous {
            Some(previous) => {
                previous.key != key
                    || previous.tree != tree
                    || previous.parent != parent
                    || collider.is_changed()
                    || layers.is_changed()
            }
            None => true,
        };
        if reshaped {
            if let Some(previous) = previous
                && previous.key != key
            {
                rows.push((previous.key, ColliderRow::Removed));
            }
            sent.insert(entity, SentCollider { key, tree, parent });
            rows.push((
                key,
                ColliderRow::Shape(ColliderShapeRow {
                    parent,
                    keyed,
                    tree,
                    layers: *layers,
                    collider: Collider::clone(&collider),
                    position: *position,
                    rotation: *rotation,
                }),
            ));
        } else if position.is_changed() || rotation.is_changed() {
            rows.push((key, ColliderRow::Pose(*position, *rotation)));
        }
    }
    if rows.is_empty() {
        return;
    }
    feed.send(FeedMessage::Apply(FeedApply(Box::new(
        move |world: &mut World| apply_query_colliders(world, rows),
    ))));
}

/// A collider presented to this World's spatial queries.
struct Replica {
    entity: Entity,
    key: ColliderTreeProxyKey,
    /// The window created the entity for a collider it builds no entity for.
    standalone: bool,
}

/// The simulation's colliders, each with its newest pose, and the window's
/// replica of each one whose entity is bound.
#[derive(Resource, Default)]
struct QueryColliderReplicas {
    shapes: HeldRows<ColliderKey, ColliderShapeRow>,
    presented: HashMap<ColliderKey, Replica>,
}

/// An entity the window created for a collider it builds no entity for.
#[derive(Component)]
struct StandaloneQueryCollider;

/// The trees an apply pass changed, finished once at its end.
#[derive(Default)]
struct TreeEdits {
    restructured: HashSet<ColliderTreeType>,
    moved: HashSet<ColliderTreeType>,
}

fn apply_query_colliders(world: &mut World, rows: Vec<(ColliderKey, ColliderRow)>) {
    if !world.contains_resource::<QueryColliderReplicas>() {
        world.init_resource::<QueryColliderReplicas>();
        world.init_resource::<ColliderTrees>();
        world.add_observer(apply_query_colliders_on_bind);
    }
    let mut edits = TreeEdits::default();
    for (id, row) in rows {
        match row {
            ColliderRow::Shape(shape) => {
                let ids = registered(id).into_iter().chain(shape.parent);
                world
                    .resource_mut::<QueryColliderReplicas>()
                    .shapes
                    .hold(id, shape, ids);
                present_collider(world, id, &mut edits);
            }
            ColliderRow::Pose(position, rotation) => {
                pose_collider(world, id, position, rotation, &mut edits)
            }
            ColliderRow::Removed => {
                world
                    .resource_mut::<QueryColliderReplicas>()
                    .shapes
                    .release(&id);
                retire_collider(world, id, &mut edits);
            }
        }
    }
    finish_tree_edits(world, edits);
}

fn registered(key: ColliderKey) -> Option<GlobalEntityId> {
    match key {
        ColliderKey::Registered(id) => Some(id),
        ColliderKey::Part(_) => None,
    }
}

fn resolve(world: &World, id: &GlobalEntityId) -> Option<Entity> {
    world
        .resource::<lunco_core::GlobalEntityIndex>()
        .resolve(id)
        .filter(|entity| world.get_entity(*entity).is_ok())
}

/// Place the shape held under `id` on its entity and in its tree, once the
/// entities it names are bound.
fn present_collider(world: &mut World, id: ColliderKey, edits: &mut TreeEdits) {
    let Some(shape) = world
        .resource::<QueryColliderReplicas>()
        .shapes
        .get(&id)
        .cloned()
    else {
        return;
    };
    let parent = match shape.parent.map(|parent| resolve(world, &parent)) {
        Some(None) => {
            retire_collider(world, id, edits);
            return;
        }
        Some(parent) => parent,
        None => None,
    };
    let existing = world
        .resource_mut::<QueryColliderReplicas>()
        .presented
        .remove(&id)
        .filter(|replica| world.get_entity(replica.entity).is_ok());
    let (entity, standalone) = match existing {
        Some(replica) => {
            restructure(world, replica.key.tree_type(), edits).remove_proxy(replica.key.id());
            (replica.entity, replica.standalone)
        }
        None if shape.keyed => match registered(id).and_then(|id| resolve(world, &id)) {
            Some(entity) => (entity, false),
            None => return,
        },
        None => (world.spawn(StandaloneQueryCollider).id(), true),
    };
    if standalone {
        let mut entity = world.entity_mut(entity);
        match parent {
            Some(parent) => entity.insert(ChildOf(parent)),
            None => entity.remove::<ChildOf>(),
        };
    }
    let aabb = shape.collider.aabb(shape.position.0, shape.rotation, 0.0);
    let proxy = ColliderTreeProxy {
        collider: entity,
        body: None,
        layers: shape.layers,
        flags: ColliderTreeProxyFlags::default(),
    };
    let proxy_id = restructure(world, shape.tree, edits).add_proxy(aabb.into(), proxy);
    let key = ColliderTreeProxyKey::new(proxy_id, shape.tree);
    world.entity_mut(entity).insert((
        shape.collider,
        shape.position,
        shape.rotation,
        shape.layers,
        aabb,
    ));
    world
        .resource_mut::<QueryColliderReplicas>()
        .presented
        .insert(
            id,
            Replica {
                entity,
                key,
                standalone,
            },
        );
}

fn pose_collider(
    world: &mut World,
    id: ColliderKey,
    position: Position,
    rotation: Rotation,
    edits: &mut TreeEdits,
) {
    let mut replicas = world.resource_mut::<QueryColliderReplicas>();
    if let Some(shape) = replicas.shapes.get_mut(&id) {
        shape.position = position;
        shape.rotation = rotation;
    }
    let Some(replica) = replicas.presented.get(&id) else {
        return;
    };
    let (entity, key) = (replica.entity, replica.key);
    let Ok(mut presented) = world.get_entity_mut(entity) else {
        retire_collider(world, id, edits);
        return;
    };
    let Some(collider) = presented.get::<Collider>() else {
        return;
    };
    let aabb = collider.aabb(position.0, rotation, 0.0);
    presented.insert((position, rotation, aabb));
    world
        .resource_mut::<ColliderTrees>()
        .tree_for_type_mut(key.tree_type())
        .set_proxy_aabb(key.id(), aabb.into());
    edits.moved.insert(key.tree_type());
}

fn retire_collider(world: &mut World, id: ColliderKey, edits: &mut TreeEdits) {
    let Some(replica) = world
        .resource_mut::<QueryColliderReplicas>()
        .presented
        .remove(&id)
    else {
        return;
    };
    restructure(world, replica.key.tree_type(), edits).remove_proxy(replica.key.id());
    let Ok(mut entity) = world.get_entity_mut(replica.entity) else {
        return;
    };
    if replica.standalone {
        entity.despawn();
    } else {
        entity.remove::<(Collider, Position, Rotation, ColliderAabb)>();
    }
}

/// The tree a proxy is added to or removed from in this pass. Inserting or
/// removing a leaf refits its ancestors, which needs every AABB the pass
/// already moved in that tree refit first.
fn restructure<'w>(
    world: &'w mut World,
    tree_type: ColliderTreeType,
    edits: &mut TreeEdits,
) -> Mut<'w, ColliderTree> {
    let mut tree = world
        .resource_mut::<ColliderTrees>()
        .map_unchanged(|trees| trees.tree_for_type_mut(tree_type));
    if edits.moved.remove(&tree_type) {
        tree.refit_all();
    }
    edits.restructured.insert(tree_type);
    tree
}

/// Rebuild each tree whose proxies changed and refit each whose proxies only
/// moved. No broad phase runs here, so the move lists are cleared.
fn finish_tree_edits(world: &mut World, edits: TreeEdits) {
    if edits.restructured.is_empty() && edits.moved.is_empty() {
        return;
    }
    let mut trees = world.resource_mut::<ColliderTrees>();
    for tree_type in &edits.restructured {
        let tree = trees.tree_for_type_mut(*tree_type);
        tree.rebuild_full();
        tree.moved_proxies.clear();
    }
    for tree_type in edits.moved.difference(&edits.restructured) {
        let tree = trees.tree_for_type_mut(*tree_type);
        tree.refit_all();
        tree.moved_proxies.clear();
    }
}

/// Present the colliders that name this identity on the entity it binds to:
/// the collider's own entity, or the body a collider without one hangs under.
fn apply_query_colliders_on_bind(bound: On<Insert<GlobalEntityId>>, mut commands: Commands) {
    let entity = bound.entity;
    commands.queue(move |world: &mut World| {
        let Some(id) = world.get::<GlobalEntityId>(entity).copied() else {
            return;
        };
        let mut edits = TreeEdits::default();
        for key in world.resource::<QueryColliderReplicas>().shapes.naming(id) {
            let presented = world
                .resource::<QueryColliderReplicas>()
                .presented
                .get(&key)
                .map(|replica| replica.entity);
            let current = presented.is_some_and(|presented| {
                presented == entity
                    || world
                        .get::<ChildOf>(presented)
                        .is_some_and(|parent| parent.parent() == entity)
            });
            if !current {
                retire_collider(world, key, &mut edits);
                present_collider(world, key, &mut edits);
            }
        }
        finish_tree_edits(world, edits);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use avian3d::prelude::{SpatialQuery, SpatialQueryFilter};
    use bevy::ecs::system::SystemState;
    use bevy::math::DVec3;
    use crossbeam_channel::Receiver;

    fn mirror() -> (App, App, Receiver<FeedMessage>) {
        let (end, link) = super::super::presentation_channel();
        let mut simulation = App::new();
        simulation
            .insert_resource(end.feed)
            .add_systems(Update, send_query_colliders);
        let mut window = App::new();
        window.init_resource::<lunco_core::GlobalEntityIndex>();
        (simulation, window, link.receiver)
    }

    fn publish(simulation: &mut App, window: &mut App, receiver: &Receiver<FeedMessage>) {
        simulation.update();
        let world = window.world_mut();
        while let Ok(message) = receiver.try_recv() {
            if let FeedMessage::Apply(apply) = message {
                (apply.0)(world);
            }
        }
        world.flush();
    }

    /// A unit cube collider in the dynamic tree, as the simulation's
    /// collider backend leaves it once its proxy exists.
    fn cube(id: u64, x: f64) -> impl Bundle {
        (
            GlobalEntityId::from_raw(id),
            Collider::cuboid(1.0, 1.0, 1.0),
            Position(DVec3::new(x, 0.0, 0.0)),
            Rotation(Quat::IDENTITY),
            ColliderTreeProxyKey::new(
                avian3d::collider_tree::ProxyId::new(0),
                ColliderTreeType::Dynamic,
            ),
        )
    }

    /// The entity hit by a ray from the origin along +X.
    fn hit(window: &mut App) -> Option<Entity> {
        let world = window.world_mut();
        let mut state = SystemState::<SpatialQuery>::new(world);
        let query = state.get(world).ok()?;
        query
            .cast_ray(
                DVec3::ZERO,
                Dir3::X,
                100.0,
                true,
                &SpatialQueryFilter::default(),
            )
            .map(|hit| hit.entity)
    }

    #[test]
    fn the_window_casts_against_presented_colliders_as_they_move_and_retire() {
        let (mut simulation, mut window, receiver) = mirror();
        let near = simulation.world_mut().spawn(cube(1, 5.0)).id();
        simulation.world_mut().spawn(cube(2, 10.0));
        publish(&mut simulation, &mut window, &receiver);
        let presented = |window: &App, id| {
            window
                .world()
                .resource::<QueryColliderReplicas>()
                .presented
                .get(&ColliderKey::Registered(GlobalEntityId::from_raw(id)))
                .map(|replica| replica.entity)
        };
        let (first, second) = (presented(&window, 1), presented(&window, 2));
        assert!(first.is_some() && second.is_some());
        assert_eq!(hit(&mut window), first);

        // The near collider moves out of the ray: the far one is hit.
        simulation.world_mut().get_mut::<Position>(near).unwrap().0 = DVec3::new(5.0, 50.0, 0.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(hit(&mut window), second);

        simulation.world_mut().entity_mut(near).despawn();
        publish(&mut simulation, &mut window, &receiver);
        assert!(window.world().get_entity(first.unwrap()).is_err());
        assert_eq!(hit(&mut window), second);
    }

    #[test]
    fn a_structural_edit_after_a_move_in_one_pass_keeps_the_tree_fitted() {
        // A pass poses a run of leaves and then reshapes a leaf outside the
        // run: its proxy leaves and rejoins the tree. Every split of the run,
        // each on a freshly built tree.
        const LEAVES: usize = 24;
        // Coincident leaves: removing one leaves every ancestor's bounds
        // unchanged up to one that holds a moved leaf.
        let leaf = |lift: f64| ColliderAabb::new(DVec3::new(0.0, lift, 0.0), Vec3::splat(0.5));
        for moved in 1..LEAVES {
            for edited in moved..LEAVES {
                let mut world = World::new();
                world.init_resource::<ColliderTrees>();
                let proxies: Vec<_> = {
                    let mut trees = world.resource_mut::<ColliderTrees>();
                    let tree = trees.tree_for_type_mut(ColliderTreeType::Dynamic);
                    let proxies = (0..LEAVES)
                        .map(|_| {
                            tree.add_proxy(
                                leaf(0.0).into(),
                                ColliderTreeProxy {
                                    collider: Entity::PLACEHOLDER,
                                    body: None,
                                    layers: CollisionLayers::default(),
                                    flags: ColliderTreeProxyFlags::default(),
                                },
                            )
                        })
                        .collect();
                    tree.rebuild_full();
                    proxies
                };
                let mut edits = TreeEdits::default();
                for proxy in proxies.iter().take(moved) {
                    world
                        .resource_mut::<ColliderTrees>()
                        .tree_for_type_mut(ColliderTreeType::Dynamic)
                        .set_proxy_aabb(*proxy, leaf(0.25).into());
                }
                edits.moved.insert(ColliderTreeType::Dynamic);
                let mut tree = restructure(&mut world, ColliderTreeType::Dynamic, &mut edits);
                let proxy = tree.remove_proxy(proxies[edited]).unwrap();
                tree.add_proxy(leaf(0.0).into(), proxy);
                finish_tree_edits(&mut world, edits);
            }
        }
    }

    #[test]
    fn an_unregistered_collider_part_hangs_under_its_body_and_follows_it() {
        let (mut simulation, mut window, receiver) = mirror();
        let body = simulation
            .world_mut()
            .spawn(GlobalEntityId::from_raw(7))
            .id();
        let part = simulation.world_mut().spawn(cube(0, 5.0)).id();
        simulation
            .world_mut()
            .entity_mut(part)
            .remove::<GlobalEntityId>()
            .insert(ColliderOf { body });
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(hit(&mut window), None, "the part waits for its body");

        let presented_body = window.world_mut().spawn(GlobalEntityId::from_raw(7)).id();
        window.world_mut().flush();
        let hit_part = hit(&mut window).expect("the part is presented");
        assert_eq!(
            window.world().get::<ChildOf>(hit_part).map(ChildOf::parent),
            Some(presented_body)
        );

        // The part keeps its key as it moves, and retires with its collider.
        simulation.world_mut().get_mut::<Position>(part).unwrap().0 = DVec3::new(5.0, 50.0, 0.0);
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(hit(&mut window), None);
        assert_eq!(
            window
                .world()
                .resource::<QueryColliderReplicas>()
                .presented
                .len(),
            1
        );
        simulation.world_mut().entity_mut(part).despawn();
        publish(&mut simulation, &mut window, &receiver);
        assert!(window.world().get_entity(hit_part).is_err());
    }

    #[test]
    fn a_part_moves_under_its_body_when_the_simulation_links_it_late() {
        let (mut simulation, mut window, receiver) = mirror();
        let body = simulation
            .world_mut()
            .spawn(GlobalEntityId::from_raw(7))
            .id();
        let presented_body = window.world_mut().spawn(GlobalEntityId::from_raw(7)).id();
        window.world_mut().flush();
        let part = simulation.world_mut().spawn(cube(0, 5.0)).id();
        simulation
            .world_mut()
            .entity_mut(part)
            .remove::<GlobalEntityId>();
        publish(&mut simulation, &mut window, &receiver);
        let hit_part = hit(&mut window).expect("the part is presented");
        assert!(window.world().get::<ChildOf>(hit_part).is_none());

        simulation
            .world_mut()
            .entity_mut(part)
            .insert(ColliderOf { body });
        publish(&mut simulation, &mut window, &receiver);
        let hit_part = hit(&mut window).expect("the part stays presented");
        assert_eq!(
            window.world().get::<ChildOf>(hit_part).map(ChildOf::parent),
            Some(presented_body),
            "a camera following the body excludes its parts by hierarchy"
        );
    }

    #[test]
    fn a_content_collider_waits_for_the_window_entity_built_from_that_content() {
        let (mut simulation, mut window, receiver) = mirror();
        let moon = lunco_core::identity::content("celestial", "ephemeris", "/301");
        simulation.world_mut().spawn((cube(4, 5.0), moon.clone()));
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(hit(&mut window), None, "no stand-in entity is created");

        let body = window
            .world_mut()
            .spawn((moon, GlobalEntityId::from_raw(4)))
            .id();
        window.world_mut().flush();
        assert_eq!(hit(&mut window), Some(body));
    }

    #[test]
    fn a_prim_collider_waits_for_its_presentation_entity() {
        let (mut simulation, mut window, receiver) = mirror();
        simulation.world_mut().spawn((
            cube(3, 5.0),
            UsdPrimPath {
                stage_handle: Handle::default(),
                path: "/Rock".into(),
            },
        ));
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(hit(&mut window), None);

        let rock = window.world_mut().spawn(GlobalEntityId::from_raw(3)).id();
        window.world_mut().flush();
        assert_eq!(hit(&mut window), Some(rock));
    }

    #[test]
    fn a_collider_returns_at_its_newest_pose_on_a_prim_built_again() {
        let (mut simulation, mut window, receiver) = mirror();
        let prim = UsdPrimPath {
            stage_handle: Handle::default(),
            path: "/Rock".into(),
        };
        let collider = simulation.world_mut().spawn((cube(3, 5.0), prim)).id();
        let rock = window.world_mut().spawn(GlobalEntityId::from_raw(3)).id();
        window.world_mut().flush();
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(hit(&mut window), Some(rock));

        // It leaves the ray while the window has no entity for it.
        window.world_mut().despawn(rock);
        *simulation
            .world_mut()
            .get_mut::<Position>(collider)
            .unwrap() = Position(DVec3::new(5.0, 9.0, 0.0));
        publish(&mut simulation, &mut window, &receiver);
        let rebuilt = window.world_mut().spawn(GlobalEntityId::from_raw(3)).id();
        window.world_mut().flush();
        assert_eq!(hit(&mut window), None, "not at the pose it had before");

        *simulation
            .world_mut()
            .get_mut::<Position>(collider)
            .unwrap() = Position(DVec3::new(5.0, 0.0, 0.0));
        publish(&mut simulation, &mut window, &receiver);
        assert_eq!(hit(&mut window), Some(rebuilt));
        let proxies = |window: &App| {
            window
                .world()
                .resource::<ColliderTrees>()
                .tree_for_type(ColliderTreeType::Dynamic)
                .proxies
                .len()
        };
        assert_eq!(proxies(&window), 1, "the old entity left no proxy");
    }
}
