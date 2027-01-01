//! Physics-backed spatial-query providers exposed to the API / scripting.
//!
//! Registered into [`ApiQueryRegistry`] so any caller — HTTP API, MCP, or a
//! rhai scenario via `query("Raycast", #{...})` — can sense geometry WITHOUT
//! taking an avian dependency. avian stays contained behind this string-keyed
//! provider seam (the read-side twin of the `#[Command]` bus).

use avian3d::prelude::*;
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_api::queries::{
    ApiQueryError, ApiQueryProvider, ApiQueryRegistry, ApiQueryResult, api_param_u64,
};
use lunco_api::{api_param_array, api_param_bool, api_param_f64};
use lunco_api_core::{ApiErrorCode, ApiValue, api_value, api_value_from_u64};
use lunco_core::GlobalEntityIndex;
use lunco_core::{GlobalEntityId, TriggerZone};
use lunco_spatial::coords::GridPos;
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

/// Parse a three-coordinate vector under `key`.
fn parse_vec3(params: &ApiValue, key: &str) -> Option<DVec3> {
    let a = api_param_array(params, key)?;
    if a.len() < 3 {
        return None;
    }
    Some(DVec3::new(a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?))
}

/// `Raycast` — cast a world-space ray, return the first collider hit.
/// params: `{ origin:[x,y,z], dir:[x,y,z], max?:f64, exclude_sensors?:bool, solid?:bool }` ·
/// returns: `{ hit, entity:gid|null, distance, point:[x,y,z], normal:[x,y,z] }`.
pub(crate) struct RaycastProvider;
impl ApiQueryProvider for RaycastProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "Raycast"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let (Some(origin), Some(dir_v)) = (parse_vec3(params, "origin"), parse_vec3(params, "dir"))
        else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "Raycast: `origin` and `dir` [x,y,z] required",
            ));
        };
        let max = optional_f64(params, "max", 1.0e6, "Raycast")?;
        let Ok(dir) = Dir3::new(dir_v.as_vec3()) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "Raycast: `dir` must be non-zero",
            ));
        };
        let exclude_sensors = match params.get("exclude_sensors") {
            None => false,
            Some(ApiValue::Bool(value)) => *value,
            Some(_) => {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "Raycast: `exclude_sensors` must be a boolean",
                ));
            }
        };
        let solid = match params.get("solid") {
            None => true,
            Some(ApiValue::Bool(value)) => *value,
            Some(_) => {
                return Err(ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "Raycast: `solid` must be a boolean",
                ));
            }
        };
        let filter = if exclude_sensors {
            SpatialQueryFilter::from_excluded_entities(
                QueryState::<Entity, With<Sensor>>::try_new(world)
                    .into_iter()
                    .flat_map(|mut sensors| sensors.iter(world).collect::<Vec<_>>()),
            )
        } else {
            SpatialQueryFilter::default()
        };
        cast_ray_response(world, GridPos(origin), dir, max, solid, &filter)
    }
}

/// `GroundHeight` — collider/terrain height under a world `(x, z)` by casting
/// straight down. params: `{ x:f64, z:f64, from?:f64, max?:f64 }` ·
/// returns: `{ hit, height, entity:gid|null, normal:[x,y,z] }`.
pub(crate) struct GroundHeightProvider;
impl ApiQueryProvider for GroundHeightProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "GroundHeight"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let (Some(x), Some(z)) = (api_param_f64(params, "x"), api_param_f64(params, "z")) else {
            return Err(ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                "GroundHeight: `x` and `z` required",
            ));
        };
        let from = optional_f64(params, "from", 1.0e5, "GroundHeight")?;
        let max = optional_f64(params, "max", 2.0e5, "GroundHeight")?;
        let origin = GridPos(DVec3::new(x, from, z));
        let Some(ray) = cast_ray_response(
            world,
            origin,
            Dir3::NEG_Y,
            max,
            true,
            &SpatialQueryFilter::default(),
        )?
        else {
            return Ok(None);
        };
        let hit = api_param_bool(&ray, "hit").ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                "GroundHeight: ray query returned no `hit` boolean",
            )
        })?;
        let height = match ray.get("point") {
            Some(ApiValue::Array(point)) => point.get(1).and_then(ApiValue::as_f64),
            _ => None,
        };
        let entity = ray.get("entity").cloned().unwrap_or(ApiValue::Unit);
        let normal = ray.get("normal").cloned().unwrap_or(ApiValue::Unit);
        Ok(Some(api_value!({
            "hit": hit,
            "height": height,
            "entity": entity,
            "normal": normal,
        })))
    }
}

