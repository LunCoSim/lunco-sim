//! Structural limits: what a body, a joint or a contact carries before it fails.
//!
//! A rigid-body solver cannot represent an impact beyond what a structure survives.
//! It either leaves the bodies inside each other or applies an unbounded impulse
//! within one substep, and a jointed vehicle then gains energy instead of losing
//! it. This owner judges such impacts before the solver runs and treats them as
//! crashes; ordinary contacts never reach it.
//!
//! - **Crash.** After the narrow phase, a contact that closes within this step
//!   faster than a body's allowed impact speed, or with more energy than it may
//!   absorb, arrests that body and every body jointed to it at the moment of
//!   contact. The energy lost in the contact is reported, the contact is kept from
//!   bouncing, and [`StructuralCrash`] is triggered so the co-simulation pauses the
//!   object while the rest of the scene runs. Limits come from
//!   `LunCoStructuralLimitAPI` on the body or its nearest authored ancestor, and
//!   otherwise from the scene's crash speed (`lunco:physics:crashSpeed`).
//! - **Internal impact.** The same limits judge two parts of one jointed object
//!   that hit each other, by the masses of those two parts. Such a contact cannot
//!   change the motion the parts share, so nothing is arrested or paused: the
//!   solver stops the parts against each other without a bounce, which conserves
//!   the object's momentum, and `physics.internal-impact` reports the contact once.
//! - **Contact impulse cap.** `physxRigidBody:maxContactImpulse` bounds the impulse
//!   of each contact point per step, as in PhysX.
//! - **Joint break.** `physics:breakForce` and `physics:breakTorque` disable a
//!   joint whose measured reaction ([`JointForces`]) exceeds them, as in UsdPhysics.
//! - **Contact report.** `physxContactReport:threshold` reports a contact whose
//!   normal force exceeds it, once per crossing.

use avian3d::dynamics::solver::ContactConstraints;
use avian3d::dynamics::solver::constraint_graph::ConstraintGraph;
use avian3d::prelude::*;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::math::{DMat3, DVec3};
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use lunco_core::{AppSceneExt, GlobalEntityId, SceneResource};
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

use crate::escape::PhysicsObjectPaused;

/// Impact speed above which a body that authors no limit has crashed, m/s.
///
/// Crewed and robotic landers are qualified for touchdown at a few metres per
/// second; ten is well beyond any landing and below any meaningful collision.
pub const DEFAULT_CRASH_SPEED_MPS: f32 = 10.0;

/// A contact force report clears once the force falls below this fraction of the
/// threshold, so a contact hovering at the threshold is one report.
const REPORT_CLEAR_FRACTION: f32 = 0.8;

/// Scene-wide crash rule for bodies that author no structural limit.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Resource)]
pub struct CrashSettings {
    /// Impact speed above which a body has crashed, m/s. Infinite disables the rule.
    pub crash_speed_mps: f32,
}

impl Default for CrashSettings {
    fn default() -> Self {
        Self {
            crash_speed_mps: DEFAULT_CRASH_SPEED_MPS,
        }
    }
}

impl SceneResource for CrashSettings {
    fn clear_scene(&mut self) {
        *self = Self::default();
    }
}

/// Whether this peer decides that a body crashed or a joint broke. A client of
/// a session does not: neither can be undone, and the client's own simulation is
/// a prediction the host may not confirm. The host's verdicts reach it.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct JudgesStructure(pub bool);

impl Default for JudgesStructure {
    fn default() -> Self {
        Self(true)
    }
}

/// The impact a structure survives, authored with `LunCoStructuralLimitAPI`.
/// The nearest authored ancestor of a body applies.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Reflect)]
#[reflect(Component)]
pub struct StructuralLimits {
    /// Fastest survivable closing speed at a contact, m/s.
    pub max_impact_speed_mps: Option<f32>,
    /// Largest survivable impact energy, J: the kinetic energy that a contact
    /// without a bounce takes from the relative motion along its normal.
    pub max_impact_energy_j: Option<f32>,
}

