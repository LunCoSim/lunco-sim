//! Bounded contact sets for colliders that touch many triangles at once.
//!
//! Parry returns one manifold per touched triangle of a heightfield or triangle
//! mesh, and the solver builds and iterates one constraint per manifold in every
//! substep. A few well placed points carry the same load, so the cost of a contact
//! must not depend on how finely the ground is meshed.
//!
//! A collider pair with more than [`MATCHED_MANIFOLDS`] manifolds keeps only the
//! points that would be the deepest contact in the current pose or after one of a
//! fixed set of small motions: tilts about axes in the contact plane, turns about
//! the contact normal and shifts along the plane. The tilts keep the support
//! polygon, the turns and shifts keep walls and slopes that resist sliding. Kept
//! points stay in order, with their own normals and depths, so the result depends
//! only on the manifolds.
//!
//! Avian recycles the contacts of a pair until it has moved several centimetres.
//! That is too far for a reduced set, because a dropped triangle could become the
//! deepest one, so [`refresh_reduced_contacts`] requests new contacts for a reduced
//! pair once the gap at a kept point has changed by [`REFRESH_GAP_M`].
//!
//! The narrow phase still visits every touched triangle. A body that touches more
//! than [`ContactTriangleLimit`] is reported.

use std::collections::{BTreeMap, BTreeSet};

use avian3d::collision::contact_types::PackedFeatureId;
use avian3d::prelude::*;
use bevy::ecs::system::SystemParam;
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_core::{AppSceneExt, GlobalEntityId, SceneResource};
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

use crate::structural::{label, source_of};

/// Event published the first time a body of the scene touches more triangles than
/// the limit.
pub const CONTACT_TRIANGLES_EVENT: &str = "physics.contact-triangles";

/// Most manifolds of a collider pair that Avian matches with those of the last step
/// for warm starting. A pair with no more is solved as it is.
const MATCHED_MANIFOLDS: usize = 4;

/// Most triangles one collider pair may touch before its body is reported.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq, Reflect)]
#[reflect(Resource)]
pub struct ContactTriangleLimit(pub usize);

impl Default for ContactTriangleLimit {
    /// Above a wheel or a half-metre footpad on ground sampled every 0.1 m.
    fn default() -> Self {
        Self(128)
    }
}

/// Change of the gap at a kept point after which a reduced pair needs new
/// contacts, in metres. The dropped points lie between the kept ones, so their
/// depth stays below the deepest kept point plus about twice this value.
const REFRESH_GAP_M: f64 = 0.000_25;

/// Tilts and turns of the probing motions, in radians: the smallest separates
/// points that carry load at rest, the largest finds the outline of the contact.
const PROBE_ANGLES_RAD: [f64; 3] = [3.0e-5, 1.0e-3, 3.0e-2];

/// Shifts of the probing motions along the contact plane, in metres.
const PROBE_SHIFTS_M: [f64; 2] = [1.0e-3, 2.0e-2];

/// Cosine and sine of 22.5 degrees. Eight directions from this angle on point at
/// the corners of an axis-aligned square foot, never along its edge normals.
const DIRECTION_COS: f64 = 0.923_879_532_511_286_7;
const DIRECTION_SIN: f64 = 0.382_683_432_365_089_8;
const DIRECTIONS: [[f64; 2]; 8] = [
    [DIRECTION_COS, DIRECTION_SIN],
    [DIRECTION_SIN, DIRECTION_COS],
    [-DIRECTION_SIN, DIRECTION_COS],
    [-DIRECTION_COS, DIRECTION_SIN],
    [-DIRECTION_COS, -DIRECTION_SIN],
    [-DIRECTION_SIN, -DIRECTION_COS],
    [DIRECTION_SIN, -DIRECTION_COS],
    [DIRECTION_COS, -DIRECTION_SIN],
];

/// Most points a reduced pair keeps: one per probing motion.
pub const MAX_REDUCED_POINTS: usize =
    1 + PROBE_ANGLES_RAD.len() * (DIRECTIONS.len() + 2) + PROBE_SHIFTS_M.len() * DIRECTIONS.len();

/// A collider pair whose contacts are reduced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DenseContact {
    bodies: [Entity; 2],
    /// Triangles touched when the pair was first reduced, or first exceeded
    /// [`ContactTriangleLimit`].
    triangles: usize,
}