/// `SensorOccupants` — current moving-body contacts for a sensor's stable id.
/// Unlike an enter pulse, this snapshot remains available when a script starts
/// after the first physics contact. The route policy and other consumers decide
/// what occupancy means; Avian remains the sole owner of contact truth.
pub(crate) struct SensorOccupantsProvider;
impl ApiQueryProvider for SensorOccupantsProvider {
    fn owner(&self) -> lunco_api::WorldOwner {
        lunco_api::WorldOwner::Simulation
    }

    fn name(&self) -> &'static str {
        "SensorOccupants"
    }

    fn execute(&self, world: &World, params: &ApiValue) -> ApiQueryResult {
        let sensor_id = api_param_u64(params, "sensor")
            .filter(|id| *id != 0)
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::DeserializationError,
                    "SensorOccupants: `sensor` stable entity id is required",
                )
            })?;
        let registry = world.get_resource::<GlobalEntityIndex>().ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                "SensorOccupants: stable entity registry is unavailable",
            )
        })?;
        let sensor = registry
            .resolve(&GlobalEntityId::from_raw(sensor_id))
            .filter(|entity| world.get::<Sensor>(*entity).is_some())
            .ok_or_else(|| {
                ApiQueryError::new(
                    ApiErrorCode::EntityNotFound,
                    "SensorOccupants: `sensor` does not identify a live sensor",
                )
            })?;
        let graph = world.get_resource::<ContactGraph>().ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::InternalError,
                "SensorOccupants: physics contact graph is unavailable",
            )
        })?;
        let mut entrants = touching_entrants(graph, registry, sensor, |body| {
            body.is_some_and(|entity| {
                matches!(
                    world.get::<RigidBody>(entity),
                    Some(RigidBody::Dynamic | RigidBody::Kinematic)
                )
            })
        });
        entrants.sort_unstable();
        entrants.dedup();
        Ok(Some(ApiValue::map([(
            "entrants",
            ApiValue::Array(entrants.into_iter().map(api_value_from_u64).collect()),
        )])))
    }
}

/// Shared cast → typed value. Maps the hit collider back to its `GlobalEntityId` (null
/// when the collider has no registered id, e.g. unregistered terrain).
///
/// `origin` is a [`GridPos`] in the explicit
/// [`lunco_spatial::ActivePhysicsFrame`] — the same f64 frame used by Avian,
/// `TerrainHeight`, spawn commands, position ports, and site-local navigation.
/// API callers never provide a camera-relative render point: that frame moves
/// whenever BigSpace recentres and is therefore not stable user or simulation
/// state. The returned point stays in the same active frame.
fn cast_ray_response(
    world: &World,
    origin: GridPos,
    dir: Dir3,
    max: f64,
    solid: bool,
    filter: &SpatialQueryFilter,
) -> ApiQueryResult {
    let query_state = world.resource::<lunco_physics::GridSpatialQueryState>();
    let result = query_state.with_query(world, |spatial| {
        let registry = world.resource::<GlobalEntityIndex>();
        let hit = spatial.cast_ray_grid(origin, dir, max, solid, filter);
        (hit, registry)
    });
    let Ok((hit, registry)) = result else {
        return Err(ApiQueryError::new(
            ApiErrorCode::InternalError,
            "Raycast: spatial query is unavailable",
        ));
    };
    match hit {
        Some(hit) => {
            let point = origin.0 + (*dir).as_dvec3() * f64::from(hit.distance);
            let entity = registry.id_of(hit.entity).map(|g| g.get());
            Ok(Some(api_value!({
                "hit": true,
                "entity": entity,
                "distance": f64::from(hit.distance),
                "point": api_value!([point.x, point.y, point.z]),
                "normal": api_value!([hit.normal.x, hit.normal.y, hit.normal.z]),
            })))
        }
        None => Ok(Some(api_value!({ "hit": false }))),
    }
}

