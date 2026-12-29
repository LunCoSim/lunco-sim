//! Direction sources and the sight lines that publish them to co-simulation.
//!
//! The engine resolves two kinds of direction source. A finite target is a
//! position-bearing entity, and its bearing is computed per observer from
//! authoritative simulation poses through BigSpace. A framed ray is an
//! infinitely distant direction registered by an authored directional light,
//! carrying the angular size that light authored.
//!
//! Authored scenes reach these sources only through `LunCoSightLine` prims: a
//! child of an environment probe that names its target by USD relationship.
//! The USD bridge binds that relationship to a [`SightLine`]; this module
//! resolves it to a [`ResolvedSight`] and publishes the sight line's fixed
//! direction, range and angular-radius outputs. The share of the target that
//! natural bodies leave clear is resolved here too; the terrain owner combines it
//! with local terrain and publishes the visibility.
//!
//! Engine lighting resolves the celestial Sun and Earth by their internal
//! [`DirectionSourceId`] through [`resolve_direction_for_frame`].

use std::collections::BTreeMap;

use avian3d::prelude::{Collider, Position, RigidBodyColliders, Rotation, Sensor, SimpleCollider};
use bevy::math::DVec3;
use bevy::prelude::*;

use lunco_cosim_core::{
    SIGHT_ANGULAR_RADIUS_OUTPUT, SIGHT_DIRECTION_X_OUTPUT, SIGHT_DIRECTION_Y_OUTPUT,
    SIGHT_DIRECTION_Z_OUTPUT, SIGHT_RANGE_OUTPUT, SimComponent,
};
use lunco_spatial::coords::UnitDirection3;

use crate::occlusion::{CelestialOccluder, fraction_clear_of_body};

pub const SUN_DIRECTION_SOURCE: &str = "sun";
pub const EARTH_DIRECTION_SOURCE: &str = "earth";

pub use lunco_cosim_core::DirectionSourceId;

/// Composed-scene classification for whether celestial bodies own the Sun
/// direction source. The component is absent until the active scene's
/// composition has been inspected; a static authored-light ray must not be
/// published before that decision is available.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct CelestialSourceClassification {
    /// Whether the composed scene declares at least one celestial body source.
    pub has_source: bool,
}

/// On a scene root whose Sun direction comes from the ephemeris for the scene's
/// authored site and epoch.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct SiteSunDirection;

/// Engine identity of a catalogued celestial body entity, used by the
/// lighting systems to resolve the Sun and Earth.
#[derive(Component, Clone, Debug, Eq, PartialEq)]
pub struct DirectionTargetId(DirectionSourceId);

