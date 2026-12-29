//! Physical visibility samples for sight lines and Sun irradiance at probes.
//!
//! A `LunCoSightLine`'s `visibility` output is the visible fraction of its
//! target's disc through admitted terrain and the parent probe's selected
//! optical proxies, averaged over the probe's sampling points. The target's
//! direction and apparent angular radius come from the environment owner's
//! [`ResolvedSight`]. The terrain skyline in the target's vertical plane is found
//! with one walk over the ground; bisecting ray elevation across the disc adds
//! the optical proxies and the far skyline. The occluding edge is treated as
//! horizontal across the disc, which is exact for a heightfield skyline; the
//! shared circle-segment law converts it to a disc fraction. The environment owner has
//! already resolved how much of the disc natural bodies cover; the published
//! visibility is the smaller of the two, because both describe one sky. A probe's
//! `sun_irradiance_w_m2` publishes the Sun's physical direct-normal irradiance.
//!
//! This consumes the authoritative f64 surface independently of camera LOD,
//! collider residency, and GPU work. Exact local pose/direction and surface
//! keys fence reuse between fixed ticks. Samples are computed only for wired
//! outputs.

use crate::far_horizon::FarHorizonProfile;
use crate::oracle::DemHeightField;
use avian3d::prelude::{Collider, Position, RigidBodyColliders, Rotation, Sensor};
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_cosim_core::initialization::UnavailableOutputs;
use lunco_cosim_core::{
    SIGHT_VISIBILITY_OUTPUT, SUN_IRRADIANCE_SOURCE_CONNECTOR, SUN_VISIBILITY_OUTPUT, SimComponent,
    SimConnection,
};
use lunco_environment::{
    EnvironmentProbe, ProbeOccluderPaths, ProbeSampling, ResolvedSight, ResolvedSun, SightLine,
    disc_fraction_above_edge,
};
use lunco_physics::SourceColliders;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Bisection steps locating an occluding edge across a target disc. After `n`
/// halvings the edge lies within `1/2^n` disc radii, and the visible fraction
/// changes at most `2/π` per radius of edge travel, so seven steps bound the
/// fraction error at 0.5%. The terrain skyline is found to half that distance.
const DISC_EDGE_BISECTIONS: usize = 7;

#[derive(Clone, PartialEq)]
struct SampleKey {
    terrain: Entity,
    surface: u64,
    /// Content key of the terrain's far-field skyline; zero when it has none.
    horizon: u64,
    origin: DVec3,
    direction: DVec3,
    point: usize,
}

/// One sight line's last admitted sample and the exact inputs that fence its reuse.
#[derive(Clone)]
struct VisibilitySample {
    keys: Vec<SampleKey>,
    origins: Vec<DVec3>,
    direction: DVec3,
    occluders: Arc<[Entity]>,
    geometry_revision: u64,
    angular_radius: f64,
    visibility: f64,
}

#[derive(Resource, Default)]
pub(crate) struct VisibilityMemo {
    geometry_index: lunco_physics::occlusion::CollisionOcclusionIndex,
    geometry_valid: bool,
    terrain_bounds: std::collections::HashMap<Entity, crate::SurfaceOcclusionCache>,
    samples: std::collections::HashMap<Entity, VisibilitySample>,
}

/// Outputs one probe's composed wires demand: its own Sun visibility and
/// irradiance, and the visibility of the sight lines it parents.
#[derive(Clone, Debug, Default, PartialEq)]
struct ProbeDemand {
    sights: BTreeSet<Entity>,
    sun: bool,
    irradiance: bool,
}

/// Membership is shared by initialization sampling and the fixed simulation clock.
#[derive(Resource, Default)]
pub(crate) struct SolarMembership {
    valid: bool,
    demand: HashMap<Entity, ProbeDemand>,
    probe_order: Vec<Entity>,
    participants: HashMap<Entity, Result<Arc<[Entity]>, String>>,
    colliders: Vec<Entity>,
    candidates: HashSet<Entity>,
}

impl lunco_core::SceneResource for VisibilityMemo {}
impl lunco_core::SceneResource for SolarMembership {}