fn optional_f64(
    params: &ApiValue,
    name: &str,
    default: f64,
    query: &str,
) -> Result<f64, ApiQueryError> {
    match params.get(name) {
        None => Ok(default),
        Some(_) => api_param_f64(params, name).ok_or_else(|| {
            ApiQueryError::new(
                ApiErrorCode::DeserializationError,
                format!("{query}: `{name}` must be a number"),
            )
        }),
    }
}

/// Register the physics-backed spatial providers. Idempotent re: the registry
/// resource (init-if-absent), so plugin ordering vs. `LunCoApiPlugin` doesn't
/// matter.
pub(crate) fn register_physics_queries(app: &mut App) {
    app.init_resource::<ApiQueryRegistry>();
    app.init_resource::<lunco_physics::GridSpatialQueryState>();
    app.add_systems(Startup, initialize_grid_spatial_query_state);
    let mut reg = app.world_mut().resource_mut::<ApiQueryRegistry>();
    reg.register(RaycastProvider);
    reg.register(GroundHeightProvider);
    reg.register(SensorOccupantsProvider);
}

fn initialize_grid_spatial_query_state(world: &mut World) {
    let state = world
        .remove_resource::<lunco_physics::GridSpatialQueryState>()
        .expect("GridSpatialQueryState resource initialized");
    state.initialize(world);
    world.insert_resource(state);
}

// ── Collision / trigger-volume events → the telemetry bus ───────────────────
//
// avian's `CollisionStart` / `CollisionEnd` are the physics-truth for "two
// colliders started/stopped touching". We mirror them onto the engine-wide
// `TelemetryEvent` bus so a rhai scenario's `on_event` hook can REACT to
// contact (entered a trigger zone, hit an obstacle) instead of polling
// `distance()` every tick. Scripting never sees avian — it just receives a
// `COLLISION_START` / `COLLISION_END` telemetry pulse like any other event.
//
// avian only emits these for entities carrying `CollisionEventsEnabled`, so
// there is NO firehose by default: a wheel resting on terrain is silent. Sensor
// (trigger-volume) entities get the marker auto-added below for zero-config
// zone triggers; solid bodies that want collision callbacks must carry it
// explicitly (authored in USD / spawn code).

/// The `GlobalEntityId` (as `u64`) for a contact side: the collider's own id if
/// it's registered, else its rigid body's id. `None` when neither is registered
/// (nothing a script could name).
fn contact_gid(reg: &GlobalEntityIndex, collider: Entity, body: Option<Entity>) -> Option<u64> {
    reg.id_of(collider)
        .or_else(|| body.and_then(|b| reg.id_of(b)))
        .map(|g| g.get())
        // `0` is the wire sentinel used by contact_pair for an unregistered
        // side. Never turn an invalid/reserved zero identity into a named
        // arrival that a scenario cannot resolve back to an entity.
        .filter(|id| *id != 0)
}

/// `"a:b"` gid pair for a contact, or `None` if neither side is a registered
/// entity. An unregistered side is reported as `0` (e.g. rover hits unregistered
/// terrain → `"42:0"`), so a script still learns it touched *something*.
fn contact_pair(
    reg: &GlobalEntityIndex,
    c1: Entity,
    b1: Option<Entity>,
    c2: Entity,
    b2: Option<Entity>,
) -> Option<String> {
    let a = contact_gid(reg, c1, b1).unwrap_or(0);
    let b = contact_gid(reg, c2, b2).unwrap_or(0);
    if a == 0 && b == 0 {
        return None;
    }
    Some(format!("{a}:{b}"))
}

