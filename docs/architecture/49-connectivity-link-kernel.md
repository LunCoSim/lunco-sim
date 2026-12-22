# 49 — Connectivity: the generic link kernel

> Status: Active · Audience: contributors on comms, links, and radio shadow

## 1. The principle

**Comms is not a subsystem.** There is no comms crate, no comms component, and no
comms vocabulary in the core — and there must not be one. A domain baked into Rust
means every neighbouring domain (sensors, sunlight, relay chains, radar) either grows
its own bespoke module or gets bent through the comms one.

What all of them actually share is **geometry between two points** — range, elevation,
occlusion. That is the reusable mechanism, and it is the only part that lives in Rust.
Connectivity is **authored content over a generic kernel**.

> If you find yourself about to add an `Antenna` component, a `link margin` field, or a
> `lunco:comms:*` attribute to a Rust crate: don't. That existed once and was deleted.
> Author it over the kernel below.

## 2. The split

| Layer | Owns | Where |
|---|---|---|
| **Kernel** (Rust) | The pairwise sweep, the cadence, and the GEOMETRY: range, local elevation, analytic body occlusion, terrain occlusion, authored box occluders. | `lunco-celestial-spatial/src/link.rs` |
| **Verdict** (script) | Whether a given pair, with that geometry, counts as a usable link. | `link.connected` hook |
| **Routing / roles** (script) | Reachability, relay chains, which station is "home", link budgets. | `assets/scripting/prelude/links.rhai` |

Nothing in the kernel is "comms": a node is a node, a link is a link. A comms domain
(or a sensor domain, or a line-of-sight domain) is composed on top.

## 3. The kernel

```rust
LinkNode     { max_range_m, min_elevation_deg, class: Option<String> }  // component
LinkOccluder { half_extents, center }                                   // component
LinkState    { peers: Vec<LinkPeer> }                    // component, written per recompute
LinkPeer     { peer: u64, connected, range_m, light_time_s, elevation_deg }
```

### Separate rover radio graph

Rover-to-rover communication is not a direct `LinkState` edge. The kernel also
publishes the raw observation as `LinkGeometryState`; the separate Wi-Fi
projection consumes that geometry for entities authored with `LunCoWifiAPI` and
writes `WifiState`. Its range check uses both endpoints' `lunco:wifi:maxRangeM`
values. `query("Links")` reports policy-approved direct rover↔earth,
rover↔base, and rover↔relay edges, while `query("WifiLinks")` reports the
short-range rover radio graph.

The physical USD topology follows the same boundary. `components/comms/antenna.usda`
is passive geometry and owns the directional feed phase centre.
`components/comms/antenna_tracking.usda` references it and owns the articulated
bodies, hinges and pointing controller;
`components/comms/radio.usda` is an optional active link-budget device composed
over that directional endpoint. `components/comms/wifi_radio.usda` is a separate
chassis-mounted device. It owns its own `LunCoWifiAPI` endpoint and generic link
geometry source, so Wi-Fi state cannot be mistaken for the dish's Earth/relay
state. A vessel mounts both devices explicitly; the antenna never carries the
Wi-Fi API.

`class` is an authored role string. The direct policy permits authored rover↔Earth,
rover↔base, and rover↔relay roles; it does not turn rover↔rover geometry into a
direct-link edge. **The core never interprets the role** — it is passed
through to the verdict/routing policy and used to GROUP nodes. (This is deliberate:
the moment the core branches on `class == "relay"`, the domain is back in Rust.)

`update_links` (a REGULAR, non-exclusive system) computes, per pair:
range → local elevation at each end → analytic body occlusion (`segment_hits_sphere`
over the body registry) → terrain occlusion → authored occluders. It then publishes
`LinkState` and emits `link.aos` / `link.los` telemetry events on the rising/falling
edges. It runs at the start of a simulation step, from the poses and the epoch of
that moment, so a late model or a slow computer cannot change what a step reads.
The system is scheduled only when its sim-time cadence expires; the
cadence cursor and edge history are scene-scoped and reset at teardown. The
Wi-Fi projection likewise wakes only when a `WifiNode` or its source
`LinkGeometryState` changes. These scheduler gates do not alter the authored
cadence, geometry, or policy contract.

