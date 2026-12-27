# 42 — UI Frame Discipline

> Status: Active · Audience: anyone writing Bevy/egui systems

**TL;DR:** Per-frame work is the anti-default; prefer observers / change-detection / fingerprints / generation-gates.
Push heavy work off-thread or behind a cache; profile before optimizing.

> **Focused frame *count* is fixed at vsync by design — the lever is per-frame *cost*, not
> redraw frequency.** While focused, both binaries run
> `WinitSettings { focused_mode: UpdateMode::Continuous }`
> (`lunco-luncosim-ui/src/ui/mod.rs:225`, `lunco-modelica-ui/src/bin/lunica.rs:177`), so
> the app redraws *every* vsync interval and never idles while focused — this is
> deliberate (vsync = Fifo present / `requestAnimationFrame` acts as the frame
> timer; see the comment at `ui/mod.rs:41-49`). Unfocused windows use low-power
> updates while idle; active simulation and explicit realtime animation demands
> request the shared fixed 60 Hz cadence. Continuous unfocused updates remain
> reserved for explicit max-speed, recording, and network contracts.
> Consequences a would-be optimizer must internalize:
> - **"Idle FPS spikes" is a misnomer while focused** — there is no idle; every
>   frame renders. A spike is one frame doing too much *work*, not the app failing
>   to sleep. Chase per-frame cost (this whole doc + the caching substrates), not
>   redraw scheduling.
> - **`egui::request_repaint()` is near-moot for focused frame count** — Continuous
>   already forces a redraw regardless of who calls it. The ~15 call sites are
>   trigger/animation-gated and matter only in the *unfocused* reactive window.
> - **Switching `focused_mode` to `Reactive` is out of scope** — it was considered
>   and left Continuous on purpose. If you revisit it, it's a frame-*pacing*
>   decision (input latency, vsync interaction, web `requestAnimationFrame`), a
>   different axis from the per-frame-work discipline below. Don't conflate them.

The app ships with a real-time 3D scene, a Modelica simulator, and a
heavyweight egui UI on top. The frame budget is shared — UI work that
looks "cheap in isolation" still competes with the physics step and
the renderer every tick. Three rules:

For Twin-facing retained HTML/CSS-like surfaces, see
[`runtime-authored-ui.md`](runtime-authored-ui.md) for the HUI/Flair contract,
reload loop, and exposure revision boundary. The same frame-budget rules apply:
the authored surface avoids unnecessary rebuilds, but it is still part of the
rendered UI and must be measured with the rest of the frame.

The interface has a budget, in milliseconds of a window frame with the
repository's dev profile on a desktop PC:

| What | Budget |
|---|---|
| The whole interface, average frame | 1.0 |
| A frame with an egui pass, 95th percentile | 2.0 |
| One open HTML panel | 0.25 |
| Opening a panel or a perspective | 8.0 |

`scenes/tests/interface_cost/runner.usda` measures it; run it alone. An open HTML
panel costs mostly for the nodes it has built, whether or not its values change:
build a long list lazily with `row_height`. Environment (about 0.35) is
above the budget. Signals takes about 0.2 with 700 channels and 0.26 with 3,000. The
test holds a panel that is at or above the budget near where it is. Systems of one
schedule run in parallel, so the time a profiler gives one system is not what a
frame saves without it; compare whole frames.

## 1. Per-frame work is the anti-default
Bevy makes it easy to write `Update` systems that do work every tick.
**Do not treat that as the right shape for UI state.** A system that
runs every frame for information that changes once a minute is a bug,
even if the per-frame cost looks small in a profiler — it burns cache
lines, pushes allocations through the frame, and makes it impossible
to reason about where a spike came from. Ask instead:

1. **Does this state change only on an event?** → react to the event.
   Use observers (`app.add_observer(...)`) or `EventReader`.
2. **Does this state change when a resource mutates?** → gate on
   `Res::is_changed()` / `Query::is_changed()` / `Changed<T>` filters.
3. **Is "nothing changed" the common case but detection requires
   comparing a few values?** → stash a fingerprint
   (`Local<Cursor { last_gen, last_hash, ... }>`), early-return when
   it matches, only do the real work on mismatch. This is what
   `refresh_diagnostics` does — cursor holds `(doc_id, ast_gen,
   error_hash)` and skips all allocations on unchanged frames.
4. **Does the work depend on a monotonic counter (document generation,
   sample index, tick number)?** → store the last-seen counter on the
   consumer and re-run only when the producer has advanced it. Phase α
   diagram projection uses this pattern (`last_seen_gen`).

