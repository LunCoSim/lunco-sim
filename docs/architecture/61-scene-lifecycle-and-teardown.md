# 61 — Scene lifecycle and teardown

> Status: Active · Audience: contributors on scene load/unload and `SceneTeardown`

What a scene owns, and what must be given back when it unloads.

## The invariant

> Anything a scene load writes belongs to that scene, and must not be visible to
> the next one.

A leak gives no error. The next scene behaves as if it were still the previous one: a
rover inherits the last scene's gravity, or a diagnostic names a prim that is gone.

In the window host two Worlds follow the same transition: the simulation owns it, and the
window retires its mount on the forwarded `SceneTransitionStarted`
([63](63-simulation-thread-ownership.md)). Register scene state in each World that holds it.

## Which mechanism to use

| State | Mechanism |
|---|---|
| Prims of the scene hierarchy | swept by `scene::clear_scene_entities` (`lunco-usd-bevy-runtime-core`) |
| Entities outside the hierarchy | tag them `SceneOwned`; linked children go too |
| Entities a subsystem derives | tag them with its own marker (`CelestialDerived`) and despawn that set |
| A resource, cache, task handle, draft or selection | `app.init_scene_resource::<R>()` and `impl SceneResource for R` |
| A dependency's resource | `app.init_scene_resource_with::<R>(R::clear)` |
| A message queue | `app.add_message::<M>().init_scene_resource::<Messages<M>>()` |
| Custom shutdown, restoration, cross-resource work | a system in the `SceneTeardown` schedule, beside the code that writes the state |
| A Twin's longer-lived state | an observer of `TwinClosed` |
| A scene prim moved into another hierarchy | record its authored parent as `SceneParent`, so scene commands still reach it |

```rust
use lunco_core::AppSceneExt;

impl lunco_core::SceneResource for MySceneCache {}
app.init_scene_resource::<MySceneCache>();
```

The default `clear_scene` replaces the value with `Default`, which drops collections, source
handles and pending tasks. A mixed-lifetime store overrides it to keep only explicitly
application-owned state and monotonic counters. Settings, shared source caches and
application registries keep application lifetime. There is no central cleanup list.

### Remove, or restore?

| | When |
|---|---|
| **Remove** | State that only means something while a scene is loaded: caches, provenance, "which prim set this" |
| **Restore** | State the application installs at start-up and a scene overrides |

Gravity is the example of the second. The application registers its own value:

```rust
.insert_resource(SANDBOX_GRAVITY)
.add_systems(
    SceneTeardown,
    |mut commands: Commands| commands.insert_resource(SANDBOX_GRAVITY),
)
```

`PhysicsSceneGravity`, the record of which prim set gravity, is the first kind. Carried over,
it would report the next `PhysicsScene` as a duplicate of a prim that no longer exists.

## One transition boundary

`SceneTransitionIntent` (`lunco-core`) is the in-process request: `Load`, `Clear`, `Restart` or
`RuntimeReset`. Only `lunco-usd-commands` turns it into USD commands and resolves scene
identity.

`SceneTransitionCoordinator` keeps one active transaction and the latest pending request:

1. A command handler only submits. Nothing mutates the world in the caller's schedule. A bad
   address or a missing asset pipeline is rejected at once with a terminal result.
2. `First` admits the request and publishes `SceneTransitionStarted`. Consumers that own
   transient execution wind down here.
3. Teardown runs, then projection.
4. `Last` publishes `SceneTransitionCompleted` or `SceneTransitionFailed` and admits a pending
   request for the next frame's `First`. Consumers attach again only from `Completed`.

Every edge carries the same monotonic `SceneTransitionId`, so a late edge cannot finish or
unpause a successor. `completed_generation` advances only on the matching `Completed`, followed
by `SceneTransitionCommitted`. Use this shared generation; do not keep a private counter.

A second request never replaces an in-flight stage. One wait may never end: a load that waits
for missing scene data. A pending `Load` or `Clear` ends it with a `Superseded` failure edge,
which raises no fault. A pending restart or reset keeps waiting.

| Command | Does |
|---|---|
| `LoadScene`, `ClearScene` | load, or clear to empty |
| `RestartScene` | reloads the source. The committed scene keeps running while the closure is prepared; a failed read or stale lease stops before teardown. Dirty documents stay authoritative unless `reset_document` asks for the file. Needs a reloadable asset address |
| `ResetSceneRuntime` | tears down and projects the mounted stage again without reading the source. Use it for an in-memory stage |
| `OpenTwinScene` | opens a scene of a Twin, optionally with start values |

### Start values

`OpenTwinScene` accepts a starting state:

- `start_bodies`: pose and velocity by prim path, in the scene frame (metres, Y up, rad/s);
- `start_parameters`: Modelica parameters;
- `start_attributes`: any attribute the scene authors, as USD text in its own type and units:
  `#{ path: "/World/Display", name: "inputs:view", value: "Track" }`. It replaces a value and
  never adds an attribute.