/// The named trigger-zone events a contact produces: for each side that is a
/// sensor carrying a non-empty `TriggerZone` label, an
/// `("<verb>:<zone>", entrant_gid)` pair, where the entrant is the OTHER side
/// and has a registered stable id. The entrant must be a moving rigid body;
/// static terrain, scenery, and unidentified contacts are not arrivals. Empty
/// when neither side has a label. Generic collision events remain available,
/// and sensor pairs additionally produce identity-based sensor transitions.
///
/// `zone_name` maps a collider entity to its explicitly authored zone label;
/// abstracted as a closure so this stays a pure, unit-testable function.
/// Entrant identity of every moving collider currently touching `sensor`, one
/// entry per touching collider pair. A body whose child colliders are not
/// registered appears once per collider under the body's identity.
fn touching_entrants(
    graph: &ContactGraph,
    reg: &GlobalEntityIndex,
    sensor: Entity,
    is_moving_body: impl Fn(Option<Entity>) -> bool,
) -> Vec<u64> {
    graph
        .contact_pairs_with(sensor)
        .filter(|pair| pair.is_touching())
        .filter_map(|pair| {
            let (collider, body) = if pair.collider1 == sensor {
                (pair.collider2, pair.body2)
            } else {
                (pair.collider1, pair.body1)
            };
            is_moving_body(body)
                .then(|| contact_gid(reg, collider, body))
                .flatten()
        })
        .collect()
}

/// A sensor event before occupancy is resolved: the sensor collider and the
/// entrant identity it concerns, the event name and its source identity.
#[derive(Clone, Debug, PartialEq)]
struct SensorTransition {
    sensor: Entity,
    entrant: i64,
    name: String,
    source: u64,
}

/// Reduce one physics step's per-collider transitions to occupancy edges of an
/// entrant identity. `started` and `ended` list one `(sensor, entrant)` key per
/// collider pair that began or stopped touching this step; `touching` counts
/// the pairs of a key touching after the step. The pairs touching before the
/// step are therefore `touching - started + ended`. An entrant enters when it
/// had no touching pair before and has one now, and exits when it had one and
/// has none now. Each `(sensor, entrant, name)` fires at most once, in
/// first-seen order.
fn occupancy_edges(
    transitions: Vec<SensorTransition>,
    started: &[(Entity, i64)],
    ended: &[(Entity, i64)],
    touching: impl Fn(Entity, i64) -> usize,
    entering: bool,
) -> Vec<SensorTransition> {
    let count = |keys: &[(Entity, i64)], sensor: Entity, entrant: i64| {
        keys.iter().filter(|key| **key == (sensor, entrant)).count()
    };
    let mut fired: Vec<SensorTransition> = Vec::new();
    for transition in transitions {
        if fired.iter().any(|seen| {
            seen.sensor == transition.sensor
                && seen.entrant == transition.entrant
                && seen.name == transition.name
        }) {
            continue;
        }
        let (sensor, entrant) = (transition.sensor, transition.entrant);
        let now = touching(sensor, entrant);
        let before =
            (now + count(ended, sensor, entrant)).saturating_sub(count(started, sensor, entrant));
        let edge = if entering {
            before == 0 && now > 0
        } else {
            before > 0 && now == 0
        };
        if edge {
            fired.push(transition);
        }
    }
    fired
}

fn zone_events(
    verb: &str,
    c1: Entity,
    b1: Option<Entity>,
    c2: Entity,
    b2: Option<Entity>,
    zone_name: impl Fn(Entity) -> Option<String>,
    reg: &GlobalEntityIndex,
    is_moving_body: impl Fn(Option<Entity>) -> bool,
) -> Vec<(String, i64, u64, Entity)> {
    // (event name, entrant gid → payload, ZONE gid → event source)
    let mut out = Vec::new();
    if is_moving_body(b2) && contact_gid(reg, c2, b2).is_some() {
        if let Some(name) = zone_name(c1) {
            let entrant = contact_gid(reg, c2, b2).unwrap_or(0) as i64;
            let zone = contact_gid(reg, c1, b1).unwrap_or(0);
            out.push((format!("{verb}:{name}"), entrant, zone, c1));
        }
    }
    if is_moving_body(b1) && contact_gid(reg, c1, b1).is_some() {
        if let Some(name) = zone_name(c2) {
            let entrant = contact_gid(reg, c1, b1).unwrap_or(0) as i64;
            let zone = contact_gid(reg, c2, b2).unwrap_or(0);
            out.push((format!("{verb}:{name}"), entrant, zone, c2));
        }
    }
    out
}

