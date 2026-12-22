//! Simulation producer for per-tick wheel support contacts.
//!
//! Each integrated tick, after wheel ray results are written, this observes
//! the static support under every realized wheel and appends one
//! [`WheelSupportTick`] to [`WheelSupportContacts`] when a consumer installed
//! that queue. Raycast wheels use the suspension solver's first
//! nondegenerate hit; physical wheels use the impulse-weighted touching
//! manifold of their strongest static support.

use avian3d::prelude::{ColliderOf, Collisions, Position, RayHits, RigidBody, Rotation};
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_core::{GlobalEntityId, MobilityRoot};
use lunco_mobility::support_contacts::{
    WheelSupportContacts, WheelSupportSample, WheelSupportTick,
};
use lunco_mobility::wheel_kinematics::wheel_hub_pose;
use lunco_mobility::{
    Suspension, WheelBodyMount, WheelRaycast, WheelRaycastResultsSet, raycast_contact_point,
};
use lunco_spatial::coords::{GridPos, GridRot};
use lunco_terrain_surface::{ColliderTileOf, DemHeightField};
use lunco_usd_sim_core::PhysicalWheel;
use std::collections::{HashMap, HashSet};

/// Supports steeper than this (normal `y` below it) are walls, not ground.
const MIN_SUPPORT_NORMAL_Y: f64 = 0.2;

/// A contact before its entities are mapped to stable ids.
struct Contact {
    point: DVec3,
    normal: DVec3,
    support: Entity,
    terrain: bool,
}

fn mobility_root(
    entity: Entity,
    roots: &Query<(), With<MobilityRoot>>,
    parents: &Query<&ChildOf>,
) -> Option<Entity> {
    let mut current = entity;
    let mut visited = HashSet::new();
    loop {
        if roots.contains(current) {
            return Some(current);
        }
        if !visited.insert(current) {
            return None;
        }
        current = parents.get(current).ok()?.parent();
    }
}

fn support_normal(normal: DVec3) -> Option<DVec3> {
    let normal = normal.normalize_or_zero();
    (normal.is_finite() && normal.length_squared() > 1.0e-12 && normal.y >= MIN_SUPPORT_NORMAL_Y)
        .then_some(normal)
}

fn static_body_for_collider(
    collider: Entity,
    bodies: &Query<&RigidBody>,
    collider_of: &Query<&ColliderOf>,
) -> Option<Entity> {
    let body = collider_of.get(collider).map_or(collider, |c| c.body);
    bodies
        .get(body)
        .is_ok_and(RigidBody::is_static)
        .then_some(body)
}

/// The support that owns a contact: the DEM terrain for a terrain tile,
/// otherwise the static body.
fn support_owner(
    collider: Entity,
    body: Entity,
    tiles: &Query<&ColliderTileOf>,
    terrains: &Query<(), With<DemHeightField>>,
) -> (Entity, bool) {
    let terrain = tiles
        .get(collider)
        .or_else(|_| tiles.get(body))
        .map(|tile| tile.0)
        .ok()
        .or_else(|| terrains.contains(body).then_some(body));
    (terrain.unwrap_or(body), terrain.is_some())
}

#[allow(clippy::too_many_arguments)]
fn raycast_contact(
    wheel: &WheelRaycast,
    suspension: &Suspension,
    hits: &RayHits,
    mount: &WheelBodyMount,
    bodies: &Query<(&Position, &Rotation)>,
    rigid_bodies: &Query<&RigidBody>,
    collider_of: &Query<&ColliderOf>,
    tiles: &Query<&ColliderTileOf>,
    terrains: &Query<(), With<DemHeightField>>,
) -> Option<Contact> {
    if !wheel.last_normal_force.is_finite() || wheel.last_normal_force < 1.0 {
        return None;
    }
    // Select the same first nondegenerate hit as the suspension solver. A
    // rejected foreground hit never gives a farther surface contact authority.
    let hit = hits
        .iter_sorted()
        .find(|h| h.normal.is_finite() && h.normal.length_squared() > 1.0e-12)?;
    if !hit.distance.is_finite() || f64::from(hit.distance) >= suspension.rest_length {
        return None;
    }
    let support_body = static_body_for_collider(hit.entity, rigid_bodies, collider_of)?;
    let normal = support_normal(hit.normal.as_dvec3())?;
    let (position, rotation) = bodies.get(mount.body).ok()?;
    let (hub, heading) = wheel_hub_pose(
        GridPos(position.0),
        GridRot(rotation.0.as_dquat()),
        mount.local.translation,
        mount.local.rotation * wheel.heading_rotation,
    );
    if (heading.0 * DVec3::Y).dot(normal) <= MIN_SUPPORT_NORMAL_Y {
        return None;
    }
    let point = raycast_contact_point(
        hub.0,
        heading.0,
        suspension.rest_length,
        wheel.wheel_radius,
        f64::from(hit.distance),
    );
    let (support, terrain) = support_owner(hit.entity, support_body, tiles, terrains);
    point.is_finite().then_some(Contact {
        point,
        normal,
        support,
        terrain,
    })
}