`Changed<T>` and `Added<T>` filters are change detection, not constant-time
events: on a miss Bevy may still inspect every entity in the candidate
archetypes. Several separate `Query::is_empty()` checks over overlapping
populations can repeat that scan. Combine compatible invalidation sources into
one `Or` query when they feed the same decision, but keep unrelated owners
separate. If a hot, large population still costs too much, audit all writers and
publish a source-owned event/revision/dirty set; do not replace downstream work
with another full-population poll. In particular, never trade a dependency's
optimized propagation pass for an application scan over the same grid.

Only use unconditional-every-frame systems for genuinely continuous
work: the renderer, physics stepping, tool animation ticks, smooth
camera easing. Everything else is reactive.

Startup filesystem discovery is worker preparation too. Enumerating engine
dataset manifests, reading and parsing their TOML, and checking artifact
presence run on the async-compute pool; the app thread only merges the typed
registry snapshot and publishes `DatasetScopeReady` when the task completes.
Newly opened Twin manifests use the same worker boundary. Independent Twin
scans may overlap, their typed results commit in open order, and closing a Twin
retires its pending result. Keep UI and physics responsive while scans are
pending.

USD browser selections dispatch `OpenUsdSourceDocument`: an inspection preview
must not replace the active Twin or enter its physics world. The USD command
owner resolves and prepares the exact source asynchronously. `OpenFile` retains
its explicit file/workspace-opening intent; do not use it to inspect additional
USD layers in a running scene. The production `usd_source_isolation.rhai` gate
checks successful previews and rejected sources against the live Twin and
physics topology.

The LunCo Library browser consumes `AssetManifest::revision()` instead of
hashing the full library inventory in paint. The USD Prim tree caches its open
row index for the preview, stage/document generation, and selected reveal path.
Disclosure changes invalidate that index. It paints only the scroll viewport's
rows through the shared tree controls, retaining preview-scoped expansion,
selection, and visibility commands; revealing a new selection also sets the
scroll offset when its row is offscreen.

The application-wide recent Twin/file list follows the same boundary. Read the
config record, decode it, canonicalize its paths, and perform cleanup or later
saves on a worker; commit the typed list during `Update`. If a Twin or loose
file opens while the read is pending, keep those new entries ahead of the
loaded entries. Hold recents persistence until the load commits so a Twin
opened at startup cannot overwrite the previous session's list. Allow one recents write
at a time, then save the newest list after any pending write finishes. On exit,
wait for a pending load and the final recents write.

Built-in Rhai source roles are cached for the active manifest and policy
revision. Source preparation reuses those authored decisions and reconciles
retired entries without copying their retained source text.

### Application interaction clocks are separate

Command dispatch and one-shot REPL evaluation are application work, not
simulation work and not UI painting. `RuntimeCycleSet::Command` orders the
typed command ingress; `RuntimeCycleSet::Repl` orders the exclusive
`drain_world_scripts` evaluation that follows it. The core runtime maintains
independent wall-clock `ApplicationCadence` clocks for those phases. The
command clock advances on the shared `CommandOccurred` publication, while the
REPL clock advances once per script actually evaluated. Do not use
`Time<Virtual>`/`FixedUpdate` for either path, and do not count a queued REPL
request as completed evaluation. The resulting `application-cadence`
exposure is the common reader for UI, telemetry, API, and recording consumers.

Cycle labels do not separate frame budgets by themselves. Visual LOD must be
installed only by a presentation-capable host. The GUI adds
`TerrainSurfaceVisualizationPlugin`; headless servers keep the terrain query
and collider owners but do not install camera-driven LOD, derived visual maps,
or overlays. If a future host renders or records offscreen frames, it opts into
that visual plugin explicitly. Expensive selection/baking also needs its own
bounded visualization cadence so UI input and painting retain frame capacity.
See [the deterministic runtime contract](62-deterministic-runtime-and-async-boundaries.md)
for the cross-cycle admission and result-commit rules.

The separation is Rust-owned and measurable: plugins install only the cycles a
host uses, native Bevy schedules define their execution boundaries, and a
dedicated cycle driver is added only for an independent cadence. Set labels
alone do not isolate CPU time. Keep each boundary's aggregate duration, queue
depth, and missed-budget counts available to diagnostics; use those counters to
select Tracy capture regions, then verify responsiveness in an unprofiled run.

The render camera binder applies the same rule to Bevy's clustered-light
infrastructure. `Camera3d` requires a `Clusters` component, but directional
lights do not use it and Bevy's default allocates a 4,096-cell grid even when
the world has no point lights, spot lights, light probes, or clustered decals.
Automatic render-camera bindings select Bevy's `ClusterConfig::Single` in that
topology and lifecycle observers restore the normal Bevy configuration when a
clusterable object appears. The camera reconciler also waits for Bevy's
positive `Clusters` dimensions before activating a newly projected window
camera, so GPU extraction cannot receive an invalid zero-sized view. An
explicit `ClusterConfig` remains authoritative. This is a renderer-owned
topology/readiness decision; it is not an Apollo scene or name heuristic and
it does not add an alternate lighting path.

