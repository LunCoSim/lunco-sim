# USD Replication Policy

How a scene says **what** to network-replicate and **how**. The policy is **derived
from the USD scene by default** — author a normal USD physics scene and you get
correct multiplayer replication for free. The only thing you ever hand-author is an
**exception**, via the `lunco:net:*` attributes below.

This is the entity/state-replication contract (which bodies' poses sync, and how the
client treats them). It is distinct from command/op replication; see
`SYNC_ARCHITECTURE.md` (M1–M7 + the mechanism-selection procedure, §9) for the
broader sync model.

## TL;DR for scene authors

- Make a body move in multiplayer? **Nothing to do** — every non-static rigid body
  replicates by default (host-authoritative; clients see a smoothly interpolated proxy).
- Chassis + jointed links and wheels (a *Physical* rover)? **Nothing to do** — the
  articulation is read from the standard USD joint graph; the chassis and its links replicate
  per body, a client places each wheel on the link that carries it, and the driver's client
  simulates the whole vehicle locally.
- A body driven by cosim/Modelica forces a client can't reproduce? **Nothing to do** —
  attaching a sim model marks it opaque automatically.
- Want to *opt a body out* of the sync layer, or *force* a non-default authority? Author one
  `lunco:net:*` attribute (below).

## Default derivation (no authoring)

| USD fact (already authored)                                   | Policy                                          | Internal markers stamped |
|---------------------------------------------------------------|-------------------------------------------------|--------------------------|
| Static collider / no `PhysicsRigidBodyAPI`                    | not replicated                                  | —                        |
| Any non-static rigid body                                     | server-authoritative; client interpolates proxy | `NetReplicate`          |
| Root of a joint tree with a vehicle wheel / `PhysicsArticulationRootAPI` | articulated **root** (kinematic-proxy assembly) | `+ ArticulatedVehicle`   |
| Body jointed below such a root, directly or through other links | articulated **link**                          | `+ ArticulatedLink`      |
| Vehicle wheel (`PhysxVehicleWheelAPI` on a revolute joint's `body1`) | link, placed on its carrier on a client    | `+ NetExcluded`          |
| Bound to a cosim `SimComponent`                               | **opaque** — never client-predicted             | `+ NotPredictable`       |
| Runtime spawn (`SkipContentStamp`)                            | server-spawned + replicated                     | `SkipContentStamp + NetReplicate` |

Structure (root/link) is read from the standard USD physics schema — the joint prims'
`physics:body0` (carrier) and `physics:body1` (mounted body) rel targets, followed from each
declared vehicle wheel up to the body that is mounted on nothing — in
`lunco-usd-sim`'s `process_usd_sim_prims` (Pass 1 joint scan + Pass-2 stamping). There is
**no runtime physics-graph heuristic** and no build-order side-effect.

### Runtime-spawn Identity

A runtime spawn (palette/API) of the same asset more than once needs every spawned
entity — not just the root — to get a **distinct, peer-agreed** id. The root is handled by
`SkipContentStamp` → an authoritative id the server allocates and replicates. Its
**descendants** can't take a `Content` id: two spawns compose identical prim paths, so the
content ids would collide. Instead they derive **hierarchically** from the instance root,
exactly as USD itself namespaces instance internals:

| Entity in a runtime spawn | Identity | How |
|---------------------------|----------|-----|
| Instance **root**         | authoritative, replicated | `SkipContentStamp`; server allocates, client pins via `apply_replicated_spawns` |
| Instance **descendant**   | `Provenance::Derived{ parent: root_id, role: path-relative-to-root }` | `lunco-usd-bevy` seeds `UsdInstanceRoot` on the root, propagates `UsdInstanceMember` down, parks each descendant `Local`, then `resolve_usd_instance_identities` upgrades it once the root id exists and the descendant's bounded projection (its own instantiation and direct-child admission) has finished |

Because `derive_id` is a pure function of `(parent, role)` and the root id is the *same* on
both peers (allocated on the server, pinned on the client), descendants reconstruct
**locally** with matching ids — only the root replicates. Authored scene prims are
unaffected: they keep `Content`, whose composed prim paths are already unique per reference.
See README → *Entity Identity Mapping*, and `DECISIONS.md` sections D3 and D4.

## Overrides — author only for exceptions

Namespace `lunco:net:*`, read at load by `process_usd_sim_prims` (mapping unit-tested in
`net_override_markers`):

| Attribute                          | Type    | Effect |
|------------------------------------|---------|--------|
| `lunco:net:replicate = false`      | `bool`  | Opt this body OUT of replication (`NetExcluded`). Stays purely local/cosmetic. |
| `lunco:net:replicate = true`       | `bool`  | Explicit include (it is not an exclusion; the default already replicates bodies). |
| `lunco:net:authority = "server"`   | `token` | Default. Host-authoritative; client interpolates. |
| `lunco:net:authority = "predictable"` | `token` | Replicated + eligible for client prediction. (Today identical markers to `server`; rover prediction eligibility is still ownership-derived at runtime — reserved for a future static gate.) |
| `lunco:net:authority = "opaque"`   | `token` | Replicated but **never client-predicted** (`NotPredictable`). For bodies driven by forces a client can't reproduce. Cosim bodies get this automatically. |
| `lunco:net:authority = "local"`    | `token` | Not replicated (`NetExcluded`). Same as `replicate = false`. |

Example (exclude a purely cosmetic dynamic prop from the sync layer):

```usda
def Xform "DecorBanner" (apiSchemas = ["PhysicsRigidBodyAPI"])
{
    bool lunco:net:replicate = false
}
```

## What the markers mean (for engine devs)

Derived markers live in `lunco-core` (`session.rs`) and are read by the client proxy/
prediction systems in `lunco-networking::prediction`:

- `NetReplicate` — host serialises this body's WORLD pose+velocity each snapshot
  (`gather_snapshot`); client pins it kinematic and drives it from the snapshot curve.
- `NetExcluded` — the membership pass `apply_net_replication` skips it (never `NetReplicate`).
  Stamped for the `lunco:net:*` opt-outs and for every vehicle wheel: a client places a
  followed vehicle's wheel on the replicated body that carries it (`WheelBodyMount`: the
  suspension slider, the knuckle or the chassis), so the wheel body is not replicated. The
  placed wheel has the carrier's velocity at its hub and turns about its axle at the rate the
  host reports (`ReplicatedWheelSpin`), so the solver's step keeps it on its carrier and turns
  the body itself. Its geometry follows the body, in the window as in the simulation.
