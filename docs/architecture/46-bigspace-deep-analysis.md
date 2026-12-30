# 46 — BigSpace maintenance notes

> Status: Active · Audience: maintainers diagnosing precision or frame bugs.

Keep this page operational. The complete contract is in
[45 — BigSpace and reference-frame contract](45-big-space-correct-usage.md).

## Ownership map

| Concern | Owner | Canonical boundary |
|---|---|---|
| Semantic astronomical frame | `lunco-celestial` | `ReferenceFrame`, `FrameTree` |
| Grid lookup | `lunco-celestial-spatial-core` | `ReferenceFrameIndex` |
| f64 pose composition | `lunco-spatial` | `ActiveFramePoseQuery`, frame helpers |
| Cell/local split | `big_space` | `Grid::translation_to_grid` |
| Camera origin | `lunco-spatial` + `lunco-usd-bevy` | persistent `OriginAnchor`; viewport projects the selected camera pose into its `WorldGrid` cell |
| Terrain blueprint coordinates | `lunco-render-bevy` | `blueprint_origin` plus the active frame's finalized render origin/inverse rotation restore authored flat-grid coordinates; semantic pose remains f64 |
| Physics pose bridge | `lunco-usd-avian-core` | explicitly bound `ActivePhysicsFrame` bridge |
| Scene ownership | `lunco-core` / `lunco-usd-commands` | `SceneMountState`, typed transitions |
| Scene top-level precision boundary | `lunco-usd-sim` / `lunco-usd-bevy` | nested scene `Grid`; each top-level prim is a Grid-direct `CellCoord` child, with terrain and vehicles as siblings |

## Correct data flow

```text
USD or ephemeris fact
        ↓
typed f64 semantic pose
        ↓
source/target frame conversion
        ↓
destination Grid::translation_to_grid
        ↓
atomic ChildOf + CellCoord + Transform
        ↓
BigSpace propagation / Avian bridge / renderer
```

The mounted `UsdSceneRoot` is itself the nested site/scene `Grid`. Terrain is
one top-level sibling and a rover or lander is another; a vehicle's visual and
collision descendants stay below its own root and use the low-precision
propagation subtree. A terrain mesh is never a vehicle parent. Runtime and
replicated spawns use the same scene-root Grid storage boundary as authored
top-level USD prims.

The reverse path returns to the semantic f64 pose before any cross-frame
calculation. A cell/local pair is private representation state and must not
cross a network, API, Modelica, Rhai, or user-facing model boundary.

The physics bridge scans changed plain nodes that have children or a
`CellCoord`. A node with children can invalidate descendant bodies. A leaf
with a cell still maintains its representation history before a hierarchy edit
can give it descendants. The bridge reads poses only for affected bodies;
first admission and an active-frame handoff traverse all bodies to transport
initial pose or frame state. The exact BigSpace re-split comparison remains
the authority for distinguishing representation maintenance from semantic motion.

Between ticks an eased entity's `Transform` is a presentation sample, and its
easing endpoints are cell-local. `EasedRecenterPlugin` splits such an entity
before BigSpace does and moves the endpoints into the new cell with the sample.
The next tick then restores the solved pose, and a crossing costs no motion.

The easing plugin writes the `Transform` of every body that has endpoints, and
a written `Transform` counts as a move for BigSpace and for every other reader.
`rest_unmoved_bodies` therefore releases the endpoints of each body that ends
the fixed step where it started: static ground, terrain tiles and parked bodies
cost no propagation. Both Worlds run it in `FixedLast`.

The application admits BigSpace's propagation schedule sets from spatial input
changes rather than running the full hierarchy pass on every stable frame.
`LocalFloatingOrigin::is_local_origin_unchanged` describes the result of its
most recent computation, not a persistent dirty state. After a floating-origin
change, the origin-computation set must run once more on the next stable update
to report the settled relationship. The application records whether that
follow-up is pending after an admitted origin pass, so idle schedule admission
does not scan every grid. High-precision propagation is admitted by changed
spatial inputs themselves; a retained `false` flag must not keep it running
indefinitely. Test the shift, settle, and stable-frame sequence at the
application schedule boundary.

## Review checklist

When a camera, body, rover, trajectory, or line jitters:

