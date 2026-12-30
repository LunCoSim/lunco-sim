---
name: inspect-simulation
description: >
  Read the state of a running LunCoSim: entities, poses, ports, telemetry
  history, Modelica variables, contacts, terrain status and screenshots. Use for
  "what is the battery level", "why does the rover float or not move", "is the
  model running", "did it tip over", "does 8x really run at 8x", or any question
  about live values. Not for proving a change end to end (test-via-api), low
  frame rate (performance-profiling), or editing the scene (build-usd-scene).
---

# Inspect a running simulation

Read a typed value from its owner. Do not poll the log for a number, and do not restart
to get "clean state". Session and curl conventions are in
[`test-via-api`](../test-via-api/SKILL.md#run-a-check). For motion, scene or Editor
questions keep a window open and pair the numbers with a screenshot.

## Steps

1. Check `GET /api/ready`: `ready:true`, `world_hold:false`, `pending_count:0`. While a
   model compiles its ports are missing, which is not the same as zero.
2. Find the `api_id` with `{"type":"ListEntities"}`. It is the `GlobalEntityId`, not a
   Bevy entity.
3. List the port names with `ListPorts`, then read the few you need with `ReadPorts`.
4. For a trend use telemetry history or `watch_ports`, not repeated single reads.
5. Capture a screenshot and look at it. It shows what numbers do not, such as a rover on
   its side.

```bash
curl -s http://127.0.0.1:4101/api/commands -H 'Content-Type: application/json' \
  -d '{"type":"ListEntities"}'
curl -s http://127.0.0.1:4101/api/commands -H 'Content-Type: application/json' \
  -d '{"type":"ExecuteCommand","command":"ReadPorts","params":{"api_id":<id>,"port_names":["altitude","descent_rate"]}}'
```

## What to read

| Question | Query (MCP tool) |
|---|---|
| What exists, and where | `ListEntities` (`list_entities`), `QueryEntity {id}` (`query_entity`) |
| Current port values | `ReadPorts` (`read_ports`, `read_port`). Without an id the MCP tool reads everything: filter it |
| Several entities at one tick | `ReadPortsBatch` |
| Change over time | `ListTelemetryChannels {name}`, `QueryTelemetryHistory`; `watch_ports` |
| Modelica variables | `SnapshotVariables` (`snapshot_variables`) |
| Modelica to physics chain | `CosimStatus` (`cosim_status`) |
| Body state, contacts, sleep, inertia | `QueryPhysicsState {id}` |
| Arm chain, Jacobian, gravity effort | `QueryArticulation {id, base, point}` |
| Composed USD attributes and placement | `QueryUsdPrim`; `position:false` for attributes only, `topology:true` for shapes, joints and projection |
| What the Editor shows | `InspectUsdViewport` |
| Broken wires and their fault | `GetBrokenConnections` |
| Terrain | `TerrainLodStatus` |
| Why it stopped | `GetReadiness` |
| Picture | `CaptureScreenshot` (`capture_screenshot`), raw PNG |

- Keep the channel key that `ListTelemetryChannels` returns. A removed source stays
  readable under it.
- `QueryArticulation` for an arm on a vehicle needs the chassis as `base`. It refuses
  closed loops and spherical or distance joints.
- `QueryPhysicsState` reports sleep limits as observations, not as a reason to force
  sleep.
- `QueryUsdPrim` with `doc_id` gives the authored placement. For simulated motion use the
  live pose.
- `position_*` ports carry f64. `velocity_*`, `angvel_*` and `quat_*` have f32 precision.

## Write an input and watch the effect

`SetPorts {target, writes:[[name, value]], producer_id}` holds a live input from the next
fixed tick. Use one stable nonzero `producer_id` per caller.

- A held input is a level, not a pulse. An unwired `force_x`, `torque_z` or
  `force_command` keeps acting on every tick until you release it.
- For a one-tick pulse, set it in one simulation callback and release it in the next.
- `ReleasePort` or `ReleaseControl` with the same producer gives the input back to its
  wire. Release keeps the last value; the next exchange replaces it.
- A controller hold beats a Twin program setpoint, also on an input without a wire. The
  lower command is accepted and kept, but has no effect yet.
- One value outside a native range rejects the whole batch.
- For a safe state write explicit values and keep the hold.
- To take over a vehicle use `AcquireControl` (`acquire_control`).

## Site-anchored gravity and rover motion

If a rover floats or does not drive on an anchored site, check the world before the
drivetrain:

1. Require `GetReadiness` with `ready=true` and `world_hold=false`.
2. Read the scene root with `QueryUsdPrim`. If it has `SiteAnchor`,
   `GeodeticAnchor.body` must match a composed `CelestialBody.ephemeris_id`, that body
   needs its `GravityProvider`, and the rover needs the body association. `SiteAnchor`
   alone brings no body. While the link is missing, physics is held under
   `site-gravity-source`; a scene that cannot supply it reports
   `site-anchor-celestial-body-missing`. A stage `PhysicsScene` does not bring flat
   gravity back.
3. Read the environment's `gravity_accel` port and
   `QueryPhysicsState.wheel_contacts`. No gravity and no load means the body binding is
   wrong. Load without movement means drive command, motor effort or traction.

Do not judge support from a picture or from a throttle value. For a flat local pad remove
`SiteAnchor` and keep one `UsdPhysicsScene`. See
[lighting and time model](../build-usd-scene/SKILL.md#choose-the-scenes-lighting-and-time-model)
and [gravity](../author-usd-physics/SKILL.md#3-gravity-is-authored-per-scene).

**Wheel contacts:** read `contact_valid`, `normal_force_n` and `tire_force_n`. A valid load
can be below 1 N. Shared physical tires also expose `contact_force`.

## Acceleration and initial motion

- `acceleration_magnitude` is `|dv/dt|`; `specific_force_magnitude` is what an
  accelerometer feels, near zero in free fall. Check `acceleration_valid` and
  `specific_force_valid` first. The telemetry channels are `linear_acceleration` and
  `specific_force`. Do not derive them from frames or subtract 9.81. See
  [body acceleration](../../docs/architecture/body-acceleration.md).
- USD authors `physics:angularVelocity` in degrees per second; `angular_velocity_radps`
  is in radians. Compare them right after scene admission.

## A stopped or strange run

- A model's last `Running` status does not prove that the simulation still advances. Read
  `/api/ready` for the fault and its subject.
- A camera message, or a scene without bounds, is a presentation finding, not a terrain or
  physics failure.
- A solar panel mesh is no proof of power. Read `solar_power`, `solar_incidence`, the
  panel's `power_out` and the battery's `terminal_current_a` and `soc_out`.
- For a tracker compare direction ports in the mount frame, setpoints, measured joint
  angles and rendered boresight. `locked` alone proves nothing.
- If MCP tools do not connect, set `LUNCO_API_PORT` to your port.

## References

- [Ports, units and co-simulation faults](references/ports-and-cosim.md): read when a wire,
  unit, FMU, force or tire step is rejected.
- [Simulation rate](references/time-rate.md): read when time acceleration is slower than
  asked, or stops without focus.
- [Terrain, contact and wheel marks](references/terrain-and-trails.md): read when you check
  terrain readiness, support or trails.
- [Assemblies and the Editor](references/assembly-inspection.md): read when the question is
  about a USD part, its bounds, joints or preview.