/// Collider pairs whose contacts are reduced now, and the bodies reported for them.
#[derive(Resource, Default, Debug)]
pub struct DenseContacts {
    pairs: BTreeMap<[Entity; 2], DenseContact>,
    /// Bodies reported in this scene. A body that rolls or bounces over streamed
    /// ground touches a new collider every few steps.
    reported: BTreeSet<Entity>,
}

impl SceneResource for DenseContacts {
    fn clear_scene(&mut self) {
        *self = Self::default();
    }
}

/// Contact-hook access to the reduction. An app without [`ContactReductionPlugin`]
/// solves every contact.
#[derive(SystemParam)]
pub struct ContactReduction<'w> {
    limit: Option<Res<'w, ContactTriangleLimit>>,
    dense: Option<Res<'w, DenseContacts>>,
}

impl ContactReduction<'_> {
    /// Reduce `contacts` that touch many triangles. Runs in the parallel narrow
    /// phase: a change of the pair's state is recorded through `commands`, keyed by
    /// the pair, so the order in which threads finish does not matter.
    pub fn apply(&self, contacts: &mut ContactPair, commands: &mut Commands) {
        let (Some(limit), Some(dense)) = (&self.limit, &self.dense) else {
            return;
        };
        let (Some(body1), Some(body2)) = (contacts.body1, contacts.body2) else {
            return;
        };
        let key = [contacts.collider1, contacts.collider2];
        let triangles = contacts.manifolds.len();
        let reduced = contacts.generates_constraints() && triangles > MATCHED_MANIFOLDS;
        let known = dense.pairs.get(&key);
        let newly_over = triangles > limit.0 && known.is_some_and(|pair| pair.triangles <= limit.0);
        if reduced != known.is_some() || (reduced && newly_over) {
            commands.queue(move |world: &mut World| {
                let mut dense = world.resource_mut::<DenseContacts>();
                if reduced {
                    let bodies = [body1, body2];
                    dense.pairs.insert(key, DenseContact { bodies, triangles });
                } else {
                    dense.pairs.remove(&key);
                }
            });
        }
        if reduced {
            reduce_manifolds(&mut contacts.manifolds);
        }
    }
}

/// Keep the points that are the deepest under one of the probing motions. The
/// first point wins a tie.
///
/// Parry numbers features within one triangle, so points of different triangles
/// share feature ids. A kept point takes the number of its first motion instead,
/// and warm starting then finds the same place on the foot in the next step.
fn reduce_manifolds(manifolds: &mut Vec<ContactManifold>) {
    let Some(origin) = manifolds
        .iter()
        .flat_map(|manifold| &manifold.points)
        .map(|point| point.point)
        .next()
    else {
        return;
    };
    // Depth, normal and moment of the normal about `origin` of every point.
    let points: Vec<(f64, DVec3, DVec3)> = manifolds
        .iter()
        .flat_map(|manifold| {
            let normal = manifold.normal.as_dvec3();
            manifold.points.iter().map(move |point| {
                (
                    f64::from(point.penetration),
                    normal,
                    normal.cross(point.point - origin),
                )
            })
        })
        .collect();

    let mut keep: Vec<Option<PackedFeatureId>> = vec![None; points.len()];
    let motions = probing_motions(contact_axis(&points));
    for (number, (shift, turn)) in (0..).zip(motions) {
        // Moving the second body by `shift` and turning it by `turn` about
        // `origin` deepens a point by `turn · (n × r) - shift · n`.
        let mut deepest = (0, f64::NEG_INFINITY);
        for (index, (depth, normal, moment)) in points.iter().enumerate() {
            let moved = depth + turn.dot(*moment) - shift.dot(*normal);
            if moved > deepest.1 {
                deepest = (index, moved);
            }
        }
        keep[deepest.0].get_or_insert(PackedFeatureId::face(number));
    }

    let mut index = 0;
    manifolds.retain_mut(|manifold| {
        manifold.points.retain_mut(|point| {
            index += 1;
            let Some(feature) = keep[index - 1] else {
                return false;
            };
            point.feature_id1 = feature;
            point.feature_id2 = feature;
            true
        });
        !manifold.points.is_empty()
    });
}

/// Mean contact normal, or the first normal when opposite contacts cancel.
fn contact_axis(points: &[(f64, DVec3, DVec3)]) -> DVec3 {
    points
        .iter()
        .map(|(_, normal, _)| *normal)
        .sum::<DVec3>()
        .try_normalize()
        .unwrap_or(points[0].1)
}

