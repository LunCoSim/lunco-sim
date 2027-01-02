# LunCoSim crates index

Which crate owns what: purpose, key types, and what it must not own. Every
workspace package has exactly one row. How to use a crate is in its
`crates/<name>/README.md` where one exists, and in its `//!` docs.

Find an owner by searching this page for the behavior, then confirm it in the
crate's `src/lib.rs`. Update the row in the same change that moves a
responsibility or adds, renames or removes a crate.

## Boundaries that span crates

- **Rendering.** `lunco-render` and `lunco-materials` state appearance as data.
  `lunco-render-bevy` alone names `bevy_pbr` and binds real materials. Headless
  builds never add it, so they link no wgpu, egui or winit. See
  [render-decoupling](architecture/render-decoupling.md).
- **UI.** `lunco-ui` depends on no domain crate and no domain crate depends on
  it. `scripts/check_ui_boundary.sh` checks both directions. Domains publish
  typed data (`EngineExposures`) and accept typed commands.
- **Storage.** `lunco-storage` is the only write path; raw `std::fs` is
  disallowed outside its backend and the allow-listed native tools.
- **Time.** Time-scale conversion lives in `lunco-time`. Consumers delegate.
- **JSON.** `lunco-api-codec` converts at the transport edge. Internal data
  stays typed (`HookValue`, `ApiValue`).
- **USD.** `openusd`, `openusd-schemas` and `openusd-build` are pinned to one
  revision in the root `Cargo.toml`. Stage reading (`lunco-usd-bevy-stage`),
  scene contracts (`lunco-usd-bevy-scene`), and each projection are separate
  crates; import a fact from its owner, not through `lunco-usd-bevy`.
- **Rumoca.** All `rumoca-*` packages are pinned to one revision in the root
  `Cargo.toml`. LunCoSim crates adapt its public API.
- **Physics.** Avian owns joints, motors, contacts and swept CCD.
  `lunco-physics` owns admission, f64 authored values and the solver
  configuration.
- **File names and renames.** Generated save names and rename targets go through
  `lunco_assets_path::validate_portable_file_name`. Save All and Save As Twin
  validate every destination before the first save or manifest write; an
  invalid name rejects and is never respelled. Rename resolves the source's
  parent through Storage, keeps it inside the Twin root, does not follow the
  final link, and rejects any existing destination, a dangling link included.

---