### Identity is the GID

`LinkPeer::peer` is a **`GlobalEntityId`** — the same `u64` `find()` returns to a
script and the API speaks on the wire. It is deterministic from the prim's asset +
composed path, so it is identical on every peer and stable across a reload.

Names and classes are **labels, not identities**. `components/comms/ground_station.usda`
authors `class = "earth"`, so a scene referencing it three times (Madrid, Goldstone,
Canberra — `comms_demo.usda` does exactly this) once collapsed all three onto the
key `"earth"`, last-write-wins: the graph showed one Earth node and no individual
complex was addressable. Roles are shared by design; identities cannot be.

Role routing did not regress — `query("Links")` publishes `groups` (`class → [gid]`),
and `links.rhai` accepts either, so `can_reach(rover, "earth")` still means "any Earth
station".

> A node with **no GID yet is skipped**, never given a fallback key. Identity is
> minted in `PostUpdate`, and a runtime-spawned instance takes an extra frame
> (`Provenance::Local` → `Derived`), so an absent GID means "not yet" and the node
> joins within a frame or two. A name/index fallback would MIS-BIND — diverging
> across peers and reloads — which is worse than waiting.

### Frames: grid-absolute, f64, never `GlobalTransform`

Every occlusion test runs in the **grid-absolute (BigSpace root) frame**, which is what
`SolarFramePose::local` is. Occluder and DEM poses come from `lunco_spatial::coords::world_pose`
(the cell-aware chain walk) — **not** `GlobalTransform`, which is origin-RELATIVE and
shifts by a whole cell whenever the floating origin moves.

> An earlier `terrain_blocks` inverted a `GlobalTransform` here, so terrain occlusion
> was silently wrong by the floating origin's grid offset: zero near the origin,
> kilometres out at a site like the moonbase — and it also cast a ~1.7e6 m lunar
> coordinate through f32. It was never noticed because nothing tested it. Same failure
> family as the wheel-raycast bug `GridSpatialQuery` exists to prevent.

### Cadence is a runtime parameter, not a build constant

```rust
LinkConfig { interval_s: f64 }   // default 0.25 s (4 Hz)
```
The whole sweep — terrain march included — is gated behind this. It does **not** run
per physics tick. Retune live, from any client or language:

```json
{"type":"ExecuteCommand","command": "SetLinkCadence", "params": {"interval_s": 1.0}}
```

Trace spans separate endpoint collection (`link_collect_endpoints`), body/DEM/box
snapshot preparation (`link_snapshot_occlusion_inputs`), pair evaluation
(`link_evaluate_pair`), nonempty-DEM marching (`link_terrain_line_of_sight`) and
hook-context construction plus verdict execution (`link_verdict_policy`). Pair
durations include the terrain and policy children. These diagnostics preserve
the native cadence, pair iteration, geometry precision and hook context.

### Terrain occlusion (rille radio-shadow)

The scheduled pair sweep uses `lunco_terrain_core::los_hit` over each DEM's
`SurfaceOracle`. It takes a read-only terrain snapshot and resolves each DEM pose
through the scene's grid hierarchy. Link work uses the generic sampled
`HeightSource` query, bounded by its interval and finite-footprint limits.

> The `TerrainRaycast` API provider has an immutable `&World` contract, and the
> link kernel reads a normal read-only scene snapshot. Neither path requires an
> exclusive link system or an API-side command flush. **Do not reintroduce an
> exclusive link system.**

Viewport picking and camera clearance use `SurfaceOracle`'s conservative
raster-cell ray query. That query certifies narrow relief and reports when a
modifier cannot provide bounds; it also drives the `TerrainRaycast` API. The
link sweep keeps its bounded sampled kernel for scheduled endpoint-pair work.

Endpoints are marched in `SolarFramePose::local`, which *is* the terrain oracle frame
(see `pose.rs`). The march is capped to the terrain footprint (`±half_extent`): terrain
can only occlude within its own extent, so a surface↔satellite segment does not march
millions of empty metres.