Panel view-models also gate on the Workbench's live dock state. A registered
panel that is docked but not the active tab has no visible consumer, so its
producer must not rebuild a projection in the background.
Visibility does not define lifetime: scene-derived panel caches, row indexes,
drafts and pending workers live in registered scene resources, including while
the panel is hidden. Panel objects retain application preferences only.
`WorkbenchSnapshot::is_panel_visible` is the shared visibility boundary for
that decision; selecting the panel makes its normal producer cadence eligible
again. `is_panel_docked` remains the layout-presence query for shell operations.
The dock adapter borrows registered panel objects in place during a paint pass;
it does not remove and reinsert each visible tab through the panel registry.
The snapshot also publishes exact visible `TabId`s for instance panels, and
`WorkbenchSnapshotPublishSet` orders consumers after that publication. USD
preview cameras remain active only while their Visual singleton/instance tab is
visible and within the existing render-pixel budget. Visibility is
transition-driven: stable visible previews are not disabled/re-enabled each
frame. Their measured rect updates `UsdViewportState` only when it actually
changes, so camera presentation does not reopen preview subtree walks on idle
frames.

The SysML requirements projection compares the active Twin's identity, root,
manifest, and indexed files when the workspace changes. Document focus and
unrelated USD tabs do not invalidate this source-backed model. SysML analysis,
document, and evidence registries retain their own invalidation boundaries;
Twin replacement clears the projection. Source-document linking uses the
document registry's file-identity lookup, whose exact-path pass precedes alias
resolution. No panel maintains a second filesystem identity cache.

Physics has the same frame-budget boundary even though its consumer is not UI.
Avian's collider-tree optimizer may use a worker task, but Avian joins that task
inside `EndOptimize` of the nested `PhysicsSchedule`. A worker that is delayed
by concurrent application work therefore becomes a blocking physics stall. The
physics owner keeps Avian's supported synchronous optimizer setting, preserving
the normal tree-quality algorithm while keeping its cost in the schedule that
admits it; the eight-substep solver contract is unchanged. Diagnostics measure
this schedule and must not be disabled to hide the cost.

Mobility refreshes the dynamic fixed-weld body set once at the start of its
ordered force chain, then shares that live set between suspension and drive.
The rollback replay chain refreshes it at the same boundary. This avoids
repeating the fixed-joint scan and rebuilding the set in each consumer while
keeping membership current for every authoritative or replayed tick.

The empty scene-root mount path is resolved against the same live composed
stage, through the USD boundary's shared `defaultPrim` resolver. Visual and
celestial projection therefore read the identical concrete root even when
their systems observe the load in the same frame; a deferred visual write
cannot cause a site anchor to be skipped permanently.

BigSpace propagation follows the same schedule-boundary rule. The application
admits `LocalFloatingOrigins`, `PropagateHighPrecision`, and
`PropagateLowPrecision` only when their conservative ECS invalidation inputs
change, while BigSpace remains the authoritative owner of propagation and
per-entity pruning. The gates include origin-cell and hierarchy changes,
spatial transform/cell/grid changes, component additions/removals, and
stationary-entity initialization. They do not gate the normal large-transform
recentering path or add a second transform cache; a stable frame therefore
avoids BigSpace's clean-frame worker setup without weakening transform
correctness. The low-precision gate treats only changed `Grid`/`CellCoord`
`GlobalTransform` roots as upstream inputs; descendant `GlobalTransform` writes
are propagation outputs and must not reopen the next frame's walk. Spatial
systems also compare derived `Transform` values before writing them, so a
steady physics result does not manufacture a propagation invalidation.

Generated Modelica projection follows the same frame-discipline contract. Its
shared USD root predicate runs before synthesizer selection, and the projector
uses Bevy identity change detection to reprocess only prims whose path or
identity changed. USD wiring or member-source invalidation explicitly requests
the broader root pass; an unrelated descendant identity does not.

The authored camera-contract admission check follows the same boundary. It
validates camera-track plans, camera identities, and ancestry under the active
scene root only after the scene mount, USD revision, camera/track lifecycle, or
required-host setting changes. Additive roots remain outside that viewport
contract. One canonical finding set supplies readiness, `RuntimeDiagnostics`,
and Recent Events; publishing those projections does not reopen the structural
scan on every frame. A valid operator override downgrades dormant track
findings to warnings until director control resumes.

## 2. The UI must stay responsive
The user types, drags, and right-clicks into the same event queue
the physics solver empties. Never block that queue:

- **Keep `Update` systems short.** If a system routinely takes
  >1 ms, break it up, gate it on change, or push the work to a
  background thread / task pool.
- **No synchronous I/O on the UI thread.** Load files, parse large
  sources, and scan directories via `bevy::tasks::AsyncComputeTaskPool`
  and poll the handle with `future::poll_once` each frame. The
  Package Browser's folder scan is the reference implementation.
- **No per-frame allocations in the common path.** `String` clones
  and `Vec` rebuilds that happen on a no-op path are the most
  common offenders — pre-allocate, reuse, or skip entirely. The status bar
  copies event history only while its history popup is open, and collects the
  frame-time samples for the performance HUD only while that HUD is enabled.
- Workbench visualization configs are immutable `Arc` snapshots while a panel
  paints. Registry edits use copy-on-write, so plot panels do not deep-clone
  signal bindings and style data on every frame.
- The Workbench keeps its immutable theme snapshot and derived egui visuals
  behind the theme revision. A stable frame reuses that snapshot and does not
  reapply context-wide visuals. The runtime-UI render acknowledgement follows
  the same contract: it traverses extracted UI nodes only when an authored,
  visible surface is required by an active recording contract.
- The Modelica editor index is an asset task, not a boot-time render dependency.
  Native source-library readiness registers the source root without it; the large
  generated palette index is built and decoded off-thread under
  `LibraryEditorIndexState`, and the browser enriches its already-available
  bundled-model view when that state is ready.
- Asset catalog enumeration is an async projection of the shared discovery
  owner. USD, WESL, Modelica, and Python listings are collected in one task and
  published by their consumers; startup and Twin lifecycle observers do not
  walk filesystem roots on the UI schedule. Each USD listing owns a generation
  and a complete read set: a newer Twin/manifest snapshot reopens path
  admission, while completions from older snapshots are discarded at the
  generation boundary.
- The shared Modelica engine sync is revision- and completion-driven. Its
  document-generation cursor scans the registry only after a document change,
  an async parse/library completion, or an expired edit-debounce deadline;
  completion workers use a mutex-ordered wake latch, so bounded drains do not
  lose queued work and idle frames do not poll the engine.
  Native workers prepare the session/document AST copies off-thread and queue
  the exact typed syntax result with its diagnostics. The UI drain only moves
  that result; its budget includes document/index installation and it stops
  after a result exhausts the budget. Index construction remains update-side.
- **Frame-rate-independent animation.** Anything using time must
  take `dt` from `ui.ctx().input(|i| i.unstable_dt)` (egui) or
  `Time::delta` (bevy). Never assume 60 Hz.

## 3. Heavy work goes off-thread or behind a cache
Parsing a large `.mo` file, rasterising an SVG, indexing a Modelica source library
package — none of these belong on the UI thread every frame. Patterns:

- **One-shot + cache**: global `OnceLock<Mutex<HashMap>>` keyed by
  a stable identifier (path, hash, id). Cache-hit returns a
  `Arc<T>` clone. Reference: `svg_bytes_for` in the canvas panel,
  the source-library component index in `lunco-modelica-index::visual_diagram`.
- **Background task + poll**: `AsyncComputeTaskPool::get().spawn(...)`
  returns a `Task<T>`; `future::poll_once(&mut task)` in an Update
  system yields the result when ready without blocking. Reference:
  the Package Browser's `handle_package_loading_tasks`.
- **Dataset consent**: `lunco-luncosim-ui` republishes the Rhai-owned consent
  model only when registry/workspace/input state, installed policy generation,
  or interactive-window availability changes. `EngineExposures` publishes the
  derived notification. Dataset diagnostic-outbox drains preserve registry
  catalog change ticks while delivering every failure event.
  Actual dataset state changes retain their ordinary notifications. Validate
  quiet resource ticks, window transitions, failure delivery and authored
  `dataset_provisioning_surface.rhai` dismissal/retired-property checks.
- **Derived entity tree**: the UI thread snapshots the typed ECS facts needed
  for names, hierarchy, visibility, and camera labels once per invalidation;
  hierarchy construction and sorting run on one bounded worker task. Repeated
  topology changes mark the resource dirty through a small invalidation system;
  native `ChildOf` insertions and additions of `Mesh3d`, `SelectableRoot` and
  `SceneCamera` arrive through one typed source queue.
  The Update gate coalesces parent edges and candidate admissions separately.
  The metadata query retains the five mutable change filters; native additions
  cover marker admission without three per-entity added-marker checks; the
  existing `Changed<Name>` filter admits new names.
  Indexed candidate reads fetch current facts only for changed or admitted
  identities. A new name on a tracked unnamed ancestor can introduce a container
  row. The same metadata query protects pending worker members from stale edits.
  Identical parent replacements remain no-ops; removals and scene boundaries
  retain their current checks.
  Active Twin closure clears every queued source admission.
  The query-heavy snapshot producer runs only when no worker is active. A
  revision fence rejects stale results, and Twin close clears the published
  view. Panels continue reading the last completed view while a current build
  is pending. Keep each snapshot fact in
  the query that already visits its population: marker membership for named
  tree candidates comes from `Has<T>` fields on that named query, rather than
  separate whole-population scans whose results are only read for named nodes.
  Build the hierarchy snapshot from each named candidate's ancestor closure
  with indexed entity lookups, and collect grid membership along those same
  paths; do not materialize `ChildOf` and `Grid` facts for unrelated scene
  entities. Validate the selected active grid with a direct entity lookup.
