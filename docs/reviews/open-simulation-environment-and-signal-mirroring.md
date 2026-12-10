# Open: simulation-owned environment physics and demand-driven signal mirroring

Status: open design, 2026-12-10. Context: the split host (simulation World on
its own thread, presentation World in the window; see
[`63-simulation-thread-ownership.md`](../architecture/63-simulation-thread-ownership.md)).

## 1. Ownership rule

Anything that changes or measures the simulated system runs in the simulation
World at its fixed tick, from f64 authoritative state, deterministically.
Anything that only shows the system runs in the presentation World.

| Simulation World (authoritative) | Presentation World (window) |
|---|---|
| Rigid bodies, contacts, joints, Modelica | Interpolated poses |
| Sun direction and irradiance (`SunState`, `ResolvedSun`) | `DirectionalLight` and GPU shadow maps |
| Probe illumination: terrain and body occlusion, penumbra | Shading, materials, sky, cascades |
| Sight lines (comms visibility) | Overlays that display sight-line results |
| Future: thermal radiation (Sun, albedo, planet IR, view factors), power | Heat-map and power overlays |
| Signal recording (`SignalRegistry`) | Plots, sparklines, inspectors |

GPU shadow maps are never an input to the simulation. They depend on camera,
LOD, cascade fitting, resolution and frame rate, so they are neither
deterministic nor physically exact. The window may display simulation results,
for example a panel's sun fraction as an overlay, by reading mirrored signals.

`project_authored_sun_state` currently runs in both Worlds from the same clock
and authored light. The simulation should own `SunState` and mirror it, so that
one owner produces it and the window has one reader path.

## 2. Physical shadowing for probes (craters, a rover behind another object)

Current mechanism (`lunco_terrain_surface::solar_visibility`):

- **Terrain:** a certified f64 DEM ray march with disc-edge bisection gives the
  Sun disc fraction. Crater rims and long-range horizons are handled.
- **Bodies:** a `CollisionOcclusionIndex` over the collision shapes listed in
  the probe's `CollectionAPI:occluders`.
- **Gap:** an occluder that is not in that collection never shadows the probe,
  for example another rover, a rock, or a crate moved in front of a panel.

Target design:

1. **Occluder set by standard USD collection semantics.** The probe's
   `occluders` collection is authored with `includeRoot` or an include of the
   scene root, and `excludes` for any paths to drop. Authoring tools and
   templates write that collection explicitly. A lint rule
   (`probe-occluders-missing`) reports a sun- or sight-demanding probe with no
   `occluders` collection, so the occluder set is never chosen silently. The
   probe's own collider (the panel or sensor) is excluded by identity, while the
   rest of its own vehicle still shades it (for example, a mast over a panel).
2. **One spatial index.** Query occluders through the simulation's existing
   Avian spatial-query BVH (`SpatialQuery::cast_ray` with a collection-derived
   filter) instead of maintaining a second per-probe BVH. Avian already keeps
   that BVH current every physics step, deterministically. Collision shapes are
   the optical proxy. Finer optical geometry, when needed, comes from USD
   `purpose = "proxy"` meshes admitted as non-colliding query shapes, not from
   render meshes.
3. **Penumbra for bodies.** Apply the same disc-edge bisection used for terrain
   to body occluders, so a panel crossing a rover's shadow edge ramps smoothly.
4. **Cost bound.** Samples are already computed only for wired outputs and are
   reused when the exact pose and surface keys match. Every probe and ray has a
   fixed per-tick cost. Illumination runs at an authored environment cadence
   (sun geometry changes slowly) with held outputs between samples. Large
   fleets use the deterministic async boundary
   ([`62-deterministic-runtime-and-async-boundaries.md`](../architecture/62-deterministic-runtime-and-async-boundaries.md)):
   snapshot inputs at tick N, compute on workers, commit at a fixed tick. The
   order in which workers finish never chooses the result.
5. **Tests (Rhai production gates):**
   - a panel in a crater is shadowed by the rim;
   - a rover parked behind a block loses irradiance, and regains it after
     driving out;
   - a partial overlap gives a fractional value;
   - negative fixture: an occluder listed in `excludes` does not shade the
     panel;
   - lint fixture for a missing `occluders` collection.

Thermal radiative exchange later reuses the same probe, occluder and cadence
mechanism (surface-element probes, view factors through the same spatial
index). It lives in `lunco-environment` and feeds Modelica through ordinary
`SimComponent` outputs.

## 3. Demand-driven signal mirroring (`send_mirrored_signals` < 1 ms)

Measured in Crater Cup: 16,570 active scalar signals, of which 13,943 are Avian
per-body kinematics (311 bodies × about 45) and 2,619 are Modelica. Each tick,
`send_mirrored_signals` scans every entry and copies every new sample into a
boxed closure. The window then re-appends each sample into a second registry.
That costs about 2.2 ms per tick on a shared compute worker, plus about 0.24 ms
per frame in the window's `drain_presentation_feed`.

The window does not need every sample. Its consumers (plots, sparklines, the
graph HUD, the signal grid, the inspector) show a known handful of signals; the
telemetry browser needs only the catalog. API telemetry queries are served by
the simulation World from its own registry.

Target design:

1. **Catalog plane.** Mirror descriptors (path, owner identity, metadata,
   capacity) only when `catalog_revision` changes, as one batch. This is a
   rare event.
2. **Demand plane.** Window consumers declare the signals they show in a typed
   `SignalDemand` resource, keyed by owner `GlobalEntityId` and path, and
   reference-counted per consumer. The window publishes it to the simulation
   over the route when it changes.
3. **Data plane, demanded slots only.** The simulation iterates only demanded
   slots, so the cost is O(demand), not O(catalog). When a slot is first
   demanded, the backfill sends `ScalarHistory::snapshot()`: completed chunks
   are shared `Arc`s, so no samples are copied. After that, each tick sends
   only new tail samples. Dropping demand retires the window replica.
4. **No per-signal full scan.** The registry exposes the slots written since a
   given tick, or the mirror tracks a per-demanded-slot cursor. No
   `ids.get(...)` or recorder comparison runs over all 16k entries.

Expected cost: catalog updates are rare. Steady state scales with the number of
demanded signals, typically tens, which is microseconds, well under the 1 ms
target. A test asserts that an undemanded signal sends no samples, that
demanding one backfills its history exactly, and that releasing it retires the
replica.

Separately, recording 45 kinematics channels for each of 311 bodies every tick
(`retain_physics_telemetry`, about 0.19 ms) is simulation work that nothing
reads unless a consumer asks. A follow-up can make per-body kinematics channels
an authored or demanded recording set, using the same demand plane.

## 4. Shared compute pool

Bevy's `ComputeTaskPool` is one process-wide pool; here it has 2 workers. Both
Worlds' parallel iterators, the simulation's multithreaded `Update`/`Last`
executors, Avian's parallel solver, and the render app's prepare systems all
use it. The largest occupant is the simulation's `send_mirrored_signals`
(item 3), which runs on a pool worker. Raising the pool to every logical core
did not change the window frame (measured), so the window is not starved today.
After item 3, the simulation's remaining pool use is Avian's own parallelism.
The simulation's non-physics schedules can then run on the simulation thread
with `SingleThreadedExecutor`, as `FixedFirst`/`FixedPostUpdate` already do.
Measure the step time before making that change.