/// Small relative motions as shift (m) and turn (rad), first of all none.
fn probing_motions(axis: DVec3) -> Vec<(DVec3, DVec3)> {
    let reference = if axis.x.abs() <= 0.8 {
        DVec3::X
    } else {
        DVec3::Y
    };
    let u = (reference - axis * reference.dot(axis)).normalize();
    let v = axis.cross(u);
    let directions = DIRECTIONS.map(|[along_u, along_v]| u * along_u + v * along_v);

    let mut motions = Vec::with_capacity(MAX_REDUCED_POINTS);
    motions.push((DVec3::ZERO, DVec3::ZERO));
    for angle in PROBE_ANGLES_RAD {
        motions.extend(directions.map(|direction| (DVec3::ZERO, direction * angle)));
        motions.extend([axis, -axis].map(|normal| (DVec3::ZERO, normal * angle)));
    }
    for shift in PROBE_SHIFTS_M {
        motions.extend(directions.map(|direction| (direction * shift, DVec3::ZERO)));
    }
    motions
}

/// Colliders that supply one manifold per triangle need the contact hook.
fn enable_reduction_hook(
    inserted: On<Insert<Collider>>,
    colliders: Query<(&Collider, Option<&ActiveCollisionHooks>)>,
    mut commands: Commands,
) {
    let Ok((collider, hooks)) = colliders.get(inserted.entity) else {
        return;
    };
    let shape = collider.shape_scaled();
    if shape.as_heightfield().is_none() && shape.as_trimesh().is_none() {
        return;
    }
    let hooks = hooks.copied().unwrap_or_default();
    if !hooks.contains(ActiveCollisionHooks::MODIFY_CONTACTS) {
        commands
            .entity(inserted.entity)
            .try_insert(hooks | ActiveCollisionHooks::MODIFY_CONTACTS);
    }
}

type BodyPose<'a> = (&'a Position, &'a Rotation, &'a ComputedCenterOfMass);

/// Whether the gap at a kept point has changed by more than [`REFRESH_GAP_M`]
/// since the narrow phase computed the contacts.
fn gap_changed(pair: &ContactPair, body1: BodyPose, body2: BodyPose) -> bool {
    let Some(cache) = &pair.recycling_cache else {
        return false;
    };
    let frame = |(position, rotation, center): BodyPose, cached: Quat| {
        (
            position.0 + (rotation.0 * center.0).as_dvec3(),
            rotation.0.as_dquat() * cached.as_dquat().inverse(),
        )
    };
    let (center1, turn1) = frame(body1, cache.rotation1);
    let (center2, turn2) = frame(body2, cache.rotation2);
    pair.manifolds.iter().any(|manifold| {
        let normal = manifold.normal.as_dvec3();
        manifold.points.iter().any(|point| {
            // Both anchors were the same place when the contacts were computed.
            let apart = (center2 - center1) + turn2 * point.anchor2.as_dvec3()
                - turn1 * point.anchor1.as_dvec3();
            apart.dot(normal).abs() > REFRESH_GAP_M
        })
    })
}

/// Make the narrow phase compute new contacts for reduced pairs that have moved.
fn refresh_reduced_contacts(
    dense: Res<DenseContacts>,
    mut graph: ResMut<ContactGraph>,
    bodies: Query<(&Position, &Rotation, &ComputedCenterOfMass)>,
) {
    for ([collider1, collider2], contact) in &dense.pairs {
        let Some((_, pair)) = graph.get_mut(*collider1, *collider2) else {
            continue;
        };
        let Ok([body1, body2]) = bodies.get_many(contact.bodies) else {
            continue;
        };
        if gap_changed(pair, body1, body2) {
            pair.recycling_cache = None;
        }
    }
}