They are the strongest opinions in the stage's session layer. They are in place before the
first step and never enter the document, its undo history or its file. An edit to such an
attribute shows only after the scene opens without that value.

`--set PRIM.ATTRIBUTE=VALUE` (repeatable) gives values for the startup scene in every opening
of the run; a value in the command wins. A launch value the scene refuses ends the run with
exit code 1.

Duplicate, empty or non-finite values are refused in the command result. An unknown path, a
wrong kind or an unfit type is refused during preparation with
`SCENE_START_VALUES_REFUSED`. Either way the running scene stays. A restart or reset uses the
same values again; the next `OpenTwinScene` replaces them. Gate: `open_scene_start_values`.

### Outcome of a load

- An asset-load success is not a scene success. The owner checks `UsdSceneProjectionFailed` for
  the mount first. A rejected root or prim clears the mount and fails the transition. Preview
  errors stay outside it.
- A failed load leaves the empty-scene view, stops simulation and publishes `scene-load-failed`
  through `RuntimeFaults`; `GetReadiness` stays `ready: false` with the asset in `fault.subject`.
  Commands and UI stay available. There is no automatic retry. A valid root `ReplaceSource`
  offers Continue, which submits the request as a new transition.
- Layer admission rejects an authored `primChildren` entry that is not a single identifier,
  listed once, with a local prim spec. `Carrier/Wheel` is an error: author nested prims.
- A missing camera does not fail the load. It leaves an explicit no-camera state.

## Transition admission and schedule boundary

### Readiness and the clock

`SimulationProgress` holds the clock from the start edge to the asset and structural-projection
edge. With a window it then holds until the window has drawn the view's first complete frame
(`SimulationProgressOwner::ScenePresentation`), so physics starts on a scene the user sees
whole. With no view on screen, after a failed load, or without a window, it does not wait.
`SimulationProgress::is_preparing` leaves this hold out. CPU mesh builds do not extend the
transaction; `SCENE_VISUAL_SOURCE` reports them. Gates: `terrain_start_gate.usda`,
`terrain_start_gate_failure.usda`.

Readiness also stays closed while a workspace replacement is pending, from scan admission until
the Twin loading policy submits `OpenTwinScene` or `ClearScene`. In a windowed application a
scanned Twin commits only after the interface has drawn once
(`PendingTwinOpens::hold_commits`), because scene work fills the pool that compiles render
pipelines. A minimized window releases the commit.

Scene-time selection runs once at the completed edge. The physical loop, USD animation,
celestial placement and DEM construction wait for its result.

### Loading cover

While the simulation prepares, the camera is bound but inactive behind the cover, so frame work
does not compete with preparation. A browser renders behind the cover from the mount, because it
compiles pipelines on the page's thread. After preparation the camera renders behind the cover
until the first complete frame: meshes and textures loaded, no visual subsystem busy, compiled
pipelines, and the Twin's workbench layout restored. The cover lifts once per scene and blocks
picking, placement and gizmo input.

### Projection

The asset loader composes the layer closure on a worker and publishes a
`UsdStageProjectionPlan`, an immutable snapshot of hierarchy, values, bindings and animation.
Projection only binds from it; it does not parse USD or walk a live stage. The live stage is
`!Send` and stays in `CanonicalStages`.

- `UsdVisualProjectionSettings` bounds work per update: 4 ms and 128 prims, plus 1 ms and 128
  child entities. Both limits are needed, because a time budget cannot bound the deferred
  command flush.
- Children are admitted in composed-path order. `UsdSceneAwaitingStage` and
  `UsdSceneProjectionQueued` stay on a parent until all its children are queued.
- The same composed path can occur in separate mounts. Scope it by parent hierarchy and instance.
- Mesh work from an instance plan is fenced by plan and stage identity. Geometry read from the
  canonical stage is fenced by its generation.
- After admission, `DocumentChanged` wakes the single `twin_projection` owner. It does not scan
  document generations each frame.
- `--scene` only queues the Twin scan. A failed startup scan is fatal for that startup scene
  only; `TwinClosed` retires the guard.

## Everything else — the `SceneTeardown` schedule

`run_scene_teardown_with_entities` runs in this order:

1. `SceneTeardown` systems and their deferred work;
2. despawn of the scene hierarchy and `SceneOwned` entities, with removal callbacks;
3. registered resource resets.

`run_scene_teardown` is the same without a hierarchy. The order stops a terminal callback from
filling a store that is already clear. Every route uses it, including a same-path restart and
closing the active Twin. Closing an inactive Twin does not.

A change-gated producer must wake once when its scene cache resets, also for a paused source.
Do not wait for a simulation tick to republish.