### Occluders: authored geometry blocks sight-lines

Terrain relief and celestial spheres were once the only things that could sever a link,
so a wall, a habitat, a lander or a parked rover between two antennas did nothing. A box
occluder closes that:

```usda
def Cube "Body" ( prepend apiSchemas = ["PhysicsCollisionAPI", "LunCoOccluderAPI"] ) {
    double3 xformOp:scale = (8, 4, 1)
    bool lunco:occluder = true          # ← blocks sight-lines
    bool physics:collisionEnabled = true # ← blocks bodies (separate fact)
}
```

Every admitted box starts with `LinkOcclusion.enabled = true`. Supply it in
the `occluders` list of `SetSceneParticipation` to switch subsequent radio
sight-line tests. The projected extent and pose remain available while the box
is off. A retractable prop can include its collider and visibility in the same
command. A rejected entry leaves every participant in its previous state.

Three decisions worth keeping:

- **Not derived from colliders.** Opacity is a MATERIAL property, not a collision one: a
  radio-transparent handrail has a collider and must not block; a radio-opaque radome may
  have none. Deriving either from the other is wrong in both directions. The cost is that
  occlusion is opt-in — an untagged wall does not block — which is the honest trade.
- **Not a physics query.** Reading colliders would mean an avian `SpatialQuery` per node
  pair, in the f32 physics frame, against the full broadphase. This is `segment_hits_obb`
  — f64 arithmetic over a handful of authored prims, at the `LinkConfig` cadence, through
  a read-only `Query`, so the system stays non-exclusive (see §7).
- **The box is core UsdGeom `extent`.** No private size vocabulary: `extent` is "a three
  dimensional range measuring the geometric extent of the authored gprim in its own local
  space", and every DCC already authors it. A `lunco:occluder:halfExtentsM` was drafted
  and deleted — a second spelling of a standard attribute is free to disagree with the
  geometry it claims to bound. With no authored extent it falls back to the unit-cube
  convention (`scale/2`), which is how `props/wall.usda` is written.

## 4. The verdict seam

```
hook id: "link.connected"
ctx:     a, b (GIDs), name_a, name_b, class_a, class_b,
         range_m, light_time_s, elev_a, elev_b,
         min_elev_a, min_elev_b, occluded, occluded_by,
         terrain_blocked, occluder_blocked, max_range_m
returns: bool
```

A pure boolean over precomputed geometry — no loops, no queries — so a rhai / Python /
Luau policy stays trivial. With no hook registered, the builtin rule applies
(range ∧ elevation masks ∧ ¬occluded ∧ ¬terrain_blocked ∧ ¬occluder_blocked).

The owner invokes this seam with an explicit simulation context. While a scene is
being admitted, the route is its active generation and the phase is `Preparation`,
with no elapsed clock. After commit, the route is the committed Twin generation and
the phase is `Behavior`, stamped with the latest completed `SimTick` and `WorldTime`;
there is no delta because the link sweep runs in `Update` and may follow zero or many
fixed steps. A host with no mounted scene uses a core simulation route. The authored
policy accepts only those owner phases. An installed policy fault or malformed return
rejects that pair and emits a warning; only an absent optional hook selects the builtin
verdict. The production `comms_demo` Rhai test checks both off-cycle rejection from
scenario startup and the live multi-hop route.

This is why occlusion in Rust does **not** make the feature un-scriptable: the kernel
computes the `terrain_blocked` / `occluder_blocked` *facts*; the script decides what they
*mean*.

> The id is **`link.connected`**. It was documented as `comms.link.connected` in
> `world_bridge.rs` and in the SS3 tutorial — registering that id silently no-ops (no
> error, the builtin verdict just keeps applying), which is the worst failure mode there
> is for someone following the docs.

## 5. Routing is scripted, not Rust

Routing is a **decision-time** question ("can this rover reach Earth?"), asked on
`link.los` or once a second — not per tick. So it does not belong in the kernel, and
there is no BFS in Rust. Rust exposes exactly one data primitive:

```
query("Links")  ->  { nodes:  [{id, name, class}],        # id = GID
                      adj:    { "<gid>": [gid…] },        # UP links only
                      edges:  [{a, b, range_m, light_time_s}],
                      groups: { class: [gid…] } }
```
A snapshot of the live graph. No traversal. `adj` lists only links that are currently up.

Reachability is authored over it in `assets/scripting/prelude/links.rhai`:

```rhai
links()                  // the raw snapshot
reachable(from, to)      // BFS — direct or multi-hop through relays
link_path(from, to)      // the shortest hop path, as GIDs
link_path_names(from, to)// …the same path as labels, for a human
can_reach(from, station) // "can this rover talk home?"
```

Every helper takes **either a GID or a class**: a GID means that node, a class means the
group of nodes with that role. So `can_reach(find(".../Comms"), "earth")` reads the way
it always did, while each DSN complex is separately addressable. Tune or replace any of
this with no core rebuild.

## 6. Authoring a link node in USD

```usda
def Xform "Relay" (
    prepend apiSchemas = ["LunCoLinkAPI"]
) {
    bool   lunco:linkNode              = 1
    string lunco:link:class            = "relay"
    double lunco:link:maxRangeM        = 2e7
    double lunco:link:minElevationDeg  = 5.0
    int    lunco:orbit:body            = 301      # a KeplerOrbit relay
}
```
A ground station is the same, with `lunco:anchor:body` (a `GeodeticAnchor`) instead of
an orbit. A rover-mounted antenna is the same, with neither — it is a scene-local prim,
posed through the site frame. LEO / lunar-orbit satellites need no new concept: a
satellite is just a `KeplerOrbit` endpoint.

`LunCoLinkAPI` / `LunCoOccluderAPI` are declared in `lunco-usd-authoring/schema/schema.usda`, so
these attributes are discoverable (`discover_schema`, the inspector) rather than read
positionally by a reader that alone knows they exist. Core USD has no connectivity or
occlusion schema to reuse — this follows the `LunCoShadowAPI` precedent: name only what
the standard does not, and namespace it.

> A scene-local node needs a projected **site anchor** on the scene root.
> Explicit root `lunco:anchor:*` fields supply it. A scene containing the Moon
> and one lunar DEM can derive the same frame from the DEM's coordinates,
> with zero defaults for omitted coordinates. Without an admitted site frame,
> the pose system cannot resolve local nodes. See
> [the site-registration contract](60-curvature-elevation-and-gravity.md).

Scenes: `link.usda` (orbital smoke), `comms_wall.usda` (occlusion — a rover, a
mast, and a wall between them), `comms_demo.usda` (the full DSN demo).

### What a viewer sees

Two programs draw the graph, both from the kernel's verdict and with no script:

- `link_beams` (`components/comms/link_beam.usda`) draws a beam per peer.
  `lunco:param:showByDefault` says whether a node's beams show; the viewer's
  "Communication lines" setting follows that, or shows or hides every beam.
  `lunco:param:widthCamFrac` keeps a beam visible from a camera that sees the
  whole planet.
- `link_marker` shows the `LunCoMarkerAPI` marker it sits under while the link
  node of the same assembly has a connected peer. A ground station's green pin
  is one.

The window draws from its own World, so the simulation sends it `LinkNode` and
`LinkState` like any other component it presents.

## 7. Scene reload and avian

Reloading a scene with live physics is an ownership teardown. Scene entities and
their Avian graph membership are retired while the outgoing entities still
exist, then the complete scene subtree is reclaimed through fallible deferred
operations. This removes the stale-island crash at its owner boundary; there is
no debug-profile assertion suppression or reload-specific fallback.

The same teardown path is used by `LoadScene`, `ClearScene`, and
`RestartScene`, and the focused Avian regression suite covers live jointed-body
despawn followed by construction of a fresh rig.

## 8. What is deliberately NOT here

- No link budget (dB, noise, bit-rate). `LinkState` carries `range_m`; a budget is an
  authored policy over it, or a Modelica component — not core Rust.
- No `class` semantics in the core. See §3.
- No routing in Rust. See §5.
