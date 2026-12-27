//! Live facts about contacts deeper than their authored penetration limit.
//!
//! This owner measures and latches; it never changes a contact, a body or the
//! clock. `lunco-scene-validation` passes the facts to `lint.physics`, whose Rhai
//! rules choose severity and wording, and which a Twin may replace.
//!
//! A limit is authored with `LunCoContactLimitAPI`. The nearest authored ancestor
//! applies, so one limit on a scene root covers a Twin and a limit on a body or
//! assembly overrides it. When both bodies of a contact have a limit, the stricter
//! one applies. Without any authored limit the default applies.
//!
//! Only a contact the solver resolves is measured: one of its bodies is dynamic.
//! A kinematic body is placed by its owner (an animation, or the host of a
//! networked session for a body this peer follows), so its depth in a static or
//! kinematic body is not a solver result.

use std::collections::BTreeMap;

use avian3d::prelude::*;
use bevy::prelude::*;
use lunco_core::{AppSceneExt, SceneResource};

/// Travel of one solver substep at 2.4 m/s: 60 Hz fixed ticks, eight substeps.
pub const DEFAULT_CONTACT_PENETRATION_LIMIT_M: f64 = 0.005;

/// A contact is cleared once it is this fraction of its limit, so a contact that
/// hovers at the limit is one report.
const CLEAR_FRACTION: f64 = 0.8;

/// Maximum penetration of contacts below this prim, in metres.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component)]
pub struct ContactPenetrationLimit(f64);

impl ContactPenetrationLimit {
    /// A limit must be positive and finite.
    pub fn new(limit_m: f64) -> Option<Self> {
        (limit_m.is_finite() && limit_m > 0.0).then_some(Self(limit_m))
    }

    pub fn metres(self) -> f64 {
        self.0
    }
}

/// One contact that exceeded its limit: its depth when first seen, its deepest
/// depth so far, and whether it has since cleared.
#[derive(Clone, Debug, PartialEq)]
pub struct ContactViolation {
    /// Names of the two bodies. USD bodies are named by prim path.
    pub bodies: [String; 2],
    pub penetration_m: f64,
    /// Deepest penetration while over the limit; final once `ended` is set.
    pub peak_m: f64,
    pub limit_m: f64,
    /// Whether the limit was authored or the default.
    pub authored: bool,
    /// The contact has cleared or separated; `peak_m` is its final peak.
    pub ended: bool,
    /// Fastest normal approach speed seen while over the limit, m/s.
    pub approach_speed_mps: f64,
    /// Duration of one solver substep, s. A discrete solver cannot keep
    /// penetration below about one substep of travel at the approach speed.
    pub substep_s: f64,
}

/// Ask consumers to read [`ContactViolations`] again.
#[derive(Event)]
pub struct ContactViolationsChanged;

/// Contacts over their limit, and those seen since the last read.
#[derive(Resource, Default, Debug)]
pub struct ContactViolations {
    active: BTreeMap<[Entity; 2], ContactViolation>,
    /// A peak can last one tick, so entries stay here until a consumer reads them.
    unread: Vec<ContactViolation>,
}

impl SceneResource for ContactViolations {
    fn clear_scene(&mut self) {
        *self = Self::default();
    }
}

impl ContactViolations {
    /// Contacts over their limit now, plus those that came and went unread.
    pub fn take(&mut self) -> Vec<ContactViolation> {
        let mut all: Vec<_> = self.active.values().cloned().collect();
        for entry in self.unread.drain(..) {
            if !all.contains(&entry) {
                all.push(entry);
            }
        }
        all
    }
}

fn limit_of(
    mut entity: Entity,
    limits: &Query<&ContactPenetrationLimit>,
    parents: &Query<&ChildOf>,
) -> Option<f64> {
    loop {
        if let Ok(limit) = limits.get(entity) {
            return Some(limit.0);
        }
        entity = parents.get(entity).ok()?.parent();
    }
}