impl DirectionTargetId {
    pub fn new(value: &str) -> Option<Self> {
        DirectionSourceId::parse(value).map(Self)
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// Physical radius of a finite target, metres, from its owner's authoritative
/// body data (a celestial catalog entry, for example). A target without it is
/// sized from its admitted collision geometry, and is a point when it has none.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct DirectionTargetRadius(pub f64);

/// The physical entity standing for a declaration prim. A celestial body
/// declaration in USD links to the ephemeris body entity its owner spawned, so
/// a sight line that targets the declaration resolves the body's live pose.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalPresence(pub Entity);

/// A unit direction together with the frame in which its components live.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FramedDirection {
    pub frame: Entity,
    pub direction: UnitDirection3,
    /// Apparent angular radius of the ray's source disc, radians. A ray has no
    /// position, so its registering light supplies the size it authored (its
    /// UsdLux angle); zero is a point source.
    pub angular_radius: f64,
    /// The light entity that registered this ray. A sight line targeting that
    /// light's prim resolves to this ray.
    pub emitter: Entity,
}

/// Explicit infinite-range direction rays, keyed by engine source identity.
#[derive(Resource, Debug, Default)]
pub struct EnvironmentDirections {
    rays: BTreeMap<DirectionSourceId, FramedDirection>,
    revision: u64,
}

impl EnvironmentDirections {
    /// Set or withdraw one explicitly framed direction ray.
    pub fn set_named(&mut self, source: &str, sample: Option<FramedDirection>) -> bool {
        let Some(source) = DirectionSourceId::parse(source) else {
            return false;
        };
        let changed = match sample {
            Some(sample) => self.rays.insert(source, sample) != Some(sample),
            None => self.rays.remove(&source).is_some(),
        };
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    pub fn get_named(&self, source: &str) -> Option<FramedDirection> {
        // Keys were validated when admitted. A borrowed lookup cannot match
        // an invalid name and does not allocate a fresh identifier.
        self.rays.get(source).copied()
    }

    /// The ray registered by `emitter`, if that entity is a registered light.
    pub fn emitted_by(&self, emitter: Entity) -> Option<FramedDirection> {
        self.rays
            .values()
            .find(|ray| ray.emitter == emitter)
            .copied()
    }

    fn ray(&self, source: &DirectionSourceId) -> Option<FramedDirection> {
        self.rays.get(source).copied()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn clear(&mut self) {
        if !self.rays.is_empty() {
            self.rays.clear();
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

/// Why a requested direction could not be converted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DirectionResolutionError {
    Missing,
    Ambiguous,
    FrameUnavailable,
    Coincident,
}

/// Resolve and express an engine direction source in `target_frame`.
///
/// Point targets are computed per consumer from authoritative simulation poses. Framed
/// rays are rotated from their declared frame. A source must resolve to exactly
/// one of those representations; duplicate identities and mixed point/ray
/// definitions fail visibly.
pub fn resolve_direction_for_frame<F: bevy::ecs::query::QueryFilter + 'static>(
    source: &DirectionSourceId,
    target_frame: Entity,
    rays: Option<&EnvironmentDirections>,
    q_targets: &Query<(Entity, &DirectionTargetId)>,
    poses: &lunco_physics::SimulationPoseQuery<F>,
) -> Result<UnitDirection3, DirectionResolutionError> {
    let mut targets = q_targets
        .iter()
        .filter_map(|(entity, target)| (target.as_str() == source.as_str()).then_some(entity));
    let first_target = targets.next();
    if targets.next().is_some()
        || (first_target.is_some() && rays.and_then(|r| r.ray(source)).is_some())
    {
        return Err(DirectionResolutionError::Ambiguous);
    }
    if let Some(target) = first_target {
        return point_from(target_frame, target, poses).map(|(direction, _)| direction);
    }
    let ray = rays
        .and_then(|rays| rays.ray(source))
        .ok_or(DirectionResolutionError::Missing)?;
    ray_in(target_frame, &ray, poses)
}

fn point_from<F: bevy::ecs::query::QueryFilter + 'static>(
    observer: Entity,
    target: Entity,
    poses: &lunco_physics::SimulationPoseQuery<F>,
) -> Result<(UnitDirection3, f64), DirectionResolutionError> {
    let (observer_position, observer_rotation) = poses
        .pose(observer)
        .ok_or(DirectionResolutionError::FrameUnavailable)?;
    let target_position = poses
        .position(target)
        .ok_or(DirectionResolutionError::FrameUnavailable)?;
    let displacement = observer_rotation.0.inverse() * (target_position.0 - observer_position.0);
    let direction =
        UnitDirection3::normalized(displacement).ok_or(DirectionResolutionError::Coincident)?;
    Ok((direction, displacement.length()))
}

fn ray_in<F: bevy::ecs::query::QueryFilter + 'static>(
    observer: Entity,
    ray: &FramedDirection,
    poses: &lunco_physics::SimulationPoseQuery<F>,
) -> Result<UnitDirection3, DirectionResolutionError> {
    let (_, source_rotation) = poses
        .pose(ray.frame)
        .ok_or(DirectionResolutionError::FrameUnavailable)?;
    let (_, observer_rotation) = poses
        .pose(observer)
        .ok_or(DirectionResolutionError::FrameUnavailable)?;
    UnitDirection3::normalized(
        observer_rotation.0.inverse() * source_rotation.0 * ray.direction.components(),
    )
    .ok_or(DirectionResolutionError::FrameUnavailable)
}

/// One authored sight line: its parent probe (origin and mount frame) and the
/// entity its `lunco:sight:target` relationship names.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SightLine {
    pub probe: Entity,
    pub target: Entity,
}

/// A sight line's geometry in its probe's mount frame, published each fixed
/// tick by [`resolve_sight_lines`] and consumed by visibility sampling.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct ResolvedSight {
    pub direction: UnitDirection3,
    /// Probe-origin to target-origin distance; `None` for a framed ray.
    pub range_m: Option<f64>,
    /// Apparent angular radius of the target disc, radians.
    pub angular_radius: f64,
    /// Fraction of the target disc, `0..=1`, that natural bodies leave clear.
    /// Terrain and authored proxies are separate and owned by the sampler.
    pub clear_of_bodies: f64,
}