fn physical_wheel_contact(
    collisions: &Collisions,
    wheel: Entity,
    bodies: &Query<&RigidBody>,
    collider_of: &Query<&ColliderOf>,
    tiles: &Query<&ColliderTileOf>,
    terrains: &Query<(), With<DemHeightField>>,
) -> Option<Contact> {
    let mut supports: HashMap<Entity, (DVec3, DVec3, f64, bool)> = HashMap::new();
    for pair in collisions.collisions_with(wheel) {
        if !pair.is_touching() {
            continue;
        }
        let first = pair.body1 == Some(wheel);
        if !first && pair.body2 != Some(wheel) {
            continue;
        }
        let collider = if first {
            pair.collider2
        } else {
            pair.collider1
        };
        let Some(body) = static_body_for_collider(collider, bodies, collider_of) else {
            continue;
        };
        let (support, terrain) = support_owner(collider, body, tiles, terrains);
        for manifold in &pair.manifolds {
            let Some(normal) = lunco_mobility::contact_normal_for_body(pair, manifold, wheel)
                .and_then(support_normal)
            else {
                continue;
            };
            for point in &manifold.points {
                let impulse = f64::from(point.normal_impulse);
                if impulse.is_finite() && impulse > 0.0 && point.point.is_finite() {
                    let sum =
                        supports
                            .entry(support)
                            .or_insert((DVec3::ZERO, DVec3::ZERO, 0.0, terrain));
                    sum.0 += point.point * impulse;
                    sum.1 += normal * impulse;
                    sum.2 += impulse;
                }
            }
        }
    }
    let (support, (point, normal, impulse, terrain)) =
        supports.into_iter().max_by(|(a, x), (b, y)| {
            x.2.total_cmp(&y.2)
                .then_with(|| a.to_bits().cmp(&b.to_bits()))
        })?;
    let point = point / impulse;
    let normal = support_normal(normal / impulse)?;
    point.is_finite().then_some(Contact {
        point,
        normal,
        support,
        terrain,
    })
}

#[allow(clippy::too_many_arguments)]
fn observe_wheel_supports(
    contacts: Option<ResMut<WheelSupportContacts>>,
    tick: Res<lunco_core_runtime::SimTick>,
    roots: Query<(), With<MobilityRoot>>,
    parents: Query<&ChildOf>,
    ids: Query<&GlobalEntityId>,
    bodies: Query<(&Position, &Rotation)>,
    rigid_bodies: Query<&RigidBody>,
    collider_of: Query<&ColliderOf>,
    raycast_wheels: Query<(
        Entity,
        &WheelRaycast,
        &Suspension,
        &RayHits,
        &WheelBodyMount,
    )>,
    physical_wheels: Query<(&PhysicalWheel, Entity)>,
    collisions: Collisions,
    tiles: Query<&ColliderTileOf>,
    terrains: Query<(), With<DemHeightField>>,
) {
    let Some(mut contacts) = contacts else {
        return;
    };
    let mut tick = WheelSupportTick {
        tick: tick.0,
        ..default()
    };
    let mut record = |vehicle: Entity, wheel: Entity, width: f64, contact: Option<Contact>| {
        let (Ok(vehicle), Ok(wheel)) = (ids.get(vehicle), ids.get(wheel)) else {
            return;
        };
        tick.wheels.push(*wheel);
        let Some(contact) = contact else {
            return;
        };
        let Ok(support) = ids.get(contact.support) else {
            return;
        };
        if width.is_finite() && width > 0.0 {
            tick.samples.push(WheelSupportSample {
                vehicle: *vehicle,
                wheel: *wheel,
                width,
                point: contact.point,
                normal: contact.normal,
                support: *support,
                terrain: contact.terrain,
            });
        }
    };
    for (entity, wheel, suspension, hits, mount) in &raycast_wheels {
        let Some(vehicle) = mobility_root(entity, &roots, &parents) else {
            continue;
        };
        let contact = raycast_contact(
            wheel,
            suspension,
            hits,
            mount,
            &bodies,
            &rigid_bodies,
            &collider_of,
            &tiles,
            &terrains,
        );
        record(vehicle, entity, wheel.wheel_width, contact);
    }
    for (wheel, entity) in &physical_wheels {
        let Some(vehicle) = mobility_root(entity, &roots, &parents) else {
            continue;
        };
        // The carrier attitude has no wheel-spin term. Reject roof/side contact
        // even when a wheel collider happens to retain an upward manifold.
        let mut parent = parents.get(entity).ok().map(ChildOf::parent);
        let mut upright = false;
        while let Some(ancestor) = parent {
            if let Ok((_, rotation)) = bodies.get(ancestor) {
                upright = (rotation.0.as_dquat() * DVec3::Y).y > MIN_SUPPORT_NORMAL_Y;
                break;
            }
            parent = parents.get(ancestor).ok().map(ChildOf::parent);
        }
        let contact = upright
            .then(|| {
                physical_wheel_contact(
                    &collisions,
                    entity,
                    &rigid_bodies,
                    &collider_of,
                    &tiles,
                    &terrains,
                )
            })
            .flatten();
        record(vehicle, entity, f64::from(wheel.wheel_width), contact);
    }
    contacts.push(tick);
}

fn clear_wheel_supports(contacts: Option<ResMut<WheelSupportContacts>>) {
    if let Some(mut contacts) = contacts {
        contacts.clear();
    }
}

pub(crate) fn install(app: &mut App) {
    app.add_systems(lunco_core::SceneTeardown, clear_wheel_supports)
        .add_systems(
            FixedPostUpdate,
            observe_wheel_supports.after(WheelRaycastResultsSet),
        );
}