Lifetimes that are easy to get wrong:

- **Telemetry** histories are scene-scoped. Only `SignalRegistry::retain_across_scenes` signals
  survive (engine FPS and frame time).
- **Exposures** are scene-scoped. Only `EngineExposures::retain_across_scenes` namespaces survive.
- **Status bus** history, progress and handles clear; publication counters stay monotonic.
- **Editor state** (cursor modes, armed tools, context menus, drafts, row indexes, selections) is
  scene-scoped even while its panel is hidden. Brush sizes are preferences.
- **Preview state** follows its document, not the scene. A preview draft retires at
  `DocumentClosed`.
- **Joint graph edges**: `lunco-usd-avian-joints::retire_native_joints` is the only owner for
  teardown and live detach. It checks identities, wakes released islands, then removes the
  definition before its disabled marker, so observers cannot readmit it.
- **A removal observer** must inspect the destination archetype before it reactivates a
  constraint: a despawn has none. Teardown queries include Bevy-disabled entities.
- **Avian's `ContactGraph` and `ConstraintGraph`** reset after removal observers retire
  constraints.
- **Celestial**: `ActivePhysicsFrame` returns to the `WorldGrid` and `OrbitalViewPin` clears
  unconditionally, not by inference from a later frame.
- **Possession claims** are keyed by stable ids that the next scene can reuse. `lunco-avatar`
  clears them before despawn. Rollback markers, prediction logs, jitter buffers, held inputs and
  intents clear too.
- **Time**: transport returns to 1×, step demand, overstep and the frame's virtual delta retire.
  `SimTick` and fixed elapsed time continue, and the mission epoch is anchored again.
- **Runtime UI**: an invisible surface loses its whole retained root. A visibility flag is not
  ownership.
- **Shared Inspector shader schemas** follow their asset, and Modelica editor documents may
  survive a reload.

### Faults

`RuntimeFaults` keeps the first terminal failure of the scene, and
`PhysicsHolds::SAFETY_FAILURE` stops unsafe stepping. The invalid scene is not repaired or
resumed; interaction and presentation stay available. Teardown clears both, so a bad scene does
not lock the process.

### Live document edits

A live edit does not run `SceneTeardown`. Before a full-stage re-projection the USD runtime asks
domain owners to retire their derived state. A local prim refresh is promoted when a physics
topology crosses that subtree. A failed preparation aborts the replacement, reports a diagnostic
and holds the simulation. Resyncing a prim or any ancestor invalidates its cached joints and
wheels.

## Twin-owned scripts and resources

`SceneTeardown` retires programs projected from the scene. `TwinClosed` retires what the Twin
admitted: tutorial scenarios with their hosts and documents, queued requests, timelines, tool
libraries, Modelica source sets, catalog entries, HUD state and pending asset or compiler work.

- Each script stores its Twin id apart from the scene generation, so its final `on_stop` reaches
  the outgoing Twin.
- A Twin tutorial has its own script host and does not replace an application scenario on
  `WorldRoot`. A shared source or an active Twin does not make an unmarked script Twin-owned.
- `TwinClosed` closes every document whose runtime owner is that Twin. Replacing a workspace also
  closes loose and library editor documents. Replicated documents follow their session.
  `DocumentClosed` alone releases document bookkeeping and private mounts.
- Closing the active Twin publishes `SceneOwnerRetired`: transport pauses, outgoing projection is
  rejected, pending requests cancel, and an in-flight transaction gets its failure edge before
  `ClearScene`.
- Policies projected from USD retire after projected scripts stop, which restores the retained
  application and Twin hooks.
- A completion whose admitted owner has retired is rejected. Cancel queued work; fence running
  work.

Guided HUD state clears at transition start and again at the final reset. The visibility of
objectives is a preference. Deferred snippet and tool calls:
[Rhai integration](rhai-integration.md#how-to-load--run-a-scenario).

## Verification

- `scene_lifecycle` tests at the owning crates cover repeated reset, shutdown callbacks and
  retained state.
- `scripts/api/test_twin_session_retirement.py`: Twin replacement and full reload.
- `scripts/api/test_twin_loading_replacement.py`: early replacement and clear, late admission,
  recovery after a terminal initialization fault.
- `scripts/api/test_modelica_lifecycle.py`: worker retirement and successor isolation.
- `usd_material_edit_projection`, `preview_domain_isolation`: two previews of one document, and
  previews that cannot start a solver.

Wait for preview readiness (the projection cursor for the exact stage, plus finished visual work
under that root) before you inspect a preview. An allocated asset handle does not prove that its
closure is prepared.

## See also

- [21 — domain: USD](21-domain-usd.md) — USD as source of truth, ECS as projection
- [`author-usd-physics`](../../skills/author-usd-physics/SKILL.md) — gravity per scene
