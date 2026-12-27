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
//!   contact. Their kinetic energy is reported as dissipated by the crash, the
//!   contact is kept from bouncing, and [`StructuralCrash`] is triggered so the
//!   co-simulation pauses the object while the rest of the scene runs. Limits come
//!   from `LunCoStructuralLimitAPI` on the body or its nearest authored ancestor,
//!   and otherwise from the scene's crash speed (`lunco:physics:crashSpeed`).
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
    /// Largest survivable impact energy, J: the relative kinetic energy of the
    /// jointed body and what it hits, along the contact normal.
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
    /// Explanation with the measured speed, the limit and the dissipated energy.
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
    /// Kinetic energy of the arrested bodies, J.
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

/// Judge one impact. `reduced_mass_kg` is the effective mass of the collision
/// along the normal: the jointed body's mass, or less when it hits something
/// that moves.
pub fn judge_impact(
    closing_speed_mps: f32,
    reduced_mass_kg: f32,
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
    let energy = 0.5 * reduced_mass_kg * closing_speed_mps * closing_speed_mps;
    match limits.and_then(|limits| limits.max_impact_energy_j) {
        Some(limit) if energy > limit => Some(CrashCause::Energy {
            measured: energy,
            limit,
        }),
        _ => None,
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

fn label(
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

fn source_of(entity: Entity, names: &Query<(Option<&Name>, Option<&GlobalEntityId>)>) -> u64 {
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
}

type BodyItem<'a> = (
    &'a RigidBody,
    &'a mut Position,
    &'a mut LinearVelocity,
    &'a mut AngularVelocity,
    &'a Rotation,
    &'a ComputedMass,
    &'a ComputedAngularInertia,
    Has<Crashed>,
);

/// Bodies arrested by a crash in the current step.
#[derive(Resource, Default)]
struct ArrestedThisStep(EntityHashSet);

/// Hold crashed bodies at rest and arrest bodies whose contact crashes this step.
///
/// The contact graph is left as measured, so observers still read the impact;
/// only the solver's copy of the arrested contacts changes.
#[allow(clippy::too_many_arguments)]
fn arrest_crashes(
    graph: Res<ContactGraph>,
    mut arrested_now: ResMut<ArrestedThisStep>,
    settings: Res<CrashSettings>,
    time: Res<Time>,
    limits: Query<&StructuralLimits>,
    parents: Query<&ChildOf>,
    links: Query<&crate::PhysicsJointLink, Without<JointDisabled>>,
    names: Query<(Option<&Name>, Option<&GlobalEntityId>)>,
    mut bodies: Query<BodyItem>,
    mut commands: Commands,
) {
    for (_, _, mut velocity, mut spin, _, _, _, crashed) in &mut bodies {
        if crashed {
            velocity.0 = Vec3::ZERO;
            spin.0 = Vec3::ZERO;
        }
    }
    arrested_now.0.clear();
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
                    });
                }
            }
        }
        impacts.extend(deepest);
    }
    if impacts.is_empty() {
        return;
    }

    let mut joined: Option<EntityHashMap<Vec<Entity>>> = None;
    let mut arrested = EntityHashSet::default();
    impacts.sort_by(|a, b| b.closing_speed.total_cmp(&a.closing_speed));
    for impact in impacts {
        for (side, body, other) in [
            (-1.0_f32, impact.pair.0, impact.pair.1),
            (1.0_f32, impact.pair.1, impact.pair.0),
        ] {
            let Some(body) = body else { continue };
            if arrested.contains(&body) {
                continue;
            }
            let Ok((mode, _, _, _, _, _, _, crashed)) = bodies.get(body) else {
                continue;
            };
            if *mode != RigidBody::Dynamic || crashed {
                continue;
            }
            let jointed = joined.get_or_insert_with(|| {
                let mut graph = EntityHashMap::<Vec<Entity>>::default();
                for link in &links {
                    graph.entry(link.body0).or_default().push(link.body1);
                    graph.entry(link.body1).or_default().push(link.body0);
                }
                graph
            });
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
            // A body moving with what it hits shares the impact; one that is
            // static, kinematic or absent is immovable.
            let group_mass: f32 = members
                .iter()
                .filter_map(|member| bodies.get(*member).ok().map(|item| item.5.value()))
                .sum();
            let other_mass = other
                .filter(|other| !seen.contains(other))
                .and_then(|other| bodies.get(other).ok())
                .filter(|item| *item.0 == RigidBody::Dynamic)
                .map(|item| item.5.value());
            let reduced_mass = match other_mass {
                Some(mass) if mass > 0.0 => group_mass * mass / (group_mass + mass),
                _ => group_mass,
            };
            let limit = nearest(body, &limits, &parents);
            let Some(cause) = judge_impact(impact.closing_speed, reduced_mass, limit, &settings)
            else {
                continue;
            };

            // Arrest at the moment of contact: carry each member to the touch
            // point, take it out of any overlap along the normal, and stop it.
            // Two parts of one jointed object move as one arrested group, so a
            // common back-out cannot separate them; their overlap stays and the
            // arrested contact keeps it from being pushed apart.
            let internal = other.is_some_and(|other| seen.contains(&other));
            let advance = impact.gap.max(0.0) / impact.closing_speed;
            let backout = if internal {
                Vec3::ZERO
            } else {
                impact.normal * side * (-impact.gap).max(0.0)
            };
            let mut energy = 0.0_f32;
            for member in &members {
                let Ok((_, mut position, mut velocity, mut spin, rotation, mass, inertia, _)) =
                    bodies.get_mut(*member)
                else {
                    continue;
                };
                let local_spin = rotation.0.inverse() * spin.0;
                energy += 0.5 * mass.value() * velocity.0.length_squared()
                    + 0.5 * local_spin.dot(inertia.tensor() * local_spin);
                let shift = velocity.0 * advance + backout;
                position.0 += shift.as_dvec3();
                velocity.0 = Vec3::ZERO;
                spin.0 = Vec3::ZERO;
            }

            let rule = match cause {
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
            };
            let detail = format!(
                "{} crashed into {}: {rule}; {} of motion dissipated across {} bodies",
                label(Some(body), &names),
                label(other, &names),
                joules(energy),
                members.len(),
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
    arrested_now.0 = arrested;
}

/// Shape the solver's contacts: bound each point by the stricter
/// `maxContactImpulse` of its bodies, and keep the contacts of bodies arrested by
/// a crash from bouncing or pushing them out of an overlap they no longer have.
fn shape_contact_constraints(
    mut graph_constraints: ResMut<ConstraintGraph>,
    mut overflow: ResMut<ContactConstraints>,
    graph: Res<ContactGraph>,
    caps: Query<&MaxContactImpulse>,
    arrested: Res<ArrestedThisStep>,
) {
    if caps.is_empty() && arrested.0.is_empty() {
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
            .any(|body| arrested.0.contains(&body))
        {
            for point in &mut constraint.points {
                point.normal_speed = 0.0;
                point.initial_separation = point.initial_separation.max(0.0);
                point.normal_part.impulse = 0.0;
                if let Some(tangent) = &mut point.tangent_part {
                    tangent.impulse = Default::default();
                }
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
    mut reported: Local<bevy::platform::collections::HashSet<(Entity, Entity)>>,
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
    let mut still = bevy::platform::collections::HashSet::new();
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
            .init_resource::<ArrestedThisStep>()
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
                arrest_crashes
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
}