/// Generic Avian sensor transitions, independent of any authored zone name.
/// Each tuple is `(entrant_gid, sensor_gid, sensor_collider)`: the sensor is
/// the event source and the moving body's collider identity (or rigid-body
/// identity when its collider is unregistered) is the payload.
fn sensor_events(
    c1: Entity,
    b1: Option<Entity>,
    c2: Entity,
    b2: Option<Entity>,
    is_sensor: impl Fn(Entity) -> bool,
    reg: &GlobalEntityIndex,
    is_moving_body: impl Fn(Option<Entity>) -> bool,
) -> Vec<(i64, u64, Entity)> {
    let mut out = Vec::new();
    let mut add = |sensor_collider, sensor_body, entrant_collider, entrant_body| {
        if !is_sensor(sensor_collider) || !is_moving_body(entrant_body) {
            return;
        }
        let (Some(sensor), Some(entrant)) = (
            contact_gid(reg, sensor_collider, sensor_body),
            contact_gid(reg, entrant_collider, entrant_body),
        ) else {
            return;
        };
        out.push((entrant as i64, sensor, sensor_collider));
    };
    add(c1, b1, c2, b2);
    add(c2, b2, c1, b1);
    out
}

/// Bridge `CollisionStart`/`CollisionEnd` → `TelemetryEvent`. Every contact fires
/// the generic `COLLISION_START`/`COLLISION_END` (payload `"gidA:gidB"`). A
/// sensor contact with a moving body also fires `SENSOR_ENTER`/`SENSOR_EXIT`
/// with the sensor GID as source and entrant GID as value. A sensor with an
/// explicit non-empty `TriggerZone` label additionally fires `enter:<zone>` /
/// `exit:<zone>`.
///
/// Sensor and zone events are occupancy edges of the entrant identity, not of
/// each collider: a body with several unregistered colliders enters once when
/// its first collider touches the sensor and exits once when its last collider
/// leaves. Avian's contact graph is the occupancy owner; this bridge keeps no
/// state of its own.
/// Triggered events reach script `on_event` on the next scenario pass.
fn bridge_collision_events(
    mut starts: MessageReader<CollisionStart>,
    mut ends: MessageReader<CollisionEnd>,
    registry: Res<GlobalEntityIndex>,
    graph: Res<ContactGraph>,
    zones: Query<Option<&TriggerZone>, With<Sensor>>,
    sensors: Query<Entity, With<Sensor>>,
    bodies: Query<&RigidBody>,
    world: Option<Res<lunco_time::WorldTime>>,
    mut commands: Commands,
) {
    let timestamp = world.map(|w| w.epoch_jd).unwrap_or(0.0);
    let fire = |name: String, data: TelemetryValue, source: u64, commands: &mut Commands| {
        commands.trigger(TelemetryEvent {
            name,
            source,
            severity: Severity::Info,
            data,
            timestamp,
            sim_secs: 0.0,
            sim_tick: 0,
        });
    };
    // Named geofence events are an optional authored view of sensor contact.
    // Generic sensor events below do not depend on TriggerZone or entity names.
    let zone_name = |e: Entity| zones.get(e).ok().flatten().map(|zone| zone.0.clone());
    let is_moving_body = |body: Option<Entity>| {
        body.is_some_and(|entity| {
            matches!(
                bodies.get(entity),
                Ok(RigidBody::Dynamic | RigidBody::Kinematic)
            )
        })
    };
    let touching = |sensor: Entity, entrant: i64| {
        touching_entrants(&graph, &registry, sensor, is_moving_body)
            .into_iter()
            .filter(|id| *id as i64 == entrant)
            .count()
    };
    // Generic sensor transitions precede the named zone view of the same edge.
    let transitions = |verb: &str,
                       sensor_name: &str,
                       c1: Entity,
                       b1: Option<Entity>,
                       c2: Entity,
                       b2: Option<Entity>,
                       out: &mut Vec<SensorTransition>,
                       pairs: &mut Vec<(Entity, i64)>| {
        for (entrant, source, sensor) in sensor_events(
            c1,
            b1,
            c2,
            b2,
            |entity| sensors.get(entity).is_ok(),
            &registry,
            is_moving_body,
        ) {
            pairs.push((sensor, entrant));
            out.push(SensorTransition {
                sensor,
                entrant,
                name: sensor_name.to_string(),
                source,
            });
        }
        for (name, entrant, source, sensor) in zone_events(
            verb,
            c1,
            b1,
            c2,
            b2,
            |entity| zone_name(entity).filter(|name| !name.is_empty()),
            &registry,
            is_moving_body,
        ) {
            out.push(SensorTransition {
                sensor,
                entrant,
                name,
                source,
            });
        }
    };

    let mut entered = Vec::new();
    let mut started = Vec::new();
    for ev in starts.read() {
        if let Some(p) = contact_pair(&registry, ev.collider1, ev.body1, ev.collider2, ev.body2) {
            fire(
                "COLLISION_START".to_string(),
                TelemetryValue::String(p),
                0,
                &mut commands,
            );
        }
        transitions(
            "enter",
            "SENSOR_ENTER",
            ev.collider1,
            ev.body1,
            ev.collider2,
            ev.body2,
            &mut entered,
            &mut started,
        );
    }
    let mut exited = Vec::new();
    let mut ended = Vec::new();
    for ev in ends.read() {
        if let Some(p) = contact_pair(&registry, ev.collider1, ev.body1, ev.collider2, ev.body2) {
            fire(
                "COLLISION_END".to_string(),
                TelemetryValue::String(p),
                0,
                &mut commands,
            );
        }
        transitions(
            "exit",
            "SENSOR_EXIT",
            ev.collider1,
            ev.body1,
            ev.collider2,
            ev.body2,
            &mut exited,
            &mut ended,
        );
    }
    for edge in occupancy_edges(entered, &started, &ended, touching, true)
        .into_iter()
        .chain(occupancy_edges(exited, &started, &ended, touching, false))
    {
        fire(
            edge.name,
            TelemetryValue::I64(edge.entrant),
            edge.source,
            &mut commands,
        );
    }
}