- **Builder tree rows**: retain each panel's flattened visible-row index and
  rebuild it only when its source revision, filter/scope options, or expansion
  state changes. The shared `tree::branch_header` paints one fixed-height row
  without an indented body and reports disclosure changes so the
  panel can invalidate its index without querying every branch on every paint.
  Reuse the row vector's capacity. `ScrollArea::show_rows` still creates the
  interactive egui widgets for the viewport each frame; those widgets consume
  borrowed/`Arc`-shared source rows, and live selection and sample values remain
  paint inputs. Do not clone a complete domain tree or entry list into a panel.
  Borrow selected-entity state during paint and retain an owned selection
  snapshot only when it changes; compare egui temporary values through borrowed
  type-map access instead of cloning a cached vector every frame.
- **Spawn panel**: `SpawnCatalog` owns a sorted category-to-entry-index map. The
  publisher builds the rows only when the catalog, the search, the chosen object
  or an open category changes, and never while the panel is hidden.
- **Builder Ports tree**: retain expanded and collapsed entity row indexes by
  port topology revision, filter text, and expansion set. Reuse the vectors and
  expansion scratch set between repaints. Publish the expanded-entity sample
  request only when that set changes; live port values keep their bounded
  sample cadence.
- **Telemetry catalog**: snapshot channel metadata and the label/path/parent
  facts for signal owners and their ancestor closure when the registry catalog
  revision or focus fingerprint changes. Deduplication, grouping, and sorting
  run on one async-compute task; a result publishes only while both keys still
  match. The panel displays a pending state instead of building or joining the
  catalog in `Panel::render`, and sample updates do not invalidate its tree.
  Its flattened open-row index is also retained across repaints and invalidated
  by catalog/focus/filter/display changes or a branch disclosure change. Cached
  rows share immutable descriptors; latest sample values are still read for
  painted channels.
- **Generation-gated recompute**: the canvas diagram only
  reprojects when the document generation moves; the panel advances
  its `last_seen_gen` to skip echo rebuilds of its own ops.

The same ownership rule applies to the measured presentation paths:

- **USD telemetry projection** keeps its generated-wrapper port map and
  domain-member index in a projection-owned resource. The projector is
  scheduled only while its lifecycle index is dirty, waits for stage admission
  and queued structural projection to settle, and runs after Wiring has
  published that wrapper's `DeclaredOutputPorts`. A resource-owned processed
  entity set retains progress without inserting one ECS marker per prim; a dirty
  interval clears that set and derived channels once even when more prims arrive
  during admission, avoiding a large deferred marker-removal flush.
  Steady frames do not rebuild maps or clone authored path keys, and a wrapper
  becoming available cannot be mistaken for a missing telemetry port.
- **Celestial projection** uses the shared `PendingEntityWork` lifecycle queue
  and one bootstrap discovery instead of scanning for unmarked USD prims on
  every Update. Non-root prim completion stays in the queue owner rather than
  creating a deferred ECS command per prim; `CelestialProjected` marks only the
  scene root after celestial-source classification, where static-light
  resolution consumes it.
- **Authored runtime projection** shares one canonical owner reader and one
  child-path snapshot between control-surface and generic-program resolution.
  It prepares owned typed facts before mutating the owner, avoiding a second
  stage-reader acquisition and duplicate child traversal for the same prim.
- **Generated Modelica source metadata** is invalidated by the generated USD
  source component and by explicit document-link/removal dirtiness. The
  publisher does not treat `ModelicaModel` output/time updates as source
  metadata changes; solver state remains in the Modelica owner while the
  generated source registry stays stable between projection events.
- **Generated network synthesis** uses the bounded async-work admission owner.
  Immutable prepared USD plans run graph extraction, Rhai, and source
  validation on workers. A live OpenUSD reader produces only the typed facts
  that must be captured on its owning thread; synthesis and validation still
  run off-cycle. Results publish in stable request order with one network
  commit per Update and generation fences; live-reader fact extraction is
  bounded to one network per Update. Admission pressure retries only after
  queue capacity changes. Prepared-plan telemetry ownership indexes are
  built once on the worker instead of scanning the full stage during the first
  result commit, and each request snapshots only class metadata used by its
  own network.