fn observe_contacts(
    graph: Res<ContactGraph>,
    mut violations: ResMut<ContactViolations>,
    limits: Query<&ContactPenetrationLimit>,
    parents: Query<&ChildOf>,
    sensors: Query<(), With<Sensor>>,
    bodies: Query<&RigidBody>,
    names: Query<&Name>,
    time: Res<Time>,
    substeps: Option<Res<SubstepCount>>,
    mut commands: Commands,
) {
    let substep_s = time.delta_secs_f64() / f64::from(substeps.map_or(1, |count| count.0.max(1)));
    let mut deepest: BTreeMap<[Entity; 2], (f64, f64, bool, f64)> = BTreeMap::new();
    for pair in graph.iter_active_touching() {
        // A collider without a rigid body is static and is its own body.
        let a = pair.body1.unwrap_or(pair.collider1);
        let b = pair.body2.unwrap_or(pair.collider2);
        let Some(point) = pair.find_deepest_contact() else {
            continue;
        };
        let depth = f64::from(point.penetration);
        // The cheap test first: no limit can be exceeded by a non-penetrating contact.
        if !(depth > 0.0) || sensors.contains(pair.collider1) || sensors.contains(pair.collider2) {
            continue;
        }
        let moving = |body: Entity| bodies.get(body).is_ok_and(RigidBody::is_dynamic);
        if !moving(a) && !moving(b) {
            continue;
        }
        let authored = [a, b]
            .into_iter()
            .filter_map(|body| limit_of(body, &limits, &parents))
            .reduce(f64::min);
        let limit = authored.unwrap_or(DEFAULT_CONTACT_PENETRATION_LIMIT_M);
        // Name the moving body first: it is the one an author looks for.
        let key = if !moving(a) && moving(b) {
            [b, a]
        } else {
            [a, b]
        };
        let approach = pair
            .manifolds
            .iter()
            .flat_map(|manifold| &manifold.points)
            .map(|point| f64::from(-point.normal_speed).max(0.0))
            .fold(0.0, f64::max);
        let entry = deepest
            .entry(key)
            .or_insert((0.0, limit, authored.is_some(), 0.0));
        entry.3 = entry.3.max(approach);
        if depth > entry.0 {
            *entry = (depth, limit, authored.is_some(), entry.3);
        }
    }

    let mut changed = false;
    let mut ended = Vec::new();
    violations.active.retain(|key, violation| {
        let (depth, approach) = deepest
            .get(key)
            .map_or((0.0, 0.0), |entry| (entry.0, entry.3));
        violation.peak_m = violation.peak_m.max(depth);
        violation.approach_speed_mps = violation.approach_speed_mps.max(approach);
        let keep = depth > violation.limit_m * CLEAR_FRACTION;
        if !keep {
            ended.push(ContactViolation {
                ended: true,
                ..violation.clone()
            });
        }
        keep
    });
    changed |= !ended.is_empty();
    violations.unread.extend(ended);
    for (key, (depth, limit, authored, approach)) in deepest {
        if depth <= limit || violations.active.contains_key(&key) {
            continue;
        }
        let name = |body: Entity| {
            names
                .get(body)
                .map_or_else(|_| format!("{body}"), |name| name.as_str().to_owned())
        };
        let violation = ContactViolation {
            bodies: [name(key[0]), name(key[1])],
            penetration_m: depth,
            peak_m: depth,
            limit_m: limit,
            authored,
            ended: false,
            approach_speed_mps: approach,
            substep_s,
        };
        violations.unread.push(violation.clone());
        violations.active.insert(key, violation);
        changed = true;
    }
    if changed {
        commands.trigger(ContactViolationsChanged);
    }
}

/// Observes the finished step, like the body-escape diagnostic.
pub struct ContactLimitPlugin;

impl Plugin for ContactLimitPlugin {
    fn build(&self, app: &mut App) {
        app.init_scene_resource::<ContactViolations>()
            .register_type::<ContactPenetrationLimit>()
            .add_systems(
                avian3d::schedule::PhysicsSchedule,
                observe_contacts
                    .run_if(|time: Res<Time<Physics>>| !time.is_paused())
                    .run_if(resource_exists::<ContactGraph>)
                    .in_set(PhysicsSystems::Writeback)
                    .after(avian3d::schedule::PhysicsStepSystems::Last)
                    .before(PhysicsSystems::Last),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_must_be_positive_and_finite() {
        for invalid in [0.0, -0.001, f64::NAN, f64::INFINITY] {
            assert_eq!(ContactPenetrationLimit::new(invalid), None);
        }
        assert_eq!(ContactPenetrationLimit::new(0.002).unwrap().metres(), 0.002);
    }

    #[test]
    fn the_nearest_authored_ancestor_supplies_the_limit() {
        let mut world = World::new();
        let limit = |metres| ContactPenetrationLimit::new(metres).unwrap();
        let root = world.spawn(limit(0.01)).id();
        let assembly = world.spawn((limit(0.002), ChildOf(root))).id();
        let part = world.spawn(ChildOf(assembly)).id();
        let other = world.spawn(ChildOf(root)).id();
        let free = world.spawn_empty().id();
        let mut state = bevy::ecs::system::SystemState::<(
            Query<&ContactPenetrationLimit>,
            Query<&ChildOf>,
        )>::new(&mut world);
        let (limits, parents) = state.get(&world).unwrap();
        assert_eq!(limit_of(part, &limits, &parents), Some(0.002));
        assert_eq!(limit_of(other, &limits, &parents), Some(0.01));
        assert_eq!(limit_of(free, &limits, &parents), None);
    }

    #[test]
    fn a_peak_that_already_cleared_is_still_read_once() {
        let mut violations = ContactViolations::default();
        let peak = ContactViolation {
            bodies: ["/A".into(), "/B".into()],
            penetration_m: 0.008,
            peak_m: 0.008,
            limit_m: 0.005,
            authored: false,
            ended: false,
            approach_speed_mps: 1.0,
            substep_s: 1.0 / 480.0,
        };
        violations.unread.push(peak.clone());
        assert_eq!(violations.take(), vec![peak]);
        assert!(violations.take().is_empty());
    }
}