/// Auto-arm collision events on trigger volumes: any `Sensor` without the
/// `CollisionEventsEnabled` marker gets it, so authoring a sensor zone in USD is
/// enough to receive `COLLISION_START`/`COLLISION_END` in a script — no extra
/// component plumbing. The `Without` filter makes this a no-op once armed.
fn arm_sensor_collision_events(
    q: Query<Entity, (With<Sensor>, Without<CollisionEventsEnabled>)>,
    mut commands: Commands,
) {
    for e in &q {
        commands.entity(e).try_insert(CollisionEventsEnabled);
    }
}

/// Wire the collision → telemetry bridge + sensor auto-arming. Kept separate
/// from [`register_physics_queries`] (the read-side provider seam) since this is
/// the event-side bridge.
pub(crate) fn register_collision_event_bridge(app: &mut App) {
    app.add_systems(Update, arm_sensor_collision_events);
    // MUST read avian's `CollisionStart`/`CollisionEnd` AFTER the physics step
    // that produces them. Avian runs its `PhysicsSchedule` in `FixedPostUpdate`;
    // reading in `FixedUpdate` (as before) ran a whole schedule-phase EARLIER, so
    // zone enter/exit lagged a tick and a fast pass-through could be missed.
    // Ordering after `PhysicsSystems::Writeback` (the last physics set) reads the
    // events generated this same tick.
    app.add_systems(
        FixedPostUpdate,
        bridge_collision_events.after(PhysicsSystems::Writeback),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LunCoMobilityPlugin;
    use bevy::time::TimeUpdateStrategy;
    use core::time::Duration;
    use lunco_core::GlobalEntityId;

    #[test]
    fn ground_height_uses_the_active_physics_frame_at_an_elevated_site() {
        let mut app = App::new();
        app.init_resource::<lunco_core_runtime::SimTick>();
        app.init_resource::<lunco_physics::PhysicsHolds>();
        app.init_resource::<lunco_physics::DynamicJointIslandMasses>();
        app.init_resource::<lunco_core::RuntimeFaults>();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            TransformPlugin,
            PhysicsPlugins::default(),
            LunCoMobilityPlugin,
        ));
        app.init_asset::<Mesh>()
            .init_resource::<GlobalEntityIndex>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_micros(
                15_625,
            )));
        app.finish();
        app.cleanup();

        let frame = app.world_mut().spawn_empty().id();
        app.world_mut()
            .insert_resource(lunco_spatial::ActivePhysicsFrame(frame));
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::cuboid(20.0, 1.0, 20.0),
            Transform::from_xyz(0.0, -1_900.0, 0.0),
        ));
        for _ in 0..4 {
            app.update();
        }

        let data = GroundHeightProvider
            .execute(
                app.world_mut(),
                &api_value!({"x": 0.0, "z": 0.0, "from": -1_800.0, "max": 200.0}),
            )
            .expect("ground query succeeds")
            .expect("ground query returns data");
        assert_eq!(data.get("hit").and_then(ApiValue::as_bool), Some(true));
        let height = data
            .get("height")
            .and_then(ApiValue::as_f64)
            .expect("height");
        assert!(
            (height - -1_899.5).abs() < 1.0e-6,
            "active-frame height must remain at the authored -1899.5 m ground top, got {height}"
        );
    }

    #[test]
    fn contact_pair_resolves_collider_through_registered_body() {
        let mut world = World::new();
        let rover = world.spawn_empty().id();
        let wheel = world.spawn_empty().id(); // a collider child, not itself registered
        let obstacle = world.spawn_empty().id();
        let unreg = world.spawn_empty().id();

        world.entity_mut(rover).insert(GlobalEntityId::from_raw(42));
        world
            .entity_mut(obstacle)
            .insert(GlobalEntityId::from_raw(7));
        let reg = GlobalEntityIndex::from_world(&mut world);

        // collider1 is the unregistered wheel, but its authored physics owner is
        // the registered rover → the pair is identified as 42:7.
        assert_eq!(
            contact_pair(&reg, wheel, Some(rover), obstacle, None),
            Some("42:7".to_string())
        );
        // Registered rover vs. unregistered terrain → "42:0" (still reported).
        assert_eq!(
            contact_pair(&reg, rover, None, unreg, None),
            Some("42:0".to_string())
        );
        // Neither side registered → None (nothing a script could name).
        assert_eq!(contact_pair(&reg, wheel, None, unreg, None), None);
    }

    #[test]
    fn zone_events_name_by_sensor_and_carry_the_entrant() {
        let mut world = World::new();
        let rover = world.spawn_empty().id();
        let pad = world.spawn_empty().id(); // the named sensor (trigger volume)
        let plain = world.spawn_empty().id(); // a sensor with no name

        world.entity_mut(rover).insert(GlobalEntityId::from_raw(42));
        world.entity_mut(pad).insert(GlobalEntityId::from_raw(7));
        let reg = GlobalEntityIndex::from_world(&mut world);

        // Only `pad` is a named zone.
        let zone_name = |e: Entity| (e == pad).then(|| "pad_2".to_string());

        // rover (side 1) enters pad (side 2, the named sensor) → "enter:pad_2"
        // with the entrant (rover, 42) as payload, and pad (7) as zone.
        assert_eq!(
            zone_events("enter", rover, None, pad, None, zone_name, &reg, |_| true),
            vec![("enter:pad_2".to_string(), 42, 7, pad)]
        );
        // Order-independent: the named side can be side 1.
        assert_eq!(
            zone_events("exit", pad, None, rover, None, zone_name, &reg, |_| true),
            vec![("exit:pad_2".to_string(), 42, 7, pad)]
        );
        // A contact with no named sensor produces no zone events.
        assert!(
            zone_events("enter", rover, None, plain, None, zone_name, &reg, |_| {
                true
            })
            .is_empty()
        );
        // An unregistered entrant cannot be a script-addressable arrival.
        let ghost = world.spawn_empty().id();
        assert!(zone_events("enter", pad, None, ghost, None, zone_name, &reg, |_| true).is_empty());

        // A static terrain/body contact is not a vehicle arrival, even when the
        // zone side is named. The bridge supplies this predicate from Avian's
        // authoritative rigid-body state.
        assert!(
            zone_events(
                "enter",
                pad,
                None,
                ghost,
                Some(ghost),
                zone_name,
                &reg,
                |body| body == Some(rover),
            )
            .is_empty()
        );
    }

    #[test]
    fn sensor_events_use_sensor_identity_without_a_zone_name() {
        let mut world = World::new();
        let rover = world.spawn_empty().id();
        let sensor = world.spawn_empty().id();
        let plain = world.spawn_empty().id();
        world.entity_mut(rover).insert(GlobalEntityId::from_raw(42));
        world.entity_mut(sensor).insert(GlobalEntityId::from_raw(7));
        let reg = GlobalEntityIndex::from_world(&mut world);

        let is_sensor = |entity| entity == sensor;
        assert_eq!(
            sensor_events(rover, None, sensor, None, is_sensor, &reg, |_| true),
            vec![(42, 7, sensor)]
        );
        // The contact order does not affect which GID is the sensor source.
        assert_eq!(
            sensor_events(sensor, None, rover, Some(rover), is_sensor, &reg, |_| true),
            vec![(42, 7, sensor)]
        );
        // An arbitrary non-sensor collider produces no sensor transition.
        assert!(
            sensor_events(plain, None, rover, Some(rover), is_sensor, &reg, |_| true).is_empty()
        );
        // Static contacts are not sensor arrivals.
        assert!(sensor_events(sensor, None, plain, None, is_sensor, &reg, |_| false).is_empty());
        // A sensor without a stable public identity cannot emit an addressable event.
        assert!(
            sensor_events(plain, None, rover, Some(rover), |_| true, &reg, |_| true).is_empty()
        );
    }

    #[test]
    fn a_multi_collider_entrant_enters_and_exits_once() {
        let mut world = World::new();
        let sensor = world.spawn_empty().id();
        let enter = |name: &str| SensorTransition {
            sensor,
            entrant: 42,
            name: name.to_string(),
            source: 7,
        };
        let key = (sensor, 42);

        // Three colliders of one body touch in the same step: one enter per name.
        let fired = occupancy_edges(
            vec![
                enter("SENSOR_ENTER"),
                enter("enter:pad"),
                enter("SENSOR_ENTER"),
                enter("enter:pad"),
                enter("SENSOR_ENTER"),
            ],
            &[key, key, key],
            &[],
            |_, _| 3,
            true,
        );
        assert_eq!(fired, vec![enter("SENSOR_ENTER"), enter("enter:pad")]);

        // A later collider of a body already inside is not a new arrival.
        assert!(
            occupancy_edges(vec![enter("SENSOR_ENTER")], &[key], &[], |_, _| 4, true).is_empty()
        );

        // One collider leaves while another arrives: the body never left.
        assert!(
            occupancy_edges(vec![enter("SENSOR_ENTER")], &[key], &[key], |_, _| 1, true).is_empty()
        );
        assert!(
            occupancy_edges(vec![enter("SENSOR_EXIT")], &[key], &[key], |_, _| 1, false).is_empty()
        );

        // A collider leaves while others still touch: no exit.
        assert!(
            occupancy_edges(vec![enter("SENSOR_EXIT")], &[], &[key], |_, _| 2, false).is_empty()
        );

        // The last colliders leave together: one exit.
        let fired = occupancy_edges(
            vec![enter("SENSOR_EXIT"), enter("SENSOR_EXIT")],
            &[],
            &[key, key],
            |_, _| 0,
            false,
        );
        assert_eq!(fired, vec![enter("SENSOR_EXIT")]);
    }
}