- **Graphs** retain the history-to-plot point buffer in the visualization
  owner, keyed by the history fingerprint. A due rebuild captures shared
  `ScalarHistory` chunks and copies only its bounded open tail on the UI thread;
  the async worker flattens, transforms, and min-max decimates time-series to
  about one sample per logical display point while preserving extrema and
  endpoints. It computes full-data axis bounds with the same buffer. Plot items
  borrow the cached `PlotPoint` slice; they do not clone samples or rescan the
  history to auto-fit axes on each paint. Time-series hover uses the known
  monotone X order to prune line-segment distance checks; phase-space curves
  use the general search.
- **Status sparklines** use the same retained `SignalRegistry` history as every
  other telemetry visualization. `lunco-viz` derives and caches decimated points
  and summary statistics from a `(SignalRef, history fingerprint, width)` key;
  the status bar does not read `DiagnosticsStore` or maintain an FPS-specific
  ring.
- **Canvas edges** retain projected screen geometry by scene generation and
  viewport key. Scene edits, viewport movement, and panel resizing invalidate
  that geometry; selection and tool state remain live draw inputs and do not
  force a route rebuild.
- **Dock anchors** publish all authored slot unions from one dock-tree walk.
  Adding another anchor group must extend that pass rather than add another
  full layout traversal.
- **Workbench layout snapshots** compare borrowed tab, visible-tab, and
  perspective iterators against the published snapshot before building owned
  vectors. The stable `Update` check must not allocate a replacement merely
  because egui mutably borrows the dock each frame; panel and docked-panel
  lists are derived from those canonical inputs when they actually change.
- **Universal port inspection** uses `PortRegistry::port_entities`: each
  registered backend enumerates its own authoritative component/surface
  candidates, and the registry deduplicates them. The Ports panel must
  never discover owners by probing every ECS entity against every backend. The
  shared `PortTopologyRevision` is the durable invalidation contract. Lifecycle
  observers publish component membership changes, while change-filtered owner
  checks compare identity-only structural fingerprints for in-place port-map,
  projected-surface, connection-endpoint, and value-to-membership edits. Avian
  groups declare their topology key and invalidation hook beside their membership
  predicate, so a new group cannot be added without its structural owner. Live
  value updates leave the generation unchanged. The panel compares that generation and calls
  `port_entities_with_topology_keys` only after an owner invalidation; it does
  not use the broad `UsdStageRevision` or global entity count as a topology
  signal. Each backend also supplies an identity-only `topology_key` for the
  rebuilt candidates. The panel's tree is kept for that generation, the search and the
  listed sources. Its 10 Hz producer reads values, wires and holds only for the
  entities in open branches and for the port shown in Port Details, and hands
  the rows of open branches to `TreePanels`.
- **Inspector view-model** compares the displayed values and the active-camera
  identity directly. It does not use `lunco_viewport_core::SceneViewport::is_changed()` because the
  camera reconciler legitimately mutably borrows that resource every frame;
  that borrow tick is not a presentation change. Joint readouts remain bounded
  to their declared 10 Hz refresh cadence.
- **Inspector material parts** retains the selected USD root's
  material-bearing entity index by root identity and `UsdStageRevision`. Stage
  projection changes rebuild that subtree-derived index. Non-USD roots or a
  missing revision resource disable reuse. Material values are read
  at the exposure cadence while the panel is visible.

The same rule applies below the UI boundary. The Modelica engine-sync pass is
woken by the document registry revision and still compares document generations
before dispatching work. Modelica and physics telemetry retain producer-owned
model/fixed-time cursors while the shared signal registry remains the channel
authority. Physics telemetry extracts body components in one ECS query and
uses compact, dense channel IDs with one static descriptor inventory. Each live
source retains checked recording bindings indexed by those IDs; name resolution
and owned metadata publication happen only on admission, owner or group changes.
Capacity refusals wake on the registry membership revision or a cap change.
The reusable sample buffer and registry history append preserve the same fixed
sample time, values, order, rate and retention without scheduling work on render
frames. Bound append validates the exact lease and writes directly into the
admitted history, without catalog activation. History chunks own their allocation
and snapshots share sealed chunks. Autopilot target paths are cached per behavior entity and
invalidated by authored XML or active-frame ancestry changes. Celestial terrain
curvature is reconciled only when its authoritative inputs change. Globe LOD
caches the pure desired leaf selection separately from readiness and bounded
tile streaming. Globe LOD also builds fresh cube-sphere meshes on the compute pool;
the frame thread only installs a bounded number of completed `Mesh` assets per
body per frame and reconciles residency. Completed worker results remain queued
until that asset-upload budget admits them, so off-thread generation cannot turn
into an unbounded main-thread upload burst. These are owner-local cursors, not
compatibility stores or alternate sources of truth.