/// Cap on the impulse each contact point of this body applies per step, N s
/// (`physxRigidBody:maxContactImpulse`).
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component)]
pub struct MaxContactImpulse(pub f32);

/// Reaction a joint carries before it breaks (`physics:breakForce`,
/// `physics:breakTorque`). Infinite means unbreakable in that sense.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component)]
#[require(JointForces)]
pub struct JointBreakLimits {
    /// Largest reaction force, N.
    pub force_n: f32,
    /// Largest reaction torque, N m.
    pub torque_nm: f32,
}

/// Contact normal force above which this body's contacts are reported, N
/// (`physxContactReport:threshold`).
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component)]
pub struct ContactReportThreshold(pub f32);

/// A joint broken by its reaction. It stays disabled.
#[derive(Component, Clone, Copy, Debug, Reflect)]
#[reflect(Component)]
pub struct JointBroken;

/// A body arrested by a crash. It is held at rest until its object is paused.
#[derive(Component, Clone, Debug, Reflect)]
#[reflect(Component)]
pub struct Crashed {
    /// The body whose contact crashed; the co-simulation pauses its object.
    pub origin: Entity,
    /// Explanation with the measured speed, the limit and the energy lost.
    pub detail: String,
}

/// A body crashed this step. `origin` names the body whose contact crashed.
#[derive(Event, Clone, Debug)]
pub struct StructuralCrash {
    /// The body whose contact crashed.
    pub origin: Entity,
    /// Every dynamic body jointed to it, all arrested with it.
    pub members: Vec<Entity>,
    /// Closing speed along the contact normal, m/s.
    pub closing_speed_mps: f32,
    /// Energy lost in the contact along its normal, J.
    pub dissipated_energy_j: f32,
    /// Explanation for Recent Events.
    pub detail: String,
}

/// Which rule a contact broke, and the measured value against its limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CrashCause {
    /// Closing speed beyond the allowed impact speed, m/s.
    Speed {
        measured: f32,
        limit: f32,
        authored: bool,
    },
    /// Impact energy beyond what the structure absorbs, J.
    Energy { measured: f32, limit: f32 },
}

/// Kinetic energy that a contact without a bounce takes from the relative motion
/// along its normal, J.
pub fn contact_energy_j(closing_speed_mps: f32, effective_mass_kg: f32) -> f32 {
    0.5 * effective_mass_kg * closing_speed_mps * closing_speed_mps
}

/// Judge one impact. `effective_mass_kg` is the mass the contact feels along its
/// normal: the inverse of the summed [`RigidGroup::inverse_mass_at`] of its sides.
pub fn judge_impact(
    closing_speed_mps: f32,
    effective_mass_kg: f32,
    limits: Option<StructuralLimits>,
    settings: &CrashSettings,
) -> Option<CrashCause> {
    if !(closing_speed_mps > 0.0) {
        return None;
    }
    let authored = limits.and_then(|limits| limits.max_impact_speed_mps);
    let speed_limit = authored.unwrap_or(settings.crash_speed_mps);
    if closing_speed_mps > speed_limit {
        return Some(CrashCause::Speed {
            measured: closing_speed_mps,
            limit: speed_limit,
            authored: authored.is_some(),
        });
    }
    let energy = contact_energy_j(closing_speed_mps, effective_mass_kg);
    match limits.and_then(|limits| limits.max_impact_energy_j) {
        Some(limit) if energy > limit => Some(CrashCause::Energy {
            measured: energy,
            limit,
        }),
        _ => None,
    }
}

/// Mass properties of bodies that move as one rigid body, in world axes.
#[derive(Clone, Copy, Debug)]
pub struct RigidGroup {
    mass: f64,
    center: DVec3,
    inertia: DMat3,
}

