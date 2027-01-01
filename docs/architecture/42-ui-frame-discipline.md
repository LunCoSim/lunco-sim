# 42 — UI Frame Discipline

> Status: Active · Audience: anyone writing Bevy systems, panels or HTML surfaces

Per-frame work is the exception. Prefer observers, change detection, revisions and
fingerprints. Push heavy work off-thread or behind a cache. Profile before you
optimize.

While focused, both applications redraw at every vsync interval
(`focused_mode: UpdateMode::Continuous`). This is deliberate. A frame spike is one frame
that does too much work, so reduce per-frame cost, not redraw count, and do not chase
`request_repaint()` calls. Unfocused windows idle in low-power mode; active simulation and
explicit animation ask for a shared 60 Hz cadence. Continuous unfocused updates belong to
`--no-throttle`, recording and network contracts.

The simulation runs on its own thread
([63](63-simulation-thread-ownership.md)). The window still shares its frame between the
interface, the camera, terrain selection and render extraction.

## Budget

Milliseconds of a window frame, repository dev profile, desktop PC:

| What | Budget |
|---|---|
| The whole interface, average frame | 1.0 |
| A frame with an egui pass, 95th percentile | 2.0 |
| One open HTML panel | 0.25 |
| Opening a panel or a perspective | 8.0 |

`scenes/tests/interface_cost/runner.usda` measures it (§5).

## 1. Per-frame work is the anti-default

Choose the first shape that fits:

1. **Changes only on an event** → observer (`app.add_observer`) or message reader.
2. **Changes when a resource or component mutates** → `is_changed()`, `Changed<T>`.
3. **"Nothing changed" is common but needs a comparison** → keep a fingerprint in
   `Local` or a resource and return early.
4. **Depends on a counter** (document generation, revision, tick) → store the last value
   seen and run only when the producer moved it.
5. **Slow drift** → solve on a cadence (`lunco-celestial-spatial/src/cadence.rs`).
6. **Continuous** (render, physics, input, easing) → every frame, without allocation.

`Changed<T>` and `Added<T>` are not free: on a miss Bevy may still inspect every entity of
the candidate archetypes. Combine sources that feed one decision into one `Or` query. If a
large population still costs too much, publish a revision or dirty set from the writers.
Do not add another full scan, and do not replace BigSpace's propagation with one.

An immutable component needs no scan: it changes only when it is inserted or removed.
`track_component_changes::<C>()` (`lunco-core`) installs `ComponentChanges<C>`, a resource
that observers mark on those edges. Read it with `is_changed()` or `resource_changed` when
the question is only whether anything changed. `ChildOf`, `UsdPrimPath` and
`GlobalEntityId` are immutable.

An identity component also keeps its own index, through its component hooks:
`GlobalEntityIndex` (`lunco-core`) finds the entity of a `GlobalEntityId`, and
`UsdPrimIndex` (`lunco-usd-bevy-scene`) finds the entities of a prim path or of a stage.
Take the entity from the index and read the rest with `query.get(entity)`.
`scripts/check_entity_indexes.sh` rejects a query that searches for an identity.

### Rules for owners

- **Startup and Twin discovery run on workers**: dataset manifests, recent files, asset
  listings, Twin scans. The app thread commits a typed result. Twin results commit in open
  order, and closing a Twin retires its pending result.
- **Recents**: hold saves until the load commits, so a Twin opened at startup cannot
  overwrite the previous list. Allow one write at a time and finish it at exit.
- **Inspecting USD** uses `OpenUsdSourceDocument`. `OpenFile` opens a file or workspace;
  do not use it to look at a layer beside a running scene. Gate:
  `usd_source_isolation.rhai`.
- **Hidden panels do no work.** Gate a producer on `WorkbenchSnapshot::is_panel_visible`;
  `is_panel_docked` only answers layout questions. Visibility is not lifetime: caches,
  drafts and pending workers live in registered scene resources
  ([61](61-scene-lifecycle-and-teardown.md)).
- **Preview cameras** run only while their tab is visible and inside the render-pixel
  budget.
- **Headless hosts** do not install `TerrainSurfaceVisualizationPlugin`. An offscreen host
  that draws opts in.
- **BigSpace propagation** costs what moved: it starts from the changed entities and uses
  other threads only when there is enough work. The application adds no condition of its
  own, except for the origin computation. Compare a derived `Transform` before you write
  it, or a steady body counts as a move.
- **Clustered lights**: a camera uses `ClusterConfig::Single` while no clusterable object
  exists, and Bevy's normal grid returns when one appears. An authored config wins.
- **Avian's collider-tree optimizer** joins its worker inside `PhysicsSchedule`, so a
  delayed worker stalls physics. The physics owner keeps the synchronous setting.

`RuntimeCycleSet` labels order work; they do not give it a separate frame budget. Command
and REPL work have their own wall-clock `ApplicationCadence`; never use `Time<Virtual>` or
`FixedUpdate` for them. See
[62](62-deterministic-runtime-and-async-boundaries.md).

## 2. The UI must stay responsive

- Keep an `Update` system under 1 ms. Otherwise split it, gate it or move it to a task pool.
- No synchronous I/O, parsing or directory scan on the window thread. Spawn on
  `AsyncComputeTaskPool` or shared admission and poll the handle. Example: the Package
  Browser's `handle_package_loading_tasks`.
- No allocation on the unchanged path. Compare borrowed data before you build owned
  vectors.