USD visual projection keeps a system-local ordered queue across frames. It
inserts newly queued prims once, rebuilds the queue only when the active scene
root changes, and admits prims in authored-path order under the existing frame
budget. It checks duplicate-child identity only for each admitted parent and
reuses its child-key scratch set; it does not sort the full pending queue again
on every frame or scan every live USD prim for a small incremental batch.
Celestial tile transitions keep reusable current and previous body maps, so
steady frames do not allocate a replacement map and dirty writes do not clone
the transition map.

The engine exposure producer captures changed continuous facts at one shared
20 Hz real-time cadence. Initial capture is immediate; stable frames do not
enter the capture system's large query set. Pure policy evaluation uses bounded
async admission on native hosts, with immutable facts and captured caller
context. The owner services complete results each update without waiting;
publication states and source/identity fencing follow the
[runtime UI contract](runtime-authored-ui.md). `ExposureRefresh`
records separate invalidation domains for the driven vessel, authored control
cards, schema, celestial capability, and progress overlays. A rover motion
therefore does not re-read static schema or celestial USD data. Authored
control-root topology is resolved through the existing `UsdStageRevision` and
cached until that revision changes; it is not discovered by rescanning every
USD prim on every telemetry publication.

State mirrors must keep the live progress entry as the authoritative UI state
for an in-flight operation and publish one current terminal event when that
entry completes. They must not leave a historical "started" event as the only
visible result: the status bar falls back to discrete history after progress is
removed, which can make completed terrain appear stuck at an old tile count.

## 4. How to decide
Quick checklist before you write a `Update` system:

- [ ] Can I write this as an observer on a specific event? → do that.
- [ ] Can I gate on `Res::is_changed()` or a fingerprint? → do that.
- [ ] Is the work inherently continuous (animation, input, render)? →
      per-frame is fine, but keep it allocation-free.
- [ ] None of the above → it's probably the wrong abstraction.
      Reshape it.

## 5. Profiling subsystem — measure, don't guess

When FPS drops, **do not optimise from code reading.** A frame loop runs the
3D scene + Avian + an embedded egui IDE together, and the dominant cost is
rarely the obvious one. Use the profiling subsystem:

Follow the [`performance-profiling` skill](../../skills/performance-profiling/SKILL.md)
for the current Tracy workflow and evidence requirements. Use the workflow:
**profile → confirm the owner → fix → re-measure**.

### What the interface costs

The `InterfaceTimings` query reports, since the last `ResetInterfaceTimings`,
the count, mean, median, 95th percentile and maximum of:

- `frame`: all work of one window frame, without the frame limiter's wait. It
  is the only number that includes HTML panels, whose cost is spread over
  Bevy's style, layout, text and render systems;
- `pass`: one egui pass, with `shell`, `custom menus` and `panel <id>` inside it.

It also lists the five slowest passes with their reason and parts. It reads the
spans `frame_pacing` and `workbench_*`, so it works in every build.

`scenes/tests/interface_cost/runner.usda` is the regression gate. It measures
every compiled perspective beside three rovers, then the Joint State panel, an
HTML table of live joints, against a blank panel in the same dock slot. Its last
stage attaches `models/tests/ManyChannels.mo`, whose 3,000 variables are channels,
and measures the Signals panel over them. Run it alone: other work on the machine
raises every number.

A measured panel must be off the screen in its baseline, so both share one dock
slot; the test fails when the panel's surface took values during the baseline. A
measurement covers a number of frames at normal speed: a scene test runner sets a
fast clock, which makes every frame longer and every panel look dearer.

Measured on a desktop PC in the dev profile, in milliseconds:

| Perspective | Median pass | 95th percentile | Slowest pass while opening |
|---|---|---|---|
| View | 0.3 | 0.3 | 0.4 |
| Analyze | 1.1 | 1.2 | 6 to 8 |
| Build | 1.8 | 1.9 | 6 |
| Editor | 1.4 | 1.5 | 2 |
| Systems | 0.7 | 0.8 | 4 to 6 |
| Lunica | 0.7 | 0.7 | 2 |

Slow passes come from opening, not from steady work: the first pass that shows a
panel costs several times its later ones, and opening the same panel again costs
about a quarter of that. Refresh and pointer passes stay near the median.