impl RigidGroup {
    /// Combine bodies given as mass, world centre of mass and world inertia
    /// about that centre. `None` without a body of positive mass.
    pub fn new(bodies: impl IntoIterator<Item = (f64, DVec3, DMat3)>) -> Option<Self> {
        let bodies: Vec<_> = bodies.into_iter().filter(|body| body.0 > 0.0).collect();
        let mass: f64 = bodies.iter().map(|body| body.0).sum();
        // Offsets from one member keep the sums exact far from the frame origin.
        let origin = bodies.first()?.1;
        let offset = bodies
            .iter()
            .map(|(mass, center, _)| (*center - origin) * *mass)
            .sum::<DVec3>()
            / mass;
        let mut inertia = DMat3::ZERO;
        for (mass, center, own) in &bodies {
            let arm = *center - origin - offset;
            let outer = DMat3::from_cols(arm * arm.x, arm * arm.y, arm * arm.z);
            inertia +=
                *own + (DMat3::from_diagonal(DVec3::splat(arm.length_squared())) - outer) * *mass;
        }
        Some(Self {
            mass,
            center: origin + offset,
            inertia,
        })
    }

    /// How much an impulse along `normal` at `point` changes the group's speed
    /// there, 1/kg. An eccentric contact also turns the group, so it feels
    /// lighter than its mass.
    pub fn inverse_mass_at(&self, point: DVec3, normal: DVec3) -> f64 {
        let lever = (point - self.center).cross(normal);
        let spin = if self.inertia.determinant().abs() > f64::MIN_POSITIVE {
            lever.dot(self.inertia.inverse() * lever).max(0.0)
        } else {
            // A point mass or a rod: the contact cannot be resolved into a turn.
            0.0
        };
        self.mass.recip() + spin
    }
}

/// An energy in the unit that keeps it readable.
fn joules(energy: f32) -> String {
    match energy.abs() {
        e if e >= 1.0e6 => format!("{:.2} MJ", energy / 1.0e6),
        e if e >= 1.0e3 => format!("{:.1} kJ", energy / 1.0e3),
        _ => format!("{energy:.1} J"),
    }
}

fn nearest<T: Component + Copy>(
    mut entity: Entity,
    values: &Query<&T>,
    parents: &Query<&ChildOf>,
) -> Option<T> {
    loop {
        if let Ok(value) = values.get(entity) {
            return Some(*value);
        }
        entity = parents.get(entity).ok()?.parent();
    }
}

pub(crate) fn label(
    entity: Option<Entity>,
    names: &Query<(Option<&Name>, Option<&GlobalEntityId>)>,
) -> String {
    let Some(entity) = entity else {
        return "the ground".to_owned();
    };
    match names.get(entity) {
        Ok((Some(name), _)) => name.as_str().to_owned(),
        Ok((None, Some(id))) => format!("object {}", id.get()),
        _ => format!("{entity}"),
    }
}

pub(crate) fn source_of(
    entity: Entity,
    names: &Query<(Option<&Name>, Option<&GlobalEntityId>)>,
) -> u64 {
    names
        .get(entity)
        .ok()
        .and_then(|(_, id)| id.map(GlobalEntityId::get))
        .unwrap_or(0)
}

/// The deepest closing point of a pair that touches within this step.
struct Impact {
    pair: (Option<Entity>, Option<Entity>),
    closing_speed: f32,
    /// World-space normal from the first body to the second.
    normal: Vec3,
    /// Gap still open before contact, m; negative when already overlapping.
    gap: f32,
    /// World-space contact point.
    point: DVec3,
}

type BodyItem<'a> = (
    &'a RigidBody,
    &'a mut Position,
    &'a mut LinearVelocity,
    &'a mut AngularVelocity,
    &'a Rotation,
    &'a ComputedMass,
    &'a ComputedAngularInertia,
    &'a ComputedCenterOfMass,
    Has<Crashed>,
);

/// What the crash rule decided for the solver in the current step.
#[derive(Resource, Default)]
struct CrashedThisStep {
    /// Bodies arrested by a crash.
    arrested: EntityHashSet,
    /// Body pairs of one jointed object that hit each other beyond a limit.
    internal: HashSet<(Entity, Entity)>,
}

/// The pair in an order that does not depend on the contact's own.
fn unordered(a: Entity, b: Entity) -> (Entity, Entity) {
    if a <= b { (a, b) } else { (b, a) }
}