pub(crate) fn register_solar_membership(app: &mut App) {
    fn watch<T: Component>(app: &mut App) {
        app.add_observer(|_: On<Add<T>>, mut m: ResMut<SolarMembership>| m.valid = false);
        app.add_observer(|_: On<Remove<T>>, mut m: ResMut<SolarMembership>| m.valid = false);
    }
    fn watch_candidate<T: Component>(app: &mut App) {
        app.add_observer(|event: On<Add<T>>, mut m: ResMut<SolarMembership>| {
            if m.candidates.contains(&event.entity) {
                m.valid = false;
            }
        });
        app.add_observer(|event: On<Remove<T>>, mut m: ResMut<SolarMembership>| {
            if m.candidates.contains(&event.entity) {
                m.valid = false;
            }
        });
    }
    use lunco_core::AppSceneExt;
    app.init_scene_resource::<SolarMembership>();
    app.init_scene_resource::<VisibilityMemo>();
    watch::<EnvironmentProbe>(app);
    watch::<ProbeSampling>(app);
    watch::<SimComponent>(app);
    watch::<ProbeOccluderPaths>(app);
    watch::<SimConnection>(app);
    watch_candidate::<RigidBodyColliders>(app);
    watch_candidate::<SourceColliders>(app);
    watch_candidate::<Collider>(app);
    watch_candidate::<Sensor>(app);
    watch_candidate::<Position>(app);
    watch_candidate::<Rotation>(app);
    watch_candidate::<DemHeightField>(app);
    watch_candidate::<crate::ColliderTileOf>(app);
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SolarGeometry<'w, 's> {
    membership: ResMut<'w, SolarMembership>,
    changed: Query<'w, 's, (), Or<(Changed<SimConnection>, Changed<ProbeOccluderPaths>)>>,
    changed_sources:
        Query<'w, 's, Entity, Or<(Changed<RigidBodyColliders>, Changed<SourceColliders>)>>,
    changed_colliders:
        Query<'w, 's, (), Or<(Changed<Collider>, Changed<Position>, Changed<Rotation>)>>,
    prims: Res<'w, lunco_usd_bevy_scene::prim_index::UsdPrimIndex>,
    sources: Query<
        'w,
        's,
        (
            Option<&'static avian3d::prelude::RigidBodyColliders>,
            Option<&'static lunco_physics::SourceColliders>,
        ),
    >,
    colliders: Query<
        'w,
        's,
        (
            Entity,
            &'static avian3d::prelude::Collider,
            &'static avian3d::prelude::Position,
            &'static avian3d::prelude::Rotation,
        ),
        (
            Without<avian3d::prelude::Sensor>,
            Without<DemHeightField>,
            Without<crate::ColliderTileOf>,
        ),
    >,
}

/// Drop demand for probe outputs their owner declared terminally unavailable.
fn withhold_unavailable(demand: &mut ProbeDemand, unavailable: Option<&UnavailableOutputs>) {
    let Some(unavailable) = unavailable else {
        return;
    };
    if unavailable.0.contains_key(SUN_VISIBILITY_OUTPUT) {
        demand.sun = false;
    }
    if unavailable.0.contains_key(SUN_IRRADIANCE_SOURCE_CONNECTOR) {
        demand.irradiance = false;
    }
}

/// Initialization samples wait for the physical providers' preparation.
/// Once admitted, malformed sampling or topology fails at the normal owner.
pub(crate) fn initialization_sample_ready(
    sun: Res<lunco_environment::SunState>,
    frame: Option<Res<lunco_spatial::ActivePhysicsFrame>>,
    preparing: Query<
        (),
        (
            With<crate::terrain::DemTerrainRequest>,
            Without<DemHeightField>,
        ),
    >,
    sights: Query<(&SightLine, Has<ResolvedSight>)>,
    suns: Query<(), With<ResolvedSun>>,
    unavailable: Query<&UnavailableOutputs>,
    connections: Query<&SimConnection>,
) -> bool {
    initialization_sample_wait(
        &sun,
        frame.is_some(),
        &preparing,
        &sights,
        &suns,
        &unavailable,
        &connections,
    )
    .is_none()
}

/// Why initialization samples cannot be published yet, or `None` when they
/// can. Shared by the run condition and the readiness diagnostic, so the
/// reason a scene waits is always the reason it is reported.
pub(crate) fn initialization_sample_wait(
    sun: &lunco_environment::SunState,
    frame_ready: bool,
    preparing: &Query<
        (),
        (
            With<crate::terrain::DemTerrainRequest>,
            Without<DemHeightField>,
        ),
    >,
    sights: &Query<(&SightLine, Has<ResolvedSight>)>,
    suns: &Query<(), With<ResolvedSun>>,
    unavailable: &Query<&UnavailableOutputs>,
    connections: &Query<&SimConnection>,
) -> Option<String> {
    if !frame_ready {
        return Some("the physical frame is not active yet".into());
    }
    if !preparing.is_empty() {
        return Some("authored terrain is still preparing its surface".into());
    }
    let plain = |entity: Entity| sights.get(entity).map(|(sight, _)| *sight);
    let mut demand = probe_demand_by(connections, plain);
    for (probe, demand) in demand.iter_mut() {
        withhold_unavailable(demand, unavailable.get(*probe).ok());
    }
    if demand.values().any(|probe| probe.irradiance) && sun.irradiance_w_m2.is_none() {
        return Some("solar irradiance has not been published yet".into());
    }
    // A demanded sight waits for its first resolved geometry; the
    // environment owner reports a target that cannot be resolved.
    for (probe, demand) in &demand {
        if demand.sun && !suns.contains(*probe) {
            return Some(format!("probe {probe:?} has no resolved Sun geometry yet"));
        }
        if let Some(sight) = demand
            .sights
            .iter()
            .find(|sight| !sights.get(**sight).is_ok_and(|(_, resolved)| resolved))
        {
            return Some(format!("sight line {sight:?} has no resolved geometry yet"));
        }
    }
    None
}

/// Publish the initialization wait as a runtime diagnostic while it lasts.
pub(crate) fn report_initialization_sample_wait(
    sun: Res<lunco_environment::SunState>,
    frame: Option<Res<lunco_spatial::ActivePhysicsFrame>>,
    preparing: Query<
        (),
        (
            With<crate::terrain::DemTerrainRequest>,
            Without<DemHeightField>,
        ),
    >,
    sights: Query<(&SightLine, Has<ResolvedSight>)>,
    suns: Query<(), With<ResolvedSun>>,
    unavailable: Query<&UnavailableOutputs>,
    connections: Query<&SimConnection>,
    diagnostics: Option<ResMut<lunco_core::RuntimeDiagnostics>>,
) {
    let Some(mut diagnostics) = diagnostics else {
        return;
    };
    let wait = initialization_sample_wait(
        &sun,
        frame.is_some(),
        &preparing,
        &sights,
        &suns,
        &unavailable,
        &connections,
    );
    let findings = wait.map(|message| lunco_core::RuntimeDiagnostic {
        code: "solar-initialization-wait".into(),
        severity: lunco_core::DiagnosticSeverity::Info,
        producer: "terrain-solar-initialization".into(),
        subject: "solar probe initialization".into(),
        message,
    });
    let current: Vec<_> = diagnostics
        .findings
        .iter()
        .filter(|finding| finding.producer == "terrain-solar-initialization")
        .cloned()
        .collect();
    let next: Vec<_> = findings.into_iter().collect();
    if current != next {
        diagnostics.replace_producer("terrain-solar-initialization", next);
    }
}

fn probe_demand(
    connections: &Query<&SimConnection>,
    sights: &Query<&SightLine>,
) -> HashMap<Entity, ProbeDemand> {
    probe_demand_by(connections, |entity| sights.get(entity).copied())
}

/// Demand per probe from composed output wires: a wired probe irradiance, or a
/// wired `visibility` output on one of the probe's sight lines.
fn probe_demand_by(
    connections: &Query<&SimConnection>,
    sight: impl Fn(Entity) -> Result<SightLine, bevy::ecs::query::QueryEntityError>,
) -> HashMap<Entity, ProbeDemand> {
    let mut demand = HashMap::<Entity, ProbeDemand>::new();
    for wire in connections.iter().filter(|wire| !wire.start_is_input) {
        match wire.start_connector.as_str() {
            SUN_IRRADIANCE_SOURCE_CONNECTOR => {
                demand.entry(wire.start_element).or_default().irradiance = true;
            }
            SUN_VISIBILITY_OUTPUT => {
                demand.entry(wire.start_element).or_default().sun = true;
            }
            SIGHT_VISIBILITY_OUTPUT => {
                if let Ok(line) = sight(wire.start_element) {
                    demand
                        .entry(line.probe)
                        .or_default()
                        .sights
                        .insert(wire.start_element);
                }
            }
            _ => {}
        }
    }
    demand
}

/// Height of a terrain's skyline above the centre of a target disc, in radians,
/// in the vertical plane of the terrain-local direction `target`. Infinite when
/// it covers the whole disc or none of it.
fn terrain_edge(
    surface: &crate::SurfaceOracle,
    origin: DVec3,
    target: DVec3,
    angular_radius: f64,
    budget: crate::SurfaceOcclusionBudget,
    remaining: &mut usize,
    cache: &mut crate::SurfaceOcclusionCache,
) -> Result<f64, String> {
    use std::f64::consts::FRAC_PI_2;
    let elevation = libm::asin(target.y.clamp(-1.0, 1.0));
    // Straight overhead every heading is the target's own.
    let heading = DVec3::new(target.x, 0.0, target.z)
        .try_normalize()
        .unwrap_or(DVec3::X);
    let slope = |angle: f64| {
        if angle >= FRAC_PI_2 {
            f64::INFINITY
        } else {
            libm::tan(angle.max(-FRAC_PI_2 + 1.0e-9))
        }
    };
    let range = [
        slope(elevation - angular_radius),
        slope(elevation + angular_radius),
    ];
    // A slope changes fastest away from the horizontal: this is the least change
    // that the angular tolerance makes anywhere on the disc.
    let flattest = if range[0] <= 0.0 && range[1] >= 0.0 {
        0.0
    } else {
        range[0].abs().min(range[1].abs())
    };
    let tolerance = angular_radius
        * 0.5_f64.powi(DISC_EDGE_BISECTIONS as i32 + 1)
        * (1.0 + flattest * flattest);
    let skyline =
        surface.skyline_slope(origin, heading, range, tolerance, budget, remaining, cache)?;
    Ok(if skyline.is_finite() {
        libm::atan(skyline) - elevation
    } else {
        skyline
    })
}

fn withdraw(sim: &mut Mut<SimComponent>, connector: &str) {
    if sim
        .bypass_change_detection()
        .outputs
        .remove(connector)
        .is_some()
    {
        sim.set_changed();
    }
}

fn publish(sim: &mut Mut<SimComponent>, connector: &str, value: f64) {
    if sim.outputs.get(connector).copied() != Some(value) {
        sim.bypass_change_detection()
            .outputs
            .insert(connector.to_string(), value);
        sim.set_changed();
    }
}

/// Publish only demanded visibility and irradiance, before cosimulation propagates wires.
pub(crate) fn publish_probe_visibility(
    sun: Res<lunco_environment::SunState>,
    budget: Res<crate::SurfaceOcclusionBudget>,
    poses: lunco_physics::SimulationPoseQuery,
    identities: Query<&lunco_usd_bevy_scene::UsdPrimPath>,
    terrains: Query<(Entity, &DemHeightField, Option<&FarHorizonProfile>)>,
    preparing_terrain: Query<
        Entity,
        (
            With<crate::terrain::DemTerrainRequest>,
            Without<DemHeightField>,
        ),
    >,
    connections: Query<&SimConnection>,
    sights: Query<&SightLine>,
    mut sight_outputs: Query<
        (
            Entity,
            &SightLine,
            Option<&ResolvedSight>,
            &mut SimComponent,
        ),
        Without<EnvironmentProbe>,
    >,
    mut probes: Query<
        (
            Entity,
            &ProbeSampling,
            &ProbeOccluderPaths,
            &mut SimComponent,
            Option<&ResolvedSun>,
            Option<&UnavailableOutputs>,
        ),
        With<EnvironmentProbe>,
    >,
    mut geometry: SolarGeometry,
    mut memo: ResMut<VisibilityMemo>,
    mut diagnostics: ResMut<lunco_core::RuntimeDiagnostics>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
) {
    let mut findings = Vec::new();
    let mut remaining_intervals = budget.max_tick_intervals;
    memo.samples
        .retain(|key, _| sights.contains(*key) || probes.contains(*key));
    memo.terrain_bounds
        .retain(|terrain, _| terrains.contains(*terrain));
    for cache in memo.terrain_bounds.values_mut() {
        cache.begin_batch();
    }
    let membership_changed = !geometry.membership.valid
        || geometry.prims.is_changed()
        || !geometry.changed.is_empty()
        || geometry
            .changed_sources
            .iter()
            .any(|source| geometry.membership.candidates.contains(&source));
    if membership_changed {
        geometry.membership.valid = false;
        let mut ordered = std::collections::BTreeMap::new();
        let demanded_probes = probe_demand(&connections, &sights);
        let mut participants = std::collections::HashMap::new();
        let mut shapes = HashSet::new();
        let mut candidates = HashSet::new();
        for (probe, _, paths, _, _, _) in &probes {
            let Ok(identity) = identities.get(probe) else {
                faults.raise(
                    "solar-probe-identity",
                    Some(probe),
                    "EnvironmentProbe admission",
                    "solar probe has no composed USD identity",
                );
                return;
            };
            if ordered.insert(identity.path.clone(), probe).is_some() {
                faults.raise(
                    "solar-probe-identity",
                    Some(probe),
                    "EnvironmentProbe admission",
                    format!("duplicate solar probe identity {}", identity.path),
                );
                return;
            }
            if !demanded_probes.contains_key(&probe) {
                continue;
            }
            let members = (|| {
                let mut selected = Vec::new();
                for path in &paths.0 {
                    let mut matched_source = false;
                    for &source in geometry.prims.in_stage(identity.stage_handle.id(), path) {
                        candidates.insert(source);
                        let Ok((body, cooked)) = geometry.sources.get(source) else {
                            continue;
                        };
                        let count = selected.len();
                        for native in lunco_physics::collider_candidates(source, body, cooked) {
                            candidates.insert(native);
                            let Ok((entity, ..)) = geometry.colliders.get(native) else {
                                continue;
                            };
                            shapes.insert(entity);
                            selected.push(entity);
                        }
                        if selected.len() != count {
                            if matched_source {
                                return Err(format!(
                                    "optical proxy '{path}' has multiple admitted sources"
                                ));
                            }
                            matched_source = true;
                        }
                    }
                    if !matched_source {
                        return Err(format!(
                            "optical proxy '{path}' has no admitted collision shape and pose"
                        ));
                    }
                }
                selected.sort_unstable();
                selected.dedup();
                Ok(Arc::from(selected))
            })();
            participants.insert(probe, members);
        }
        let mut colliders: Vec<_> = shapes.into_iter().collect();
        colliders.sort_unstable();
        *geometry.membership = SolarMembership {
            valid: true,
            demand: demanded_probes,
            participants,
            colliders,
            candidates,
            probe_order: ordered.into_values().collect(),
        };
    }
    // The admitted membership already owns canonical collider identities.
    // Only build a new shape snapshot when that membership or an admitted
    // collider's native geometry/pose changes. Stale/invalid snapshots are
    // never reused; eligibility is independent of light/probe motion.
    let refresh_geometry =
        !memo.geometry_valid
            || membership_changed
            || geometry.membership.colliders.iter().any(|&id| {
                !geometry.colliders.contains(id) || geometry.changed_colliders.contains(id)
            });
    let geometry_sample = if refresh_geometry {
        let shapes = geometry
            .membership
            .colliders
            .iter()
            .map(|&id| {
                let (entity, collider, position, rotation) =
                    geometry.colliders.get(id).map_err(|_| {
                        format!("optical collider {id:?} lost its admitted shape or pose")
                    })?;
                Ok(lunco_physics::occlusion::CollisionOccluder {
                    entity,
                    position: position.0,
                    rotation: rotation.0.as_dquat(),
                    shape: collider.shape_scaled().clone(),
                })
            })
            .collect::<Result<Vec<_>, String>>();
        let result = shapes.and_then(|shapes| memo.geometry_index.update(shapes));
        memo.geometry_valid = result.is_ok();
        result
    } else {
        Ok(())
    };
    // Memo keys are sight-line entities, and a probe entity for its own Sun.
    let demanded_keys: HashSet<Entity> = geometry
        .membership
        .demand
        .iter()
        .flat_map(|(probe, demand)| {
            demand
                .sights
                .iter()
                .copied()
                .chain(demand.sun.then_some(*probe))
        })
        .collect();
    let demanded_sights = &demanded_keys;
    memo.samples.retain(|key, _| demanded_keys.contains(key));
    for (sight, _, _, mut sim) in &mut sight_outputs {
        if !demanded_sights.contains(&sight) {
            withdraw(&mut sim, SIGHT_VISIBILITY_OUTPUT);
        }
    }
    for &entity in &geometry.membership.probe_order {
        let Ok((probe, sampling, _, mut probe_sim, probe_sun, unavailable)) =
            probes.get_mut(entity)
        else {
            continue;
        };
        let probe_sun = probe_sun.copied();
        let mut demand = geometry
            .membership
            .demand
            .get(&probe)
            .cloned()
            .unwrap_or_default();
        // The environment owner has declared these outputs impossible in this
        // scene (no Sun); their consumers fail on that reason instead.
        withhold_unavailable(&mut demand, unavailable);
        if !demand.irradiance {
            withdraw(&mut probe_sim, SUN_IRRADIANCE_SOURCE_CONNECTOR);
        }
        if !demand.sun {
            withdraw(&mut probe_sim, SUN_VISIBILITY_OUTPUT);
        }
        if demand == ProbeDemand::default() {
            continue;
        }
        let samples = (|| -> Result<(Option<f64>, Vec<(Entity, f64)>), String> {
            if !preparing_terrain.is_empty() {
                return Err("authored terrain has no admitted surface".into());
            }
            let irradiance = if demand.irradiance {
                let irradiance = sun
                    .irradiance_w_m2
                    .ok_or("physical solar irradiance unavailable")?;
                if !irradiance.is_finite() || irradiance < 0.0 {
                    return Err("invalid physical solar irradiance".into());
                }
                Some(irradiance)
            } else {
                None
            };
            let mut visibilities = Vec::new();
            if demand.sights.is_empty() && !demand.sun {
                return Ok((irradiance, visibilities));
            }
            geometry_sample.clone()?;
            let occluders = geometry
                .membership
                .participants
                .get(&probe)
                .cloned()
                .ok_or_else(|| "demanded probe has no admitted USD identity".to_string())??;
            if sampling.0.is_empty()
                || sampling.0.len() > 64
                || sampling.0.iter().any(|p| !p.is_finite())
            {
                return Err("visibility probe requires 1..64 finite sampling points".into());
            }
            let (physical_origin, physical_rotation) =
                poses.pose(probe).ok_or("probe physical pose unavailable")?;
            let physical_origin = physical_origin.0;
            let physical_rotation = physical_rotation.0;
            let origins: Vec<_> = sampling
                .0
                .iter()
                .map(|p| physical_origin + physical_rotation * *p)
                .collect();
            let mut targets = Vec::new();
            if demand.sun {
                let sun = probe_sun.ok_or("the scene Sun has no resolved geometry")?;
                targets.push((probe, sun.0));
            }
            for &sight in &demand.sights {
                let Ok((_, line, resolved, _)) = sight_outputs.get(sight) else {
                    return Err(format!("sight line {sight:?} has no output interface"));
                };
                if line.probe != probe {
                    return Err(format!("sight line {sight:?} changed its probe"));
                }
                let resolved = resolved
                    .copied()
                    .ok_or_else(|| format!("sight line {sight:?} has no resolved target"))?;
                targets.push((sight, resolved));
            }
            for (sight, resolved) in targets {
                if resolved.clear_of_bodies <= 0.0 {
                    // Nothing local can add to a target wholly behind a body.
                    visibilities.push((sight, 0.0));
                    continue;
                }
                let angular_radius = resolved.angular_radius;
                let physical_direction = lunco_spatial::coords::UnitDirection3::normalized(
                    physical_rotation * resolved.direction.components(),
                )
                .ok_or_else(|| format!("sight line {sight:?} physical frame unavailable"))?
                .components();
                let mut keys = Vec::with_capacity(terrains.iter().len() * sampling.0.len());
                let mut terrain_inverse: HashMap<Entity, DQuat> = HashMap::new();
                for (terrain, field, horizon) in &terrains {
                    let (terrain_origin, terrain_rotation) =
                        poses.pose(terrain).ok_or_else(|| {
                            format!("terrain physical pose unavailable for {terrain:?}")
                        })?;
                    let inverse = terrain_rotation.0.inverse();
                    terrain_inverse.insert(terrain, inverse);
                    let origin = inverse * (physical_origin - terrain_origin.0);
                    let rotation = (inverse * physical_rotation).normalize();
                    let direction = lunco_spatial::coords::UnitDirection3::normalized(
                        inverse * physical_direction,
                    )
                    .ok_or_else(|| format!("target-to-terrain frame unavailable for {terrain:?}"))?
                    .components();
                    for (point, offset) in sampling.0.iter().enumerate() {
                        keys.push(SampleKey {
                            terrain,
                            surface: field.0.surface_key(),
                            horizon: horizon.map_or(0, FarHorizonProfile::key),
                            origin: origin + rotation * *offset,
                            direction,
                            point,
                        });
                    }
                }
                keys.sort_by(|a, b| {
                    a.point
                        .cmp(&b.point)
                        .then(a.surface.cmp(&b.surface))
                        .then(a.origin.x.total_cmp(&b.origin.x))
                        .then(a.origin.y.total_cmp(&b.origin.y))
                        .then(a.origin.z.total_cmp(&b.origin.z))
                        .then(a.direction.x.total_cmp(&b.direction.x))
                        .then(a.direction.y.total_cmp(&b.direction.y))
                        .then(a.direction.z.total_cmp(&b.direction.z))
                });
                if let Some(previous) = memo.samples.get(&sight) {
                    if previous.keys == keys
                        && previous.origins == origins
                        && previous.direction == physical_direction
                        && previous.occluders == occluders
                        && previous.geometry_revision == memo.geometry_index.revision()
                        && previous.angular_radius == angular_radius
                    {
                        visibilities
                            .push((sight, previous.visibility.min(resolved.clear_of_bodies)));
                        continue;
                    }
                }
                let geometry_revision = memo.geometry_index.revision();
                // Elevation is measured in the physical frame, which is Y-up.
                let elevation = libm::asin(physical_direction.y.clamp(-1.0, 1.0));
                let horizontal =
                    DVec3::new(physical_direction.x, 0.0, physical_direction.z).normalize_or_zero();
                let at_elevation =
                    |angle: f64| horizontal * libm::cos(angle) + DVec3::Y * libm::sin(angle);
                let disc = angular_radius > 0.0 && horizontal != DVec3::ZERO;
                let VisibilityMemo {
                    geometry_index,
                    terrain_bounds,
                    ..
                } = &mut *memo;
                let mut visible = 0.0;
                for (point, origin) in origins.iter().enumerate() {
                    let local = |key: &SampleKey, ray: DVec3| -> Result<DVec3, String> {
                        let inverse = terrain_inverse.get(&key.terrain).ok_or_else(|| {
                            format!("terrain frame unavailable for {:?}", key.terrain)
                        })?;
                        Ok(
                            lunco_spatial::coords::UnitDirection3::normalized(*inverse * ray)
                                .ok_or_else(|| {
                                    format!(
                                        "target-to-terrain frame unavailable for {:?}",
                                        key.terrain
                                    )
                                })?
                                .components(),
                        )
                    };
                    let here = || keys.iter().filter(|key| key.point == point);
                    // Optical proxies and the far skyline are cheap lookups.
                    let clear_beyond_terrain = |ray: DVec3| -> Result<bool, String> {
                        if geometry_index.occludes(*origin, ray, &occluders)? {
                            return Ok(false);
                        }
                        for key in here() {
                            let (_, _, horizon) =
                                terrains.get(key.terrain).map_err(|e| e.to_string())?;
                            if let Some(profile) = horizon
                                && profile.blocks(local(key, ray)?)
                            {
                                return Ok(false);
                            }
                        }
                        Ok(true)
                    };
                    let highest = if disc {
                        at_elevation(elevation + angular_radius)
                    } else {
                        physical_direction
                    };
                    if !clear_beyond_terrain(highest)? {
                        continue;
                    }
                    // Height of the terrain skyline above the target's centre.
                    let mut skyline = f64::NEG_INFINITY;
                    for key in here() {
                        let (_, field, _) = terrains.get(key.terrain).map_err(|e| e.to_string())?;
                        let target = local(key, physical_direction)?;
                        let cache = terrain_bounds.entry(key.terrain).or_insert_with(|| {
                            let mut cache = crate::SurfaceOcclusionCache::default();
                            cache.begin_batch();
                            cache
                        });
                        let edge = if disc {
                            terrain_edge(
                                &field.0,
                                key.origin,
                                target,
                                angular_radius,
                                *budget,
                                &mut remaining_intervals,
                                cache,
                            )
                        } else {
                            field
                                .0
                                .occludes_ray(
                                    key.origin,
                                    target,
                                    *budget,
                                    &mut remaining_intervals,
                                    cache,
                                )
                                .map(|blocked| {
                                    if blocked {
                                        f64::INFINITY
                                    } else {
                                        f64::NEG_INFINITY
                                    }
                                })
                        }
                        .map_err(|reason| {
                            format!(
                                "sample {point} on {:?}, origin {:?}, direction {target:?}: {reason}",
                                key.terrain, key.origin
                            )
                        })?;
                        skyline = skyline.max(edge);
                    }
                    if skyline == f64::INFINITY {
                        continue;
                    }
                    if !disc {
                        visible += 1.0;
                        continue;
                    }
                    // Height above the centre, from the lower limb to the upper.
                    let clear = |offset: f64| -> Result<bool, String> {
                        Ok(offset >= skyline
                            && clear_beyond_terrain(at_elevation(elevation + offset))?)
                    };
                    visible += if clear(-angular_radius)? {
                        1.0
                    } else {
                        let (mut low, mut high) = (-angular_radius, angular_radius);
                        for _ in 0..DISC_EDGE_BISECTIONS {
                            let middle = 0.5 * (low + high);
                            if clear(middle)? {
                                high = middle;
                            } else {
                                low = middle;
                            }
                        }
                        disc_fraction_above_edge(-0.5 * (low + high) / angular_radius)
                    };
                }
                let visibility = visible / origins.len() as f64;
                memo.samples.insert(
                    sight,
                    VisibilitySample {
                        keys,
                        origins: origins.clone(),
                        direction: physical_direction,
                        occluders: occluders.clone(),
                        geometry_revision,
                        angular_radius,
                        visibility,
                    },
                );
                visibilities.push((sight, visibility.min(resolved.clear_of_bodies)));
            }
            Ok((irradiance, visibilities))
        })();
        match samples {
            Ok((irradiance, visibilities)) => {
                if let Some(irradiance) = irradiance {
                    publish(&mut probe_sim, SUN_IRRADIANCE_SOURCE_CONNECTOR, irradiance);
                }
                for (key, visibility) in visibilities {
                    if key == probe {
                        publish(&mut probe_sim, SUN_VISIBILITY_OUTPUT, visibility);
                    } else if let Ok((_, _, _, mut sim)) = sight_outputs.get_mut(key) {
                        publish(&mut sim, SIGHT_VISIBILITY_OUTPUT, visibility);
                    }
                }
            }
            Err(message) => {
                withdraw(&mut probe_sim, SUN_IRRADIANCE_SOURCE_CONNECTOR);
                withdraw(&mut probe_sim, SUN_VISIBILITY_OUTPUT);
                memo.samples.remove(&probe);
                for &sight in &demand.sights {
                    memo.samples.remove(&sight);
                    if let Ok((_, _, _, mut sim)) = sight_outputs.get_mut(sight) {
                        withdraw(&mut sim, SIGHT_VISIBILITY_OUTPUT);
                    }
                }
                findings.push(lunco_core::RuntimeDiagnostic {
                    code: "solar-sample-unavailable".into(),
                    severity: lunco_core::DiagnosticSeverity::Error,
                    producer: "terrain-sun-visibility".into(),
                    subject: format!("{probe:?}"),
                    message: message.clone(),
                });
                faults.raise(
                    "solar-sample-unavailable",
                    Some(probe),
                    "EnvironmentProbe visibility",
                    message,
                );
                break;
            }
        }
    }
    diagnostics.replace_producer("terrain-sun-visibility", findings);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use lunco_spatial::coords::UnitDirection3;

    fn wire(world: &mut World, from: Entity, connector: &str, to: Entity) {
        world.spawn(SimConnection {
            start_element: from,
            start_connector: connector.into(),
            start_is_input: false,
            end_element: to,
            end_connector: "input".into(),
            scale: 1.0,
            offset: 0.0,
        });
    }

    #[test]
    fn initialization_waits_for_resolved_sight_lines_and_demanded_irradiance() {
        let mut world = World::new();
        let frame = world.spawn(Transform::default()).id();
        world.insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        world.insert_resource(lunco_environment::SunState::default());
        let probe = world.spawn(EnvironmentProbe).id();
        let target = world.spawn(Transform::default()).id();
        let consumer = world.spawn_empty().id();
        let sight = world.spawn(SightLine { probe, target }).id();
        assert!(
            world.run_system_once(initialization_sample_ready).unwrap(),
            "an unwired sight line demands no sample"
        );
        wire(&mut world, sight, SIGHT_VISIBILITY_OUTPUT, consumer);
        assert!(
            !world.run_system_once(initialization_sample_ready).unwrap(),
            "a wired visibility waits for the environment owner's resolved geometry"
        );
        world.entity_mut(sight).insert(ResolvedSight {
            direction: UnitDirection3::from_unit(DVec3::Y).unwrap(),
            range_m: Some(100.0),
            angular_radius: 0.0,
            clear_of_bodies: 1.0,
        });
        assert!(world.run_system_once(initialization_sample_ready).unwrap());
        wire(&mut world, probe, SUN_IRRADIANCE_SOURCE_CONNECTOR, consumer);
        assert!(
            !world.run_system_once(initialization_sample_ready).unwrap(),
            "a wired irradiance waits for the physical Sun sample"
        );
        world
            .resource_mut::<lunco_environment::SunState>()
            .publish_physical(Some(1361.0))
            .unwrap();
        assert!(world.run_system_once(initialization_sample_ready).unwrap());
    }
}