/// Name each body the first time it touches more triangles than the limit.
fn report_dense_contacts(
    mut dense: ResMut<DenseContacts>,
    limit: Res<ContactTriangleLimit>,
    graph: Res<ContactGraph>,
    bodies: Query<&RigidBody>,
    names: Query<(Option<&Name>, Option<&GlobalEntityId>)>,
    mut commands: Commands,
) {
    let DenseContacts { pairs, reported } = &mut *dense;
    pairs.retain(|key, _| {
        graph
            .get(key[0], key[1])
            .is_some_and(|(_, pair)| pair.is_touching())
    });
    for contact in pairs.values().filter(|pair| pair.triangles > limit.0) {
        let [first, second] = contact.bodies;
        let moving = |body: Entity| bodies.get(body).is_ok_and(RigidBody::is_dynamic);
        let (body, other) = if !moving(first) && moving(second) {
            (second, first)
        } else {
            (first, second)
        };
        if !reported.insert(body) {
            continue;
        }
        let detail = format!(
            "{} touches {} triangles of {}, more than the limit of {}; at most {MAX_REDUCED_POINTS} contact points are solved",
            label(Some(body), &names),
            contact.triangles,
            label(Some(other), &names),
            limit.0,
        );
        warn!("[physics] {detail}");
        commands.trigger(TelemetryEvent {
            name: CONTACT_TRIANGLES_EVENT.to_owned(),
            source: source_of(body, &names),
            severity: Severity::Warning,
            data: TelemetryValue::String(detail),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        });
    }
}

/// Owns the refresh of reduced pairs and the report. The app's
/// [`CollisionHooks`] call [`ContactReduction::apply`].
pub struct ContactReductionPlugin;

impl Plugin for ContactReductionPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ContactTriangleLimit>()
            .register_type::<ContactTriangleLimit>()
            .init_scene_resource::<DenseContacts>()
            .add_observer(enable_reduction_hook)
            .add_systems(
                avian3d::schedule::PhysicsSchedule,
                (
                    refresh_reduced_contacts
                        .run_if(|dense: Res<DenseContacts>| !dense.pairs.is_empty())
                        .in_set(avian3d::collision::narrow_phase::NarrowPhaseSystems::First),
                    report_dense_contacts
                        .run_if(|dense: Res<DenseContacts>| !dense.pairs.is_empty())
                        .in_set(PhysicsSystems::Writeback)
                        .after(avian3d::schedule::PhysicsStepSystems::Last)
                        .before(PhysicsSystems::Last),
                )
                    .run_if(|time: Res<Time<Physics>>| !time.is_paused())
                    .run_if(resource_exists::<ContactGraph>),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifold(at: DVec3, depth: f32, normal: Vec3) -> ContactManifold {
        let anchor = at.as_vec3();
        ContactManifold::new([ContactPoint::new(anchor, anchor, at, depth)], normal)
    }

    /// A 3 m square of ground triangles, 0.06 m apart, just clear of the foot.
    fn ground() -> Vec<ContactManifold> {
        (0..=50)
            .flat_map(|x| (0..=50).map(move |z| (x, z)))
            .map(|(x, z)| {
                let at = DVec3::new(f64::from(x) * 0.06, 0.0, f64::from(z) * 0.06);
                manifold(at, -0.001, Vec3::Y)
            })
            .collect()
    }

    fn has(manifolds: &[ContactManifold], at: DVec3) -> bool {
        manifolds
            .iter()
            .flat_map(|manifold| &manifold.points)
            .any(|point| point.point.distance(at) < 1.0e-9)
    }

    #[test]
    fn a_wide_foot_keeps_its_corners_and_its_deepest_point() {
        let mut manifolds = ground();
        let bump = DVec3::new(1.2, 0.0, 1.8);
        manifolds.push(manifold(bump, 0.0005, Vec3::Y));
        reduce_manifolds(&mut manifolds);
        let points: usize = manifolds.iter().map(|manifold| manifold.points.len()).sum();
        assert!(points <= MAX_REDUCED_POINTS, "{points}");
        assert!(has(&manifolds, bump));
        for corner in [[0.0, 0.0], [3.0, 0.0], [0.0, 3.0], [3.0, 3.0]] {
            assert!(has(&manifolds, DVec3::new(corner[0], 0.0, corner[1])));
        }
    }

    #[test]
    fn a_wall_beside_the_foot_is_kept() {
        let mut manifolds = ground();
        let walls = [DVec3::new(3.0, 0.1, 0.0), DVec3::new(3.0, 0.1, 3.0)];
        for at in walls {
            manifolds.push(manifold(at, -0.002, Vec3::NEG_X));
        }
        reduce_manifolds(&mut manifolds);
        assert!(walls.iter().any(|at| has(&manifolds, *at)));
    }
}