An egui panel costs time only in a pass, about 30 times a second while live. An
HTML panel costs time in every frame: Joint State with live joints adds 0.3 ms
to a frame. As an egui panel it cost 0.28 ms per pass, 0.06 ms averaged over
every frame. A diagram adds 0.1 to 0.2 ms, whether it shows 35 cards or 2,000
of them, zoomed out or close to cards full of ports. That holds because a card
is HTML only while it is laid out, and then only when it is readable and near
the view (`far` in the manifest); its boxes and texts are drawn together with
those of the other cards. These rules keep an idle HTML panel cheap:

- **Keep few elements.** Bevy visits every interface element in every frame,
  whether it changed or not.
- **Do not walk all rows to find out that none changed.** Let what changes a row
  leave a mark, and return when there is none.
- **Write a component only when its value differs.** A write to `Node` or
  `ClassList` starts a style or layout pass even when the value is the same.
- **Do not borrow a resource mutably to find out that there is nothing to do.**
  Iterating `&mut` over it marks it changed, and its readers rebuild.

### Recurring regressions

Prefer the by-design fix for these:

- **Never `(*arc).clone()` a heavy, shared, read-only container** to read it —
  that's a deep copy. Borrow the shared value; clone only the `Arc` when
  ownership is needed. (This was a real ~⅔-of-frame regression in the USD
  cosim path.)
- **Once-per-entity setup belongs in an observer** (`OnAdd<T>`), not a polling
  `run_if(Without<Marker>)` system — the latter re-scans the whole scene every
  frame if any code path forgets to insert the marker. If you must poll, mark
  **every** examined entity, including on `else { continue }` exits.
- **Do not blame diagnostics plugins for physics solver spikes.** Spikes during physics steps are not caused by logging or profiling plugins like `PhysicsTotalDiagnosticsPlugin`, whose overhead is microscopic (measured in microseconds). The cost is driven by the authoritative physics solver configuration (`lunco_physics::DEFAULT_SUBSTEP_COUNT` × solver iterations). Gating or removing the diagnostics plugin merely hides the measurement without resolving the actual cost.

`UsdAvianPlugin` installs `PhysicsDiagnosticsPlugin` and
`PhysicsTotalDiagnosticsPlugin` for every USD physics host, including
headless/API hosts. `lunco-physics` copies the latest total-step sample and
the measured step rate into `PhysicsHealthSnapshot` in every host; it does not
own or gate measurement.
The shared `PhysicsPerformance` query includes the retained per-step timing
history for percentile reporting; query it at the end of a measurement window
instead of scanning the world once per fixed tick.

Telemetry retention depth is a logical limit, not an eager allocation request.
`ScalarHistory` grows in immutable shared chunks plus a bounded mutable tail as
samples arrive, so a startup burst that publishes thousands of new channels
does not reserve the full history for every empty channel on the app thread.
Background consumers capture `ScalarHistory::snapshot()` and flatten it on the
worker instead of cloning the full retention window on the UI thread.

A `run_if`-gated system that still appears in a steady-state profile means its
gate isn't closing — that's the bug, not the cost.

## 6. Four gates that failed, and the shapes that replaced them

Each of these cost 8–12 ms a frame in steady state with nothing changing. They
are recorded because every one of them *looked* gated. The code sites carry the
detail; the shape is the lesson.

**A cadence you cannot forget to state.** A registered producer must declare
when it runs — the gate is a required argument, not something the author
remembers to add. A producer that genuinely must run every frame passes
`every_frame`, which puts the claim at the call site next to its reason, where
review can see it. (`lunco-luncosim-edit-ui/src/ui/mod.rs`)

**Never gate on a hash of the thing you were deciding whether to build.**
`produce_usd_canvas` spent 11 ms/frame building a graph and hashing it only to
learn the graph was unchanged. Gate on a **revision counter** stamped by the
writers: O(1), and it cannot drift from the truth. Keep hashes for assertions.
(`lunco-usd-bevy/src/lib.rs`)

**A `Without<Marker>` filter is not an identity check.** Bevy 0.19 stores
resources as entities, so `Without<GlobalEntityId>` alone minted network
identities for 688 resource entities (`AppTypeRegistry`, every `Assets<T>`).
A missing `Provenance` must fail honestly — no id, and whatever needed one says
so — rather than being auto-filled. (`lunco-core/src/lib.rs`)

**Watch for gates that feed themselves.** An auto-allocated id made an
`Added<GlobalEntityId>` gate fire on the next frame, which despawned and
respawned every edge, which minted fresh ids — a full wiring rebuild every
frame (8.6 ms) with nothing changing. If a system's gate is satisfied by the
system's own output, it is not a gate. (`lunco-usd-sim-cosim/src/lib.rs`)

**Solve on a cadence when the answer changes slowly.** Ephemeris, solar poses,
sun light and solar-frame anchoring cost ~10 ms/frame
solved every frame, for increments too small to see.
(`lunco-celestial-spatial/src/cadence.rs`)