## 1. Workspace & Core Foundation

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-core`** | Stable ECS contracts: identity and provenance, `GlobalEntityIndex` (which entity holds each `GlobalEntityId`), markers, `RuntimeCycleSet` labels, `BuildIdentity`, runtime faults, `ComponentChanges` (one change signal for all readers of an immutable component), and scene teardown (`AppSceneExt::init_scene_resource`, `SceneResource`, `SceneOwned`, `run_scene_teardown_with_entities`). No BigSpace, celestial, port or pacing semantics. |
| **`lunco-core-runtime`** | The Bevy mechanisms behind those contracts: `SimTick`, `TickClock`, `SimulationCompletions`, `PresentationSettle`, the `work_signal` wake-up, `AsyncWorkAdmission`, pacing and barriers, subsystem toggles, and `EngineHealthPlugin`. |
| **`lunco-runtime-context`** | Owner, cycle, route, clock and phase values shared by the ECS cycle labels and the hook ABI. No Bevy ECS. |
| **`lunco-command-contracts`** | Pure mutation, session, `Ack` and rejection envelopes. `Ack.data` is a `HookValue`. No ECS. |
| **`lunco-command-macro`** | `#[Command]` (with a required `simulation` or `window` owner), `#[on_command]`, `register_commands!`. Re-exported by `lunco-core`. |
| **`lunco-id`** | 53-bit time-sorted ID generation for entities, operations and documents. |
| **`lunco-hash`** | Two hash tiers: FNV-1a for change and cache keys inside a process, and CIDv1/SHA-256 (feature `cid`) for content on disk or on the wire. Do not mix them. |
| **`lunco-precompute`** | Disk cache for pure functions: `bake_or_load`, keyed by content hash; `retention` keeps it within a size limit. |
| **`lunco-engineering-values`** | Unit-checked UCUM/SI quantities and conversion. The caller supplies unit definitions; it knows no SysML, USD or Modelica names. |
| **`lunco-geometry-core`** | f64 AABB/OBB relations and convex profile extrusion for authored tools. Curves and NURBS stay in `lunco-usd-geometry`. |
| **`lunco-port-core`** | The scalar port substrate: `Port`, `PortMap`, `ScalarPortMap`, `PortRegistry`, port metadata and contracts, topology revisions, leased handles, and atomic `input_transaction`. Domains add backends. |
| **`lunco-spatial`** | BigSpace shell: `WorldRoot`, `WorldGrid`, `ActivePhysicsFrame`, `ExactTranslation`, f64 frame conversion, grid migration, hierarchy invariants, and the vehicle-neutral navigation law. |
| **`lunco-core-session`** | Session and authority: `SessionRegistry`, network role, `ClaimControl`/`ReleaseControlClaim`, RBAC, prediction markers, identity admission, and `PendingSessionInputs`, the bounded fixed-tick queue that orders and captures session inputs. Hosts add `LunCoCoreSessionPlugin`. |
| **`lunco-exposure-core`** | The typed exposure store: `EngineExposures`, `ExposureValue`, `PortReadouts`, `HeldProperties`, `ChartFeeds`, and the publisher run conditions `publication_due()` and `republish_when!`. The projection is in `lunco-luncosim-exposures`. |
| **`lunco-readiness`** | What the world waits on: `ReadinessRegistry` with the `readiness.action` hook (proceed, hold an entity, hold the world) and `PresentationReadiness` with `readiness.presentation`. It enforces nothing; `lunco-physics` applies holds. |
| **`lunco-status-core`** | `StatusBus`, busy and progress handles, tracked tasks, and telemetry mirroring into Recent Events (warnings, errors, and `Info` events that carry a `notice`). No UI. |
| **`lunco-viewport-core`** | The main viewport contract: active-camera binding, visibility, layout, `PanelRect` in physical pixels, and camera rays for scene clicks. No egui. |
| **`lunco-interaction-core`** | Cursor interaction facts: `ScenePointerPolicy`, `DragModeActive`, `GizmoDragging`, tool gates. Editors publish them; cameras and possession stand down on them. |
| **`lunco-time`** | The mission-time spine: `MissionClock`, `TimeTransport`, `WorldTime`, `SimulationPresentationTime`, `CelestialClock`/`CelestialTime`, `TimeDomain` previews, `StepSimulation`, `HostPacedRate`, and UTC/TAI/TT/TDB conversion in `scales`. |
| **`lunco-doc`** | The document system: `DocumentHost`, `DocumentOp`, undo and redo. No UI, no Bevy. |
| **`lunco-doc-bevy`** | Its Bevy side: lifecycle events, `DocumentRegistry`, `JournalResource`, `BevyJournalSink`, `EditorIntent`, the generic open/save/close/rename commands. |
| **`lunco-twin-journal`** | The append-only op log of a Twin: Lamport-ordered entries, change sets, streams, branches, markers, `UndoManager`. Pure Rust. |
| **`lunco-twin`** | A Twin on disk: `twin.toml`, `[settings]` keys (`declare_twin_setting!`), `[requires]`, `[documents]` roles, the `[[dependencies]]` graph, `twin.lock`, downloaded-Twin cache layout, native hook providers, and component-to-verification selection. |
| **`lunco-workspace`** | The editor session: open Twins and documents, perspective, recents, project and Twin settings with their precedence, `CreateTwin` and starters, `ExportTwin`, and the `luncosim twin` command (dependency add, update, pin, download). No UI. |
| **`lunco-workspace-api`** | Workspace queries (`ListOpenDocuments`, `ListTwin`, `ReadActiveTwinContract`, `ReadTwinDependencies`, `Get…Settings`). |
| **`lunco-storage`** | The `Storage` trait and its native, memory, browser and OPFS backends; bounded reads, `FilePathIdentity`, file-URI conversion, `cache_dir`, and the native `DocumentStore` (SQLite). |
| **`lunco-settings`** | One namespaced `settings.json` per user, explicit-path settings documents, Twin → project → system resolution (`scoped::resolve`), `DownloadSettings`, `CacheSettings`. |
| **`lunco-theme`** | Design tokens read from CSS theme stylesheets, and egui typography roles. Which theme is active is the `ui.theme.select` policy. |
| **`lunco-assets-path`** | URI and relative-path algebra: schemes, canonical spelling, traversal checks, portable file names. No filesystem. |
| **`lunco-assets-core`** | Asset identity: `lunco://` and `twin://` resolution, `TwinRoots`, cache roots, contained inventories (`inventory_files`), bounded reads, and the optional file watcher. No catalogs or loaders. |
| **`lunco-assets-runtime`** | Bevy asset sources, discovery, scene inventory, text/script/library/model loaders, `TimeSeriesAsset`, scoped JSON documents, web fetch, and `run_asset_app`. Rhai policy decides how scenes appear in menus. |
| **`lunco-assets-datasets`** | Dataset declarations, scoped identity, artifact paths, lifecycle state, `SceneDatasetRequirements`, and the request/process/cancel commands. No HTTP or processing. |
| **`lunco-assets-catalog`** | Runs the shipped Rhai catalog policy at startup and lowers its recipes to typed routes. Shared by the app, browser, CLI and validation. |
| **`lunco-assets-transport`** | Native HTTP: timeouts, retry, resumable transfer, `RangeReader`, and `tls_config()`, which trusts the operating system's certificate store. |
| **`lunco-assets-download`** | Fetches one declared source: lock, SHA-256 check, extraction, atomic install. A `window` entry installs one latitude/longitude box of a remote cloud-optimized GeoTIFF. |
| **`lunco-assets-processing`** | Offline image, DEM, map, normal-map, glTF and time-series processors in a `ProcessorRegistry`, with one staging, validation and commit step. See [asset processing](architecture/asset-processing.md). |
| **`lunco-assets`** | Provisioning workers for the app, the `lunco-assets` CLI, and `luncosim datasets`. Asset readers use `lunco-assets-core` or `lunco-assets-datasets` instead. |
| **`lunco-worker-transport`** | Pool of Web Workers that each run a second wasm instance (wasm only): start of a module, spawn, handshake, byte and `ArrayBuffer` post, respawn. The caller owns framing and routing. |
| **`lunco-wasm-thread`** | Threads of a browser page on shared memory (wasm only): `spawn`, `pause`, `run_on_page`, and the `page_thread_waits` post-link tool that keeps the page from sleeping on a lock. |
| **`workspace-hack`** | Generated by `scripts/unify_features.sh`; gives members outside `.config/hakari.toml`'s `traversal-excludes`/`final-excludes` the same outside-crate features. `shipping_cargo.sh` in it builds shipped binaries with the list off. No Rust code. |