1. Identify its semantic `ReferenceFrame` and its owning `Grid`.
2. Check that the frame index has exactly one declaration.
3. Verify the producer computed an f64 pose in that frame.
4. Verify the final split used the destination grid's
   `translation_to_grid` exactly once.
5. Verify the entity is attached atomically and has no competing transform
   writer.
6. For physics, verify that the application/scene mount explicitly bound
   `ActivePhysicsFrame` to the intended `WorldGrid` or site grid, then verify
   the bridge path, not the
   rendered `GlobalTransform`.
7. For terrain-attached rendering, verify the shader receives the current
   `WorldGrid` cell offset plus the active frame's render-space origin and
   inverse rotation before computing a periodic pattern. Verify that every
   terrain-local sun direction, horizon-cache bake decision, and streamed-tile
   shadow binding runs after `BigSpaceSystems::PropagateLowPrecision` and uses
   the same finalized `GlobalTransform`; render-relative global X/Z alone is
   not an authored coordinate.
8. For a scene replacement, verify the old root was invalidated before
   deferred despawn and that projection only accepts the active root.
9. For physics admission, verify the bridge's frame diagnostic and
   `PhysicsHolds::FRAME_CONTRACT` are clear before `StepSimulation` can run.
   A one-shot raycast support placement uses Avian's exact collider geometry
   before the paused broad-phase schedule has built its acceleration tree; the
   normal spatial-query path remains the reader for all steady-state probes.
   Initial rigid-support admission uses Avian's maintained narrow-phase
   `collision::collider::contact_query::contact` against the same live collider
   pose/filter snapshot, never a support AABB's maximum height. This keeps a
   rotated collider's broad-phase envelope from becoming a false vertical
   surface while leaving the solver's ordinary contact pipeline authoritative
   after admission.
   Also verify the shared `lunco-physics::avian_backend` admission contract:
   changed f64 poses and collider AABBs must remain finite, ordered, and
   representable at Avian's f32 OBVHS boundary. The bridge owns lifecycle
   admission and raises `RuntimeFaults`, gating every nested physics phase
   before Avian's AABB growth or spatial query; USD projection reuses the same
   contract and rejects invalid mesh/compound candidates before ECS insertion.
10. For site lighting and solar poses, verify there is no more than one
   `SiteAnchor`; ambiguous authoring must produce a diagnostic and no selected
   site frame.
11. For a repeated presentation solve, verify equal `Transform` and
   `CellCoord` results are not assigned; otherwise Bevy change detection will
   legitimately wake BigSpace propagation on every solve.
12. Check shared interaction easing, mounted/path camera followers, and the
    persistent camera-origin tracker as camera pose owners; they must obey the
    same value-idempotent commit rule.
13. For a mounted scene, verify the scene root is a nested `Grid`, top-level
    terrain and vehicle roots are siblings with their own `CellCoord`, and
    descendants are not incorrectly promoted to additional grids.
14. For flight leaving a resident terrain patch, distinguish cell recentering
    from `physics-body-escaped`. A site grid carries `UnboundedPhysicsDomain`;
    resident static AABBs describe prepared contacts, not the valid flight
    domain. Verify native pose continuity through the cell split and preserve
    non-finite/backend safety diagnostics.
15. For off-crop landing, verify body-demanded planetary collision coverage and
    its `globe-collision-ready` preparation lease independently of camera LOD.
    Below-datum terrain must join the same physical/render `GlobeHandoff`;
    enabling the mean-radius celestial picking sphere would obstruct it.

Do not add a guard that corrects an invalid pose after the fact. Fix the
producer, frame declaration, or ownership boundary that made the invalid state
possible.

## Focused verification

```sh
scripts/run_rust_tests.sh -p lunco-spatial --lib -j 4
scripts/run_rust_tests.sh -p lunco-celestial -j 4
scripts/run_rust_tests.sh -p lunco-usd-avian -j 4
RUSTC_WRAPPER= cargo build -p lunco-luncosim --bin luncosim -j 4
```

For a production smoke, launch the built binary with an explicit API port.
Use a head-full launch for visual acceptance; use `--no-ui` only for a
headless deterministic test. Read `/api/ready`, record any terminal fault,
then send the typed API `Exit` command and verify the process and port are
gone.