/// The rigid group of `members`, for the dynamic bodies among them.
fn rigid_group(
    members: impl IntoIterator<Item = Entity>,
    bodies: &Query<BodyItem>,
) -> Option<RigidGroup> {
    RigidGroup::new(members.into_iter().filter_map(|member| {
        let (mode, position, _, _, rotation, mass, inertia, center, _) = bodies.get(member).ok()?;
        (*mode == RigidBody::Dynamic).then(|| {
            let turn = DMat3::from_quat(rotation.0.as_dquat());
            (
                f64::from(mass.value()),
                position.0 + (rotation.0 * center.0).as_dvec3(),
                turn * inertia.tensor().to_mat3().as_dmat3() * turn.transpose(),
            )
        })
    }))
}

/// `body` and every dynamic body jointed to it.
fn jointed_members(
    body: Entity,
    jointed: &EntityHashMap<Vec<Entity>>,
    bodies: &Query<BodyItem>,
) -> (Vec<Entity>, EntityHashSet) {
    let mut members = vec![body];
    let mut seen = EntityHashSet::from_iter([body]);
    let mut index = 0;
    while index < members.len() {
        for next in jointed.get(&members[index]).into_iter().flatten() {
            if bodies
                .get(*next)
                .is_ok_and(|item| *item.0 == RigidBody::Dynamic)
                && seen.insert(*next)
            {
                members.push(*next);
            }
        }
        index += 1;
    }
    (members, seen)
}

/// The broken rule in words.
fn describe(cause: CrashCause) -> String {
    match cause {
        CrashCause::Speed {
            measured,
            limit,
            authored,
        } => format!(
            "closing at {measured:.1} m/s beyond the {} impact speed of {limit:.1} m/s",
            if authored { "authored" } else { "scene's" }
        ),
        CrashCause::Energy { measured, limit } => format!(
            "an impact of {} beyond the {} the structure absorbs",
            joules(measured),
            joules(limit)
        ),
    }
}

/// Hold crashed bodies at rest.
fn hold_crashed_bodies(
    mut bodies: Query<(&mut LinearVelocity, &mut AngularVelocity), With<Crashed>>,
) {
    for (mut velocity, mut spin) in &mut bodies {
        velocity.0 = Vec3::ZERO;
        spin.0 = Vec3::ZERO;
    }
}