---

## 2. Simulation Engine

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-physics`** | Physics admission and configuration: `PhysicsHolds`, `avian_backend` number and shape checks, the eight-substep contract, `MovableBody` (the marker of every dynamic or kinematic body: a system that runs in each step filters by it, so that it does not visit the static ones), `body_mass`, joint reactions, contact facts, `contact_reduction` for contacts with meshes and terrain, force admission, raycast observations, the rocker differential, the finite-world escape guard, and `SimSnapshot`, the completed-tick state that presentation reads. A DEM or collider still loading suspends integration. |
| **`lunco-cosim-core`** | Backend-neutral co-simulation contracts: `SimComponent`, `SimStatus`, `SimConnection`, bindings, control holds, force and torque actuators, `SetPorts`/`ReleasePort`/`ReleaseControl`, and the `CosimSet` schedule anchors. |
| **`lunco-cosim`** | The orchestrator: binds and propagates connections each fixed step, owns the Avian port backends (bodies, joints, sensors), applies forces, and commits sequenced control actions with receipts. It never invents a safe actuator value. |
| **`lunco-fmi`** | FMI 3 Co-Simulation import: `LoadFmu`, worker-owned instances, Float64 ports, exact communication points. No Event Mode, early return or implicit iteration. |
| **`lunco-environment`** | Per-entity gravity, radiation, sight lines and occlusion, and the air of a body (`air`). `EnvironmentPlugin` serves the simulation; `EnvironmentLightingPlugin` drives the scene light and earthshine and is also used by a presentation World. |
| **`lunco-celestial`** | Headless astronomy: body catalog and NAIF ids, `FrameTree`, body rotation, geodesy, Kepler propagation, `EphemerisResource`. No scene. |
| **`lunco-celestial-data`** | Dependency-free celestial constants shared with offline asset tools. |
| **`lunco-celestial-ephemeris`** | Analytic Earth and Moon positions (VSOP2013, ELP/MPP02) through `EphemerisPlugin`. |
| **`lunco-celestial-spatial-core`** | Light ECS contracts for celestial consumers: frame lookup, surface poses, body and orbit declarations, local gravity, `LinkNode`/`LinkState`. No runtime. |
| **`lunco-celestial-spatial`** | The celestial runtime. `CelestialScenePlugin` places bodies, Sun, imagery and globe from `CelestialTime`; `CelestialPlugin` adds site physics, gravity, globe collision, links and queries. |
| **`lunco-terrain-core`** | Pure terrain math: quadtree CDLOD selection, tile grids, `HeightSource`, `HeightEnclosure`. |
| **`lunco-terrain-globe`** | Whole-body cube-sphere tiles, collars and their mesh adapter. Installs no systems; `lunco-celestial-spatial` drives it. |
| **`lunco-terrain-surface`** | Local DEM ground: height queries, collider ring, per-camera visual LOD, layers, scatter, terrain shadows and solar occlusion, `SetTerrainImagery`, `LoadRasterLayer`, annotations, and `TerrainVisualSource` for a presentation World. |
| **`lunco-terrain-bake`** | Pure DEM bake (decode, crop, craters, `HeightGrid`), shared by the native task and the `dem_worker` Web Worker. |
| **`lunco-geotiff`** | GeoTIFF georeferencing: read and write tags, `CropLattice`, `GeoRaster` sampling, windows, `composite`. A raster states its own extent; no sidecar restates it. See [DEM georeferencing](architecture/57-dem-georeferencing.md). |
| **`lunco-texture`** | Mip chains, and BC7 compression in KTX2 files, without a renderer. See [block-compressed textures](architecture/asset-processing.md#block-compressed-textures). |
| **`lunco-obstacle-field`** | Deterministic crater and rock fields from an `ObstacleFieldSpec` and a seed. |
| **`lunco-experiments`** | Batch runs as artifacts: `ExperimentRegistry`, `RunBounds`, `RunStatus`, `RunResultLimits`, versioned results, and the `ExperimentRunner` trait that a backend implements. |
| **`lunco-experiments-ui`** | View state of experiment plots: selections, active plot, sample cache. No egui. |

---

## 3. Vessel Control & Hardware

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-mobility`** | Surface vehicles: raycast and jointed wheels under one tire law, suspension, drive mixing, rocker-bogie coupling, sensor events, and `WheelSupportContacts`. A vehicle is a USD file, not a Rust struct. |
| **`lunco-control-core`** | Control contracts: `UserIntent`, `ControlLink`, `AcquireControl`, `ReleaseControlSource`, intent-to-port bindings, the egui input gate, and `SimulationInputOrderAllocator`. |
| **`lunco-input-core`** | The keymap: `InputBindingsSettings`, `ActiveInputBindings`, scene and Twin overrides, labels, chord conflicts, and the Leafwing `InputMap`. Every consumer reads the active snapshot. |
| **`lunco-input-ui`** | The input overlay for recordings. |
| **`lunco-controller`** | Turns intents into `SetPorts` writes for a vessel, applies authority, and injects input. |
| **`lunco-hardware`** | Physical sensors as ports, and external watches: `WatchModbus`, `WatchSerialLines`, `WatchJson`. See its README for hosts and serial rules. |
| **`lunco-embodiment-core`** | `Embodiment`, `LocalEmbodiment`, `RemoteEmbodiment` and the `TheLocalEmbodiment` lookup. |
| **`lunco-avatar`** | The local avatar: possession, control transactions, scene interaction. Runs headless. |
| **`lunco-avatar-input`** | Look, zoom, pause and cancel intents for the avatar camera, with scroll-unit normalization. |
| **`lunco-avatar-policy`** | Twin-scoped avatar soil-collision setting and the collision shape. |
| **`lunco-avatar-camera-core`** | Orbit-return and orbit-history state for avatar cameras. |
| **`lunco-avatar-camera`** | Avatar cameras: subject binding, spring arm, orbit placement, focus and return, collision-aware movement, surface/orbit handoff. |
| **`lunco-avatar-ui`** | The Camera & Control panel, name tags and avatar settings. |
| **`lunco-camera-core`** | Camera-rig contracts and pose math, `FocusTarget`, `FollowTarget`, `ReturnFromOrbit`, `SetCameraInput`, `PendingFocus`, and the `camera.default_presentation` and `camera.scene_avatar` hooks. |
| **`lunco-camera-runtime`** | One active camera mode, one easing writer, free-flight and surface pose writers, `CameraInputSettings`. |
| **`lunco-camera-celestial`** | Resolves `SurfaceCameraFrame` and clip planes from live BigSpace and body poses. |
| **`lunco-notifications-core`** | `ShowNotification`, the toast queue, and the exposure that `assets/ui/notifications.html` shows. |