- Bound main-thread uploads. A worker can finish many meshes at once; install a fixed
  number per frame and keep the rest queued.
- Take `dt` from `Time::delta` or egui's input. Never assume 60 Hz.
- A progress entry is the state of a running operation. Publish one terminal event when it
  ends, or the status bar falls back to the old "started" line.

## 3. Heavy work goes off-thread or behind a cache

| Pattern | Use |
|---|---|
| One-shot cache keyed by path, hash or id, returning an `Arc` | icons, library component index |
| Background task with a revision fence | derived entity tree, telemetry catalog, plots |
| Generation gate | diagrams, connection canvas, Modelica engine sync |

Fence every async result with its exact source lease as well as its revision. Reject it when
either moved.

Rules that recur:

- **Trees and lists**: keep the flattened row index and rebuild it on a source, filter or
  expansion change. Build only visible rows (`row_height` in HTML surfaces). Do not clone a
  domain tree into a panel.
- **Ports**: use `PortRegistry::port_entities`, which lets each backend list its own
  owners. Never probe every entity against every backend. `PortTopologyRevision` marks
  membership changes; a value update leaves it unchanged. Do not use `UsdStageRevision` or
  an entity count as a topology signal.
- **Signals**: metadata changes with the catalog revision and samples do not. Read history
  through `ScalarHistory::snapshot()` on a worker. Reading a history creates demand for it.
- **Plots**: capture chunks on the main thread, decimate on the worker to about one sample
  per logical pixel, and keep extremes and endpoints.
- **Inspector**: do not gate on `SceneViewport::is_changed()`. The camera reconciler
  borrows it mutably every frame.
- **Exposures**: continuous facts are captured at one shared 20 Hz cadence.
  `ExposureRefresh` has separate invalidation domains, so vehicle motion does not re-read
  static schema.
- **USD projection**: insert new prims into an ordered queue; do not sort or scan all live
  prims for a small batch.

## 4. How to decide

Before you write an `Update` system:

- [ ] Can it be an observer? Do that.
- [ ] Can a revision or fingerprint gate it? Do that.
- [ ] Is it truly continuous? Keep it allocation-free.
- [ ] None of these? Reshape it.

## 5. Profiling subsystem — measure, don't guess

Follow the [`performance-profiling` skill](../../skills/performance-profiling/SKILL.md):
profile, confirm the owner, fix, measure again. Systems of one schedule run in parallel, so
the time of one system is not what a frame saves without it. Compare whole frames.

### What the interface costs

The `InterfaceTimings` query reports count, mean, median, 95th percentile and maximum since
the last `ResetInterfaceTimings`:

- `frame`: all work of one window frame without the limiter's wait. Only this includes HTML
  panels, whose cost is spread over Bevy's style, layout, text and render systems.
- `pass`: one egui pass, with `shell`, `custom menus` and `panel <id>` inside it.

It also lists the five slowest passes with their reason and parts, and works in every build.

`scenes/tests/interface_cost/runner.usda` is the gate. It measures every compiled
perspective, the Joint State panel against a blank panel in the same dock slot, and the
Signals panel over 3,000 channels. Run it alone. The baseline must keep the measured panel
off the screen.

An egui panel costs time only in a pass, about 30 times a second while live. An HTML panel
costs time in every frame, mostly for the nodes it has built. To keep an idle HTML panel
cheap:

- **Keep few elements.** Bevy visits every interface element in every frame.
- **Do not walk all rows to learn that none changed.** Let the change leave a mark.
- **Write a component only when its value differs.** A write to `Node` or `ClassList` starts
  a style or layout pass even with the same value.
- **Do not borrow a resource mutably to learn that there is nothing to do.** Iterating
  `&mut` marks it changed.

Opening costs most: the first pass that shows a panel costs several times its later ones.

### Recurring regressions

- **Never `(*arc).clone()` a shared container to read it.** Borrow it, or clone the `Arc`.
- **Once-per-entity setup belongs in an observer** (`On<Add, T>`). If you must poll with
  `Without<Marker>`, mark every examined entity, also on early exits.
- **Do not blame diagnostics plugins for physics spikes.** They cost microseconds. The cost
  is `lunco_physics::DEFAULT_SUBSTEP_COUNT` × solver iterations. Removing them hides the
  number.
- **Do not reserve full telemetry history** per channel. `ScalarHistory` grows in chunks.
- **A `run_if`-gated system in a steady profile** has a gate that does not close. That is the
  bug.

`PhysicsHealthSnapshot` and the `PhysicsPerformance` query carry physics timing in every
host. Query them at the end of a measurement window, not once per tick.

## 6. Gates that look closed and are not

- **State the cadence.** A registered producer takes its gate as a required argument; one that
  must run every frame says so at the call site.
- **Never gate on a hash of the thing you decide whether to build.** Use a revision counter
  stamped by the writers. Keep hashes for assertions.
- **`Without<Marker>` is not an identity check.** Bevy stores resources as entities, so
  `Without<GlobalEntityId>` alone matches them. A missing `Provenance` must fail, not be
  filled in.
- **A gate must not feed itself.** If a system's own output satisfies its gate, such as an
  auto-allocated id behind `Added<GlobalEntityId>`, it runs every frame. Derived edges carry
  `Provenance::Local` for this reason.
- **Solve on a cadence when the answer changes slowly.** Ephemeris, solar poses and sun light
  use the declared angular error in `lunco-celestial-spatial/src/cadence.rs`.