- `ArticulatedVehicle` — the root of a vehicle's joint tree; never single-body predicted. A
  followed rover is a fully pose-forced assembly: kinematic root and links, and its joints out
  of the client's solver (`FollowedJoint`, `hold_followed_joints`). The host has solved them;
  the solver would give two kinematic bodies their own masses and extend a suspension spring
  to its unloaded length. A joint goes back into the solver when one of its bodies becomes
  dynamic (`solve_joints_of_simulated_body`), unless a physics owner also holds it
  (`lunco_physics::JointHeldByPhysics`).
- `ArticulatedLink` — every body jointed below the root, directly or through other links
  (suspension sliders, knuckles, rockers, wheels). `maintain_owned_locally` skips it and
  `propagate_owned_to_links` mirrors the root's `OwnedLocally` onto it, so the rover you drive
  runs local physics on every body.
- `NotPredictable` — opaque body; the predictor never takes it over (it would diverge and
  rubber-band). Stamped at the cosim takeover (`lunco-usd-sim-cosim/src/lib.rs`) or via
  `authority = "opaque"`.

## Pipeline

1. **Load (both peers, deterministic):** `process_usd_sim_prims` reads the joint graph +
   `lunco:net:*` and stamps the structural/override markers once per prim.
2. **Membership (each frame, re-asserting):** `apply_net_replication` adds `NetReplicate` to
   every non-static rigid body that isn't `NetExcluded`/`SkipContentStamp`. (Re-asserting
   because the avian `RigidBody` materialises a frame or more after the prim entity exists.)
3. **Runtime classification (client):** ownership/prediction markers (`OwnedLocally`,
   `PredictedDynamic`) are set by the prediction-membership systems, not by USD.