---

## 4. USD Integration Layer

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-usd-data`** | Authored USD metadata, unit and up-axis conversion, value readers. No document lifecycle. |
| **`lunco-usd-authoring`** | Operations on one authored layer, USDA conversion, and the schema registry generated from `schema/schema.usda`. |
| **`lunco-usd-compose`** | Composition over assets: sublayers, references, payloads, variants, `StageRecipe`, `open_recipe`, content closures. |
| **`lunco-usd-document`** | `UsdDocument`: authored layers, edit history, compound edits, pose commits against the composed transform. |
| **`lunco-usd-core`** | Typed operations and their lowering: `ApplyUsdOp`, `ApplyUsdOps`, `ApplyUsdTransientOps`, assembly plans, edit sessions. No Bevy runtime. |
| **`lunco-usd-commands`** | USD document commands: open, new, save, undo, `WriteUsdLayer`, `ExportScene`, `RestoreUsdDocument`. New dependencies are fetched before the atomic commit; `ReplaceSource` can recover a source that does not compose. |
| **`lunco-usd-queries`** | `InspectUsdDocument`, `InspectUsdEditSession`, `ResolveUsdTarget`, `SyncUsdDocument`, and NURBS collision planning. |
| **`lunco-usd-geometry`** | Curve and NURBS evaluation, trimmed tessellation, curve sweeps. No stage reader. |
| **`lunco-usd-bevy-stage`** | Composed-stage reading: `UsdRead`, `StageView`, `UsdStageAsset`, canonical stages, projection plans, materials, transforms, units. No systems. |
| **`lunco-usd-bevy-core`** | Runtime projection mechanisms: authored animation, live edits, mounts, point instancers, executable programs. |
| **`lunco-usd-bevy-scene`** | The ECS contract between projections: `UsdPrimPath`, `UsdPrimIndex` (which entities project each prim path), `UsdSceneProjected`, change batches, `RuntimeVisibilityOverride`, `FailedSceneLoad`, primitive and mesh readers, `collision` envelopes. |
| **`lunco-usd-bevy-twin`** | Which document backs which `twin://` stage: `DocBackedTwinScenes`, source leases, `TwinProjectionWake`. |
| **`lunco-usd-bevy-runtime-core`** | Scene admission, loading and live projection: `ResetSceneRuntime`, `RestartScene`, `OpenTwinScene` start values, `UsdStageReplayPlugin` for a World without the document. |
| **`lunco-usd-bevy-runtime-persistence`** | Opt-in save and restore of a Twin's runtime layer. |
| **`lunco-usd-bevy-authored-runtime`** | Attaches authored control surfaces and `LunCoProgramAPI` children. Does nothing in a World without its plugin, such as the window World. |
| **`lunco-usd-bevy-scene-ports`** | Lights and transforms as input ports, and their drawing in a presentation World (`ScenePropertyPresentationPlugin`). |
| **`lunco-usd-bevy-runtime`** | The plugin bundle of a full application. Features `simulation` (default) and `cosim`. |
| **`lunco-usd-bevy`** | Projects hierarchy, transforms and material intent (`UsdProjectionPlugin`); `UsdVisualPlugin` adds meshes. |
| **`lunco-usd-bevy-mesh`** | Meshes for USD primitives, `UsdGeomMesh`, curves and NURBS patches. Meshes without vertices are reported once by prim path and kept from the renderer. |
| **`lunco-usd-bevy-lathe`** | Parametric NURBS/lathe surfaces that keep their definition and rebuild their mesh when it changes. |
| **`lunco-usd-bevy-animation`** | Plays `timeSamples` for transform, visibility and material (`UsdAnimationPlugin`). |
| **`lunco-usd-bevy-skel`** | Plays `UsdSkel`: skeletons, skinned meshes and blend shapes (`UsdSkelPlugin`). |
| **`lunco-usd-bevy-light`** | UsdLux lights, dome lights, and the computed sky of a body with air (`site_sky`). |
| **`lunco-usd-bevy-camera`** | `UsdGeomCamera` projection, mounted, aimed and cinematic cameras, camera tracks, and the single viewport-camera reconciler. |
| **`lunco-usd-bevy-diagnostics`** | Visible placeholders for glTF assets that failed to load. |
| **`lunco-usd-avian-core`** | The Avian/BigSpace frame bridge: f64 pose sync, collider propagation, backend admission. |
| **`lunco-usd-avian-contracts`** | Shared physics carriers: `PendingUsdJoint`, drives, admission markers, `InitialPhysicsVelocity`. |
| **`lunco-usd-avian-reader`** | Readers for colliders, joints, drives and the scene step rate, shared by projection and lint. |
| **`lunco-usd-avian-joints`** | Joint construction, seating, activation and detach. |
| **`lunco-usd-avian-filters`** | `PhysicsFilteredPairsAPI`, `PhysicsCollisionGroup`, and the one Avian contact hook. |
| **`lunco-usd-avian`** | `UsdAvianPlugin`: `UsdPhysics` bodies, colliders, joints and materials to Avian. |
| **`lunco-usd-avian-lint`** | Physics facts for the Rhai lint policy. |
| **`lunco-usd-actuation`** | Reads authored force and torque actuators into co-simulation components. |
| **`lunco-usd-sim-core`** | Shared vocabulary of the simulation projectors: `UsdSimSet`, `UsdSimProcessed`, `PendingEntityWork`, `PendingDifferential`, `GroundColliderPending`. |
| **`lunco-usd-sim-authoring`** | Readers for PhysX wheel and gear-drive attributes, shared with validation. |
| **`lunco-usd-sim`** | `UsdSimPlugin`: PhysX vehicle schemas to LunCo mobility. `AuthoredSunPlugin` publishes the Sun of a scene without a celestial source. |
| **`lunco-usd-sim-cosim`** | `UsdSimCosimPlugin`: authored programs, connections, readiness, `LunCoDatasetAPI`, and [coupled initial admission](architecture/20-domain-modelica.md#coupled-initial-admission). |
| **`lunco-usd-sim-cosim-api`** | Port, status, program-model, causal-trace, binding, camera-audit and broken-connection queries. |
| **`lunco-usd-sim-domain`** | Component networks in USD to generated Modelica (`network`, `synthesis`), chosen by Rhai synthesizers. |
| **`lunco-usd-sim-domain-api`** | Queries for the generated Modelica source. |
| **`lunco-usd-sim-celestial`** | Anchors, orbits, link nodes, occluders. `SceneTimeSelectionPlugin` runs `scene.time.select` in the simulation World only. |
| **`lunco-usd-sim-shader`** | `UsdShade` WESL materials to `ShaderLook`, live shader ports, and `LiveLook`. |
| **`lunco-usd-sim-telemetry`** | Records moving bodies and wheels. A static body publishes nothing; declare its values with `LunCoTelemetryAPI`. |
| **`lunco-usd-terrain`** | Terrain prims to `DemTerrainRequest` and `TerrainLayerStack`; hand edits go back as journaled ops on the runtime layer. |
| **`lunco-scene-command-contracts`** | Payloads of the scene commands, without handlers. |
| **`lunco-scene-commands`** | Scene mutation: spawn, move, delete, body drags, `SetSceneParticipation`, `SetSceneView`, object groups. Installs `SpawnCommandPlugin`. |
| **`lunco-scene-camera`** | `FocusEntityById`, `FocusEntityByPath`, `SetCameraLookAt` in the scene frame. |
| **`lunco-scene-selection`** | `SelectedEntities`, the `selection.changed` event, `InspectSelection`. |
| **`lunco-scene-catalog`** | What can be spawned: `SpawnCatalog`, asset metadata, shader listings, the runtime USD constructor. |
| **`lunco-scene-queries`** | `QueryEntity`, `QueryPhysicsState`, `QueryArticulation`, `QueryUsdPrim`, `QueryUsdPrims`. |
| **`lunco-scene-authoring`** | `SetObjectProperty`, shader source edits, and which document owns an entity. |
| **`lunco-scene-validation`** | `ValidateAsset`, `ValidateTwin`, `ValidateSysml`, `AnalyzeSysml`, `RunLint`, `--validate`, and `luncosim test --list`. |
| **`lunco-materials`** | `ShaderLook`, the parameter schema read from each WESL `Material` struct, textures and live shader inputs. No parameter is hardcoded in Rust. See [shader layers](architecture/shader-layers-and-params.md). |
| **`lunco-usd-viewport-core`** | USD preview sessions, views, camera math, drag policy and commands. No renderer. |
| **`lunco-usd-viewport-runtime`** | Preview images, cameras, lights, measurements. |
| **`lunco-usd-viewport-ui`** | The preview panels, `InspectUsdViewport`, `InspectUsdInspectionPresets`. |
| **`lunco-usd-ui`** | The USD browser views, Save As, the Export Scene dialog. |
| **`lunco-usd-prim-tree-ui`** | The composed prim tree panel. |

---

## 5. Networking & API

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-sign-in`** | Sign-in with a Solana wallet: the page for the wallet, the host's check, and an optional reading of its coins. Native networking builds. |
| **`lunco-networking-core`** | Client netcode: interpolation, ownership prediction, reconciliation, host pace. No transport. |
| **`lunco-networking-scenario`** | Scenario manifest and asset wire messages, with CIDs. |
| **`lunco-networking-sync`** | Replicated state, journal convergence, scenario asset transfer, sync policy. No transport. |
| **`lunco-networking`** | The lightyear/WebTransport adapter: connection setup, handshakes, channels, TLS. Poses travel as f64 in a named frame, never as a `CellCoord`. No UI. |
| **`lunco-api-core`** | `ApiValue` and the request, response and schema types. |
| **`lunco-api`** | Command and query execution, discovery, entity ids, `EnginePerformance`, `ScheduleInventory`, and `route`, which connects the simulation World and the window World. |
| **`lunco-api-contracts`** | The JSON envelope and `DEFAULT_API_PORT`. |
| **`lunco-api-codec`** | `ApiValue` to and from JSON. |
| **`lunco-api-transport`** | The HTTP listener, the asset endpoint, and the browser bridge. |
| **`lunco-api-client`** | A small native HTTP client for the command API. |
| **`lunco-telemetry-core`** | Telemetry events and the typed bus. |
| **`lunco-telemetry`** | Channel sampling, history, the catalog, recordings, and the optional `blackbox.jsonl` recorder. |
| **`lunco-signal`** | `SignalRegistry`, `SignalRef`, `ScalarHistory`: the one sample store. Render-free; `lunco-viz` re-exports it. |

---

## 6. Workbench & UI Tools

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-ui`** | The general HTML UI: manifests, surfaces, styling, input regions, dialogs and the system layer, `<chart>`, `<table>`, `<diagram>`, `<code>`, `tab_page`, `property_panel`, `SetRuntimeUiValues`, and UI test commands. See [runtime UI](architecture/runtime-authored-ui.md). |
| **`lunco-scripting-ui`** | Runs the `on_action` hook of the `runtime_ui` tool for HTML actions, and typed commands that a control names. |
| **`lunco-workbench-core`** | Panel, perspective, menu, tab and snapshot contracts. No renderer or dock. |
| **`lunco-workbench-layout`** | `egui_dock` state: perspectives, snapshots, panel placement. |
| **`lunco-workbench`** | The shell: rendering, title bar, status bar, viewport integration, Rhai perspective composition, `InspectWorkbench`. |
| **`lunco-workbench-state`** | Per-Twin session state in `<twin>/.lunco/workspace.json`. |
| **`lunco-workbench-browser`** | The Twin panel and its Files and LunCo Library views; domains add views through `BrowserSections`. |
| **`lunco-workbench-datasets-ui`** | The downloadable-resources view of a Twin. |
| **`lunco-workbench-file-dialog`** | Native and browser file pickers and browser downloads. The request keeps its source and caller; names are display only. |
| **`lunco-workbench-file-ops`** | Picker commands, Save All, Save As Twin, rename, `ExportText`. Bytes go through `lunco-storage`. |
| **`lunco-workbench-text-editor`** | The generic source editor tab (`assets/ui/source_editor.html`). |
| **`lunco-workbench-window`** | OS window commands, geometry persistence, placement. |
| **`lunco-workbench-widgets`** | Shared egui widgets: icons, text editors, tree rows, `empty_state`. |
| **`lunco-workbench-help-ui`** | Perspective help and `OpenPerspectiveHelp` (F1). |
| **`lunco-workbench-guided-ui`** | Guided HUD cards, spotlights and coach marks driven by Rhai. |
| **`lunco-workbench-perf-ui`** | The performance HUD setting and `PerfStats`. |
| **`lunco-viz-core`** | `VizId` and chart axis math. |
| **`lunco-viz`** | Plots, plot sheets, telemetry HUDs, and the Signals tree. |
| **`lunco-canvas`** | The editable diagram model: scene, viewport, selection, gestures, wire routing. Draws nothing. |
| **`lunco-capture`** | Screenshots, deterministic recording to PNG or video, several cameras in one take, signal CSV, live camera views. |
| **`lunco-luncosim-edit-core`** | Spawn and terrain tools, scene picking. No egui. |
| **`lunco-luncosim-edit-ui`** | The Spawn, Tools, Cinematic, Entities, Ports and Connections panels, selection, context menus, USD curve views. |
| **`lunco-luncosim-edit-gizmo-ui`** | The transform gizmo. Drags become body-drag commands or USD ops; `scene.gizmo.commit` decides whether a move is kept. |
| **`lunco-luncosim-edit-inspector-core`** | The Inspector's readouts and change gate. |
| **`lunco-luncosim-edit-inspector-ui`** | The Inspector and Environment panels and authored USD editing. |
| **`lunco-render`** | Appearance as data: `PbrLook`, `SceneCamera`, `WorldLabel`, `PartMerge`, `ProceduralSkybox`, `RenderingQualitySettings`, texture updates. Names `Mesh3d`, never `MeshMaterial3d`. |
| **`lunco-render-bevy`** | Binds looks to Bevy materials and cameras: `ShaderMaterial`, `ground_pass` (ground shaded once per pixel), `shader_compile`, `pipeline_store`, `part_merge`, `traced_functions`, terrain shadows, volumes, shadow and light culling. |
| **`lunco-render-api`** | `RenderInventory` and `ReadSky`. |
| **`lunco-render-recovery`** | Handles GPU errors: lowers shadow resolution after an allocation failure, stops presentation when errors persist. |
| **`lunco-web`** | The browser loading and error screen, `WebReadyPlugin`, adaptive picture resolution, `mountRhaiTool`. |

---

## 7. Scripting & Modeling

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-modelica-ast`** | Modelica parsing, interfaces, annotations, lint facts, and class-path helpers (`modelica_path_parts` and siblings). Use these, not Rumoca's dot split, which cuts `'Part.Name'` apart. |
| **`lunco-modelica-index`** | Class index, diagram metadata, package-browser values, documentation extraction. |
| **`lunco-modelica-document`** | `ModelicaDocument`: source, parse cache, typed edits. No Bevy. |
| **`lunco-modelica-runtime`** | `ModelicaModel`, `ModelicaVariables`, the worker protocol, source leases, `SetModelicaParameter`. No compiler. |
| **`lunco-modelica-library`** | Installed source libraries: root setting, parsed bundles, browser fetch, the worker bridge. |
| **`lunco-modelica-source-roots`** | Twin and workspace source roots, loaded on demand (`LoadSourceRoot`). |
| **`lunco-modelica-compiler`** | `ModelicaCompiler`: the Rumoca session, source admission, reachable-DAE compile, diagnostics. No Bevy. |
| **`lunco-modelica-solver`** | Solver registration, options and live sessions; `shader_function` makes a WESL module of a Modelica model. |
| **`lunco-modelica-worker`** | The worker engine: compile actor, live sessions, DAE cache, `ModelicaWorkerLimits`, and the Bevy co-simulation bridge. |
| **`lunco-modelica-execution`** | Assembles workers for native and web. Binaries `lunica_worker`, `modelica_run`, `modelica_tester`. |
| **`lunco-modelica-runner`** | `ModelicaRunner`: the `ExperimentRunner` for Modelica. |
| **`lunco-modelica-telemetry`** | Publishes solver variables, with units, to the signal registry. |
| **`lunco-modelica-core`** | Document lifecycle, engine resources, diagram snapshots, `ModelicaLintPlugin`, and `CloseDocument` in every host. No compiler, no UI. |
| **`lunco-modelica-api`** | Queries and commands for documents, compile, runs, `CreateNewScratchModel`, `LoadModelicaDocument`. |
| **`lunco-modelica-assets`** | Library packaging and indexing. Binaries `build_modelica_library_assets`, `modelica_library_indexer`. |
| **`lunco-modelica-ui-core`** | `OpenClass`, `FocusDocumentByName` and plot ids. |
| **`lunco-modelica-icon-ui`** | Modelica `Icon` and `Diagram` graphics as pictures for HTML diagrams. |
| **`lunco-modelica-ui`** | The Modelica workbench and the `lunica` binary. |
| **`lunco-sysml-ast`** | Parses and resolves SysML v2; requirements, links, constraint expressions, diagnostics. |
| **`lunco-sysml-ir`** | Typed constraint IR and evaluator for the supported subset. |
| **`lunco-sysml-modelica`** | Lowers that IR to Modelica. Chooses no engineering bindings. |
| **`lunco-sysml-report`** | JSON shape of a SysML snapshot for external boundaries. |
| **`lunco-sysml`** | SysML documents, assets and Twin source sets in Bevy. |
| **`lunco-sysml-rhai`** | Read-only SysML snapshots and reports in Rhai. |
| **`lunco-sysml-ui`** | Requirements, evidence and model views in the workbench. |
| **`lunco-hooks`** | `HookRegistry`, `HookValue`, `HookInvocation`: typed decision points that policy fills. |
| **`lunco-hooks-rhai`** | Rhai functions as hooks; the shared value functions, including `pow` and the scalar math that gives the same bits on every computer. |
| **`lunco-hooks-plugin-api`** | The C ABI for native hook providers. |
| **`lunco-hooks-native`** | Loads native providers that a Twin approves. |
| **`lunco-lint`** | `run_lint`, `LintReport`, `Diagnostic`. Facts come from domains; rules are `assets/scripting/policy/lint_*.rhai`. See [lint substrate](architecture/lint-substrate.md). |
| **`lunco-behavior`** | The behaviour-tree kernel. See [task trees](architecture/rhai-task-tree.md). |
| **`lunco-tools`** | The `Tool` trait and the standard/core/application/Twin `ToolRegistry`. |
| **`lunco-tools-rhai`** | Binds tools into a Rhai engine as `name::fn(...)`. |
| **`lunco-tools-bevy`** | Runs a tool from a behaviour tree: `ExecutableTool`, `ClosureTool`, `register_closure_tool`. |
| **`lunco-scripting`** | The language-neutral script host: documents, scenario lifecycle, tasks, scheduling, hot reload, optional Python. No Rhai. |
| **`lunco-scripting-rhai-core`** | Rhai engine parts: module resolution, vector math, task-tree lowering, value conversion. |
| **`lunco-scripting-rhai-world`** | Rhai against the live World: the bridge, `RhaiScenarioRuntime`, policy activation (`ApplicationPolicyPlugin`), native providers. |
| **`lunco-scripting-rhai-runtime`** | The application side of Rhai: commands, tools, timelines, `.rhai` loading and imports. |
| **`lunco-scripting-rhai`** | Script catalog, diagnostics and dataset queries. |
| **`lunco-scripting-bridge-core`** | `cmd`, `get`, `query`, `emit` for any language; `ToolHookBinding` callback leases. |
| **`lunco-scripting-bridge-spatial`** | Pose, navigation, geolocation and entity reads for scripts. |
| **`lunco-scripting-bridge-time`** | Simulation clock reads for scripts. |
| **`lunco-scripting-bridge-usd`** | Prim-path and document lookups for scripts. Ambiguous paths reject. |

---

## 8. Applications

| Crate | Binary | Responsibility |
| :--- | :--- | :--- |
| **`lunco-luncosim`** | `luncosim`, `net_smoke` | The process shell. Dispatches the window, `--offscreen`, `--no-ui`, and the subcommands. |
| **`lunco-luncosim-server`** | `luncosim-server` | The headless launcher without the GUI stack. |
| **`lunco-luncosim-core`** | — | The Bevy substrate of every host: asset sources, task pools, logging, `launch_options`. No domain plugins. |
| **`lunco-luncosim-simulation`** | — | `LunCoSimSimulationPlugin`: physics, USD, terrain, celestial, Modelica, mobility and the rest, without a renderer. |
| **`lunco-luncosim-services`** | — | Startup Twin, API registration, networking, experiment artifacts, input-capture export. |
| **`lunco-luncosim-runtime`** | — | Rhai and policy integration, `SetRhaiPolicy`, `run_headless`, and `PresentationWorld`, the window's mirror of the simulation. |
| **`lunco-luncosim-exposures`** | — | `RuntimeExposuresPlugin` publishes simulation state to `EngineExposures`; `PresentationExposuresPlugin` publishes engine health and camera status. |
| **`lunco-luncosim-presentation`** | — | Status, terrain shadows, lights, camera and capture wiring of the windowed application. |
| **`lunco-luncosim-ui`** | — | The GUI application: window, menus, editor composition, offscreen recording, desktop integration, Windows console. |
| **`lunco-scene-runner`** | — | `luncosim test`: runs authored scenes at a fixed step and returns their verdict. |
| **`lunco-rhai-repl`** | — | `luncosim rhai`: sends code to a running simulator. |
| **`lunco-rhai-run`** | — | `luncosim run`: evaluates one Rhai tool without an app, with files below its Twin's folder and native USD meshes and numbers. |
| **`lunco-updater`** | — | Velopack updates, behind the `updates` feature. |
| **`gen-command-docs`** | `gen-command-docs` | In `tools/`. Generates [commands-reference.md](commands-reference.md) from a runtime schema. |

`lunica` is built from `lunco-modelica-ui`, `lunco-assets` from its own crate,
and `dem_worker` from `lunco-terrain-bake`. Launch commands are in
[apps/README.md](apps/README.md).