/// Arrest bodies whose contact crashes this step.
///
/// The contact graph is left as measured, so observers still read the impact;
/// only the solver's copy of the arrested contacts changes.
#[allow(clippy::too_many_arguments)]
fn arrest_crashes(
    graph: Res<ContactGraph>,
    mut decided: ResMut<CrashedThisStep>,
    mut touching_inside: Local<HashSet<(Entity, Entity)>>,
    settings: Res<CrashSettings>,
    time: Res<Time>,
    limits: Query<&StructuralLimits>,
    parents: Query<&ChildOf>,
    links: Query<&crate::PhysicsJointLink, Without<JointDisabled>>,
    names: Query<(Option<&Name>, Option<&GlobalEntityId>)>,
    mut bodies: Query<BodyItem>,
    mut commands: Commands,
) {
    decided.arrested.clear();
    decided.internal.clear();
    // A reported internal pair is reported again only after it has separated.
    if !touching_inside.is_empty() {
        let still: HashSet<_> = graph
            .iter_active_touching()
            .filter_map(|pair| Some(unordered(pair.body1?, pair.body2?)))
            .collect();
        touching_inside.retain(|pair| still.contains(pair));
    }
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let mut impacts = Vec::new();
    for pair in graph.iter_active() {
        // A sensor or trigger volume reports overlap but is never solid, so
        // passing through it is not an impact.
        if !pair.generates_constraints() {
            continue;
        }
        let mut deepest: Option<Impact> = None;
        for manifold in &pair.manifolds {
            for point in &manifold.points {
                let closing = -point.normal_speed;
                let gap = -point.penetration;
                // Only a contact that closes within this step is an impact now.
                if !(closing > 0.0) || gap > closing * dt {
                    continue;
                }
                if deepest
                    .as_ref()
                    .is_none_or(|impact| closing > impact.closing_speed)
                {
                    deepest = Some(Impact {
                        pair: (pair.body1, pair.body2),
                        closing_speed: closing,
                        normal: Vec3::new(
                            manifold.normal.x as f32,
                            manifold.normal.y as f32,
                            manifold.normal.z as f32,
                        ),
                        gap,
                        point: point.point,
                    });
                }
            }
        }
        impacts.extend(deepest);
    }
    // Every body at rest on the ground closes a little in each step. Leave out what would
    // break no rule even with unlimited mass, before any mass or joint is looked at.
    impacts.retain(|impact| {
        let sides = [impact.pair.0, impact.pair.1];
        sides.into_iter().flatten().any(|body| {
            let limit = nearest(body, &limits, &parents);
            judge_impact(impact.closing_speed, f32::INFINITY, limit, &settings).is_some()
        })
    });
    if impacts.is_empty() {
        return;
    }

    let mut joined: Option<EntityHashMap<Vec<Entity>>> = None;
    let mut arrested = EntityHashSet::default();
    impacts.sort_by(|a, b| b.closing_speed.total_cmp(&a.closing_speed));
    for impact in impacts {
        let jointed = joined.get_or_insert_with(|| {
            let mut graph = EntityHashMap::<Vec<Entity>>::default();
            for link in &links {
                graph.entry(link.body0).or_default().push(link.body1);
                graph.entry(link.body1).or_default().push(link.body0);
            }
            graph
        });
        let normal = impact.normal.as_dvec3();
        let effective_mass = |sides: [Option<RigidGroup>; 2]| {
            let inverse: f64 = sides
                .iter()
                .flatten()
                .map(|side| side.inverse_mass_at(impact.point, normal))
                .sum();
            // A side that is static, kinematic or absent is immovable.
            if inverse > 0.0 {
                inverse.recip() as f32
            } else {
                0.0
            }
        };

        if let (Some(first), Some(second)) = impact.pair
            && !arrested.contains(&first)
            && !arrested.contains(&second)
            && bodies
                .get(first)
                .is_ok_and(|item| *item.0 == RigidBody::Dynamic && !item.8)
            && jointed_members(first, jointed, &bodies).1.contains(&second)
        {
            // Two parts of one jointed object: only their relative motion can be
            // lost, and only these two parts feel the blow.
            let mass = effective_mass([
                rigid_group([first], &bodies),
                rigid_group([second], &bodies),
            ]);
            let cause = [first, second].into_iter().find_map(|part| {
                let limit = nearest(part, &limits, &parents);
                judge_impact(impact.closing_speed, mass, limit, &settings)
            });
            if let Some(cause) = cause {
                let pair = unordered(first, second);
                decided.internal.insert(pair);
                if touching_inside.insert(pair) {
                    let detail = format!(
                        "{} hit {} of the same object: {}; {} lost in the contact",
                        label(Some(first), &names),
                        label(Some(second), &names),
                        describe(cause),
                        joules(contact_energy_j(impact.closing_speed, mass)),
                    );
                    warn!("[physics] {detail}");
                    commands.trigger(TelemetryEvent {
                        name: "physics.internal-impact".to_owned(),
                        source: source_of(first, &names),
                        severity: Severity::Warning,
                        data: TelemetryValue::String(detail),
                        timestamp: 0.0,
                        sim_secs: 0.0,
                        sim_tick: 0,
                    });
                }
            }
            continue;
        }

        // Both sides feel the same blow, judged before either is arrested.
        let group_of = |body: Option<Entity>| {
            let body = body.filter(|body| {
                bodies
                    .get(*body)
                    .is_ok_and(|item| *item.0 == RigidBody::Dynamic)
            })?;
            rigid_group(jointed_members(body, jointed, &bodies).0, &bodies)
        };
        let mass = effective_mass([group_of(impact.pair.0), group_of(impact.pair.1)]);
        let energy = contact_energy_j(impact.closing_speed, mass);
        for (side, body, other) in [
            (-1.0_f32, impact.pair.0, impact.pair.1),
            (1.0_f32, impact.pair.1, impact.pair.0),
        ] {
            let Some(body) = body else { continue };
            if arrested.contains(&body) {
                continue;
            }
            let Ok((mode, _, _, _, _, _, _, _, crashed)) = bodies.get(body) else {
                continue;
            };
            if *mode != RigidBody::Dynamic || crashed {
                continue;
            }
            let (members, _) = jointed_members(body, jointed, &bodies);
            let limit = nearest(body, &limits, &parents);
            let Some(cause) = judge_impact(impact.closing_speed, mass, limit, &settings) else {
                continue;
            };

            // Arrest at the moment of contact: carry each member to the touch
            // point, take it out of any overlap along the normal, and stop it.
            let advance = impact.gap.max(0.0) / impact.closing_speed;
            let backout = impact.normal * side * (-impact.gap).max(0.0);
            for member in &members {
                let Ok((_, mut position, mut velocity, mut spin, ..)) = bodies.get_mut(*member)
                else {
                    continue;
                };
                let shift = velocity.0 * advance + backout;
                position.0 += shift.as_dvec3();
                velocity.0 = Vec3::ZERO;
                spin.0 = Vec3::ZERO;
            }

            let detail = format!(
                "{} crashed into {}: {}; {} lost in the contact, {} stopped",
                label(Some(body), &names),
                label(other, &names),
                describe(cause),
                joules(energy),
                match members.len() {
                    1 => "1 body".to_owned(),
                    count => format!("{count} bodies"),
                },
            );
            for member in &members {
                arrested.insert(*member);
                commands.entity(*member).try_insert(Crashed {
                    origin: body,
                    detail: detail.clone(),
                });
            }
            warn!("[physics] {detail}");
            commands.trigger(TelemetryEvent {
                name: "physics.crash".to_owned(),
                source: source_of(body, &names),
                severity: Severity::Warning,
                data: TelemetryValue::String(detail.clone()),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
            commands.trigger(StructuralCrash {
                origin: body,
                members,
                closing_speed_mps: impact.closing_speed,
                dissipated_energy_j: energy,
                detail,
            });
        }
    }
    decided.arrested = arrested;
}

/// Shape the solver's contacts: bound each point by the stricter
/// `maxContactImpulse` of its bodies, keep the contacts of bodies arrested by a
/// crash from bouncing or pushing them out of an overlap they no longer have, and
/// keep an internal impact from bouncing.
fn shape_contact_constraints(
    mut graph_constraints: ResMut<ConstraintGraph>,
    mut overflow: ResMut<ContactConstraints>,
    graph: Res<ContactGraph>,
    caps: Query<&MaxContactImpulse>,
    decided: Res<CrashedThisStep>,
) {
    if caps.is_empty() && decided.arrested.is_empty() && decided.internal.is_empty() {
        return;
    }
    // The solver keeps its contacts per graph color, plus an overflow list.
    let colored = graph_constraints.colors.iter_mut().flat_map(|color| {
        color
            .contact_constraints
            .iter_mut()
            .chain(color.articulated_constraints.iter_mut())
    });
    for constraint in colored.chain(overflow.iter_mut()) {
        let Some((_, pair)) = graph.get_by_id(constraint.contact_id) else {
            continue;
        };
        let bodies = [pair.body1, pair.body2];
        if bodies
            .into_iter()
            .flatten()
            .any(|body| decided.arrested.contains(&body))
        {
            for point in &mut constraint.points {
                point.normal_speed = 0.0;
                point.initial_separation = point.initial_separation.max(0.0);
                point.normal_part.impulse = 0.0;
                if let Some(tangent) = &mut point.tangent_part {
                    tangent.impulse = Default::default();
                }
            }
        } else if let [Some(first), Some(second)] = bodies
            && decided.internal.contains(&unordered(first, second))
        {
            for point in &mut constraint.points {
                point.normal_speed = 0.0;
            }
        }
        let cap = bodies
            .into_iter()
            .flatten()
            .filter_map(|body| caps.get(body).ok())
            .map(|cap| cap.0)
            .fold(f32::INFINITY, f32::min);
        if cap.is_finite() {
            for point in &mut constraint.points {
                point.normal_part.max_impulse = cap;
            }
        }
    }
}

/// Take a joint out of the solver for good.
pub fn break_joint(joint: Entity, commands: &mut Commands) {
    commands
        .entity(joint)
        .try_insert((JointDisabled, JointBroken, PhysicsObjectPaused));
}

/// Break every joint whose measured reaction exceeds its authored limits.
fn break_overloaded_joints(
    joints: Query<
        (
            Entity,
            &JointBreakLimits,
            &JointForces,
            Option<&Name>,
            Option<&GlobalEntityId>,
        ),
        Without<JointDisabled>,
    >,
    mut commands: Commands,
) {
    for (joint, limits, forces, name, id) in &joints {
        let force = forces.force().length();
        let torque = forces.torque().length();
        let reason = if force > limits.force_n {
            format!(
                "a reaction of {:.1} kN beyond its {:.1} kN break force",
                force / 1000.0,
                limits.force_n / 1000.0
            )
        } else if torque > limits.torque_nm {
            format!(
                "{:.1} kN m beyond its {:.1} kN m break torque",
                torque / 1000.0,
                limits.torque_nm / 1000.0
            )
        } else {
            continue;
        };
        let label = name.map_or_else(|| format!("joint {joint}"), |name| name.as_str().to_owned());
        let detail = format!("{label} broke under {reason}");
        warn!("[physics] {detail}");
        break_joint(joint, &mut commands);
        commands.trigger(TelemetryEvent {
            name: "physics.joint-broken".to_owned(),
            source: id.map_or(0, |id| id.get()),
            severity: Severity::Warning,
            data: TelemetryValue::String(detail),
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        });
    }
}

/// Report contacts whose normal force crosses a body's report threshold.
fn report_contact_forces(
    graph: Res<ContactGraph>,
    time: Res<Time>,
    thresholds: Query<&ContactReportThreshold>,
    names: Query<(Option<&Name>, Option<&GlobalEntityId>)>,
    mut reported: Local<HashSet<(Entity, Entity)>>,
    mut commands: Commands,
) {
    if thresholds.is_empty() {
        reported.clear();
        return;
    }
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let mut still = HashSet::new();
    for pair in graph.iter_active_touching() {
        let threshold = [pair.body1, pair.body2]
            .into_iter()
            .flatten()
            .filter_map(|body| thresholds.get(body).ok())
            .map(|threshold| threshold.0)
            .fold(f32::INFINITY, f32::min);
        if !threshold.is_finite() {
            continue;
        }
        let impulse: f32 = pair
            .manifolds
            .iter()
            .flat_map(|manifold| &manifold.points)
            .map(|point| point.normal_impulse)
            .sum();
        let force = impulse / dt;
        let key = (pair.collider1, pair.collider2);
        if force > threshold {
            still.insert(key);
            if reported.contains(&key) {
                continue;
            }
            let reporter = pair.body1.or(pair.body2).unwrap_or(pair.collider1);
            let detail = format!(
                "{} and {} press with {:.1} kN, above the {:.1} kN report threshold",
                label(pair.body1.or(Some(pair.collider1)), &names),
                label(pair.body2.or(Some(pair.collider2)), &names),
                force / 1000.0,
                threshold / 1000.0,
            );
            commands.trigger(TelemetryEvent {
                name: "physics.contact-report".to_owned(),
                source: source_of(reporter, &names),
                severity: Severity::Info,
                data: TelemetryValue::String(detail),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
        } else if reported.contains(&key) && force > threshold * REPORT_CLEAR_FRACTION {
            still.insert(key);
        }
    }
    *reported = still;
}

/// Owns crash arrest, contact impulse caps, joint breaking and contact reports.
pub struct StructuralLimitsPlugin;

impl Plugin for StructuralLimitsPlugin {
    fn build(&self, app: &mut App) {
        app.init_scene_resource::<CrashSettings>()
            .init_resource::<CrashedThisStep>()
            .init_resource::<JudgesStructure>()
            .register_type::<CrashSettings>()
            .register_type::<StructuralLimits>()
            .register_type::<MaxContactImpulse>()
            .register_type::<JointBreakLimits>()
            .register_type::<ContactReportThreshold>()
            .register_type::<JointBroken>()
            .register_type::<Crashed>()
            .add_systems(
                PhysicsSchedule,
                (hold_crashed_bodies, arrest_crashes)
                    .chain()
                    .run_if(resource_exists::<ContactGraph>)
                    .run_if(|judges: Res<JudgesStructure>| judges.0)
                    .in_set(avian3d::collision::narrow_phase::NarrowPhaseSystems::Last),
            )
            .add_systems(
                PhysicsSchedule,
                shape_contact_constraints
                    .run_if(resource_exists::<ContactConstraints>)
                    .run_if(resource_exists::<ConstraintGraph>)
                    .run_if(resource_exists::<ContactGraph>)
                    .after(SolverSystems::PrepareContactConstraints)
                    .before(SolverSystems::PreSubstep),
            )
            .add_systems(
                PhysicsSchedule,
                (
                    break_overloaded_joints.run_if(|judges: Res<JudgesStructure>| judges.0),
                    report_contact_forces.run_if(resource_exists::<ContactGraph>),
                )
                    .run_if(|time: Res<Time<Physics>>| !time.is_paused())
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
    fn a_landing_is_not_a_crash_and_a_fast_impact_is() {
        let settings = CrashSettings::default();
        assert_eq!(judge_impact(7.4, 4720.0, None, &settings), None);
        assert!(matches!(
            judge_impact(299.0, 4720.0, None, &settings),
            Some(CrashCause::Speed {
                authored: false,
                ..
            })
        ));
        assert_eq!(judge_impact(-3.0, 4720.0, None, &settings), None);
    }

    #[test]
    fn an_authored_speed_or_energy_limit_wins_over_the_scene() {
        let settings = CrashSettings::default();
        let strict = StructuralLimits {
            max_impact_speed_mps: Some(3.0),
            max_impact_energy_j: None,
        };
        assert!(matches!(
            judge_impact(4.0, 100.0, Some(strict), &settings),
            Some(CrashCause::Speed { authored: true, .. })
        ));
        // 4720 kg at 5 m/s carries 59 kJ.
        let absorbing = StructuralLimits {
            max_impact_speed_mps: None,
            max_impact_energy_j: Some(50_000.0),
        };
        assert!(matches!(
            judge_impact(5.0, 4720.0, Some(absorbing), &settings),
            Some(CrashCause::Energy { .. })
        ));
        assert_eq!(judge_impact(4.0, 4720.0, Some(absorbing), &settings), None);
        let off = CrashSettings {
            crash_speed_mps: f32::INFINITY,
        };
        assert_eq!(judge_impact(299.0, 4720.0, None, &off), None);
    }

    #[test]
    fn a_contact_feels_the_mass_behind_its_normal() {
        let cube = |mass: f64, side: f64, at: DVec3| {
            let inertia = mass * side * side / 6.0;
            (mass, at, DMat3::from_diagonal(DVec3::splat(inertia)))
        };
        let far = DVec3::new(4.0e8, -2.0e8, 1.0e8);
        // Two cubes side by side weigh together along the line through both.
        let pair =
            RigidGroup::new([cube(3.0, 1.0, far), cube(1.0, 1.0, far + DVec3::X * 4.0)]).unwrap();
        let head_on = pair.inverse_mass_at(far - DVec3::X, DVec3::X);
        assert!((head_on - 0.25).abs() < 1e-9, "{head_on}");
        // An eccentric blow also turns the pair: the centre lies 1 m along X,
        // I = 3·1² + 1·3² + 4/6, and the lever arm is 1 m.
        let eccentric = pair.inverse_mass_at(far, DVec3::Y);
        let expected = 0.25 + 1.0 / (12.0 + 4.0 / 6.0);
        assert!(
            (eccentric - expected).abs() < 1e-9,
            "{eccentric} {expected}"
        );
        assert!(RigidGroup::new([]).is_none());
    }
}