/// Natural bodies that can stand between a probe and its target.
#[derive(bevy::ecs::system::SystemParam)]
pub struct OccludingBodies<'w, 's> {
    bodies: Query<'w, 's, (Entity, &'static CelestialOccluder)>,
}

impl OccludingBodies<'_, '_> {
    /// Visible fraction of the target disc behind the body that covers most of
    /// it. Bodies that cover one target together usually overlap, so their
    /// shares are not added. The target does not hide itself, and a body whose
    /// owner publishes no pose has no place to hide anything from.
    fn clear_fraction(
        &self,
        observer: Entity,
        target: Option<Entity>,
        direction: UnitDirection3,
        range_m: Option<f64>,
        angular_radius: f64,
        poses: &lunco_physics::SimulationPoseQuery,
    ) -> f64 {
        self.bodies
            .iter()
            .filter(|(body, _)| Some(*body) != target)
            .filter_map(|(body, occluder)| {
                let (toward, distance) = point_from(observer, body, poses).ok()?;
                Some(fraction_clear_of_body(
                    occluder,
                    toward.components() * distance,
                    direction.components(),
                    range_m,
                    angular_radius,
                ))
            })
            .fold(1.0, f64::min)
    }
}

/// Collision-shape access for sizing a target without catalog radius data.
#[derive(bevy::ecs::system::SystemParam)]
pub struct TargetShapes<'w, 's> {
    bodies: Query<
        'w,
        's,
        (
            Option<&'static RigidBodyColliders>,
            Option<&'static lunco_physics::SourceColliders>,
        ),
    >,
    colliders:
        Query<'w, 's, (&'static Collider, &'static Position, &'static Rotation), Without<Sensor>>,
}

impl TargetShapes<'_, '_> {
    /// Bounding-sphere radius of the target's admitted collision shapes about
    /// `centre`, metres; zero for a target without shapes.
    fn bounding_radius(&self, target: Entity, centre: DVec3) -> f64 {
        let Ok((body, cooked)) = self.bodies.get(target) else {
            return 0.0;
        };
        let mut radius: f64 = 0.0;
        for native in lunco_physics::collider_candidates(target, body, cooked) {
            let Ok((collider, position, rotation)) = self.colliders.get(native) else {
                continue;
            };
            // Avian's broad-phase bounds are f32; widening them to f64 is exact.
            let aabb = collider.aabb(position.0, *rotation, 0.0);
            let (min, max) = (aabb.min.as_dvec3(), aabb.max.as_dvec3());
            for x in [min.x, max.x] {
                for y in [min.y, max.y] {
                    for z in [min.z, max.z] {
                        radius = radius.max((DVec3::new(x, y, z) - centre).length());
                    }
                }
            }
        }
        radius
    }
}

/// What a sight resolves against: a posed entity or a registered light ray.
enum SightTarget {
    Point(Entity),
    Ray(FramedDirection),
}

/// Direction, range and apparent size of `target` seen from `observer`'s
/// mount frame. Apparent size is `asin(R/d)` from the target's catalog radius,
/// else its collision bounding sphere, and the live distance; a ray carries its
/// authored angle.
fn sight_geometry(
    observer: Entity,
    target: SightTarget,
    poses: &lunco_physics::SimulationPoseQuery,
    radii: &Query<&DirectionTargetRadius>,
    shapes: &TargetShapes,
    bodies: &OccludingBodies,
) -> Result<ResolvedSight, DirectionResolutionError> {
    match target {
        SightTarget::Ray(ray) => ray_in(observer, &ray, poses).map(|direction| ResolvedSight {
            direction,
            range_m: None,
            angular_radius: ray.angular_radius,
            clear_of_bodies: bodies.clear_fraction(
                observer,
                None,
                direction,
                None,
                ray.angular_radius,
                poses,
            ),
        }),
        SightTarget::Point(target) => {
            let (direction, range) = point_from(observer, target, poses)?;
            let radius = match radii.get(target) {
                Ok(DirectionTargetRadius(radius)) => *radius,
                Err(_) => {
                    let centre = poses
                        .position(target)
                        .ok_or(DirectionResolutionError::FrameUnavailable)?
                        .0;
                    shapes.bounding_radius(target, centre)
                }
            };
            let angular_radius = libm::asin((radius.max(0.0) / range).min(1.0));
            Ok(ResolvedSight {
                direction,
                range_m: Some(range),
                angular_radius,
                clear_of_bodies: bodies.clear_fraction(
                    observer,
                    Some(target),
                    direction,
                    Some(range),
                    angular_radius,
                    poses,
                ),
            })
        }
    }
}

/// Why a sight has no current sample.
fn sight_error_detail(error: DirectionResolutionError) -> &'static str {
    match error {
        DirectionResolutionError::Missing => {
            "the target has no simulated pose and is not a registered directional light"
        }
        DirectionResolutionError::Ambiguous => "the target resolves to more than one source",
        DirectionResolutionError::FrameUnavailable => {
            "BigSpace cannot resolve the probe and target frames"
        }
        DirectionResolutionError::Coincident => "the target coincides with the probe origin",
    }
}

/// Resolve every sight line in its probe's mount frame and publish its fixed
/// direction, range and angular-radius outputs.
///
/// A target is resolved through its [`PhysicalPresence`] link when it is a
/// declaration, as the ray it emitted when it is a registered directional
/// light, and otherwise from its own simulated pose. Apparent size is
/// `asin(R/d)` from the target's [`DirectionTargetRadius`] or collision
/// bounding sphere and the live distance; a ray carries its authored angle. An
/// unresolvable sight line withdraws its samples and reports a diagnostic; a
/// running consumer of a withdrawn sample faults the exchange.
pub fn resolve_sight_lines(
    mut commands: Commands,
    rays: Option<Res<EnvironmentDirections>>,
    poses: lunco_physics::SimulationPoseQuery,
    presence: Query<&PhysicalPresence>,
    radii: Query<&DirectionTargetRadius>,
    shapes: TargetShapes,
    bodies: OccludingBodies,
    mut sights: Query<(
        Entity,
        &SightLine,
        &mut SimComponent,
        Option<&mut ResolvedSight>,
    )>,
    q_connections: Query<&lunco_cosim_core::SimConnection>,
    q_consumers: Query<&SimComponent, Without<SightLine>>,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    let mut findings = Vec::new();
    for (entity, sight, mut sim, mut previous) in &mut sights {
        let target = presence
            .get(sight.target)
            .map_or(sight.target, |link| link.0);
        let target = match rays.as_deref().and_then(|rays| rays.emitted_by(target)) {
            Some(ray) => SightTarget::Ray(ray),
            None => SightTarget::Point(target),
        };
        let resolved = sight_geometry(sight.probe, target, &poses, &radii, &shapes, &bodies);
        let changed = match resolved {
            Ok(resolved) => {
                // Same-tick consumers read the geometry in place; the first
                // sample is inserted once.
                match previous.as_deref_mut() {
                    Some(current) if *current != resolved => *current = resolved,
                    Some(_) => {}
                    None => {
                        commands.entity(entity).try_insert(resolved);
                    }
                }
                let components = resolved.direction.components();
                let outputs = &mut sim.bypass_change_detection().outputs;
                let mut changed = outputs.set(SIGHT_DIRECTION_X_OUTPUT, components.x);
                changed |= outputs.set(SIGHT_DIRECTION_Y_OUTPUT, components.y);
                changed |= outputs.set(SIGHT_DIRECTION_Z_OUTPUT, components.z);
                changed |= outputs.set(SIGHT_ANGULAR_RADIUS_OUTPUT, resolved.angular_radius);
                changed |= match resolved.range_m {
                    Some(range) => outputs.set(SIGHT_RANGE_OUTPUT, range),
                    None => outputs.remove(SIGHT_RANGE_OUTPUT).is_some(),
                };
                changed
            }
            Err(error) => {
                if previous.is_some() {
                    commands.entity(entity).try_remove::<ResolvedSight>();
                }
                findings.push(lunco_core::RuntimeDiagnostic {
                    code: "sight-line-unresolved".to_string(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "environment-sight-lines".to_string(),
                    subject: format!("{entity:?}"),
                    message: format!(
                        "sight line cannot be resolved: {}",
                        sight_error_detail(error)
                    ),
                });
                fault_running_sight_consumer(
                    entity,
                    sight_error_detail(error),
                    &q_connections,
                    &q_consumers,
                    &mut faults,
                );
                let outputs = &mut sim.bypass_change_detection().outputs;
                let mut changed = false;
                for name in [
                    SIGHT_DIRECTION_X_OUTPUT,
                    SIGHT_DIRECTION_Y_OUTPUT,
                    SIGHT_DIRECTION_Z_OUTPUT,
                    SIGHT_RANGE_OUTPUT,
                    SIGHT_ANGULAR_RADIUS_OUTPUT,
                ] {
                    changed |= outputs.remove(name).is_some();
                }
                changed
            }
        };
        if changed {
            sim.set_changed();
        }
    }
    if let Some(mut diagnostics) = diagnostics {
        diagnostics.replace_producer("environment-sight-lines", findings);
    }
}

/// A probe's resolved view of the scene Sun, consumed by visibility sampling.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct ResolvedSun(pub ResolvedSight);

/// Resolve the scene Sun for every probe whose Sun outputs are wired, and
/// publish its direction and apparent angular radius. The Sun is the unique
/// ephemeris `sun` body when the scene declares celestial bodies, otherwise
/// the ray registered by the scene's authored directional light.
pub fn resolve_probe_suns(
    mut commands: Commands,
    rays: Option<Res<EnvironmentDirections>>,
    poses: lunco_physics::SimulationPoseQuery,
    q_targets: Query<(Entity, &DirectionTargetId)>,
    radii: Query<&DirectionTargetRadius>,
    shapes: TargetShapes,
    occluding: OccludingBodies,
    mut probes: Query<
        (Entity, &mut SimComponent, Option<&mut ResolvedSun>),
        With<crate::EnvironmentProbe>,
    >,
    q_connections: Query<&lunco_cosim_core::SimConnection>,
    q_consumers: Query<&SimComponent, Without<crate::EnvironmentProbe>>,
    q_unavailable: Query<&lunco_cosim_core::initialization::UnavailableOutputs>,
    transitions: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    use lunco_cosim_core::{
        SUN_GEOMETRY_OUTPUTS, SUN_IRRADIANCE_SOURCE_CONNECTOR, SUN_VISIBILITY_OUTPUT,
    };
    // A scene that has finished loading and declares no Sun source can never
    // publish one: that is a terminal configuration fact, not a wait.
    let scene_settled = transitions
        .as_deref()
        .is_none_or(|coordinator| coordinator.active().is_none() && !coordinator.has_admitted());
    let wired: std::collections::HashSet<Entity> = q_connections
        .iter()
        .filter(|wire| {
            !wire.start_is_input
                && (SUN_GEOMETRY_OUTPUTS.contains(&wire.start_connector.as_str())
                    || wire.start_connector == SUN_VISIBILITY_OUTPUT)
        })
        .map(|wire| wire.start_element)
        .collect();
    let source = DirectionSourceId::parse(SUN_DIRECTION_SOURCE).expect("canonical Sun source id");
    let mut findings = Vec::new();
    for (probe, mut sim, mut previous) in &mut probes {
        let resolved = if wired.contains(&probe) {
            let mut bodies = q_targets
                .iter()
                .filter(|(_, id)| id.as_str() == SUN_DIRECTION_SOURCE)
                .map(|(entity, _)| entity);
            let ray = rays.as_deref().and_then(|rays| rays.ray(&source));
            let target = match (bodies.next(), bodies.next(), ray) {
                (Some(body), None, None) => Ok(SightTarget::Point(body)),
                (None, None, Some(ray)) => Ok(SightTarget::Ray(ray)),
                (None, None, None) => Err(DirectionResolutionError::Missing),
                _ => Err(DirectionResolutionError::Ambiguous),
            };
            // No Sun source at all after loading, or an ambiguous one, cannot
            // resolve later. A declared Sun without a pose yet is still loading.
            let terminal = match &target {
                Err(DirectionResolutionError::Missing) => scene_settled,
                Err(DirectionResolutionError::Ambiguous) => true,
                _ => false,
            };
            sync_sun_unavailability(
                &mut commands,
                probe,
                q_unavailable.get(probe).ok(),
                match &target {
                    Err(DirectionResolutionError::Missing) if terminal => Some(
                        "this scene declares no Sun: add the solar system (a celestial Sun body) \
                         or an authored DistantLight, or open the vehicle inside a scene that has one"
                            .to_owned(),
                    ),
                    Err(DirectionResolutionError::Ambiguous) => Some(
                        "this scene declares more than one Sun source (celestial bodies or \
                         DistantLights); keep exactly one"
                            .to_owned(),
                    ),
                    _ => None,
                },
                &[SUN_GEOMETRY_OUTPUTS, &[SUN_VISIBILITY_OUTPUT, SUN_IRRADIANCE_SOURCE_CONNECTOR]],
            );
            Some(target.and_then(|target| {
                sight_geometry(probe, target, &poses, &radii, &shapes, &occluding)
            }))
        } else {
            None
        };
        let changed = {
            let outputs = &mut sim.bypass_change_detection().outputs;
            match resolved {
                Some(Ok(resolved)) => {
                    match previous.as_deref_mut() {
                        Some(current) if current.0 != resolved => current.0 = resolved,
                        Some(_) => {}
                        None => {
                            commands.entity(probe).try_insert(ResolvedSun(resolved));
                        }
                    }
                    let components = resolved.direction.components();
                    let mut changed =
                        outputs.set(lunco_cosim_core::SUN_DIRECTION_X_OUTPUT, components.x);
                    changed |= outputs.set(lunco_cosim_core::SUN_DIRECTION_Y_OUTPUT, components.y);
                    changed |= outputs.set(lunco_cosim_core::SUN_DIRECTION_Z_OUTPUT, components.z);
                    changed |= outputs.set(
                        lunco_cosim_core::SUN_ANGULAR_RADIUS_OUTPUT,
                        resolved.angular_radius,
                    );
                    changed
                }
                unavailable => {
                    if previous.is_some() {
                        commands.entity(probe).try_remove::<ResolvedSun>();
                    }
                    if let Some(Err(error)) = unavailable {
                        let detail = sight_error_detail(error);
                        findings.push(lunco_core::RuntimeDiagnostic {
                            code: "probe-sun-unresolved".to_string(),
                            severity: lunco_core::DiagnosticSeverity::Error,
                            producer: "environment-probe-sun".to_string(),
                            subject: format!("{probe:?}"),
                            message: format!("the scene Sun cannot be resolved: {detail}"),
                        });
                        if feeds_running_consumer(probe, &q_connections, &q_consumers)
                            && let Some(faults) = faults.as_deref_mut()
                        {
                            faults.raise(
                                "environment-sun-unavailable",
                                Some(probe),
                                "EnvironmentProbe Sun",
                                format!(
                                    "the scene Sun is unavailable for a running co-simulation consumer: {detail}"
                                ),
                            );
                        }
                    }
                    let mut changed = false;
                    for name in SUN_GEOMETRY_OUTPUTS {
                        changed |= outputs.remove(name).is_some();
                    }
                    changed
                }
            }
        };
        if changed {
            sim.set_changed();
        }
    }
    if let Some(mut diagnostics) = diagnostics {
        diagnostics.replace_producer("environment-probe-sun", findings);
    }
}

/// Keep a producer's terminal output unavailability in step with its owner's
/// verdict. Consumers waiting on these ports fail with `reason` instead of
/// waiting for a sample that will never be published.
fn sync_sun_unavailability(
    commands: &mut Commands,
    producer: Entity,
    current: Option<&lunco_cosim_core::initialization::UnavailableOutputs>,
    reason: Option<String>,
    port_groups: &[&[&str]],
) {
    let ports = port_groups.iter().flat_map(|group| group.iter().copied());
    let mut next = current.cloned().unwrap_or_default();
    match &reason {
        Some(reason) => {
            for port in ports {
                next.0.insert(port.to_owned(), reason.clone());
            }
        }
        None => {
            for port in ports {
                next.0.remove(port);
            }
        }
    }
    if current == Some(&next) || (current.is_none() && next.0.is_empty()) {
        return;
    }
    if next.0.is_empty() {
        commands
            .entity(producer)
            .try_remove::<lunco_cosim_core::initialization::UnavailableOutputs>();
    } else {
        commands.entity(producer).try_insert(next);
    }
}

/// True when an output of `source` feeds a co-simulation consumer that is
/// already running. An unresolved environment fact is a diagnostic while the
/// scene prepares; it stops the simulation only once a running consumer
/// depends on it. Preparation (Modelica compilation included) is never held
/// behind a fact that nothing consumes yet.
fn feeds_running_consumer<F: bevy::ecs::query::QueryFilter>(
    source: Entity,
    q_connections: &Query<&lunco_cosim_core::SimConnection>,
    q_consumers: &Query<&SimComponent, F>,
) -> bool {
    q_connections.iter().any(|connection| {
        connection.start_element == source
            && !connection.start_is_input
            && q_consumers
                .get(connection.end_element)
                .is_ok_and(|consumer| {
                    matches!(
                        consumer.status,
                        lunco_cosim_core::SimStatus::Running | lunco_cosim_core::SimStatus::Paused
                    )
                })
    })
}

fn fault_running_sight_consumer(
    sight: Entity,
    cause: &str,
    q_connections: &Query<&lunco_cosim_core::SimConnection>,
    q_consumers: &Query<&SimComponent, Without<SightLine>>,
    faults: &mut Option<ResMut<lunco_core::RuntimeFaults>>,
) {
    if feeds_running_consumer(sight, q_connections, q_consumers)
        && let Some(faults) = faults.as_deref_mut()
    {
        faults.raise(
            "environment-sight-unavailable",
            Some(sight),
            "LunCoSightLine",
            format!("sight line is unavailable for a running co-simulation consumer: {cause}"),
        );
    }
}
