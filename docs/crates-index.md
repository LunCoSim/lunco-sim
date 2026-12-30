# LunCoSim Crates Index

This document provides a comprehensive index of all crates in the LunCoSim workspace, categorized by their functional domain and architectural responsibility. It serves as a navigation guide for both developers and AI agents.

---

## 1. Workspace & Core Foundation
Low-level primitives, document/journal systems, time, and cross-cutting concerns (storage, assets, theming, settings).

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-core`** | Stable ECS engine facts: identity/provenance, typed scene requests, runtime diagnostics/fault contracts, generic `ReflectReadOnly` ownership metadata, Bevy `RuntimeCycleSet` ordering labels, stamped `BuildIdentity`, state markers, and shared scene-resource registration, including public reset operations for dependency-owned resources. Owner-neutral context values live in `lunco-runtime-context`. |
| **`lunco-runtime-context`** | Owner-neutral scope, cycle, route, clock, phase, producer-stamp, and execution-context values shared by the ECS cycle labels and scripting hook ABI without depending on Bevy ECS. |
| **`lunco-geometry-core`** | Precision-preserving, renderer-independent geometry kernels: finite f64 AABB/OBB relations and convex profile extrusion. Shared by authored geometry tools without depending on ECS or USD mesh evaluators. |
| **`lunco-core-runtime`** | Bevy runtime owner for core contracts: fixed simulation ticks, shared clock-free `SimulationCompletions` admission, the `PresentationSettle` schedule that completes a view within one frame, the process-wide `work_signal` that wakes a frame waiting for background work, netcode schedule anchors, pacing/barriers and borrowed revisioned scenario-access inspection, bounded priority admission, scoped queued transport permits and isolated native Bevy execution for immutable async preparation, gate instrumentation, subsystem toggles, recoverable synchronization helpers, and the runtime plugins that install those mechanisms; `EngineHealthPlugin` publishes `EngineHealthSnapshot` from an App's own frame diagnostics, so each rendering App reports its own frames. |
| **`lunco-readiness`** | Readiness facts and their policy: the simulation registry (`ReadinessRegistry`, the `readiness.action` hook deciding proceed / hold one entity / hold the world) and presentation readiness (`presentation::PresentationReadiness`, where owners report `ui_mount`, `first_frame` and `dataset` items and the `readiness.presentation` hook marks each required or optional). It enforces nothing: `lunco-physics` applies holds, and `GetReadiness` reports both sides. |
| **`lunco-exposure-core`** | Renderer-independent typed exposure registry (`EngineExposures`, `ExposureValue`, and refresh state) the `PortReadouts` requests that runtime UI port bindings place, `HeldProperties`, which keeps a producer's added properties in namespaces another producer projects, and `ChartFeeds`, the chart series requests of each consumer and the decimated signal history that runtime UI charts and guided HUD cards draw. Its `publication_due()` and `republish_when!` are the run conditions of every exposure publisher: the exposure rate for live values, or a change of a named resource. It has no application projection or UI policy; `lunco-luncosim-exposures` supplies the production projection. |
| **`lunco-command-contracts`** | Pure mutation, session, acknowledgement, rejection, and synchronization-channel contracts shared by document, transport, networking, and runtime adapters without ECS. `Ack.data` uses the shared typed `HookValue` ABI; API JSON is created only at the external adapter. |
| **`lunco-id`** | Platform-neutral 53-bit operation/entity ID generation shared by document and runtime identity boundaries. |
| **`lunco-viewport-core`** | Renderer-independent viewport contract: explicit active-camera binding, scene visibility and layout state, monotonic initial-scene preparation start, viewport scheduling boundary, and the shared camera-ray construction used by scene-click owners. |
| **`lunco-interaction-core`** | Renderer-independent cursor interaction contract: registered USD button policy, semantic pointer and tool-mode facts, editor tool gates, drag state, and the affected-entity marker consumed by scene, avatar, and camera runtimes. |
| **`lunco-port-core`** | Shared co-simulation port substrate: `Port`, slot-backed `PortMap<T>`/`ScalarPortMap`, incremental topology identity, endpoint/control-surface components, `PortRegistry` with typed owner-supplied initial algebraic expressions, shared immutable backend snapshots and copy-on-write registration, resolution, shared topology invalidation, metadata with borrowed static or owned dynamic source/authority text, collision reporting, and process-local resolved handles fenced by registry/World/entity/contract leases, plus alias-aware atomic input admission. It is independent of the general engine core. |
| **`lunco-spatial`** | BigSpace spatial substrate: f64 coordinate/frame helpers, the persistent `WorldRoot`/`WorldGrid` shell, atomic grid migration, hierarchy invariants, spatial markers, `ExactTranslation` (the f64 value of a placement), and the vehicle-neutral navigation law. It depends on `lunco-core` for the shared runtime-diagnostic resource, but core does not depend on spatial. |
| **`lunco-core-session`** | Always-on session and authority substrate: network role/status, `SessionRegistry`, generic `ClaimControl`/`ReleaseControlClaim` transitions, typed replication scope, exact client connection and admitted remote scene, `ControlAuthorityChanged`, RBAC policy, prediction markers/input watermarks, bounded fixed-tick `PendingSessionInputs` with stable producer classification and reserved runtime-spawn identities, ordered typed commit events, publication of admitted external readings, capture, and session-dependent identity admission. |
| **`workspace-hack`** | Generated by `cargo hakari` (`scripts/unify_features.sh`, settings in `.config/hakari.toml`): on Linux it requests the union of the outside-crate features the workspace uses, so a test or check of one crate reuses what the application build compiled. `shipping_cargo.sh` in this crate runs cargo with the list switched off (`--cfg lunco_shipping`); shipped binaries are built through it, and on x86-64 Linux it also has the linker keep one copy of identical functions (`--icf=all`). It holds no Rust code; every member depends on it except the opt-in feature owners and build-time crates that the settings file excludes. |
| **`lunco-command-macro`** | Procedural macros for the typed command system (`#[Command]` with a required `simulation`/`window` owner, `#[on_command]`, `register_commands!`; re-exported by `lunco-core`). |
| **`lunco-workspace`** | Headless editor session management and typed document/replication lifetime facts: the default and unknown kinds of `NewDocument`, open Twins, active documents, perspectives, recents and their persistence (`RecentsPersistencePlugin`, added only by the World that owns the workspace), Twin settings and the open-Twin checks of `[settings]` (`settings_check`) and `[requires]` (`requirements_check`, with the published `ComponentVersions`), reported through `twin_findings`, `CreateTwin` with optional starter copies from `assets/starters/` (`TwinStarters` lists them), `ExportTwin` zip packages and the export tasks other archives run on (`export`), project-local scene-loading and finite-world physics settings, their scope precedence, session scene overrides, Twin-entry command payloads, the `luncosim twin` command (`cli_twin`) with its edits of `twin.toml` (`dependency_edit`) and its downloads from Git repositories and zip archives (`dependency_fetch`), their addition, update and pinning (`dependency_update`), and the unsaved documents a session restores (`restored`). |
| **`lunco-workspace-api`** | API adapter for Workspace-owned queries (`ListOpenDocuments`, `ListRecentFiles`, `ListTwin`, `ReadActiveWorkspace`, `ReadTwinDependencies`, `ReadActiveTwinContract`, `GetSceneLoadingSettings`, `GetPhysicsEscapeGuardSettings`, `GetTelemetryChannelLimitSettings`) and deferred project-settings write responses. Installable by windowed, headless, or offscreen hosts without making Workspace depend on the API layer. |
| **`lunco-twin`** | The simulation unit on disk: folder structure, `twin.toml` manifest parsing, generic scalar `[settings]` and the registry of engine-read setting keys (`declare_twin_setting!`) with their check, `[requires]` component versions with their check, the `[documents]` role declarations (`DocumentRole`) shared with the engine library's `documents.toml`, the `[[dependencies]]` graph of used Twins (`TwinDependencies`), `twin.lock` and the cache layout of downloaded Twins (`downloads`), explicit Twin-approved native hook-provider entries, file indexing, and strict component-to-verification selection. |
| **`lunco-twin-journal`** | Canonical Twin-scoped op log: Lamport-ordered entries, DAG parents (for future merges), Streams + Composition, ChangeSets, Markers (named milestones), Branches, `UndoManager`. CRDT-shapable schema; in-memory backend today, yrs-swap-ready. |
| **`lunco-doc`** | Foundation for structured artifacts (Modelica, USD, SysML): process-wide live document handle allocation, the `DocumentHost` container and atomic `DocumentOp` pattern with built-in undo/redo; typed named diagram view documents store source bindings, scopes, and independent layouts without copying source topology. |
| **`lunco-doc-bevy`** | Bevy ECS integration for the Document System: lifecycle events (including document-scoped save failure), document-identity command payloads such as `rename::RenameOpenDocument`, `JournalResource` (Bevy wrapper around the canonical Twin journal), `BevyJournalSink` for remote-replay, `EditorIntent` keybindings, and prepared file opens that retain registry path identity and dirty-document policy. |
| **`lunco-storage`** | I/O abstraction layer (`Storage` trait, native filesystem, memory and browser backends), regular-file admission, bounded native reads and demand-driven OPFS streams, lexical direct-file listing, worker-prepared native destination identities, and the shared cache folder (`cache_dir`). The single write path; raw `std::fs` is disallowed outside the backend. |
| **`lunco-assets-path`** | Platform-neutral URI and relative-path algebra: scheme constants/parsing, authority-preserving canonicalization, separator normalization, traversal checks, and portable materialization tree validation. It has no Bevy, filesystem, storage, or application dependency. |
| **`lunco-assets-core`** | Lightweight asset identity and resolution: canonical `lunco://`/`twin://` sources, human-readable source-path presentation from mounted Twin metadata, engine packaged-asset/global-cache roots, manifest-selected Twin artifact routes with authored-root-only resolution for unlisted paths, identity-checked Twin read scopes, per-mount `twin://` file watchers behind the optional `file_watcher` feature, traversal-safe cache operations, worker-prepared native asset paths and OpenUSD search-path resolutions pinned to live Twin mounts, scheme registration classification for asynchronous document admission, storage-facing identity contracts, and the one contained recursive file inventory (`inventory_files`, `inventory_files_with`) that catalogs, source stores and Twin starter copies share. It excludes source catalogs, scripting, text loaders, discovery, network, and archive/runtime integration. |
| **`lunco-assets-runtime`** | Bevy asset-source and authored-text runtime: source registration, native runner/watcher lifetime, discovery/catalogs, typed scene inventory facts from admitted Twin inventories, canonical installed-source admission with language-neutral resident inventories and an explicit configured primary source-library identity, library/model/script/text loaders, each scope's declared JSON documents for their owners and asset policies, policy-requested dataset artifact reads, web fetch integration, and the asset-manifest tool. Its Modelica asset inventory provides the shared structured-package roots consumed by source admission and the native source store. It discovers assets; Rhai application policy chooses how scenes appear in menus. It consumes `lunco-assets-core` without making the identity layer depend on runtime services. |
| **`lunco-assets-datasets`** | Typed catalog projections, scoped dataset identity, shared-versus-Twin-local cache ownership, explicit logical Twin artifact routes, exact artifact installation probes, exact mounted-handle refresh after installation, process-output ownership validation, lifecycle state, runtime declarations a Twin script makes in its own cache (`declare_twin_dataset`), and typed request/process/cancel command contracts. It has no HTTP, archive, image, GeoTIFF, or native processing dependencies. |
| **`lunco-assets-catalog`** | Application bootstrap adapter for the shipped Rhai catalog policy: discovery, decoding, recipe lowering and typed route admission. Shared by desktop, browser mount preflight, CLI and scene validation. |
| **`lunco-assets-transport`** | Small native HTTP transport boundary: bounded HTTP methods, idle-read timeouts, caller-scheduled retries, and representation-safe (strong-validator) resumable streaming. It has no catalog, archive, raster, or Bevy dependency. `RangeReader` gives `Read + Seek` over HTTP byte ranges in cached blocks, for reading part of a remote file. |
| **`lunco-assets-download`** | Single-source native acquisition: cross-process source lock, durable verified prefix, SHA-256 verification, archive extraction, staging, and atomic installation. It does not discover catalogs or traverse recipes and has no Bevy or raster-processing dependency. An entry with a `window` installs only that latitude/longitude box of a remote cloud-optimized GeoTIFF. |
| **`lunco-assets-processing`** | Native offline image/DEM/map/albedo/normal-map/glTF/time-series processors, with shared staging/commit and an open `ProcessorRegistry` selected by `ProcessConfig.kind`. Heavy decode and raster math live here. |
| **`lunco-assets`** | Explicit Bevy provisioning and manifest-processing workers plus the asset-manager CLI. It composes the lightweight dataset contract with transport, download, processing, and renderer-independent operation status; ordinary asset readers should not depend on this package. Rhai selects and sequences authored provisioning and bake policy. |
| **`lunco-modelica-assets`** | Native Modelica asset packaging and indexing: bundles source-library files and pre-parsed Rumoca definitions for the web runtime, provides the shared editor-index tools, and runs the native source-library lifecycle (`NativeLibraryIndexerPlugin`, `RebuildModelicaLibraryIndex`) beside the engine; keeps Modelica build-only dependencies out of the generic asset manager. |
| The shared dataset read contract includes worker-prepared input availability
and source URLs; `lunco-assets` updates it with the existing operation progress
channel. `assets.startup.select` chooses desktop startup datasets and
`assets.provision` owns download/preparation wording and actions. The
workbench's `OpenWebUrl` command uses its existing egui browser output adapter
for validated HTTP(S) links. The production artifact pipeline gate exercises
these dataset facts and the authored consent view.

**`lunco-hash`** | Hashing substrate: Fast tier (FNV-1a) for change/cache keys and incremental CID tier (CIDv1 raw+sha2-256) for on-disk/on-wire content-addressing, independent of byte chunking. Draws a firewall between ephemeral process keys and cross-peer persisted content. |
| **`lunco-precompute`** | Content-addressed precompute disk cache (`bake_or_load`): runs expensive pure functions once, persists results keyed by content hash (via `lunco-hash` + `lunco-storage`), and loads them on subsequent runs/peers. `retention` holds the native entries within a size limit, least recently used first. |
| **`lunco-settings`** | Typed namespaced user settings in `<OS config dir>/lunco/settings.json`, plus explicit-path settings document reads and atomic field writes for scoped owners and the shared Twin → project → system inheritance (`scoped::resolve`, `SettingScope`); also owns the shared `DownloadSettings` retry/backoff policy and the `CacheSettings` disk limit. |
| **`lunco-theme`** | Centralized design tokens, read from CSS theme stylesheets, for consistent UI across all panels and domains; shared persisted diagram-control presentation preferences. |
| **`lunco-time`** | Unified mission-time spine (architecture doc 19): `MissionClock`/`TimeTransport`/causal `WorldTime`, `TransportAuthority` for a session client that follows its host's transport, `HostPacedRate` for one that keeps the pace its host achieves, typed simulation start/pause/unpause/stop facts, deadline-bounded fixed-cycle service with native render-wait continuation, one shared 128-cycle admission bound and retained pending duration, scene-owned achieved-rate diagnostics, shared `StepSimulation` manual admission, native update-source handoffs preserving elapsed time, interpolated `SimulationPresentationTime`, `CelestialClock` exact boundary evaluation and a `CelestialTime` frame snapshot of the same affine child with a 100,000× rate ceiling, explicitly bound `TimeDomain` preview transport, and the `scales` projection layer over `celestial-time`. |
| **`lunco-wasm-thread`** | Threads of a browser page (wasm-only): a Web Worker that runs a closure of the same module on the same memory, event-serving pauses, work handed back to the page, and the build tool that keeps the page from sleeping on a lock. |
| **`lunco-worker-transport`** | Generic Web Worker pool transport (wasm-only): spawn / lazy-grow, boot wire-id handshake, byte + Transferable-`ArrayBuffer` post, crash respawn. Payload-agnostic (the caller supplies decode/route callbacks); shared by the Modelica Fast-Run workers and the DEM bake worker so neither reimplements the plumbing. |
| **`lunco-status-core`** | Renderer-independent lifecycle, progress, and status infrastructure: `StatusBus`, scoped busy handles, tracked tasks, discrete diagnostics, and telemetry mirroring. Consumers such as the workbench status bar, busy widgets, and headless diagnostics read the same contract. |

---

## 2. Simulation Engine
The "Laws of Nature" — celestial mechanics, environmental state, terrain, obstacle fields, batch experiments, and co-simulation orchestration.

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-celestial`** | Headless celestial semantics: canonical body catalog/NAIF identities, ephemeris contracts, typed f64 frame transforms, geodesy, body rotation, and Kepler propagation. |
| **`lunco-celestial-data`** | Dependency-free authoritative celestial constants shared by semantic and asset-processing packages without making the general core depend on the celestial domain. |
| **`lunco-celestial-spatial-core`** | Lightweight Bevy/BigSpace contracts shared by celestial consumers: semantic frame lookup, canonical surface poses, surface axes, scene body declarations, model-owned orbit declarations, orbital-view state, cached local-gravity facts, and render-independent connectivity state. |
| **`lunco-celestial-spatial`** | Bevy/BigSpace projection of celestial semantics: scene hierarchy, gravity, surface placement, terrain/globe integration, tick-boundary physical body/Sun sampling and cadence-gated rendered projection on one body-fixed grid, links, cadence, and runtime celestial commands. |
| **`lunco-celestial-ephemeris`** | Analytic natural-body ephemeris provider for `lunco-celestial` (VSOP2013 + ELP/MPP02 via `celestial-ephemeris`); the heavy, non-Windows-MSVC half of the celestial split and the one place `celestial-time` is allowed. |
| **`lunco-environment`** | Parameters and light of a body's air (`air`) and per-entity position-dependent environment state (radiation, local gravity, sight lines and their occlusion by natural bodies), consuming the shared native simulation-pose boundary for gravity bodies and mounted probes. |
| **`lunco-terrain-core`** | Projection-agnostic terrain LOD spine: quadtree-CDLOD selection, tile-grid math, and the `HeightSource` trait. Pure (std + serde), shared by both the planar DEM streamer and the cube-sphere planetary tiler. |
| **`lunco-terrain-globe`** | Whole-body cube-sphere geometry (orbital/planetary scale): balanced multi-focus LOD, shared f64 contact/render tiles and DEM collars; the "globe" projection of the terrain family over the shared `lunco-terrain-core` LOD spine. |
| **`lunco-terrain-surface`** | Local DEM ground terrain (surface scale): authoritative height queries, certified physical solar occlusion with bounded reusable rectangle covers and a one-walk skyline search for the Sun's disc, sampled triangle collider rings with nonlinear CCD support, immutable active-frame coverage snapshots for bounded presentation work, and an opt-in visualization plugin for camera-driven visual LOD, overlays, and bounded persistent surface-annotation indexes and transactional segment patches. `TerrainScatterPlugin` scatters layer content with bodies or, in a presentation World, as visuals only (`TerrainScatterProducts`); `TerrainScatterSource` and `TerrainVisualSource` carry a simulated terrain to that World. |
| **`lunco-terrain-bake`** | Pure (bevy/avian-free) DEM bake pipeline shared verbatim by the native async task and the wasm Web Worker: GeoTIFF decode → crop/resample → crater stamp → `HeightGrid`. Owns the `dem_worker` companion binary + its main-thread client (over `lunco-worker-transport`), moving the ~40 MB decode + crater stamp off the page's main thread on web (coarse-then-full progressive). |
| **`lunco-geotiff`** | The **geo** half of a GeoTIFF: GeoKey/tie-point/pixel-scale read and write, shared by the writer (`lunco-assets-processing`) and the reader (`lunco-terrain-bake`). Reads spherical planetary sources and WGS84 geographic/UTM Earth sources; owns the `MOON_ME`/`MOON_PA`/`WGS84` body-frame tokens and the `CropLattice` sampler shared by the processor and runtime imagery. A raster states its own extent and projection; nothing restates it in a sidecar. See `docs/architecture/57-dem-georeferencing.md`. `copy_geographic_window` copies the part of a single-band GeoTIFF covering a latitude/longitude box, reading only the chunks it touches. `GeoRaster` holds one decoded band and samples it at latitude/longitude points (bilinear over data or nearest, no-data as no value, with its `GDAL_METADATA` items). `composite` merges ordered bands onto an exact WGS84 geographic grid with class masks, and `write_geographic_band` stores the result with its report. |
| **`lunco-physics`** | The physics **readiness, backend-admission, compute-profile, solver-configuration, acceleration-measurement, contact-fact, many-triangle contact-reduction, raw-query, Avian force-port, and joint-mechanics contract owner** — `avian_backend` is the single numeric/shape contract for Avian's f64-to-f32 points, AABBs, compound-child structure, and ordered force transactions with checked mass/inertia products and native accumulator sums; lifecycle bridges decide when to admit it, while Rhai chooses initialization policy. It owns shared articulated-object pausing so a policy can disable one invalid body set, keep its joints and colliders disabled through readiness release, and let independent physics admit. Avian 0.8 owns swept CCD, contact generation, XPBD joints, native motor integration and joint reactions. The application configures that native solver and owns shared engine admission, exact native joint-reaction retention across sleep, and the three-body rocker differential mechanism. Its `assembly::DynamicJointIslandMassPlugin` retains lifecycle invalidation for active island mass and stable initial mechanical membership, including disabled prepared joint definitions; co-simulation refreshes the shared cache only after mass or topology edits. Its `body_mass` owner configures the shared native `PhysicsGeometryPreparation` schedule for admission and fixed integration, derives automatic mass properties in f64 from cooked collider shapes through typed per-field ownership, validates complete native caches before publication, preserves explicit computed-property inputs, and excludes independent nested bodies. Native `NoAuto*` guards prevent unchecked intermediate reconstruction; f64 inverse-tensor readers serve engineering observations. It also owns shared contact aggregation, Avian impulse-to-load conversion, raw `raycast::RaycastObservation` sampling, `force_ports` admission classification, and reusable revolute-coordinate, typed effort/motion coupling, torque/axis, port-name, and holder-selection mechanics used by telemetry, co-simulation ports, mobility, and render/editor consumers. It decides whether the world is safe to integrate, installs the single cross-platform Avian eight-substep contract, publishes the observed `PhysicsComputeProfile`, and keeps Avian's collider-tree optimization on the owner schedule so async worker joins cannot stall a physics tick. A DEM still baking or a collider ring not yet paged in suspends integration without touching the user's transport clock, so a `Dynamic` body cannot free-fall through a collider that does not exist yet. Its `snapshot` module publishes the completed-tick `SimSnapshot` (f64 body, joint-reaction and raycast-wheel `PhysicsWheelAxle` rows keyed by `GlobalEntityId`) into `SimSnapshots` with measured cost; presentation reads body motion and wheel roll, steer and travel there. |
| **`lunco-obstacle-field`** | Procedural crater + rock field generation (with LOD) for rover testing. |
| **`lunco-experiments`** | Shared `ExperimentSettings` (Bevy), `RunResultLimits`, and complete-result validation; backend-agnostic experiment / batch-run registry: models a single Fast Run as a first-class artifact (params, bounds, trajectory) with `RunStatus` (`Pending`/`Queued`/`Running`/`Done`/`Failed`/`Cancelled`) and `RunBounds`; `ExperimentOrigins` admits immutable local/replicated attribution and archived history; versioned result artifacts carry immutable execution definitions and compiler-provided source CIDs through a bounded codec; the sim backend plugs in via the `ExperimentRunner` trait, parallel runs schedule across a worker pool. |
| **`lunco-experiments-ui`** | Render-independent experiment view state: per-plot variable/run selections, Twin-scoped plot-state preservation, active-plot selection, and the change-gated trajectory sample cache. It has no Modelica, document, egui, or workbench ownership. |
| **`lunco-cosim-core`** | Backend-neutral co-simulation contracts: `SimComponent`/`SimStatus`, immutable `DeclaredOutputPorts` inventories with retained structural keys, `SimConnection`, `ConnectionBinding`/`BoundConnection`, `BindingRevision`, diagnostics, layered controller/program port holds, the typed `LayeredInputWriter` contract implemented by `lunco-cosim`, f64 force/torque actuator metadata, realtime-safety marker, typed control commands (`SetPorts`, `ReleasePort`, `ReleaseControl`), shared connector constants, and the `schedule::{CosimSet, CosimApplySet}` fixed-step schedule anchors. |
| **`lunco-fmi`** | Native FMI 3 Co-Simulation archive admission and worker-owned instances, exposed through `LoadFmu` and the existing scalar Float64 `SimComponent` ports. Integer communication ticks inherit shared physics pause/rate controls; exact endpoint samples commit through `SimulationCompletions`. This fixed-tick importer declines Event Mode and early return so the master never hides an intermediate communication point. Scene leases retire instances and fence late results. This explicit Co-Simulation profile does not implement implicit master iteration. See its crate README for supported capabilities and production qualification. |
| **`lunco-cosim`** | Co-simulation orchestration for Modelica, FMU, GMAT, and Avian participants. Owns binding, port backends, joint/force application, fixed-tick controller-hold release, atomic sequenced control actions, committed-frame receipts and replay, exact endpoint-lease hold retirement, and fixed-step propagation. Avian named resolution and declarations use immutable table-derived candidates with live membership checks; metadata consumes the selected live slot under the same immutable World borrow. Endpoint lifecycle publication retains a native exclusive query and admits current membership before the same-frame binding transaction. It does not infer safe actuator values; Twin control policy writes explicit setpoints through `SetPorts`. Session authority release clears controller-owned holds while preserving authored program setpoints and physics state. Local embodiment movement keeps interaction-clock input eligibility during user pause. It consumes schedule anchors from `lunco-cosim-core`; backend-neutral participants do not depend on this Avian-backed package merely to order their systems. |

---

## 3. Vessel Control & Hardware
The "Brains and Brawn" — Flight Software (FSW), On-Board Computer (OBC), mobility physics, and robotics assembly.

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-mobility`** | Parameterized surface-vehicle physics: contact-plane raycast wheels (incl. leaning bikes), suspension, drive mixing, rocker-bogie differential, generic Avian sensor events plus current-occupancy queries, and the bounded per-tick `WheelSupportContacts` queue contract that presentation drains instead of reading contacts. |
| **`lunco-control-core`** | Generic semantic-control contracts: `ControlLink`, `AcquireControl`, `ReleaseControlSource`, the shared `UserIntent` vocabulary, authored intent-to-port bindings, input state, egui focus gate, interaction schedule boundary, bounded causal-edge trace, and scene-scoped per-tick `SimulationInputOrderAllocator`. Input producers and domain consumers depend on this focused package instead of placing control policy in `lunco-core`. |
| **`lunco-interaction-core`** | Small cross-runtime cursor-interaction contract: the primary mouse location shared by native and injected pointer events, registered USD button policy, semantic pointer and tool-mode facts, editor tool gates, drag state, and the affected-entity marker consumed by camera, possession, and follow runtimes. It contains no editor implementation. |
| **`lunco-input-core`** | Shared user input settings: the bundled keyboard/pointer map, persisted overrides, semantic labels, pointer-chord resolution, and Leafwing `InputMap` projection. It is the focused input contract used by controller, avatar, UI, and Rhai consumers. |
| **`lunco-input-ui`** | Optional egui presentation for the shared input state: the recording/observation input overlay and its typed visibility command. It does not translate input or own vessel control. |
| **`lunco-camera-core`** | Backend-neutral camera-rig contracts and reusable pose math: free-flight, orbit, spring-arm, surface, smoothing defaults, pose-transition state, adaptive clip-plane math, camera input accumulators, deterministic authored-camera display labels, and the `camera.default_presentation` and `camera.scene_avatar` policy-hook contracts. Device translation, rendering, and UI adapters consume these contracts. |
| **`lunco-camera-runtime`** | Generic interactive camera realization: camera-mode exclusivity, the one-writer interaction-easing rule, frame-handoff rebasing, free-flight/surface pose writers, persisted camera-input settings (including clearance-based orbital look response, configurable surface/orbit altitude, orbit-direction animation, and orbital-return transition duration), and the typed `SetCameraInput` command over the camera-core contracts. Rhai authors presentation policy through the generic command surface. |
| **`lunco-embodiment-core`** | Backend-neutral embodiment contracts: ECS role markers and the derived local-embodiment index. Camera, control, notification, spatial-handoff, input, and presentation adapters are supplied by focused packages. |
| **`lunco-notifications-core`** | Transient notifications: the `ShowNotification` command, its queue, and `NotificationSurfacePlugin`, which publishes the toasts for `assets/ui/notifications.html`. |
| **`lunco-avatar-camera-core`** | Avatar-specific camera transition contracts: BigSpace orbit-return state, transient orbit history, arrival/input markers, and camera-direction transition state. It depends on the generic camera contracts without making generic camera consumers carry avatar frame state. |
| **`lunco-avatar-input`** | Avatar-specific semantic input runtime: pointer look, unit-normalized wheel zoom, camera behavior updates, and pause/cancel intents. It consumes shared control and camera contracts without coupling input changes to possession/authority implementation. |
| **`lunco-avatar-policy`** | Twin-scoped avatar safety policy and physical collision-controller settings. It is shared directly by the runtime and UI, so the UI does not depend on the monolithic avatar implementation. |
| **`lunco-avatar-camera`** | Avatar-specific camera realization: typed subject-binding and release transactions, explicit inertial BigSpace orbital placement, focus/return transactions, interactive-camera initialization, bounded body resolution, vessel spring-arm follow, collision-aware local locomotion, and the surface/orbit lifecycle handoff. It consumes avatar camera contracts as a focused runtime package. |
| **`lunco-avatar`** | Headless-safe specialized local-avatar runtime: control authority, scene interaction, and avatar control transactions. A successful camera-bound possession emits a generic camera transaction; subject binding, follow policy, and presentation transitions are realized by `lunco-avatar-camera`. Semantic input projection lives in `lunco-avatar-input`; generic camera realization and easing ownership live in `lunco-camera-runtime`, and optional egui presentation in `lunco-avatar-ui`. Camera selection lives in `lunco-usd-bevy-camera`; the shared viewport contract lives in `lunco-viewport-core`. |
| **`lunco-avatar-ui`** | Optional egui presentation adapter for `lunco-camera-core`, `lunco-embodiment-core`, and `lunco-avatar-policy`: avatar status panel, camera/name-tag overlays, and the Avatar settings row. It does not depend on the avatar runtime implementation. |
| **`lunco-hardware`** | Generic physical sensors bridging `Port` values to `avian3d`, plus read-only external watches (`WatchModbus`, `WatchSerialLines`, `WatchJson` and their `Unwatch…` commands) admitted as session inputs and delivered to scripts as `modbus.snapshot`/`serial.lines`/`fetch.json` events. |
| **`lunco-controller`** | Specialized vessel-control adapter: translates semantic `UserIntent` actions into authored port writes, handles control authority and input injection, and yields a vessel to its owning session (spec 034). Shared keymap settings live in `lunco-input-core`. |

---

## 4. USD Integration Layer
Modular bridge between OpenUSD and Bevy, covering visuals, physics, simulation metadata, and materials.

The workspace pins `openusd`, `openusd-schemas`, and `openusd-build` 0.8.0
to the same maintained upstream Git revision in `Cargo.toml`.
Core composition and standard schemas come directly from the maintained Rust
crates. Project declarations are generated from the schema source by
`openusd-build`; asset provenance comes from native `ResolveInfo`.

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-usd-document`** | `UsdDocument` owns authored OpenUSD layers, edit history, ordered compound edits, and planning absolute pose commits against the composed transform stack. |
| **`lunco-usd-data`** | Reusable render-free authored USD data contracts: metadata, stage units/conventions, and composed-value readers. No document lifecycle, authoring registry, runtime, physics, rendering, or UI. |
| **`lunco-usd-authoring`** | OpenUSD authored-layer operations and schema registry: path-addressed authoring, USDA conversion, reference/list-op helpers, and registered schema metadata. No document lifecycle, runtime, physics, rendering, or UI. |
| **`lunco-usd-core`** | Headless typed USD operation, assembly, edit-session, and edit-policy substrate: `ApplyUsdOp`/`ApplyUsdOps`, disposable `ApplyUsdTransientOps`, and operation lowerings. No document implementation, runtime, physics, rendering, or UI. |
| **`lunco-usd-queries`** | UI-free public USD query providers for document inspection, edit-session state, explicit assembly-target resolution, document synchronization, and read-only NURBS collision planning. `AvianMeshCollisionApproximations` exposes the runtime adapter's cooked geometry and body-compatibility contract to authoring tools. `QueryUsdPrim.collision_geometry` reads the effective backend geometry for supported meshes and analytic primitives. Public query behavior is covered by authored USD/Rhai scene tests. |
| **`lunco-usd-commands`** | Headless USD document and authoring command boundary: document kind registration, registered-source `OpenUsdSourceDocument`, open/new/save/undo/redo, whole-layer `WriteUsdLayer`, `ExportScene` archives for other USD tools, document lifecycle, and typed USD authoring commands, including `RestoreUsdDocument`, which recreates a saved session document or shares the open document of the same file, refuses a restore whose owner is no longer current, and answers with `UsdDocumentRestored`. It owns no scene admission or visual projection. |
| **`lunco-usd-bevy-runtime-core`** | Headless-safe USD scene runtime: scene admission, Twin-backed stage loading, live document-to-stage projection, and generic projection-change boundaries consumed by domain adapters. `UsdStageReplayPlugin` is the shared drain from committed canonical-stage changes to projected entities; `StageEditLog`, `admit_stage_edit_layers`, `replay_stage_op` and `replace_stage` let a World without the document mirror the simulation stage's edits. `ResetSceneRuntime` reprojects the mounted stage after shared scene teardown; `RestartScene` prepares file-backed source asynchronously before source reload. `OpenTwinScene` start values (body pose and velocity, Modelica parameters) are checked and authored into the stage session layer by `start_values`. Revision-fenced native asset preparation retains live change batches and holds authoritative simulation through projection. Default Twin source decoding and separate native stage-input capture use `AsyncWorkAdmission` with source-revision and document-generation fences. Authored control/program behavior is composed from `lunco-usd-bevy-authored-runtime`; runtime overlay persistence is composed from `lunco-usd-bevy-runtime-persistence`. |
| **`lunco-usd-bevy-authored-runtime`** | Reusable Bevy adapter for authored USD control surfaces and generic `LunCoProgramAPI` behavior. It consumes the visual projection boundary and owns neither input policy nor scene admission. |
| **`lunco-usd-bevy-runtime-persistence`** | Twin-scoped persistence of the generated USD runtime overlay through the shared storage boundary. It owns the opt-in load/save observers and restore operation; it has no scene projection or UI policy. |
| **`lunco-usd-bevy-scene-ports`** | Reusable Bevy adapter for USD-connected scene-property sinks: light intensity/radius/color channels and transform components. It owns the `PortBackend` and lifecycle markers; the aggregate USD runtime installs it explicitly. |
| **`lunco-usd-bevy-runtime`** | Application-level composition of the USD runtime, visual, diagnostics, physics, simulation, and document-command plugins. The default `simulation` feature includes the standard vehicle/simulation projector; lean hosts can omit it, while the Modelica/Rhai co-simulation projection is opt-in through `cosim` (which implies `simulation`). |
| **`lunco-usd-geometry`** | Render-free USD geometry substrate: BasisCurves evaluation, Truck rational curve/surface evaluation, double-precision trim-loop assembly, trimmed-domain tessellation, and rotation-minimizing curve-sweep mesh data. Isolates heavy numeric geometry dependencies from stage and camera policy. |
| **`lunco-usd-bevy-stage`** | Renderer-independent composed-USD stage boundary: stage loading/composition, authored-layer reads, canonical stage ownership with retained native animation queries, instance identity, projection plans that prepare immutable native asset paths and requirements in one operation, standard material/purpose/variant readers, transforms, units, authoring helpers, and stage integration tests. It has no runtime projection systems. |
| **`lunco-usd-bevy-core`** | Small runtime projection-mechanism package: authored animation, live edits, mount coordination, point instancers, executable program runtime, and the shared stage-generation-keyed Modelica membership index consumed by authored-program projection and co-simulation wiring. It consumes `lunco-usd-bevy-stage`; stage readers and canonical APIs are not re-exported from this crate. |
| **`lunco-usd-bevy-scene`** | Render-free Bevy scene contract shared by visual and domain projections: `UsdPrimPath`, scene/revision lifecycle markers, projection ordering boundaries, generic projection-reset and coalesced stage-change path/generation messages, visual-split markers, preview/ancestry ownership, authored billboard and runtime text components, scoped runtime namespace visibility, canonical USD primitive/mesh geometry readers, and composed collision/placement envelopes. It depends on the core reader and has no visual adapter or renderer dependency. |
| **`lunco-usd-bevy-twin`** | Render-free Twin-backed USD document identity: document-to-`twin://` lookup, workspace/preview leases, separately owned document-private mounts, projection cursors, user-ownership events, the live-projection wake signal, native source-input publication leases with retained stage asset handles, and the start values each open scene was given. Stage decoding/composition belongs to `lunco-usd-bevy-stage`; ECS projection belongs to runtime core. It owns no rendering or UI. |
| **`lunco-usd-bevy-camera`** | Render-free USD camera adapter: standard `UsdGeomCamera` projection/look-at intent, camera roles/pose, mounted/aimed/cinematic camera pose, camera-track selection, the `camera.default_presentation` selection boundary, scene-owned transient avatar provisioning through `camera.scene_avatar`, and the single-authority viewport-camera reconciler. It contains no avatar behavior parser or raw input mapping and does not own geometry math or visual projection. |
| **`lunco-usd-bevy-lathe`** | Independent parametric NURBS/lathe projection: reflected surface definitions, profile evaluation, and change-detected Bevy mesh regeneration. |
| **`lunco-usd-bevy`** | Bevy USD adapter: `UsdProjectionPlugin` projects USD hierarchy, identities, transforms and material intent into Bevy entities/components in every host; the presentation-only `UsdVisualPlugin` adds meshes. Both build on `lunco-usd-bevy-stage` and the focused runtime projection mechanisms. Owns async projection orchestration while consuming mesh geometry from `lunco-usd-bevy-mesh` and installing the independent camera and light adapters. |
| **`lunco-usd-bevy-mesh`** | Render-free USD visual mesh projection for built-in primitives, native `UsdGeomMesh`, `BasisCurves`/`NurbsCurves`, and `NurbsPatch`, including shared analytic primitive preparation with weak mesh lifetime, path-scoped quality invalidation and transient curve-view ownership, and the check that keeps meshes without vertices from the renderer and names their prim. |
| **`lunco-usd-bevy-animation`** | Render-free animation adapter (`UsdAnimationPlugin`): binds projected USD prims to the shared time domains, plans authored `timeSamples` topology, and samples transform/visibility/material intent using canonical-stage retained native transform queries. It depends on the core reader and visual scene contract, not on mesh projection. |
| **`lunco-usd-bevy-light`** | UsdLux light and dome projection: authored light components, the computed sky of a body with air (`site_sky`), ambient-dome semantics, HDRI equirectangular-to-cubemap conversion, environment-camera binding, and light-owned live refresh from the generic scene info-change boundary. It is independent from the visual mesh projector. |
| **`lunco-usd-bevy-diagnostics`** | Optional visual USD asset-failure and placeholder diagnostics: glTF fallback hiding, load-time replacement stubs, and labeled failure geometry. Installed by `lunco-usd-bevy-runtime`; kept separate from the visual projector. |
| **`lunco-usd-avian-filters`** | Render-free USD/Avian collision-filter boundary: interprets standard `PhysicsFilteredPairsAPI` and `PhysicsCollisionGroup`, resolves body and exact source-collider endpoints through the shared contracts, owns transient joint-pair suppression, and installs the single Avian collision/contact hook. |
| **`lunco-usd-avian-contracts`** | Shared USD/Avian ECS carriers, normalized joint-drive contract, and generic physics-projection lifecycle seam used by physics projection, runtime live edits, readiness, queries, and co-simulation; contains no stage traversal or projection systems. |
| **`lunco-usd-avian-reader`** | Shared render-free composed OpenUSD physics readers for collider geometry, joint topology/limits/drives, typed physics attributes, and the scene step rate (`physxScene:timeStepsPerSecond`). Reused by the scene-time selection, the runtime Avian projector and authored-stage lint without owning Bevy systems or lifecycle. |
| **`lunco-usd-avian-joints`** | Reusable native Avian joint boundary: typed constructors, joint-pair filtering, disabled initial seating/definition preparation, solver-island activation, and graph-safe detach. It consumes shared contracts and is usable by authored USD and synthesized mechanisms. |
| **`lunco-usd-avian`** | USD physics projection (`UsdAvianPlugin`): maps `UsdPhysics` schemas (RigidBody, Colliders, all joint kinds + drive API) to normalized Avian joint plans and body/collider components. Native joint lifecycle is owned by `lunco-usd-avian-joints`; its USD physics-material reader is isolated from the main projection module. It consumes the independent collision-filter package and `lunco-usd-avian-reader`; lint fact production is in `lunco-usd-avian-lint`. |
| **`lunco-usd-actuation`** | Render-free composed USD force/torque actuator reader. It converts authored actuator geometry and limits into generic co-simulation components without depending on the Avian runtime projection. |
| **`lunco-usd-avian-lint`** | Render-free composed `UsdPhysics` fact producer for the authored Rhai lint policy. It reuses Avian's authoritative geometry/joint readers without making the runtime physics crate own lint orchestration. |
| **`lunco-usd-sim`** | Vehicle-specific simulation-schema bridge (`UsdSimPlugin`): intercepts specialized schemas such as PhysX Vehicles and maps them to LunCo mobility models. It registers the vehicle wheel owner with `lunco-usd-bevy-core` for in-place live edits. It publishes avatar role/spatial identity only; camera behavior is owned by the avatar runtime and authored Rhai. It no longer installs the heavy USD cosim translator. |
| **`lunco-usd-sim-authoring`** | Render-free composed readers for PhysX vehicle wheel-attachment and gear-drive authoring; gear drives reuse `lunco-usd-avian-reader` for standard drive units and validation, shared by vehicle projection and scene validation; it also publishes the corresponding typed USD lint facts. Runtime ECS resynchronization remains in `lunco-usd-sim`, registered through the generic live-edit owner in `lunco-usd-bevy-core`. |
| **`lunco-usd-sim-core`** | Small render-free protocol package for the shared USD simulation schedule, processed marker, coalesced `PendingEntityWork`, pending differential contract with explicit hinge paths and a typed physics order key, reflected physical-wheel display state, and ground-collider readiness state used by vehicle, cosim, editor, authored vessel inspection, and scene-runner packages. It contains no projection systems. |
| **`lunco-usd-sim-cosim`** | USD-authored program discovery, scene-owned early Modelica source reads, connection wiring, readiness, certified coupled Modelica initial admission, and participant projection (`UsdSimCosimPlugin`). Mixed rigid-body/program interfaces consume `lunco-cosim`'s native Avian port declarations. It loads georeferenced rasters as an asset (`RasterAsset`) for the programs that sample them. API query providers are isolated in `lunco-usd-sim-cosim-api`; generic scene admission and mounting belong to `lunco-usd-bevy-runtime-core`. |
| **`lunco-usd-sim-cosim-api`** | Optional API query providers for cosimulation ports, status, causal traces, binding diagnostics, camera audits, and broken-connection reports. Camera audits expose opt-in native shadow fingerprints through `lunco-hash` and bounded exact-pose pages. It depends on the runtime projection but keeps API/JSON serialization out of the default cosimulation crate's direct source and dependency set. |
| **`lunco-usd-sim-domain`** | Render-free USD domain projection: its public `network` module reads and validates component-network facts, `synthesis` owns Rhai-backed policies and generated-plan contracts, and the parent module owns Modelica member-class lifecycle, ECS projection, and lifecycle-queued generated-source document synchronization using `lunco-usd-sim-core::PendingEntityWork`. Generic USD actuator lowering lives in `lunco-usd-actuation`; its optional API query providers live in `lunco-usd-sim-domain-api`. |
| **`lunco-usd-sim-domain-api`** | Optional typed API query providers for generated Modelica source inspection, bounded metadata reads, and linked-document source/generation checks. Kept outside the render-free domain projector so its direct dependency set does not include the `lunco-api` query surface. |
| **`lunco-usd-sim-celestial`** | Independent render-free projector for USD-authored celestial anchors, orbits, link nodes, occluders, and reflected-light metadata. It owns the celestial projection marker and does not depend on vehicle or cosimulation projection. |
| **`lunco-usd-sim-shader`** | Independent render-free projector for `UsdShade` WESL material intent. It authors `ShaderLook` and consumes per-surface shader changes and scene projection resets. `ShaderPortsPlugin` is its co-simulation port backend for live shader values. `live_look::LiveLook` records the look an interactive edit gave an entity, so a presentation World can show it; a presentation World installs only `UsdShaderPlugin` and `ShaderLivePresentationPlugin`. `wires` owns which connections drive a parameter, and lists for validation those that drive nothing. |
| **`lunco-usd-sim-telemetry`** | Independent render-free Avian rigid-body and wheel telemetry recorder. It publishes through the shared signal/telemetry registries and is isolated from USD vehicle projection changes. Its per-source dense channel slots retain lease-checked recording bindings and metadata-publication revisions; the shared signal registry owns metadata and history. A compact reusable extraction buffer preserves the configured fixed-time cadence. |
| **`lunco-usd-terrain`** | Terrain bridge: projects authored terrain prims into `lunco-terrain-surface`'s `DemTerrainRequest` + composable `TerrainLayerStack` (craters / rocks / edits), and carries hand edits back as journaled, undoable USD ops on the document's **runtime** layer. Standard `UsdShade` owns terrain material intent. |
| **`lunco-scene-command-contracts`** | Typed scene-command payloads shared by editor producers and runtime handlers. It owns no observer behavior; UI packages depend on these contracts instead of the scene-handler implementation. |
| **`lunco-scene-commands`** | The render-free scene mutation handlers: runtime spawn, move, delete, live poses with explicit USD commit intent, generated native object groups, individually keyed native markers and overlap sensors, simulation-owned `BeginBodyDrag`/`UpdateBodyDrag`/`EndBodyDrag` body-drag transactions (kinematic hold, cancel rollback, commit through `TransformEntity`), atomic `SetSceneParticipation` handoffs across independently targeted poses, physics, radio occlusion and presentation, and owner-validated `SetSceneView` batches. It owns command observers, API reflection registration, and `SpawnCommandPlugin`; catalog resources live in `lunco-scene-catalog`, document-backed property and shader authoring live in `lunco-scene-authoring`, and camera commands live in `lunco-scene-camera`. |
| **`lunco-scene-camera`** | Render-free scene-camera adapters (`FocusEntityById` and `FocusEntityByPath`) plus the spatial observer for the generic `lunco-camera-core::SetCameraLookAt` and resolution of stable scene targets into `PendingFocus`. It does not choose an embodiment or perform camera-rig policy. |
| **`lunco-scene-selection`** | Render-free scene-lifetime selection state (`SelectedEntities`: ordered entities, stable paths, edit-gizmo flag), its one mutation (`apply` with a `SelectionIntent`), the `selection.changed` event, the `InspectSelection` query and the selection-to-telemetry-focus projection. The `SelectEntities` command in `lunco-scene-commands` changes it in every host; the editor projects its highlight and gizmo from it. It is independent from scene mutation commands so exposure and other headless consumers do not inherit the command layer's dependency closure. |
| **`lunco-scene-catalog`** | Production USD-backed catalog boundary: asynchronous asset enumeration, authored `doc`/`lunco:spawnable` metadata, parser/read status, shader/source listings, `SpawnCatalog`, and the generic runtime USD spawn constructor. Native catalog preflight receives the discovered source's admitted Twin root for composition dependencies. It retires closed-mount entries and scan generations at `TwinClosed`, and prunes retired document-private mounts before the next catalog scan. `ListSpawnCatalog` and `ListUsdAssetMetadata` publish the same authored `doc` text consumed by the catalog UI and Rhai scene tests. It also owns catalog-only rescan commands and is installed by `SpawnCommandPlugin`. |
| **`lunco-scene-queries`** | Production read-only scene boundary: `QueryEntity` for active-physics identity/pose, `QueryUsdPrim` for one composed USD prim, and `QueryUsdPrims` for deterministic multi-prim reads from one composed-stage snapshot, with an exact source-entity mount or explicit document selector. Native Sdf values serialize directly into the typed API ABI, preserving precision and empty arrays. Installed by `SpawnCommandPlugin`; shared by Rhai, HTTP, MCP, and headless hosts. |
| **`lunco-scene-authoring`** | Production USD authoring boundary: document ownership resolution, live `SetObjectProperty` edits and explicit commits with the document writer’s terminal result, standard USD property persistence, stage-scoped authorable-prim resolution from the shared composed reader, and journaled/live shader source commands. Installed by `SpawnCommandPlugin`; it has no dependency on scene mutation handlers. |
| **`lunco-scene-validation`** | Production asset, loaded-stage, scene-test discovery, and Twin pre-flight: `ValidateAsset`, `ValidateTwin`, source-focused `ValidateSysml`, selectable typed-fact `AnalyzeSysml`, `luncosim test --list`, live `RunLint`, USD/SysML lint-fact aggregation, and Twin namespace inspection. Scene-test discovery uses scoped Twin roots and the shared prepared USD asset reads. It selects the shaders that `--validate` compiles; the renderer supplies the compiler. It compiles the Rhai sources that a scene and its Twin name and compares their calls with the functions of the scripting engine; `lunco-scene-runner` supplies those functions. It also owns change-driven native solver-profile facts for `lint.physics`, shared with explicit `RunLint {domain: "physics"}` and the `physics` diagnostics scope; advisory errors reach Recent Events without changing physics admission. It owns bounded one-shot runtime file-query and Twin `RunLint` preparation, exact source/owner publication fences, and composition/parse/lint integration while `lunco-scene-commands` owns scene mutation. |
| **`lunco-materials`** | Shader appearance **intent**, render-free: `ShaderLook` (`.wesl` path + open `dyn_params` + texture layers), WESL-reflected param schema, typed `ShaderTexture`/`PreparedShaderImage` asset-worker preparation, CDLOD vertex attribute, and slot-backed live shader inputs through `lunco-port-core`. Names no material type. |

---

## 5. Networking & API
External communication, ECS replication, telemetry extraction, and distributed attributes.

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-networking-core`** | Transport-independent client netcode: snapshot interpolation, ownership prediction, reconciliation, correction smoothing, the pace of a host that cannot keep real time, and their session state with scene/connection teardown. Ordered authenticated input actions consume the shared co-simulation hold owner and acknowledge only committed actions. It has no WebTransport/lightyear dependency. |
| **`lunco-networking-scenario`** | Transport-neutral scenario manifest and asset wire contracts: CID identity/revision calculation and manifest/chunk/offer messages. It has no Bevy, transport, asset I/O, or sync-runtime dependency. |
| **`lunco-networking-sync`** | Transport-neutral Bevy synchronization runtime: replicated state, journal convergence, scenario asset transfer, typed bounded envelopes, mount/connection-owned admission and an isolated remote journal mirror, what each user sees and who follows it, sync policy execution, and the ECS resources that hold local/remote scenario manifests. Scenario wire contracts live in `lunco-networking-scenario`; this package has no WebTransport/lightyear dependency. |
| **`lunco-networking`** | Multiplayer replication and lightyear WebTransport adapter. It owns transport setup, peer/session handshakes, channel ferrying, and network-only adapters while consuming the transport-neutral `lunco-networking-sync` runtime. |
| **`lunco-api-contracts`** | Pure API wire envelopes and shared API endpoint constants. It has no ECS or language-runtime dependency, so native clients and transport adapters compile against the same contract without linking the runtime. |
| **`lunco-api-client`** | Generic native command-API client. It owns endpoint configuration and HTTP request/response handling; it knows no Rhai command or simulator implementation. |
| **`lunco-api-core`** | Lightweight typed API values and request/response/schema contracts. It depends on the language-neutral hook value ABI, not the ECS API runtime or transport wire format. |
| **`lunco-api`** | ECS API runtime: typed command/query execution, reflection-based discovery, entity identity, query registration, and response/telemetry infrastructure. `EnginePerformance` reads the core runtime's bounded frame history without a second recorder; `ScheduleInventory` reports each built schedule's barriers and contended writes. In-process callers exchange `ApiValue`; it has no JSON conversion. `route` connects a simulation World and a window World: `command_route` creates both ends over lock-free channels; `publish_window_served` publishes, from the built window App, the window-owned commands its handlers record in `lunco_core::HandledCommands` and its window-owned query providers; the simulation end routes those and rejects window-owned calls until they are published, the window end routes simulation-owned commands and every query it has no provider for, the owner admits them in `First`, and outcomes return under the caller's id. Routed query answers reach transports on their correlation and in-process callers through `request_query` and `QueryAnswers`. |
| **`lunco-api-codec`** | Converts typed API values to/from JSON at HTTP and networking wire boundaries. It has no ECS or scripting-runtime dependency. |
| **`lunco-api-transport`** | Application-bound API transports: native Axum HTTP listener, asset endpoint, and wasm browser bridge. It adapts the pure wire contract through `lunco-api-codec` to the typed ECS API runtime. |
| **`lunco-telemetry-core`** | Transport-neutral telemetry contracts, typed event/value bus, reflection registration, black-box logging, and projection of generic core and time lifecycle facts into telemetry. It does not own sampling or retained history. |
| **`lunco-telemetry`** | `TelemetryRetentionPlugin` installs shared persisted sampling settings and signal storage; the full sampler adds fixed-clock channels with per-channel rate, deadband and explicit `TimeDomain` binding. It owns the OpenMCT-shaped catalog, history and recording query surface, and the opt-in lossless JSONL black-box recorder (`blackbox.jsonl`, off by default). |
| **`lunco-signal`** | The signal DATA model — `SignalRegistry`, coalesced `SignalDescriptorsChanged` publication through `SignalRegistryPlugin`, `SignalRef`, lease-checked `ScalarRecordingBinding` directly appending to one authoritative slot store without repeat activation, `ScalarHistory` with lazily growing chunked sample storage and immutable history snapshots. Modelica and other backends publish through this one history owner. **Render-free by construction**: split out of `lunco-viz` (which links bevy_egui → bevy_render) so a headless run can retain history without a GPU stack. `lunco-viz` re-exports the signal registry. |

---

## 6. Workbench & UI Tools
The editor shell, visualization framework, generic 2D canvas, in-scene/luncosim editing tools, render look, and web boot.

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-workbench-core`** | Renderer-independent workbench contracts: `Panel`/`PanelCtx`, instance-tab identity and restoration contracts, tab/source-view commands, typed registered/native source drag addresses, scene display state, pending close state, application close guards, panel registration, data-declared dock panels (`AuthoredPanels`), runtime-owned perspective identities, the stable `VIEW_PERSPECTIVE_ID`, layout admission/plans, menu contributions, generic empty-viewport actions, the published `WorkbenchSnapshot`, and shell scheduling labels. It uses the Bevy ECS substrate and egui types but does not pull `bevy_render`, `bevy_egui`, `egui_dock`, storage, or window/render services. |
| **`lunco-viewport-core`** | Small renderer-independent measured viewport geometry contract. Owns the physical-pixel `PanelRect` value shared by scene, camera, editor, and shell adapters without coupling that value to egui or the Workbench implementation. |
| **`lunco-workbench-widgets`** | Shell-independent egui presentation primitives: semantic vector icons, standard text editors, the shared panel `empty_state` and start-surface `action_row`, and consistent hierarchy rows styled by `Theme.typography.tree`. Recursive and header-only branches share disclosure state; virtualized trees allocate only a fixed-height header. Lightweight panel crates use it without linking the concrete dock shell. |
| **`lunco-workbench-layout`** | Renderer-independent `egui_dock` layout state: perspective registration/activation, live and cached tab retirement, view-owned instance restoration, dock snapshots, panel placement, split sanitization, and scene-interaction synchronization. It consumes workbench contracts/state without the concrete Bevy/egui shell. |
| **`lunco-workbench-perf-ui`** | Reusable performance capability: persisted HUD settings, typed toggle command, Bevy frame and system-information diagnostics, and live `PerfStats`. It reads render, physics, Modelica and memory measurements from the shared engine-health exposure; the concrete shell only renders the values. |
| **`lunco-workbench`** | The concrete IDE-like shell: `bevy_egui` rendering, panel-host consumption, viewport integration, shell-owned command observers, and revision-fenced Rhai perspective composition with `InspectWorkbench`. It publishes the data and typed editing commands of the HTML Keybindings and Twin settings panels. Dock layout state and perspective materialization are supplied by `lunco-workbench-layout`; headless adapters use the core/layout contracts without linking this shell. |
| **`lunco-workbench-help-ui`** | Optional perspective help popup, control-reference registry, live control sections and the `OpenPerspectiveHelp` command (F1). Task descriptions and titles come from the perspective owner; the shell builds Help navigation from the current registry. It keeps egui rendering outside `lunco-workbench-core`. |
| **`lunco-workbench-guided-ui`** | Optional application-level adapter for scene-scoped guided presentation: Rhai-driven persistent HUD cards with charts and gauges of recorded signals, shown as HTML (`guided_hud` floating, `tutorial_guidance` docked; `ActOnGuidedHudCard`), widget spotlights, coach-mark tours, and recoverable guided-target surfaces. Its registered scene resource resets after shutdown and entity-removal callbacks; objectives visibility is an application preference. It consumes the workbench core's generic anchors and render-set contracts but does not make the base shell depend on guided/tutorial behavior. |
| **`lunco-workbench-file-dialog`** | Reusable native/wasm file-dialog capability: typed open/save/folder requests, backend resolution events, browser-picked text, and browser downloads. It owns dialog dependencies (`rfd`/wasm DOM) outside storage, document, and shell contracts. |
| **`lunco-workbench-file-ops`** | Reusable windowed file-workflow adapter: typed picker commands, picker-result routing, Twin/document save and rename coordination, and immutable ExportText snapshots with asynchronous destination/write completion. It reuses `lunco-storage`, `lunco-workbench-file-dialog`, `lunco-workspace`, and document contracts without making storage own UI policy. |
| **`lunco-workbench-text-editor`** | Reusable generic source editor: source-only text paths, asset/Twin/ephemeral source loading, async storage writes, tab lifecycle, and source-editor panel registration. It reuses the core source/tab contracts and the `<code>` element of `lunco-ui` without depending on the concrete docking shell. |
| **`lunco-workbench-state`** | Reusable per-Twin session state: persisted document snapshots, domain codec registry, dock snapshot schema, runtime-surface layout state, storage-backed load/save, and the layout-provider contract used by concrete shells. |
| **`lunco-workbench-window`** | Reusable OS-window capability: typed minimize/maximize/close commands, merged-titlebar construction, settings-backed geometry persistence, and explicit native placement. It depends on Bevy window APIs and `lunco-settings`, not the concrete Workbench shell. |
| **`lunco-workbench-browser`** | The Twin panel and quick navigation: `BrowserSections`, to which domains add their views, the Files and LunCo Library views, and rename/open actions. Its rows are drawn by `lunco-ui`'s tree panel; it depends on workbench core and document/workspace contracts, but not on the docking shell or the dataset processing stack. |
| **`lunco-workbench-datasets-ui`** | Optional browser presentation for Twin-declared downloadable resources. It projects `lunco-assets-datasets`' shared registry and emits its typed request/cancel events without making the generic browser depend on provisioning and processing. |
| **`lunco-capture`** | Render-bound screenshot and deterministic offline-recording capability: typed capture commands, GPU readback, frame pacing, a writer thread for PNG and video (x264 or the graphics card's encoder), takes of several cameras in one run, recording status, a CSV of named port values with one row per picture, and bounded independent scene-scoped live camera views. It is an application capability shared by the workbench and windowless/offscreen hosts, not a workbench subsystem. |
| **`lunco-ui`** | The one general UI crate: HUI/Flair manifest loading, retained surface lifecycle, placement, HTML dock panels, styling, input regions, capture readiness, scrolling, keyboard/assistive control activation and labels, the accessible View → HUD controls menu, semantic action transport, Twin-scoped typed screen values (`SetRuntimeUiValues`), GPU-drawn signal charts (`<chart>`), keyboard-navigable data-source tables (`<table>`), editable node-and-wire diagrams (`<diagram>`, on `lunco-canvas`), code editors (`<code>`, texts in `RuntimeUiCodeTexts`), HTML pages inside instance tabs (`tab_page`), a key recorder (`<shortcut>`), panels that are one list of editable values (`property_panel`), the system layer no Twin can cover or change (F10 menu, dialogs, fault notice, permission prompts), forms owned by the application or a Twin, and UI test commands that find, press and type into controls by id or label. It also owns the shared modal queue, the bounded log model and its table rows, busy indicators, the egui resource-image loader and document-change repaints that egui panels still use. It depends on no domain crate, and no domain crate depends on it; `scripts/check_ui_boundary.sh` checks both. A manifest can keep its surfaces in `parts`; a window can follow the height of its content (`fit_content`), a node can keep a width to height ratio inside its parent (`tag:ui_fit`), and `RuntimeUiSurfaceRects` gives other crates the rectangle of each shown surface. Hosts supply exposures, gates, Twin state, and recorder mode. |
| **`lunco-viz-core`** | Render-free visualization identity substrate: the shared `VizId` used by visualization registries, plot state, and headless consumers, `SteadyRange`, the value-axis rule of charts that follow their newest samples, and `axis_range` and the value and time-span text that HTML charts and guided HUD cards share. It has no Bevy or rendering dependency. |
| **`lunco-viz`** | Domain-agnostic visualization: persistent incremental telemetry presentation index with `InspectTelemetryCatalog` diagnostics, the Signals tree panel over it (`telemetry_browser`), `SignalRegistry`, LinePlots, the plot sheets that draw plot tabs, signal grid tabs and graph HUDs as `lunco-ui` charts (`plot_sheets`, `plot_charts`, `plot_options`), the seams through which another crate adds curves, tabs and option rows to a plot (`PlotOverlays`, `PlotTabKinds`, `PlotOptionRows`), scene-scoped buffers of the egui sparklines, and future 3D/Rerun bridges. |
| **`lunco-canvas`** | The generic model of an editable diagram: scene, viewport, selection, editing gestures and orthogonal wire routing. Draws nothing and links no UI toolkit; the `<diagram>` element of `lunco-ui` shows it. |
| **`lunco-luncosim-edit-core`** | Headless-safe scene-editing mechanisms: spawn and terrain tools, scene picking, typed command registration, and ECS state. |
| **`lunco-luncosim-edit-gizmo-ui`** | Focused rendered transform-gizmo capability: render-space proxies, USD preview pose transactions, camera binding, and live-body drags sent to the simulation as body-drag commands; it never mutates physics state. It owns the external `transform-gizmo-bevy` dependency independently of the editor panels. |
| **`lunco-luncosim-edit-ui`** | Rendered scene-editing presentation: the data and commands of the Spawn, Tools, Cinematic, Authoring Review, Entities and Ports HTML panels, egui/workbench panels, selection and preview adapters (the selection highlight and gizmo are projected from `SelectedEntities`), document-scoped opt-in pointer-move hooks, primary-drag delivery to `scene_interaction::on_drag` with `SetViewportRect` screen rectangles, physics diagnostics, bounded background construction of transient USD curve views, and `InspectUsdCurveView` status for current curve-view results. Its USD Connections workspace shares topology, interface and binding views, Rhai presentation policy, source-owned Modelica icons, journaled authoring and bounded runtime inspection. It composes the focused transform-gizmo package. |
| **`lunco-luncosim-edit-inspector-core`** | Renderer-independent, scene-scoped Inspector readout snapshot and change gate. It owns the bounded ECS queries for sun, camera, ambient, and joint facts; the Inspector and Environment publishers consume it. |
| **`lunco-luncosim-edit-inspector-ui`** | Domain-heavy Inspector and authored USD panels: standard USD joint/animation/mount/variant/parameter view models plus the rows of the HTML Inspector and the data of the HTML Environment panel. Parameter drafts follow their explicit document and preview lifetimes, independently of panel visibility. It is installed explicitly by windowed composition roots. |
| **`lunco-usd-prim-tree-ui`** | Reusable composed-USD prim hierarchy panel and reactive view model. It is independent of the domain Inspector and its physics/environment authoring dependencies. |
| **`lunco-render`** | Render-free appearance intent, including screen-constant marker sizing and visibility, typed scalar/float texture updates, and graphics settings; `RenderQualityPolicyPlugin` resolves Rhai-owned profiles for graphical and headless scene projection. Names `Mesh3d`, never `MeshMaterial3d`. |
| **`lunco-render-recovery`** | Render-bound GPU health and presentation recovery: wgpu error handling, adapter shadow-capability admission, transient shadow-map resolution reduction after allocation OOM, bounded failure escalation, presentation gating, and scene-teardown rearming. It is independent of the workbench shell. |
| **`lunco-render-bevy`** | The **only** crate that names `bevy_pbr`. Publishes a finalized BigSpace receiver frame for the pinned Bevy directional cascade fitter. Physics feature selection must preserve the renderer's GPU ABI. Binds the intent (`PbrLook`/`ShaderLook`/`SceneCamera`/`WorldLabel`) to real materials & cameras; owns `ShaderMaterial`, the shader compile check with source lines (`shader_compile`), the medium and surface functions that the path tracer calls (`traced_functions`), source-declared volume depth requirements and native prepass lifetime, persistent scalar/float texture GPU uploads, active native CPU/GPU mesh-preparation admission and camera culling, the terrain shadow image drawn for the current Sun (`horizon_cache`), population-gated native point/spot caster visibility, conservative local-light shadow relevance with extracted source intent and shadow-view lifetime cleanup, a native shared-shadow schedule for point/spot roots, conservative source-qualified directional receiver raster bounds, and diagnostics-enabled native shadow GPU spans. Headless never adds it. |
| **`lunco-render-api`** | API adapter for render-world inventory: `RenderInventory` reports mesh entities with view visibility and shadow participation, lights by kind with shadow maps, the shadow maps drawn and kept, cameras, and the scene parts contributing the most meshes; `ReadSky` reports the computed sky. Installed by the windowed host next to `LuncoRenderPlugin`; keeps API serialization out of the render crates. |
| **`lunco-web`** | Shared web frontend for wasm apps: loading and error screen with a record of recent events, `WebReadyPlugin`, the picture resolution that follows the frame rate, and the HTML/CSS/Rhai tool host routed through `lunco_rhai`. |

---

## 7. Scripting & Modeling
Logic engines for dynamic simulation behavior, the tool registry, and industrial modeling.

| Crate | Responsibility |
| :--- | :--- |
| **`lunco-modelica-runtime`** | Render-free Modelica runtime contract: the `ModelicaModel` ECS component and its required `ModelicaVariables` native observable snapshot with private storage, canonical-ID row bindings and declared-output slot projection, immutable compiler variable declarations and live-solver facts shared by worker caches, receipts and models, native checked batch artifact reply, and immutable checked scalar metadata (units, descriptions, bounds), checked source-edit interfaces and exact source leases, worker command/result protocol including worker-prepared parsed source-root documents for the authoring-session mirror, source asset loader, exact runtime attribution for generated documents and live participants, per-entity session epochs, communication schedule, notices, output rows with canonical shared Rumoca `VarName` labels (text on the worker wire) retained by accepted transactions and the sample stream, and telemetry layout. It owns no Rumoca compiler session, worker implementation, document editor, or UI closure. It declares the renderer-free `SetModelicaParameter` command consumed by the headless core. |
| **`lunco-modelica-telemetry`** | Render-free Modelica telemetry capability: retains landed solver variables in the shared signal registry, applies the shared rate/retention/channel policy, and publishes checked DAE unit/description facts with authored USD provenance. Session-scoped source/recorder slot pairs avoid text lookup during recording; membership/settings/layout revisions gate deferred admission, while catalog changes refresh metadata and wire ownership. It is installed by the execution host and is separate from compiler/document ownership. |
| **`lunco-modelica-index`** | Reusable Modelica metadata boundary: AST-derived document index, source-library editor-index artifact, diagram metadata/data, package-browser value types, class lookup, documentation extraction, and authored connect-line extraction. It is separate from the compiler host so asset/index consumers rebuild independently of worker and solver changes. |
| **`lunco-modelica-library`** | Shared source-library capability: persisted library-root settings, native admission of the optional configured source library together with the engine Modelica asset root, explicit primary-root identity, parsed-source bundle admission, browser fetch/decode, lazy source unpacking, editor-index handoff, and the typed Modelica worker bridge. It is a production runtime package, not a test harness; compiler and execution hosts consume its contracts without owning its transport implementation. |
| **`lunco-modelica-source-roots`** | Twin/workspace Modelica source-root admission: root inventory, manifest-aware Twin path resolution, demand-driven worker loading, source-root readiness state, and per-file resource facts with document overlays. `ModelicaCorePlugin` installs this capability for interactive and headless Modelica hosts; the document/runtime core consumes no Twin-specific admission policy. |
| **`lunco-modelica-compiler`** | Headless Rumoca compiler and source-admission host: one production `ModelicaCompiler` session, Rumoca source-bearing `ParsedSourceDocument` admission paired with serializable `SourceFileSnapshot` records, URI/CID ownership admission, per-root CID source closures, strict reachable-DAE compilation, typed structural root modifiers selected from checked DAE declaration facts, compiled-source identity from flattened target spans and generated overrides, resolved source and captured external table CIDs, diagnostics, and library revision tracking. It is shared directly by workers, runners, asset tooling, and command-line hosts; tests exercise this same production package. The maintained Rumoca dependency owns revision-cache validation, base-class lookup context, immutable shared interfaces, and lexical/import-aware source namespace dependencies. |
| **`lunco-modelica-core`** | Headless Modelica document/runtime host: document lifecycle, immutable Rumoca-resolved diagram snapshots, compiler-engine resource synchronization, the opt-in `ModelicaLintPlugin` for shared asynchronous Rumoca lint snapshots, and UI-agnostic runtime contracts. The workbench and Modelica API install the plugin and read the same generation-scoped results. It consumes the compiler, source-library, and source-root capabilities but does not own Twin-specific source admission, Rumoca compilation, source-library transport, solver workers, Fast Run execution, browser fetch, document editing, editor indexing, pure annotation values, solver implementation, API query registration, or generated USD-document metadata. It has no workbench, egui, tutorial, or UI dependency. `DiagramScope` selects class-interface facts for indexing or component-graph facts for canvas projection from the same declaration owner. Its source-snapshot owner fences exact document/runtime leases, candidate generations and source-root operations for compile, Run, status and deferred installation. Checked `SetModelicaParameter` transactions validate selected source ownership, scalar type and declaration mutability before source mutation or live-session replacement. |
| **`lunco-modelica-runner`** | Modelica experiment backend: source snapshots, scoped declaration rows and typed scalar run-value parsing, shared worker compile admission, native scheduling, public Rumoca session execution over the LunCoSim-admitted output grid, per-run output metadata and `RunResultLimits` admission, run-bound resolution, and experiment-side Bevy resources. |
| **`lunco-modelica-worker`** | Stateful Modelica worker engine: headless typed document-compile dispatch, thread-affine Rumoca public sessions on persistent solver workers, a single-owner native Rumoca compiler actor with ordered async compile/source-root commits and bounded checked-DAE, prepared FMI component and binding-projection reuse, startup-captured `worker::ModelicaWorkerLimits` for independent bounded preparation, scene-owner and document-owner budgets, native worker loop, and Bevy co-simulation bridge. Compile results are fenced by exact runtime owner, per-entity session epoch and complete admitted source context. Reset constructs a fresh session from the retained checked DAE and current admitted inputs without rereading mutable compiler sources. The LunCoSim solver adapter derives numeric parameter inventory from the checked DAE through Rumoca `NumericEvaluator`, including expressions and inherited values. User overlays retire after captured outcomes and diagnostics. It is a production runtime package, not a test harness. |
| **`lunco-modelica-execution`** | Modelica execution host: plugin assembly, required variable-state validation and serial worker completion admission through the shared clock-free schedule before projection, between held pending fixed cycles and on native driver readiness, lifecycle compile-intent consumption in `Update`, native worker launch, and wasm worker transport. It composes `lunco-modelica-worker` and `lunco-modelica-runner` through explicit contracts; compiler-only consumers do not inherit this host. |
| **`lunco-modelica-solver`** | Renderer-free Modelica solver capability: Rumoca backend registration, solver-option translation, public adaptive/fixed-step sessions, deterministic co-simulation scheduling and finite live-observation admission. Observations retain Rumoca canonical shared `VarName` labels with native `f64` values. The execution host owns session lifecycle. |
| **`lunco-modelica-api`** | Production transport-free API capability for Modelica: registers document, compiler, experiment, solver, source, run, and parser/compiler/Rumoca-lint capabilities plus document edit, untitled-model creation (`CreateNewScratchModel`, announced by `ScratchModelCreated`), document loading (`LoadModelicaDocument` for a source file, library class slice or bundled model, and the Modelica `OpenFile`, announced by `ModelicaDocumentLoaded`/`ModelicaDocumentLoadFailed`), session restore (`RestoreModelicaDocument`), headless scratch-document creation, and explicit-snapshot solve commands. The shared `GetDiagnostics` query reads Modelica parser, compiler, and Rumoca lint channels. It depends on the headless document/runtime core and compiler contracts but is not part of the compiler host's default closure; Workspace queries remain in `lunco-workspace-api`. |
| **`lunco-modelica-ui-core`** | Render-independent Modelica UI contracts: shared command/event payloads (`OpenClass`, `FocusDocumentByName`) and stable plot identities. It has no Modelica compiler, workbench shell, panel, or renderer dependency; observers remain in the owning UI package. |
| **`lunco-modelica-ui`** | Modelica workbench UI and `lunica` application facade. It adapts core state to workbench contexts and owns Modelica panels, diagram/editor adapters, the documentation page, onboarding, and experiment-result view-models; reusable log, icon, and trajectory rendering lives in shared UI crates. It has no tutorial catalog or lifecycle. |
| **`lunco-modelica-icon-ui`** | Renders authored Modelica `Icon`/`Diagram` graphics as pictures of HTML diagrams, with orientation, text substitution and themed colors. It has no workbench panel or document lifecycle ownership. |
| **`lunco-modelica-ast`** | Pure Modelica source projections: selected-class declaration interfaces and component extraction, typed Icon/Diagram/Placement annotation values and extractors, icon transforms, source-derived memo primitives, Rumoca expression rendering and decoded description projections, Modelica URI/declaration facts, Modelica lint facts, and the quote-aware class-path helpers (`modelica_path_parts`, `modelica_split_last`, `modelica_parent_path`, `modelica_last_segment`) that every LunCo crate uses in place of Rumoca's dot splitting, which cuts `'Part.Name'` apart. It has no Bevy, UI, worker, storage, or solver ownership; authored lint policy remains in `assets/scripting/policy/lint_modelica.rhai`. |
| **`lunco-sysml-ast`** | Pure SysML v2 parser/resolver projection: source files and their sorted CID-addressed project/standard-library closure, snapshot-scoped element/feature handles, typed literals and source-spanned constraint expression trees, requirements, verification links, diagnostics, and policy-neutral fact tables/selectors. It has no Bevy, filesystem, Twin, or scripting ownership. |
| **`lunco-sysml-ir`** | Generic typed neutral IR for the bounded resolved SysML/KerML constraint subset: source-linked expressions, parameters, multiplicity/type checking, diagnostics, fingerprints, and provider-neutral evaluation contracts. It contains no Griffin or Modelica policy. |
| **`lunco-sysml-modelica`** | Generic lowering of valid `lunco-sysml-ir` constraints into standalone Modelica admitted through the Rumoca parser boundary. It does not resolve SysML or choose engineering/Griffin bindings. |
| **`lunco-sysml-report`** | Optional serialized report adapter for an explicit external boundary. It owns no parsing, filesystem, Twin, Bevy, or verdict policy; the in-process `AnalyzeSysml` Rhai path uses typed `HookValue` facts instead. |
| **`lunco-sysml`** | SysML source asset/document lifecycle and journal integration; owns `CloseDocument` retirement for clean and dirty SysML documents; pending opens are fenced by their admitted runtime owner. Prepares manifest-selected Twin snapshots and open-document parser/resolver snapshots through shared async admission, fenced by Twin/root/operation or document-generation/origin. It consumes the pure AST projection and exposes typed state through the API adapter; it does not own Rhai policy. |
| **`lunco-sysml-rhai`** | Native Rhai adapter for immutable typed SysML snapshots, handles, expressions, and requirement/verification reports. It does not parse source or query USD; domain feature mappings and constraint policies are authored in Rhai. |
| **`lunco-sysml-ui`** | SysML in the workbench: the requirements table, the details of one requirement or element as a property panel, the model as a view of the Twin panel, and the runs of Twin-mapped verification tests through the production headless scene-test runner. Evidence, test and coverage status stay apart; sources open in the shared source editor. |
| **`lunco-scripting-bridge-core`** | Interpreter-free reflected world mechanism: native value construction, ECS reads/writes, typed `HookValue` command/query dispatch, hierarchy, authority, capability facts, and explicit tool-hook bindings with surface or invocation retention. Its optional workspace bridge resolves active Twin source identity through `lunco-assets-core`. It has no JSON transport dependency. Clock and domain projections are isolated in dedicated adapters. |
| **`lunco-scripting-bridge-spatial`** | Domain adapter for active-frame pose, rotation, navigation, geolocation, the site frame and body catalog read once for batch celestial conversions, and entity enumeration. It owns the BigSpace, celestial, Avian, and steering dependencies needed by those projections. |
| **`lunco-scripting-bridge-time`** | Domain adapter for deterministic simulation-clock reads and the clock-domain snapshot. It owns the physics and time-domain dependencies needed by those projections. |
| **`lunco-scripting-bridge-usd`** | Domain adapter for composed USD document generations, mounted host source identities and prim-path lookups, including document-scoped lookup for paths that may repeat across mounted stages. It owns the USD document/scene dependencies needed by those projections. |
| **`lunco-scripting`** | Language/runtime-neutral scripting host: document ownership, backend-neutral scenario lifecycle with exact Twin/optional scene leases, independent presentation admission, and one task interpreter for simulation/presentation cadences, scheduling, hot reload, attachment-removal retirement before final scene reset, lifecycle/document commands, and optional Python one-shot execution. Window audience detection is an opt-in application feature. The Rhai world runtime is isolated in `lunco-scripting-rhai-runtime`; this crate does not own product-level Rhai policy, tools, or timelines. |
| **`lunco-scripting-rhai-runtime`** | Production Rhai application boundary: command registration, tool/timeline persistence, `.rhai` asset dependency loading, and composition of the language-neutral host with `lunco-scripting-rhai-world`. It keeps application-facing integration separate from the high-churn world/policy closure. |
| **`lunco-scripting-rhai-world`** | Reusable Rhai world/runtime substrate: reflected world bridge, `RhaiScenarioRuntime` with per-entity committed source content closures and atomic native-source/AST closure publication, authored and inline application/Twin policy activation through one layered owner (`ApplicationPolicyPlugin` installs the application policy set alone, without the scenario runtime, for a presentation World), policy status projection, typed actor-owned public snapshots, per-user mission progress, and optional Twin-scoped native hook providers. It is usable by Rhai catalog/diagnostic consumers without pulling the application command/tool/timeline composition package. |
| **`lunco-scripting-rhai-core`** | Reusable Rhai backend substrate: asset-scoped module resolution, native vector/quaternion functions, task-tree lowering, typed UI request values, persisted-name validation, and the Rhai-to-`HookValue`/reflected-write boundary. It does not own JSON, the scenario host, or product-level policy. |
| **`lunco-scripting-rhai`** | Rhai authoring/query surface: catalog discovery, script diagnostics, and dataset queries. It is a production package installed by Rhai hosts, but is separate from the language-neutral scripting lifecycle so editor/query changes do not rebuild that core. |
| **`lunco-tools`** | Backend-agnostic, dependency-free tool trait + layered registry: a *tool* is a named, reusable bundle of callable functions whose implementation is pluggable (rhai/native/future). Owns the bevy-free `Tool` trait (discovery + `as_any` downcast), standard/core/application/Twin scope resolution, and discovery. Behaviour-tree execution lives in `lunco-tools-bevy`. |
| **`lunco-tools-rhai`** | rhai adapter binding for the `lunco-tools` registry: `RhaiTool` (source) + `NativeRhaiTool` (native Rust), and `bind_registered_tools`, which binds every registered tool into a rhai `Engine` as a static module callable as `name::fn(...)`. |
| **`lunco-tools-bevy`** | Bevy dispatch adapter for `lunco-tools` — the behaviour-tree execution half. Defines a bevy-aware `ExecutableTool` supertrait + `ClosureTool` (a closure that triggers its typed command directly via `&mut World`, no JSON/reflect). Observes `ToolFired`, downcasts to `ExecutableTool`, runs it. Instruments register into their App via `register_closure_tool(world, ...)`. |
| **`lunco-hooks`** | Language-agnostic hook registry and shared typed `HookValue` ABI. Each App owns one `HookRegistry` resource (`bevy` feature); workers capture a clone. Each `HookInvocation` carries positional arguments and the caller's typed runtime context; discrete calls use the explicitly unclassified entry point. The registry owns bounded wire encoding and exact registration admission/teardown. |
| **`lunco-hooks-rhai`** | Rhai backend for `lunco-hooks`: compiles a Rhai `source` + `entry` function, registers it under a hook id, and exposes the call's immutable clock/cycle facts as `runtime_context`. Shared value functions include `parse_json`, `parse_toml`, and CSV/JSON Lines rows (`parse_csv`, `to_csv`, `parse_jsonl`, `to_jsonl`, on the `csv` crate), and the scalar functions and `pow` with the same bits on every computer. |
| **`lunco-hooks-plugin-api`** | Edition-2024 native-provider ABI v2: stable descriptor/capability structs, callback status protocol, and typed invocation wire helpers carrying arguments and runtime context. |
| **`lunco-hooks-native`** | Optional native-provider host: loads Twin-approved shared libraries, validates descriptors against reflected installable hooks, adapts callbacks to `ScriptHook`, and removes exact registrations at Twin teardown. |
| **`lunco-lint`** | Universal lint substrate: shared `Diagnostic` findings, scoped `LintReport` lifecycle, and `run_lint(hooks, domain, facts)`, which asks the App's `lint.<domain>` hook what is wrong with a domain's facts. Rules are authored (`assets/scripting/policy/lint_<domain>.rhai`), never compiled here. This crate declares domain hook contracts without extracting their subject facts. Stage/file checks are explicit through `RunLint` and `ValidateAsset` in `lunco-scene-validation`; its native solver-profile producer also consumes configuration changes. See `docs/architecture/lint-substrate.md`. |
| **`lunco-scripting-ui`** | Hands the semantic actions of HTML surfaces (`RuntimeUiAction`) to the `on_action` hook of the `runtime_ui` Rhai tool, follows each action to its outcome and shows failures as notifications. It also runs the typed command a control names itself (`RuntimeUiCommand`) and publishes the application's commands to `lunco-ui` (`RuntimeUiCommandCatalog`). LunCoSim calls it for the actions it does not handle itself; Lunica installs `RuntimeUiPolicyPlugin`. It keeps `lunco-ui` free of scripting. |
| **`lunco-behavior`** | Dependency-free task-tree kernel (mechanism, no bevy/avian/rhai): `Ctx`-driven composites (`Sequence`/`Selector`/`Parallel`), reactive composites, loops, decorators, and timed/event leaves. `lunco-scripting-rhai-runtime` owns the Rhai-facing task programs. Node catalogue: [docs/behaviour-trees.md](./behaviour-trees.md). |

---

## 8. Applications
Primary entry points and simulation assembly targets.

| Crate | Binary | Responsibility |
| :--- | :--- | :--- |
| **`lunco-luncosim-exposures`** | — | Headless-safe runtime exposure projection plugin. Resolves authoritative ECS/domain state, authored telemetry and requested port readouts into the shared `EngineExposures` registry, and feeds runtime UI chart requests with decimated signal history off the UI thread, for HTML, egui, API, telemetry, and remote consumers; it has no renderer or UI dependency. |
| **`lunco-luncosim`** | `luncosim` | Thin process/CLI shell and production authored-scene test command. It dispatches headless mode to `lunco-luncosim-runtime`, GUI mode to `lunco-luncosim-ui`, and the `rhai` subcommand to `lunco-rhai-repl`. |
| **`lunco-luncosim-presentation`** | — | Application-edge visual bridges: scene-registered environment opinions and projection snapshots, status, terrain horizon, USD camera/light composition, capture integration, and scene presentation wiring. |
| **`lunco-updater`** | — | Native desktop update capability. It owns Velopack admission, the update state and its status-bar text; the Updates menu and the update notice are in `lunco-luncosim-ui`. It sits behind the application’s opt-in `updates` feature. |
| **`lunco-scene-runner`** | — | Production headless runner for authored USD + Rhai scene and Twin verification checks. It owns zero-clock scene/physics/Modelica admission, globally ticked deterministic stepping, telemetry verdicts, terminal-fault termination of stepping, and exit codes; with `--datasets` a run may download missing data. It keeps the GUI composition crate focused on startup and presentation. |
| **`lunco-luncosim-core`** | — | Dependency-light Bevy substrate shared by GUI, server, and scene-test hosts: raw input/state schedules, asset source/type registration, task-pool policy, stamped build constants and startup logging, log deduplication, the process record of logged warnings and errors (`log_record`), and the launch-option list (`launch_options`: the options of `luncosim` and `luncosim-server`, the command-line check and the `--help` text). Bevy state/input features are explicit here; window-backed input focus belongs to the UI composition. It does not install domain plugins. |
| **`lunco-luncosim-simulation`** | — | Renderer-independent domain composition: world shell, physics and bounded physical render easing through native endpoint states (validated at the tick in FixedLast), the per-tick wheel-support producer, USD, terrain, celestial, Modelica/cosimulation, mobility, avatar, controller, hardware, telemetry, shared render-quality policy, scene commands, and headless execution. |
| **`lunco-luncosim-services`** | — | Production application services: startup and asset-addressed Twin resolution through the shared workspace admission boundary, API/query registration, networking, journal projection, exact-owner asynchronous experiment artifacts, and bounded durable export of completed session-input captures. It is composed by the runtime boundary rather than embedded in the generic core. |
| **`lunco-luncosim-runtime`** | — | Production application composition: stamped build identity for headless hosts, services plus Rhai plugin/policy projection and retirement with scene-registered source caches, system/project/Twin finite-world escape guard resolution, `SetRhaiPolicy`, scripting journal consumers, headless builders, the headless launcher, and the presentation boundary that mirrors simulation state (components, signals, demanded port values and connections, Modelica participants, query colliders and joints, documents, events) into a window World. |
| **`lunco-luncosim-server`** | `luncosim-server` | Thin headless launcher that depends on `lunco-luncosim-runtime` with API + networking enabled; the GUI shell is not linked. |
| **`lunco-rhai-repl`** | — | Terminal adapter for the reflected `RunRhai` command. It reads stdin/files and presents results while delegating evaluation to the running simulator and HTTP to `lunco-api-client`. |
| **`lunco-modelica-ui`** | `lunica` | The Modelica workbench application and UI facade. |
| **`lunco-modelica-icon-ui`** | — | Modelica icon and diagram graphics as pictures of HTML diagrams. |
| **`lunco-modelica-index`** | — | Reusable Modelica index, diagram metadata, package-browser values, and editor-index artifact contract. |
| **`lunco-modelica-library`** | — | Source-library runtime admission, artifacts, browser handoff, and the shared Modelica worker bridge. |
| **`lunco-modelica-source-roots`** | — | Twin/workspace source-root inventory and demand-driven `LoadSourceRoot` admission. |
| **`lunco-modelica-runner`** | Modelica experiment backend: source snapshots, scoped declaration rows and typed scalar run-value parsing, shared worker compile admission, native scheduling, public Rumoca session execution over the LunCoSim-admitted output grid, per-run output metadata and `RunResultLimits` admission, run-bound resolution, and experiment-side Bevy resources. |
| **`rumoca-compile`**, **`rumoca-phase-dae`**, **`rumoca-phase-structural`**, **`rumoca-solver`**, **`rumoca-eval-solve`** | — | Rumoca compiler, checked DAE construction, evaluator and simulation session APIs. The [workspace manifest](../Cargo.toml) pins a single revision across Rumoca packages. LunCoSim adapters compose public APIs for source metadata, experiment output grids, result budgets, cancellation boundaries and worker lifecycle. |
| **`lunco-modelica-worker`** | Stateful Modelica worker engine: headless typed document-compile dispatch, thread-affine Rumoca public sessions on persistent solver workers, a single-owner native Rumoca compiler actor with ordered async compile/source-root commits and bounded checked-DAE, prepared FMI component and binding-projection reuse, startup-captured `worker::ModelicaWorkerLimits` for independent bounded preparation, scene-owner and document-owner budgets, native worker loop, and Bevy co-simulation bridge. Compile results are fenced by exact runtime owner, per-entity session epoch and complete admitted source context. Reset constructs a fresh session from the retained checked DAE and current admitted inputs without rereading mutable compiler sources. The LunCoSim solver adapter derives numeric parameter inventory from the checked DAE through Rumoca `NumericEvaluator`, including expressions and inherited values. User overlays retire after captured outcomes and diagnostics. It is a production runtime package, not a test harness. |
| **`lunco-modelica-execution`** | `lunica_worker`, `modelica_run`, `modelica_tester` | Modelica execution host. It assembles the worker engine, owns native/wasm host transport, and keeps the shared command/result protocol in `lunco-modelica-runtime`; `lunco-modelica-runner` owns experiment scheduling and run orchestration. |
| **`lunco-modelica-assets`** | `build_modelica_library_assets`, `modelica_library_indexer` | Native Modelica source-library packaging and indexing tools. The CLI indexer publishes checked paired-source and class-index artifacts consumed by the compiler and UI. |
| **`lunco-modelica-api`** | — | Transport-free Modelica API capability: query providers plus document edit and explicit-snapshot solve commands, installed by API-enabled Modelica and LunCoSim hosts. |

> Other binaries: `build_modelica_library_assets` (`lunco-modelica-assets`), `net_smoke` (`lunco-luncosim`), `dem_worker` (`lunco-terrain-bake`, the off-thread DEM bake Web Worker — staged next to the wasm by `build_web.sh`).

---

## Detailed Crate Responsibilities

Below, selected crates whose responsibilities benefit from extra detail. (Crates not listed here are adequately described by the tables above.)

### Core Foundation

**`lunco-core`**
The stable ECS contract layer. It defines identity/provenance, shared markers,
typed scene-lifecycle contracts, structured runtime faults/diagnostics, Bevy
`RuntimeCycleSet` ordering labels, and generic state utilities. Its
`AppSceneExt::init_scene_resource` installs `SceneResource` cleanup at
initialization, including explicitly registered Bevy `Messages<M>` queues;
`run_scene_teardown_with_entities` drains domain shutdown,
reclaims scene hierarchies and `SceneOwned` entities, flushes removal callbacks,
then resets registered state. State-only owners use `run_scene_teardown`. Owner-neutral
cycle and invocation values are defined in `lunco-runtime-context`. Pure mutation envelopes are owned by
`lunco-command-contracts`; runtime command reflection remains available through
the existing typed command API. It has no pacing, reconciliation, exposure
registry, synchronization helper, port-registry, BigSpace, or celestial
semantics.

**`lunco-core-runtime`**
Owns `SimTick`'s canonical seconds projection and `TickClock`, the checked integer
child timeline used by live Modelica participants. Simulation scripting and
timers consume the same master coordinate; native duration samples remain
scheduler/solver diagnostics rather than an independent logical clock.
The Bevy runtime owner for `lunco-core` contracts. It installs the fixed simulation tick, netcode schedule anchors, pacing/barriers, gate instrumentation, subsystem toggles, and recoverable synchronization helpers. Contract-only consumers can depend on `lunco-core` without compiling this package.

**`lunco-geometry-core`**
Owns reusable f64 bounds/SAT and convex-profile mesh kernels. It depends only on
`bevy_math`; Rhai's authored geometry tools use it directly, while USD curve
and NURBS evaluators stay in `lunco-usd-geometry`. This keeps geometry edits
out of the broad `lunco-core` invalidation fan-out and prevents the scripting
packages from acquiring USD's Truck/NURBS dependency solely for extrusion.

**`lunco-exposure-core`**
The dependency-light typed exposure store. `EngineExposures` and its value
types are reusable by UI, API, scripting, telemetry, and recovery consumers.
`EngineExposures` and `ExposureRefresh` implement `SceneResource`: namespaces
expire by default, only explicit `retain_across_scenes` declarations survive,
and reset re-arms publication. Atomic complete-surface replacement and pending/ready/failed state belong to
this registry. The domain projection remains in `lunco-luncosim-exposures`.

**`lunco-port-core`**
Owns the shared scalar port substrate (`Port`, checked `Port::with_contract` bundles, `ScalarPortContracts`, fixed `EngineUnit` definitions, endpoint/control-surface components, `PortRegistry`, `PortInfo`, borrowed `PortDeclarationQuery` discovery of direction and optional process-local slot for full inspection or an exact name and causality, owner-supplied metadata and typed affine initial expressions, backend-owned topology keys, and the durable owner-published `PortTopologyRevision`/`PortTopologyState` structural invalidation pair) for software/hardware interaction. It is independent of `lunco-core`, so changes to engine-only core types do not rebuild the port implementation.
`PortTopologyState::observe_if_changed` derives component-owned fingerprints on
first admission or changes. The cosimulation structural checker consumes it for
declarations and backend-neutral `ScalarPortContracts`, refreshing both on participant
re-admission; direct backend contract reads remain live.
Live ownership selection retains the winning backend's optional slot within
the same immutable World borrow, avoiding repeated resolution during handle
creation and write admission while preserving live precedence and metadata.
`PortRegistry::input_transaction` exposes immutable staging while retaining an
exclusive world borrow through ordered commit. Initial co-simulation binding
and live exchange validate each eligible owner once and reuse `InputWriteBuffer`
capacity; independently retained command preparations revalidate at commit.

**`lunco-spatial`**
Owns the BigSpace-specific boundary: arbitrary-grid f64 pose composition/conversion, the persistent world shell, atomic grid migration, `ActivePhysicsFrame`, spatial markers, `ExactTranslation` (the f64 value of a placement whose stored cell and `Transform` are f32), hierarchy invariants, and the vehicle-neutral navigation law. The canonical `WorldGrid` carries deterministic content provenance so session records can identify the active coordinate frame. It depends on `lunco-core` for shared identity and runtime-diagnostic contracts; the dependency direction is one-way, so changing spatial code does not rebuild core.

**`lunco-core-session`**
The session/authority layer above `lunco-core`. It owns network role and status,
session registries and profiles, possession/RBAC policy, `ControlPathRegistry`, prediction markers and
input watermarks, the bounded `PendingSessionInputs` queue for fixed-tick
semantic controls and live runtime spawns, stable command-producer
classification, reserved spawn-root identity allocation, and identity
admission that needs the current authority role. The queue assigns order
through the shared `lunco-control-core::SimulationInputOrderAllocator`. Its
fixed-step coordinator validates scene stamps and stable targets, captures
admitted records, and publishes typed commit events in sequence order for the
controller and scene-command owners to apply while the simulation clock is
running. It also validates and encodes record-only captures through a bounded,
versioned binary archive codec; durable storage, a session baseline manifest,
and playback remain separate work. Hosts that need session behavior add
`LunCoCoreSessionPlugin` after `LunCoCoreRuntimePlugin` and install `TimePlugin`;
headless consumers that only need core primitives do not compile this policy
layer.

**`lunco-time`**
The unified mission-time spine (architecture doc 19). Owns `MissionClock`/`TimeTransport`/causal `WorldTime`, `SimulationPresentationTime` (interpolated between completed physical ticks), `CelestialTime` (the single affine child sample with a 100,000× rate ceiling), explicitly bound `TimeDomain` previews (`Playback`, `TimeBinding`, `ResolvedDomains`, `ControlAnimation`), and checked UTC↔TAI↔TT↔TDB conversion, parsing and formatting over `celestial-time`. Physical providers evaluate that same affine domain at exact ticks through `CelestialClock`; presentation consumes its frame snapshot while physics keeps its ordinary cadence. It also owns typed simulation lifecycle edges, shared transport projection, paced/manual fixed-cycle admission with retained overstep, scene-registered manual demand and holds, and native update-source handoffs. **All time-scale/JD nuance lives here; consumers delegate.**

**`lunco-doc`**
Foundation for structured, mutable artifacts (Modelica, USD, etc.) with built-in undo/redo logic. Defines the `DocumentHost` container and the atomic `DocumentOp` pattern for state mutation and inversion.

**`lunco-storage`**
I/O abstraction layer providing a unified `Storage` trait for reading, writing,
renaming, entry-kind inspection, directory listing/preparation, and backend
selection through handles.
Owns worker-prepared `FilePathIdentity` snapshots for native destination
ownership, including missing paths, Windows directory case semantics and macOS
volume case and format-specific APFS/HFS Unicode comparison.
Owns standard native file URI decoding/encoding through `file_uri_to_path`
and `file_path_to_uri`; malformed addresses fail before filesystem access.
Supports native FS, memory, browser localStorage and OPFS. Native and OPFS
reads and direct-file listings admit caller byte and retained-entry budgets.

**`lunco-assets-path`**
The platform-neutral URI and relative-path algebra shared by USD composition,
document authoring, Twin resolution, and script imports. It owns canonical
scheme parsing, standard URI component decoding, separator normalization, relative-path validation, portable
filesystem filename-component validation (`validate_portable_file_name`), and
traversal-safe path operations without depending on Bevy, storage, or a filesystem.

**`lunco-assets-core`**
The lightweight asset identity boundary. It owns cache and Twin-root
resolution, canonical directory admission, traversal-safe source identity, bounded registered-source/native-file/directory
byte reads, storage-facing cache/path operations, and human-readable Twin source
labels for UI presentation; it uses `lunco-assets-path` for platform-neutral
URI rules. Canonical source URIs remain the command and persistence identity. It
does not own source catalogs, discovery, scripting, text loaders, HTTP,
archives, raster, SVG, GeoTIFF, or native processing.

**`lunco-assets-runtime`**
The Bevy asset-source, authored-text, and selected-dataset runtime. It owns
source registration, discovery/catalogs, typed scene inventory facts from admitted Twin inventories, canonical installed-source admission with language-neutral resident inventories, library/model/script/text loaders, the checked and hashed `TimeSeriesAsset`,
policy-requested dataset artifact reads, web fetch integration, the optional
shared egui byte loader, and the asset-manifest tool while consuming identity and storage contracts from
`lunco-assets-core` and dataset declarations from `lunco-assets-datasets`.
Native source and catalog discovery share one contained traversal; catalog and
packaging consumers must propagate inventory errors. Native asset-backed entry
points use `run_asset_app` to retain event receivers through asynchronous watcher
retirement after the runner ends.

**`lunco-assets-datasets`**
The lightweight dataset contract boundary. It admits typed catalog projections,
scoped dataset identity, artifact-path and integrity contracts, lifecycle state,
process-output ownership validation, the time-series artifact and its period totals,
and the Bevy registry and command events. It deliberately excludes network,
archive, image, GeoTIFF, and native processing dependencies so readers and
domain crates can inspect dataset state without linking the provisioning stack.

**`lunco-assets-catalog`**
The application bootstrap adapter. The shipped Rhai catalog policy chooses
document paths, groups, syntax interpretation and explicit preparation steps.
The adapter validates paths and converts typed values once. Registry, mount
preflight, offline CLI and validation share it; the core has no catalog
file-format dependency.

**`lunco-assets-transport`**
The small native HTTP request and streaming-transfer boundary. It owns the shared
`DownloadSettings`-driven timeout/retry/resume mechanism used by asset and
other native HTTP consumers, and its `tls_config()` verifies certificates
against the operating-system trust store, which the updater shares, so a root
the machine trusts (an antivirus HTTPS scanner or corporate proxy) is honored.
It does not know what the bytes mean.

**`lunco-assets-download`**
The single-source materialization layer. It verifies sources, extracts
archives, and atomically installs downloaded artifacts using the path/cache
contracts from `lunco-assets-datasets`. It does not discover catalogs, traverse recipes or depend on Bevy or image
processing.

**`lunco-assets-processing`**
Native offline processors and ordered artifact execution. Uses standard GeoTIFF
sampling, native raster operations, the shared Rhai hook interpreter, optional
offline WESL GPU kernels and optional Modelica compiler/batch-runner adapters.
External stages use declared inputs, explicit process arguments and captured
logs. One staging/validation/commit boundary publishes leaf and bundle
artifacts with separate scratch and rollback storage and operation-level
filesystem diagnostics.
Lightweight recipe/receipt types and the `TimeSeries` artifact remain in `lunco-assets-datasets`; policy stays
authored. See [artifact processing](architecture/asset-processing.md).

**`lunco-assets`**
The explicit application provisioning boundary. It owns user-authorised Bevy
workers and the `lunco-assets` CLI, composing the dataset contract with the
transport, download, and processing layers. Applications add it only where
provisioning is part of the composition; asset readers use
`lunco-assets-core` or `lunco-assets-datasets` instead.

**`lunco-hash`**
The workspace hashing substrate. Fast tier provides dependency-free, wasm-clean FNV-1a hashing for process-local change detection and caching keys. CID tier (via the `cid` feature) provides CIDv1 raw + SHA-256 content-addressing for files/blobs on disk and wire.

**`lunco-precompute`**
Content-addressed precompute disk cache. Provides the `bake_or_load` mechanism to run expensive pure functions once, persist the artifact keyed by its content hash (using `lunco-hash` and `lunco-storage`), and transparently load it on subsequent runs and networked peers. Serves as the home for terrain derived layers, horizon bakes, collider/mesh bakes, and USD stage compositions.

**`lunco-theme`**
Centralized design tokens read from CSS theme stylesheets; the bundled system stylesheet uses the Catppuccin palette. Provides semantic colors for general UI and schematic editors (which themes exist is the `ui.theme.select` Rhai policy, applied by `lunco-workbench`), plus theme-owned egui typography roles for headings, body copy, buttons, labels, tree rows, captions, and dense data.

**`lunco-settings`**
Centralised user-settings system. Persists one namespaced JSON file at `<OS config dir>/lunco/settings.json` with auto-save on change, giving subsystems a single place to read and write per-user preferences. The Worlds of a process share one document; the host's World writes the file. It also owns the application-wide `DownloadSettings` policy: total attempts, exponential retry delay, and delay cap.

**`lunco-command-macro`**
Procedural macros for the typed command system. Provides the `#[Command]`, `#[on_command]`, and `register_commands!` macros used to simplify the creation and registration of simulation actions.

**`lunco-doc-bevy`**
Bevy ECS integration for the Document System. Provides lifecycle events (Opened, Changed, Saved, Closed), the `JournalResource` Bevy wrapper around the canonical Twin journal in `lunco-twin-journal`, and a `BevyJournalSink` for replaying remote-author entries through the same store. Lifecycle observers translate `EventOrigin` into `AuthorTag` and record `EntryKind::Lifecycle` entries directly into the canonical journal; structural ops are recorded by domain mutation paths.

**`lunco-twin-journal`**
Canonical, append-only, Twin-scoped record of every change. Immutable entries keyed by `(author, lamport)` (yrs-compatible), DAG parent links, optional `change_set` grouping for atomic undo, and `EntryKind::{Op, TextEdit, Snapshot, Lifecycle}`. Higher-level: `Stream` + `Composition`, `Branch`, `Marker`, and `UndoManager` with `UndoScope::{Document, Twin}`. Pure Rust, headless, no Bevy dep.

**`lunco-wasm-thread`**
Threads of a browser page (wasm-only). `spawn` starts a Web Worker that runs a closure of the page's own module on the page's shared memory; `pause` lets a thread serve its events until a deadline; `run_on_page` hands work back to the page; `page_url` and `processor_count` answer on every thread. Modules built without shared memory have only the last three. Its build tool `page_thread_waits` (feature `post-link`, run by `build_web.sh`) sends every `memory.atomic.wait32` of the linked module through `lunco_thread_wait32`, so the page never sleeps on a lock. The LunCoSim page runs its simulation this way (architecture 63).

**`lunco-worker-transport`**
The generic Web Worker pool transport (wasm-only; `#![cfg(target_arch = "wasm32")]`). Multi-second companion work (a Modelica compile, a DEM decode + crater stamp) would stop the frames or steps of the thread that asks for it; a pool belongs to that thread. Each pool member is a JS `Worker` running a *second* wasm instance with its own linear memory. `WorkerPool` owns only the payload-agnostic plumbing — spawn / lazy-grow, the boot wire-id handshake (stale-worker guard), byte + Transferable-`ArrayBuffer` post, and crash respawn — driven by caller-supplied `Callbacks` (`on_message`/`on_ready`/`on_error`/`on_wire_mismatch`). Message framing, readiness gating, and result routing stay with the caller. `lunco-modelica-execution::worker_transport` composes it for the Fast-Run pool (source-library/run state on top); `lunco-terrain-bake::worker_client` composes it for the DEM bake — so the transport is written once and reused, not duplicated.

Each slot owns its worker and event closures. Replacement and pool drop detach
handlers, terminate the worker, and release its callback captures. A failed
replacement leaves an empty slot. An executing owned wasm-bindgen closure remains
alive until its invocation returns, allowing replacement within an unborrowed
error callback. Generic browser `worker_lifecycle_` tests cover repeated
replacement, active-callback replacement, failed recovery, and pool drop;
compile both consuming browser worker paths when changing this transport.

---

### Simulation Engine

**`lunco-celestial`**
Headless celestial semantics. Owns the canonical natural-body catalog and named semantic reference frames, the typed f64 `FrameTree`, body-fixed rotation, geodesy, Kepler propagation (with a secular J2 drift for bodies whose catalog entry has one), and the `EphemerisResource` abstraction. It has no scene hierarchy, BigSpace, terrain, rendering, or UI dependency. The analytic natural-body provider lives in `lunco-celestial-ephemeris`.

**`lunco-celestial-spatial-core`**
The lightweight ECS boundary for celestial spatial facts. It owns the semantic
frame-to-grid index, canonical site/body-fixed pose query, ENU surface-frame
helpers, scene body declarations, model-owned orbit declarations, orbital-view state, the cached local gravity
fact, celestial Sun presentation state, the solar-tracking marker, and the
published `LinkNode`, `LinkState`, `LinkGeometryState`, Wi-Fi, peer, and
occluder components consumed by cameras, avatars, networking, scripting,
telemetry, USD projection, and UI. It depends only on the semantic celestial
package, generic spatial coordinates, and the Bevy/BigSpace types required by
those contracts. It does not install a celestial runtime or pull terrain,
globe, link solving, imagery, trajectory sampling, cadence, or asset
integration. Scene-authored spacecraft motion stays in standard USD transform
time samples and uses the generic USD animation adapter.

**`lunco-celestial-spatial`**
Bevy/BigSpace runtime adapter for `lunco-celestial`. Owns scene hierarchy and grid projection, gravity derivation, surface placement, standing `heightReference = "terrain"` anchors on the DEM, SOI migration, orbits supplied by a connected model, body-demanded native planetary contact coverage, globe/imagery integration, tick-boundary physical body/irradiance sampling, cadence-gated rendered body and solar projection, links, cadence, and runtime commands. `CelestialScenePlugin` builds and places the scene, the semantic sun, body visuals, imagery and globe LOD from the shared `CelestialTime` sample and reads no simulation input, so a presentation World installs it; `CelestialPlugin` adds the site physics binding, gravity, physical sampling, globe collision, terrain curvature, solar-frame poses, links and the celestial queries. It publishes link class declarations through the backend-neutral co-simulation initialization schedule before connected solver admission. Globe tiles, terrain, stations, and links share the body's single body-fixed grid; the celestial child of the tick root supplies their boundary epochs and the presentation `CelestialTime` snapshot. Consumers that need only shared frame or surface facts should depend on `lunco-celestial-spatial-core`; hosts that install celestial runtime behavior use this package.

**`lunco-celestial-ephemeris`**
Analytic natural-body ephemeris provider for `lunco-celestial`. Pulls in `celestial-ephemeris` (VSOP2013 + ELP/MPP02), `celestial-time`, and `celestial-core` (none of which build on Windows MSVC). Apps that need real natural-body positions add `EphemerisPlugin`, which overwrites the default `EphemerisResource`; scene-authored motion remains standard USD animation.
The provider owns exact-epoch final-position and native heliocentric ICRF operand
reuse; every epoch bit-pattern change invalidates both caches without changing
the analytical formulas or their f64 composition order.

**`lunco-environment`**
Position-dependent environmental state (gravity, atmosphere, radiation, etc.). Uses a provider-consumer pattern to compute local conditions for each entity based on its proximity to celestial bodies and their specific environment models. `EnvironmentLightingPlugin` projects the semantic sun onto the scene's authored light and owns earthshine and decides which Sun each terrain shadow image is for (`lunco-render-bevy` draws it); a presentation World installs it. `EnvironmentPlugin` adds gravity and the solar, sight-line and probe sources published to cosimulation.
Flat gravity admits only missing spatial fields between owner invalidations;
surface gravity selects linked consumers and existing fields, retaining
native-position change detection and body-relative math.

**`lunco-terrain-core`**
Projection-agnostic terrain LOD spine. Provides quadtree-CDLOD tile selection, budgeted restricted-cover evolution with mandatory subtree protection and hysteretic refinement exchange, tile-grid math, the `HeightSource` trait and conservative `HeightEnclosure` scalar/affine contracts for composed modifiers. Pure (std + serde only) with no bevy/avian/DEM/sphere dependency, so it is shared by both the planar DEM streamer (`lunco-terrain-surface`) and the cube-sphere planetary tiler (`lunco-terrain-globe`).

**`lunco-terrain-globe`**
Whole-body cube-sphere geometry at orbital/planetary scale: balanced multi-focus quadtree selection, canonical f64 tile/cutout/collar geometry, its explicit GPU mesh adapter, and `big_space` tile identities. Native contact residency belongs to `lunco-celestial-spatial`; the DEM collider ring belongs to `lunco-terrain-surface`. The "globe" projection of the terrain family; pairs with `lunco-terrain-surface` (local DEM ground) over the shared `lunco-terrain-core` LOD spine.

**`lunco-terrain-surface`**
Local high-detail DEM ground terrain at surface scale: `TerrainSurfaceChange` carries the replaced/current oracle identity and dirty bounds through visual tiles, the collider ring, static collider rebuilds, and derived maps; physics retains its authored lattice and cache contract. Each consumed camera owns a restricted visual cover, projected error metric, stitch/morph context and readiness, sharing source-keyed mesh bakes. Visual sampling is independent of the physical lattice; regional extent expansion preserves metric finest spacing. Also owns per-node actual-lattice geometry/envelope caching, camera-driven world-aligned incremental normal clipmaps and measured-raster error hierarchies, nearest 3D camera distance through the shared `big_space` frame, and `big_space` per-tile anchoring and the layered color pipeline. Runtime imagery drapes (`SetTerrainImagery`, `TerrainImagery` query) reproject dated georeferenced bands onto the terrain's crop and publish NDVI/reflectance on the overlay layer, or with a `target` onto a site-anchored prim's mesh through its UVs (no DEM needed). Named raster layers (`LoadRasterLayer`, `UnloadRasterLayer`, `RasterLayer` query) hold georeferenced bands as `lunco_geotiff::GeoRaster` and sample them at latitude/longitude points in any site-anchored scene, with or without a DEM. The "surface" projection pairs with `lunco-terrain-globe` over the shared `lunco-terrain-core` LOD spine. `TerrainVisualSource` carries a built terrain's oracle and visual settings to a presentation World that renders without building the DEM.

Wired environment probes receive sampled Sun visibility and physical irradiance
from this owner before cosimulation propagation. Certified f64 terrain queries
reuse bounded surface-revision-scoped cell enclosures; selected equipment
proxies use the physics owner’s f64 shape BVH. See the
[physical illumination contract](architecture/terrain-layered-rendering.md) for
USD sampling, optical collections, required inputs and Modelica consumers.
Typed camera sphere sweeps against the composed terrain resolve navigation
independently of the physical collider ring, with contact, initial-overlap and
unavailable results distinguished. Camera movement does not add automatic lift.

**`lunco-terrain-bake`**
The pure (bevy/avian-free) DEM bake pipeline, factored out of `lunco-terrain-surface` so the SAME code runs on native and in a browser Web Worker: GeoTIFF decode → native crop → optional coarse-preview resample → crater stamp → `HeightGrid` (`bake_grid`/`finish_bake`), plus the serializable `DemBakeJob`/`StampSpec`. On native `lunco-terrain-surface` calls it inside an `AsyncComputeTaskPool` task; on wasm — where that pool runs on the page's main thread and the ~40 MB decode + crater stamp froze the tab — it dispatches to the `dem_worker` companion binary over `lunco-worker-transport`, which decodes once then streams a coarse preview (`COARSE_RES`) and then the full native grid back (coarse-then-full progressive). Only the avian collider + Bevy mesh derive stays in `lunco-terrain-surface`, where those types live.

**`lunco-obstacle-field`**
Procedural crater + rock field generation for rover testing. Produces LOD-aware obstacle distributions usable as mobility test grounds.

**`lunco-cosim`**
Multi-engine simulation orchestrator. Wires named outputs from one engine (e.g., Modelica) to named inputs of another (e.g., Avian physics) via `SimConnection` components, following FMI/SSP causality. Owns the built-in `PortRegistry` backends: rigid-body state (position/velocity/attitude/rates + force/torque/mass-props), revolute/prismatic joint motors (`angle`/`displacement`), and USD-authored sensors (IMU, range, contact), including their authoritative port metadata. Avian forces are applied through the typed-port spec table (`AvianGroup`/`AvianPort` + `PendingForces`), not a bespoke `AvianSim` struct.

**`lunco-cosim-core`**
Backend-neutral co-simulation contract package. It owns participant, connection,
diagnostic, typed-port, control-hold, force/torque actuator, and realtime-safety
contracts, shared connector constants, connection binding state, and generic
fixed-step schedule anchors. The generic control relationship is owned by `lunco-control-core`, so
co-simulation consumers can use it without making the control contract part of
the co-simulation package. Its `SimComponent` input/output maps use the shared
`lunco-port-core::ScalarPortMap` contract. Its borrowed `upsert_samples` operation serves named scripted snapshots.
Modelica publication prepares inventory-to-port bindings and publishes by retained
slots. Registry leases validate instance, topology and complete precedence-prefix
contracts; transaction duplicate detection uses resolved storage identity.

**`lunco-experiments`**
Backend-agnostic experiment / batch-run registry. Models a single Fast Run as a first-class artifact (params, bounds, trajectory), decoupled from any one solver via the `ExperimentRunner` trait that another crate plugs in. `RunStatus` is `Pending → Queued → Running { t_current } → Done { wall_time_ms } | Failed { error } | Cancelled`; `RunBounds` carries start/stop/interval; parallel runs schedule across a worker pool. Only validated complete trajectories enter retained result storage.

### Vessel Control & Hardware

**`lunco-mobility`**
Physics models for surface mobility and traction — the parameterized substrate (a vehicle is a USD file, not a Rust struct). Raycast wheel model with contact-plane traction (supports leaning single-track bikes), suspension (spring-damper), generic authored drive/heading output realization, and a soft rocker-bogie `DifferentialCoupling`.

**`lunco-control-core`**
Generic control contract package. It owns `ControlLink`, the typed
`AcquireControl`/`ReleaseControlSource` relationship commands, the shared
`UserIntent` vocabulary, authored intent-to-port bindings, input state, egui
focus gating, the bounded semantic-edge trace, and the per-tick
`SimulationInputOrderAllocator` shared by admitted input producers. It is the
single contract used by raw input translation, embodiment behavior, editor tools, API/Rhai
simulation, and vessel control; the generic engine substrate remains in
`lunco-core`.

**`lunco-interaction-core`**
Scene-derived cursor-mode flags and armed script-tool names implement
`SceneResource`; their owning hosts initialize them with scene cleanup.
Small cross-runtime cursor-interaction contract package. The editor publishes
`DragModeActive` and `GizmoDragging`; camera, possession, and follow runtimes
consume those contracts to stand down during a transform drag. Its
`ScenePointerPolicy` is projected from the registered
`LunCoPointerInteractionAPI`. The authored scene router consumes route,
selection, possession and unclaimed activation using these facts. Keeping these types here
prevents the camera runtime from depending on the high-fan-out `lunco-core`
package and keeps editor implementation details out of consumers.

**`lunco-avatar`**
Headless-safe local-avatar runtime. Implements control authority, scene
control transactions and a read-only possession-target query consumed by the
scene-leased pointer router. A camera-bound possession emits a
typed camera subject-binding event; the camera realization owns the spatial
pose and mode transition. Avatar-specific semantic input projection lives in
`lunco-avatar-input`; generic camera mode exclusivity, the
one-writer easing rule, input policy, clip-plane math, and free-flight/surface
pose writers live in `lunco-camera-runtime`/`lunco-camera-core`; celestial
orbital placement and surface/orbit lifecycle live in `lunco-avatar-camera`;
optional egui presentation is supplied by `lunco-avatar-ui`. The viewport
reconciler in `lunco-usd-bevy-camera` owns which camera is shown.

**`lunco-embodiment-core`**
Backend-neutral embodiment role package. Its `roles` module owns the
`Embodiment`, `LocalEmbodiment`, and `RemoteEmbodiment` markers plus the derived
`TheLocalEmbodiment` lookup and its single-claim hooks. It also resolves an
explicit embodiment request against that authoritative local role. Product
policies and camera, control, notification, and scene adapters compose around
these roles.

**`lunco-notifications-core`**
Transient notification package. It owns the typed `ShowNotification` command,
its observer and the `ScreenNotifications`/`Toast` queue.
`NotificationSurfacePlugin` publishes the queue as the `notifications` exposure
namespace, which `assets/ui/notifications.html` shows in LunCoSim and Lunica.

**`lunco-avatar-camera-core`**
Avatar-specific camera transition contract package. Owns the BigSpace-backed
`OrbitViewReturn` snapshot, transient `OrbitViewHistory`, `OrbitUserInput`,
orbit arrival markers, and shared surface/orbit handoff constants. Generic
camera consumers use `lunco-camera-core` without acquiring these avatar-only
frame and restoration types.

**`lunco-avatar-input`**
Avatar-specific semantic input runtime. It converts the shared `Look`, `Zoom`,
`Pause`, and `Cancel` intents into camera input and avatar actions, including
OS scroll-unit normalization and egui/editor ownership gates. It is a
production runtime package, not a test-only boundary; possession and session
authority remain in `lunco-avatar`.

**`lunco-avatar-camera`**
Avatar-specific camera realization package. Its `AvatarCelestialCameraPlugin`
owns typed subject-binding and release restoration, `FollowTarget`, BigSpace
orbital placement, pending-focus realization, focus/return transactions,
interactive-camera initialization, vessel spring-arm follow, collision-aware
free-flight/surface locomotion, and live-pose surface/orbit scroll handoffs for
avatar entities. Generic celestial surface-frame publication remains in
`lunco-camera-celestial`, while control authority and scene interaction remain
in `lunco-avatar`.

**`lunco-avatar-policy`**
Owns the generic workspace-setting interpretation for avatar soil collision and
the runtime's measured collision shape. Both the movement runtime and avatar UI
read this package directly; it has no dependency on the avatar implementation.

**`lunco-camera-core`**
Backend-neutral camera contract package. Owns reusable camera behavior
components, shared smoothing defaults, pure frame/zoom/movement/clip-plane
math, camera-mode transition state, pose-input accumulators, the typed camera
commands (`FocusTarget`, `FollowTarget`, `ReturnFromOrbit`, and
`SetCameraInput`), the `PendingFocus` request, camera transaction diagnostics,
the deterministic authored-camera display-label projection, and the
`camera.default_presentation` hook identifier. It does not choose an
embodiment, a camera source, or an authored behavior policy.

**`lunco-camera-runtime`**
Generic interactive camera realization package. Owns the exclusive camera-mode
hooks, the one-writer interaction-easing rule, frame-handoff rebasing,
free-flight/surface pose writers, persisted `CameraInputSettings`, and the
`SetCameraInput` command over `lunco-camera-core`, including persisted
clearance-based orbital look response settings and the orbital-return
transition duration, with a one-time migration from the legacy surface
sensitivity defaults. It is reusable by avatar,
inspection, and other authored operators; source-specific frame production
remains with the calling runtime, while Rhai can author presentation policy
through the command surface.

**`lunco-camera-celestial`**
Celestial spatial adapter for the generic `SurfaceCameraFrame` contract and
adaptive perspective clip planes. It resolves body-fixed ENU bases and
celestial bounds from live BigSpace poses, keeping those conversions out of
generic camera and avatar interaction packages. Avatar-specific orbital
placement is owned by `lunco-avatar-camera`.

**`lunco-avatar-ui`**
Optional egui presentation adapter for `lunco-camera-core`,
`lunco-embodiment-core`, and `lunco-avatar-policy`. It owns the avatar status
panel, camera/name-tag overlays, and the Avatar settings row.
The application UI shell adds it explicitly when avatar presentation is
enabled; headless avatar consumers do not compile it.

**`lunco-hardware`**
Generic physical sensors that bridge `Port` values to the `avian3d` physics engine, and the external watches in `external.rs`. `WatchModbus` polls Modbus RTU holding registers (function 0x03) or input registers (0x04, `registers = "input"`) on every serial port whose name starts with its `prefix`, with the given baud and parity (`none`, `even`, `odd`); an unknown parity or register kind and a period outside 20–60000 ms are rejected. It reads through the `serialport` crate on Linux, macOS and Windows: a `/dev/` path (`/dev/ttyUSB`, or a stable `/dev/serial/by-id/usb-…` link that is found again after a replug) or a `COM` name. `WatchSerialLines` reads the text lines a device prints on such a port, for example an Arduino, and sends each line once in a `serial.lines` event with its receive time, its number, and the connection it came from; without new lines an event still reports the port twice a second. The Rhai tool `serial_feed` (`assets/scripting/tools/serial_feed.rhai`) writes those lines to a feed model's live inputs. A port the user may not open reports the device's owning group and the `usermod -aG` command to join it; `WatchJson` fetches HTTPS JSON and `OpenWebPage` opens a page, each only on a host the Twin declares in `twin.toml` `[network]` (`fetch_hosts`, `page_hosts`): exact host, https only, no redirects. A Twin script is held to its own Twin, any other caller to the active Twin. Recent Events lists a Twin's declared hosts when it opens; malformed entries are `twin-network-host-invalid` findings. Each watch runs on its own thread until its `Unwatch…` command ends it, it is reconfigured, or the Twin whose script started it closes (`TwinClosed`). A serial port is held exclusively (on Unix an exclusive `flock` plus `TIOCEXCL`, on Windows an exclusive COM open) while a watch reads it; a second reader gets an error naming the port in that port's snapshot entry. Gates: `luncosim test --scene scenes/tests/hardware_watch_lifecycle.usda`, `soil_probe_feed.usda` for `serial_feed`, and the editor test `twin_network_hosts`.

**`lunco-input-core`**
Shared input settings and projection. It owns the persisted `InputBindingsSettings`
section and composes `SceneInputBindings` into the non-persisted
`ActiveInputBindings` snapshot before input processing. Every UI, avatar,
controller, injection and Rhai consumer reads that snapshot. Semantic labels,
pointer-chord resolution, command-chord parsing/collision resolution and Leafwing
`InputMap` construction share this owner. Twin command or semantic collisions
displace the global effective chord and publish one warning per changed conflict
snapshot, without overwriting persisted global preferences.
`lunco-luncosim-simulation` admits application defaults and active-Twin overrides
from each scope's declared `input_bindings` document through `JsonAssetScopeChanged` and
publishes the admitted `ApplicationInputBindings` snapshot for Restore default.
`lunco-input-core` composes the user's settings over that snapshot in every
World that installs `InputBindingsPlugin`; the split window mirrors the
simulation's `ApplicationInputBindings` and `SceneInputBindings`, so the
keyboard-reading window uses the same keymap as simulation Rhai.
The contract crate has no compiled-in asset path or product keymap.

**`lunco-input-ui`**
Optional egui adapter for the shared input state. It owns the input overlay
settings and rendering, but no raw-device translation or vessel actuation.

**`lunco-controller`**
Specialized vessel-control adapter. It converts semantic `UserIntent` actions
into authored `SetPorts` writes, applies authority/session rules, and provides
the generic window-input injection path. It consumes `lunco-input-core` rather
than owning a second keymap.

---

### USD Integration Layer

**`lunco-usd-document`**
Headless authored OpenUSD document/layer substrate: `UsdDocument`, authoring
state, typed operations, layer identity, and edit history. Reusable authored
data lives in `lunco-usd-data`, authoring and schema helpers in
`lunco-usd-authoring`, and `StageRecipe` in `lunco-usd-compose`. It has no
runtime projection, command observers, physics, rendering, or UI dependency.
`StageRecipe::content_closure` freezes a complete fetched closure as sorted
canonical layer identifiers with CIDv1 raw/SHA-256 content identities and an
explicit session-layer identity. Missing root/session bytes and unresolved
dependencies fail the snapshot. `lunco-usd-compose::open_recipe` consumes the
captured bytes through the shared native stage factory.

**`lunco-usd-data`**
Reusable render-free authored USD data contracts: stage metadata, unit and
up-axis conversion, and composed-value readers. It is the lower boundary for
readers that need USD conventions without the document lifecycle or authoring
registry.

**`lunco-usd-authoring`**
OpenUSD authored-layer operations and schema registry. It owns path-addressed
authoring, USDA conversion, reference/list-op helpers, native schema registration,
and derived inspector/unit metadata without owning document identity, journaling, runtime composition, or
UI.

**`lunco-usd-core`**
Headless typed USD operation, assembly, edit-session, and edit-policy
substrate. It owns `ApplyUsdOp`/`ApplyUsdOps`, disposable
`ApplyUsdTransientOps`, and operation lowerings, while depending on the
document package for authored-layer state.

**`lunco-usd-commands`**
Headless USD document and authoring command boundary. It registers the USD
document kind, owns the single USD `OpenFile` observer and document lifecycle,
and lowers typed USD commands through the canonical journal path. Scene
admission, Twin-backed stage loading, and live document projection belong to
`lunco-usd-bevy-runtime-core`, so document-only hosts can use this package
without the complete visual/simulation bundle. Public query-provider
registration belongs to `lunco-usd-queries`.
The command owner prepares new composition dependencies through bounded core
work admission before its original atomic journal commit. Its registered scene
resource retires pending callbacks, receipts, holds and weak result destinations;
only its monotonic operation identities have application lifetime.
A root `ReplaceSource` can recover an uncomposable current source: it prepares
the candidate's dependency closure, checks candidate structure and composition,
and commits only after those checks pass.

**`lunco-usd-queries`**
UI-free public query providers for the USD document boundary. It owns
`InspectUsdDocument`, `InspectUsdEditSession`, `ResolveUsdTarget`, and
`SyncUsdDocument`, and its `UsdQueriesPlugin` registers them beside their
implementations. The providers read the authoritative document registry,
edit-session state, journal, and mounted stage without depending on runtime
orchestration or UI presentation. Their public query contracts are tested
through the production scene gates in
`assets/scenes/tests/usd_query_api.usda` and
`assets/scenarios/tests/usd_query_api.rhai`; proposal-query coverage is shared
with the assembly editor proposal gate.

**`lunco-usd-bevy-runtime-core`**
Headless-safe scene runtime boundary. Structural deltas reconcile the running
projection and all preview roots through one indexed projector; subtree refresh
updates every stage/path instance. These are engine ownership invariants, not
changeable selection policy. Installs scene admission, Twin-backed
stage loading, live document-to-stage projection, coalesced stage-change
path/generation publication, stage- and subtree-scoped visual completion, authored control/program projection, scene
commands, and the stage terminal-outcome contract.
The scene runtime supplies the host's USD file-open route for mounted
documents, external Twin selection, and asset scene addresses.
`ResetSceneRuntime` keeps the active Twin and mounted stage while rebuilding
scene-owned runtime state.
`RestartScene` reads and parses doc-backed sources asynchronously before
teardown and rejects stale document/mount leases before commit. Default Twin admission
parses the exact source revision and serializes the restored persistent
document snapshot through native `AsyncWorkAdmission`; it validates source text
and document generation before committing. Runtime sidecar restore remains
synchronous, and wasm worker transport is not installed here. It does not assemble the complete visual,
diagnostics, physics, simulation, or document-command bundle.

**`lunco-usd-bevy-runtime-persistence`**
Twin-scoped runtime-overlay persistence boundary. It installs the opt-in
document-open/document-change observers and restores or stores the generated
USD runtime layer through `lunco-storage`; it does not own scene projection or
UI policy.

**`lunco-usd-bevy-authored-runtime`**
Reusable authored-behavior adapter. It attaches generic control bindings and
`LunCoProgramAPI` runtime state after visual projection and exposes the same
program refresh operation to live USD consumers. In a World without
`UsdAuthoredRuntimePlugin`, such as the window World, that operation does
nothing: such a World receives the programs the simulation resolved.

**`lunco-usd-bevy-scene-ports`**
Reusable Bevy scene-property port backend. It exposes connected light channels
and transform components as writable simulation sinks, owns the port-surface
lifecycle markers, and is installed explicitly by the aggregate USD runtime.

**`lunco-usd-bevy-runtime`**
Application-level composition boundary. Installs the visual USD projector,
visual diagnostics, Avian physics, USD simulation, document commands, and
`lunco-usd-bevy-runtime-core` as the standard runtime bundle. Hosts that need
authored Modelica/Rhai participants enable the package's `cosim` feature;
applications that need only scene admission and live projection can depend on
the core package.

**`lunco-usd-geometry`**
Render-free reusable geometry substrate for USD projections: USD BasisCurves
evaluation, NURBS curves and patches, trimmed-domain tessellation, and
rotation-minimizing curve sweeps. Its heavy numeric dependencies are isolated
from stage and camera policy so evaluator changes do not rebuild unrelated USD
runtime code.

**`lunco-usd-bevy-stage`**
Renderer-independent composed-USD stage boundary. It owns the
`UsdRead`/`StageView` contract, resolver-backed composition, `UsdStageAsset`
loading, canonical stage ownership, authored-layer readers, instance identity,
projection plans, standard material/purpose/variant readers, transform and unit
decoding, canonical f64 body-local mounts through `lunco-core::DTransform`,
authoring helpers, and the stage integration tests. Projection plans
capture the native stage's composed namespace, bindings and root opinions
directly. Within one immutable snapshot they reuse native surface-terminal
results by resolved material path. Runtime referenced entities read the canonical
scene stage. It deliberately contains no runtime projection systems.
`admitted_recipe` captures its owned resolver closure with native root/session
identities. `recipe_snapshot` adds separate changed-layer `Sdf Data` snapshots;
the worker encodes those layers through the authoring owner's native codec
selection before preparing a generation-fenced projection plan.

**`lunco-usd-bevy-core`**
Focused runtime projection mechanisms built on `lunco-usd-bevy-stage`. It owns
authored animation, live edits, mount coordination, point instancers, and
executable program runtime. Consumers import stage facts from the stage crate
and runtime mechanisms from this crate; the boundary has no compatibility
re-export layer.

**`lunco-usd-bevy-scene`**
Render-free ECS contract between USD projection domains. It owns `UsdPrimPath`,
its lifecycle-maintained `UsdPrimIndex`,
`UsdSceneProjected`, `UsdSceneRoot`, `UsdPreviewOnly`, `UsdAnimated`, the
projection ordering boundaries, the generic `UsdSceneProjectionReset` and
coalesced `UsdSceneChangeBatch` path/generation message,
visual-split markers, and the
stage revision/ancestry helpers, authored billboard contracts, and the runtime
namespace visibility owner (`RuntimeVisibilityOverride`, indexed subtree
reconciliation and native Imageable opinions). `SetSceneView` consumes that
owner; interactive `SetObjectProperty(visible)` is a `SetSceneView` write. It also owns the shared
USD primitive and indexed-mesh readers and the composed collision/placement envelope readers in
`lunco_usd_bevy_scene::collision` (`collision_aabb`, `prim_geometry_aabb`, and
`ObjectAabb`). Avian, terrain, and other headless projections depend on this
package without depending on the visual mesh/camera/light adapter; the visual
crate uses the same contract when it binds presentation components.

The package's `UsdScenePlugin` installs the render-free stage revision and
failed-mount lifecycle systems. `FailedSceneLoad` is consumed by scene
transactions, so headless simulation does not depend on visual diagnostics.

**`lunco-usd-bevy-twin`**
Shares the stage owner's `DocumentStageInputs` index with its document source
leases so cached asset reloads consume current native inputs. The index holds
weak readers; the document projection lease owns publication and retirement.
Render-free Twin/document projection state shared by headless runtime,
authoring, terrain, validation, and UI adapters. It owns the
`DocBackedTwinScenes` lease map, the exact stage-asset/document lease resolver,
`UsdDocumentUserOwned`, `LiveRebuildExempt`, and the event-driven
`TwinProjectionWake` signal. It depends on the stage-asset identity and asset
path contracts, but it does not load or compose USD stages and does not depend
on the command/runtime boundary.

**`lunco-usd-ui`**
Interactive USD browser and document presentation. Owns workbench sections, loaded-stage and scene-file views, browser dispatch, Save-As picker integration, the File-menu entry and save dialog of `ExportScene`, and UI status/placeholder adapters while consuming the document and projection APIs from `lunco-usd-commands`. Add `lunco-usd-viewport-ui` when an application needs the render-heavy preview surface.
The physical scene-file closure section is native-only; browser hosts retain
the indexed Twin file browser and loaded-stage sections.
Its roots come from file-backed USD documents whose existing pinned owner is in
the active runtime scope. Closing a Twin hides its retained documents; reopening
the same folder cannot reassign their retired owner. Application roots return
when no local or replicated Twin is active.
`SceneFilePreparation` owns one native I/O task and one coalesced latest request,
admitted through `AsyncWorkAdmission`. Inputs pin document identity/owner and
generation, active replication, traversal limits and the immutable
`TwinRootsSnapshot` revision. Publication revalidates those facts and the
request sequence. Active Twin closure and scope retirement clear rows and
release pending/coalesced preparations immediately; document closure also
removes its published loaded-stage row immediately. Snapshots resolve authored
logical source names through the current mount. A same-scope refresh keeps valid
rows until replacement succeeds. Admission/preparation failure is visible and
terminal for that request; changed inputs or explicit Refresh may admit new
work. The permit remains held until completion is consumed or the task ends.
Traversal budgets and errors are defined in the
[dependency-closure contract](architecture/16-document-identity-and-collaboration.md#dependency-closure-separates-asset-traversal-from-usd-interpretation).

**`lunco-viewport-core`**
Renderer-independent main-scene viewport contract. It owns the explicit active
camera binding, visibility, monotonic initial-scene preparation start, and layout
for window or image outputs. It owns the physical-pixel `PanelRect` value passed
across render, scene and editor packages without coupling them to egui or the
Workbench shell.

**`lunco-usd-viewport-core`**
Render-independent USD preview contracts. It owns preview/session/view
identities, document-backed projection state, camera pose math, preview
commands, inspection settings, selection resolution, and typed measured-
viewport/click/orbit events. It also owns the shared drag policy, including
primary/middle pan, secondary orbit, Shift+secondary pan, and gizmo capture.
It does not own offscreen images, egui textures, render cameras, or viewport
panels, so USD editors and headless adapters can consume the state without
linking the render-heavy surface.

**`lunco-usd-viewport-ui`**
Workbench presentation adapter for the USD preview. It owns the egui viewport
panels and translates panel geometry/pointer gestures into the typed runtime
events. It installs the presentation-only `InspectUsdViewport` and
`InspectUsdInspectionPresets` query providers. Preview/session state, offscreen
images, render cameras/lights, projection binding, and typed commands come from
`lunco-usd-viewport-runtime`; this package does not own Twin-browser lifecycle
or document navigation.

**`lunco-usd-viewport-runtime`**
Render runtime for document-backed USD preview sessions. It owns preview
lifecycle, offscreen images and egui texture registration, render cameras and
lights, exact-stage consumed-generation readiness, render budgets, preview commands, measurements,
and pointer-event handling. Restored tabs keep their view state and request a
stage lease on first visibility or an explicit open. Presentation query providers live in
`lunco-usd-viewport-ui`; the runtime does not register API queries or
workbench panels.

**`lunco-usd-bevy-camera`**
Render-free camera adapter built on `lunco-usd-bevy-stage` and
`lunco-usd-bevy-core`,
`lunco-usd-bevy-scene`, and the shared curve evaluator in
`lunco-usd-geometry`. It maps standard USD `def Camera` prims to camera intent,
handles rover-mounted, aimed and cinematic camera poses (the local vertical comes
from `lunco-celestial-spatial-core`, the body behind a declaration from
`lunco-environment`), and owns camera selection plus the single-authority viewport reconciler. It contains no visual projection and
does not own BasisCurves geometry math.
Camera-path gate and playback entities are linked descendants of their source
curve, so source retirement reclaims them while shared clocks survive.

**`lunco-usd-bevy`**
Visual OpenUSD bridge built on `lunco-usd-bevy-stage`,
`lunco-usd-bevy-core`,
`lunco-usd-bevy-mesh`, and `lunco-spatial`. It maps USD prim hierarchies and visual facts into Bevy
entities/components and orchestrates async mesh and render-intent projection.
It consumes the native SDK's checked effective-visibility enum through the
stage reader; the scene contract owns the reflected terminal failure marker.
Authored controls and generic executable programs belong to
`lunco-usd-bevy-runtime-core`; scene-property port surfaces belong to
`lunco-usd-bevy-scene-ports`, not this visual adapter. The
visual plugin installs the camera and light adapters at its integration boundary;
`lunco-render-bevy` supplies the concrete render pipeline. Parametric
NURBS/lathe definitions and their mesh regeneration live in the independent
`lunco-usd-bevy-lathe` package, which this crate uses directly rather than
re-exporting. Add `lunco-usd-bevy-animation` when authored `timeSamples`
playback is required. See
[`17-view-and-intent.md §6`](architecture/17-view-and-intent.md).
Headless consumers import stage facts and runtime mechanisms from their owning
packages directly; this visual adapter is not a compatibility facade for the
headless API.

**`lunco-usd-bevy-animation`**
Render-free USD animation adapter built on `lunco-usd-bevy-stage`,
`lunco-usd-bevy-core`, `lunco-usd-bevy-scene`, and `lunco-spatial`. It owns time-domain binding, animation topology plans,
and per-frame sampling of authored transform, visibility, and material intent.
Native material-terminal failures retire the animation marker, hide the affected
projection, and emit the shared `lunco-core::RuntimeError` contract.
It is installed separately from the visual adapter so headless/document
consumers do not compile animation systems unless they need them.

**`lunco-usd-bevy-light`**
Production UsdLux adapter for `DistantLight`, `DomeLight`, `SphereLight`, and
`RectLight`. It owns the authored-light marker, ambient-dome aggregation, the
CPU HDRI projection used by skybox/environment-map components, the computed sky
(`site_sky`, from `lunco_celestial::air` and `lunco_environment::air`), and live dome
refresh after consuming the generic scene info-change boundary. The package
depends on the composed USD reader, the authoring owner's native schema registry
for area calibration, and render intent, but not on the visual
hierarchy/mesh projector, so light-reader changes do not rebuild that package.

**`lunco-usd-bevy-diagnostics`**
Optional visual USD asset diagnostics installed by `lunco-usd-bevy-runtime`. It owns
glTF placeholder hiding/replacement and the CPU-baked labels on visual failure
stubs. The visual projector only emits generic scene markers from
`lunco-usd-bevy-scene`; stage-load failure state itself remains in that
render-free package, so headless scene transactions do not pull in this crate.

**`lunco-usd-bevy-lathe`**
Production parametric NURBS/lathe projection. It retains the authored surface
definition as reflected ECS components and regenerates the Bevy mesh only when
the definition or graphics quality changes. Its geometry and tests are isolated
from the USD hierarchy loader, so a lathe edit does not recompile the main
visual projection package. It depends on the render-free geometry and intent
packages and uses Truck's `KnotVec::uniform_knot` for generated profile knots.
It has no dependency back into `lunco-usd-bevy`.

**`lunco-usd-bevy-mesh`**
Render-free visual geometry projection for USD built-in primitives, native
`UsdGeomMesh`, `BasisCurves`/`NurbsCurves`, and `NurbsPatch`. It owns mesh
tessellation, quality invalidation, shared analytic primitive preparation in
`src/primitive_assets.rs`, and the low-level geometry/resource tests. See the
[immutable mesh ownership contract](architecture/render-decoupling.md#immutable-primitive-mesh-assets).
The
hierarchy loader retains async projection orchestration and material intent but
does not depend directly on the heavy geometry evaluator stack.

**`lunco-usd-avian-core`**
Core Avian/BigSpace physics-frame bridge. Owns f64 pose synchronization,
rootless collider propagation, active-frame transport/reset, backend admission
validation, lifecycle-driven frame-contract invalidation with independent native
change-tick consumers, and `BridgeShadow`; it does not read USD stages or contain UI
policy. Its bridge tests live with this production package so changing the USD
reader does not rebuild the bridge implementation.

**`lunco-usd-avian-contracts`**
Shared ECS carriers crossing the USD physics, vehicle, readiness, query, and
co-simulation packages. It owns `PendingUsdJoint`, joint-drive data, scene
ownership, dynamic-admission, and physics-projection lifecycle markers.
`InitialPhysicsVelocity` carries the checked USD/joint-seated physical candidate
through dynamic promotion. Its generic invalidation seam lets the live runtime re-arm a
newly composed rigid-body prim without depending on the full USD physics
projector; that projector remains the owner of stage traversal and
authored-fact translation.

**`lunco-usd-avian-joints`**
Reusable native Avian joint boundary. It owns typed joint construction,
joint-pair filtering, disabled initial seating and definition preparation,
solver-island activation, and graph-safe detach for authored USD and synthesized
mechanisms. Initial measurements are available before solver nodes admit the edge.

**`lunco-usd-avian`**
Physics projection for OpenUSD (`UsdAvianPlugin`). Maps `UsdPhysics` schemas —
rigid bodies + mass-properties, all collider shapes, and **all joints**
(revolute/prismatic/fixed/spherical/distance, D6-reduced) with
`UsdPhysicsDriveAPI` motor drive — to normalized Avian joint plans and
body/collider components. It owns the graph-safe stage-reset preparation used
by live USD projection before replacing physical entities. Native joint
construction and lifecycle live in `lunco-usd-avian-joints`, including the
programmatic wheel hinge. It consumes
the separate Avian/BigSpace core bridge. Runtime-only; its Rust tests cover
low-level mechanics with in-memory USDA fixtures, while shipped asset/runtime
assertions are owned by the Rhai scene-test gate. Lint fact extraction is
isolated in `lunco-usd-avian-reader` and `lunco-usd-avian-lint`. USD physics-material decoding is kept in a
separate internal module so changes to surface mapping do not enlarge the root
projection module.

**`lunco-usd-avian-reader`**
Shared composed-USD physics readers used by runtime projection and authored
lint. It converts standard collider schemas, joint schemas, drives, and typed
physics attributes into generic Avian-facing values. It installs no systems,
creates no entities, and owns no runtime or lint policy.

**`lunco-usd-avian-lint`**
Render-free composed-`UsdPhysics` fact producer for the authored Rhai lint
policy. It reuses the authoritative geometry and joint readers from
`lunco-usd-avian-reader`, but keeps lint dependencies and lint-only tests out of
the runtime physics package.

**`lunco-usd-sim`**
Specialized vehicle metadata bridge. Intercepts complex industry-standard vehicle schemas (like NVIDIA PhysX Vehicles) and substitutes them with optimized LunCo simulation models (e.g., Raycast wheels). Its `UsdSimPlugin` is independent from shader intent and the USD cosim translator; the application runtime installs those independent projectors explicitly. `AuthoredSunPlugin` publishes the semantic sun of a scene without a celestial source from its authored `DistantLight`; a presentation World installs it. Direct USD physics lowering remains in `lunco-usd-avian`. Physical wheel contact reuses its shared bound-material reader/projector; the canonical tire curve projection is supplied by `lunco-usd-sim-authoring`.

**`lunco-usd-sim-authoring`**
Render-free composed readers for the standard PhysX vehicle wheel-attachment
topology and gear-drive values. It is shared by `lunco-usd-sim` and
`lunco-scene-validation`, and publishes the typed facts consumed by the USD
Rhai lint policy. Runtime ECS resynchronization remains in `lunco-usd-sim`,
registered through the generic live-edit owner in `lunco-usd-bevy-core`.

**`lunco-usd-sim-core`**
Small production contract package shared by the vehicle and USD cosim
projectors and scene readiness. It owns `UsdSimSet` (including the shader
projection-preparation boundary), native projection's `UsdSimProcessed`, the
coalesced `PendingEntityWork` lifecycle queue, `PendingDifferential` (explicit hinge paths
and the `lunco-physics` stable identity contract), and
`GroundColliderPending`, keeping shared contracts out of either large
implementation crate and allowing scene runners to avoid the full vehicle
projector. The ground readiness flag implements the shared scene-resource
lifetime contract at this owner.

**`lunco-usd-sim-cosim`**
USD-to-cosim translator. `UsdSimCosimPlugin` installs source discovery,
wiring, readiness, telemetry projection, and the Modelica/script participant
exchange independently from vehicle realization. It owns the GeoTIFF band asset
that dataset prims sample, so geodesy stays out of the shared asset runtime. Wiring facts are cached by
composed generation and instance, with unchanged runtime edges retained across
unrelated endpoint arrivals. Source edges preserve the authored prim and named
port; the shared port registry selects the producer, including child-backed
imperative outputs. Vehicle output preparation in `lunco-usd-sim` uses the shared
composed program classifier and excludes solver-owned outputs from imperative
port allocation. Cosim prim source discovery and Python readiness share a
lifecycle-coalesced pending-prim set and the `UsdSourcedCosim` discovery marker,
independently of native projection completion. Pending Modelica source admission
reuses Bevy's system-local query state across updates and scene replacements.
Loaded source declarations are published before causal input admission. The same
owner captures stalled Modelica feedback after wiring settles and synthesizes its
initial composite through a required typed Rhai hook. The shared clock-free
`SimulationCompletions` schedule admits checked interface and initializer
results and certifies live observations at t=0 before releasing readiness. See
the [coupled admission contract](architecture/20-domain-modelica.md#coupled-initial-admission).
Standalone Modelica programs consume `UsdSceneProjectionReset` before
rediscovery, delegating worker and observation retirement to Modelica component
teardown. Source admission rejects an absent runnable target at this owner.
Generic scene commands and mount/teardown mechanics live in
`lunco-usd-bevy-runtime-core`; `sync` owns the
fixed-step port exchange and authored event projection. `datasets` publishes
`LunCoDatasetAPI` constants, time series, rasters and live values as participant outputs
and names replayed files in the session capture. Its optional API query
providers live in `lunco-usd-sim-cosim-api`.

**`lunco-usd-sim-cosim-api`**
Optional API query providers for the cosimulation runtime: uniform ports,
causal traces, cosimulation status, binding status, scene-camera audits, and
broken-connection diagnostics. API-enabled composition installs this package
alongside the runtime; default cosimulation hosts do not inherit its direct
`lunco-api`/JSON serialization edge.

**`lunco-usd-sim-domain`**
Render-free USD domain projection. It reads composed component-network facts,
resolves Modelica member classes through a source-to-root dependency index,
waits for all referenced classes to settle before synthesis, invokes authored
Rhai synthesizers, and publishes generated Modelica sources. Its
`DomainProjectionSettings` bounds main-thread discovery by time and item count,
and initial, clock-held result
publication; live replacements keep their single-network boundary.
Generic force/torque actuator lowering belongs to `lunco-usd-actuation`, while
USD wiring and participant lifecycle belong to `lunco-usd-sim-cosim`. Optional
generated-source API queries are provided by the separate
`lunco-usd-sim-domain-api` package.

**`lunco-usd-sim-domain-api`**
Optional API query providers for the generated Modelica source projection. The
package is installed only by API-enabled runtime composition, keeping the
render-free domain projector's direct dependency set independent from
`lunco-api` and `serde_json`.

**`lunco-usd-sim-celestial`**
Independent render-free projection of USD-authored celestial and connectivity facts. It converts anchors, orbits, link nodes, occluder extents, and reflected-light declarations to `lunco-celestial` components. Its separate package boundary prevents celestial authoring changes from rebuilding the vehicle and cosimulation projector. `SceneTimeSelectionPlugin` runs the `scene.time.select` policy when a scene transition completes; only the simulation installs it, and a presentation World mirrors the selected scene time.

**`lunco-usd-sim-shader`**
Independent render-free `UsdShade` material-intent projection. Its
`UsdShaderPlugin` owns shader resolution invalidation, shader-port registration,
and the `ShaderLook` projection; `lunco-render-bevy` remains the only material
binder. Named and resolved scalar ports share one live-slot reader with exact
integer widening to f64. Runtime port keys are the exact published WESL names;
USD material parameter projection owns the authoring spelling conversion.
The application runtime installs it beside `UsdSimPlugin`, so shader
authoring changes rebuild this leaf without rebuilding the vehicle projector.

**`lunco-usd-sim-telemetry`**
Independent render-free recorder for post-step Avian rigid-body and wheel state. Only dynamic and kinematic bodies publish; a static body (standalone collider, terrain, `physics:rigidBodyEnabled = false`) has the authored pose and no kinematics, its contacts are reported on the moving body that touches it, and a value of a static prim is declared with `LunCoTelemetryAPI`. It samples one joined body query, retains dense channel IDs and recording capabilities through the shared signal registry, and consumes the physics-owned completed acceleration measurement without a second derivative cursor; telemetry changes are isolated from USD schema projection.

**`lunco-materials`**
Custom shader appearance **intent** — **render-free**. Holds `ShaderLook` (a `.wesl` path + open authored `dyn_params` + named texture layers) and slot-backed live shader inputs through `lunco-port-core`, the WESL-reflected `ParamSchema` (parameter names/ranges/defaults are parsed from each shader's own `struct Material` — **none are hardcoded in Rust**, so adding a parameter is editing a shader), and the CDLOD geomorph vertex attribute. It names **no** material type and no render pipeline, so a domain crate may depend on it without linking `bevy_render`. Its shared parameter-name converter borrows canonical spellings and owns only changed spellings; persistent consumers explicitly acquire owned names. Generic procedural-background intent lives in `lunco-render`; the concrete `ShaderMaterial` described here lives in `lunco-render-bevy`. See [architecture/shader-layers-and-params.md](architecture/shader-layers-and-params.md).

---

### Networking & API

**`lunco-networking`**
Multiplayer transport adapter. Handles ECS replication, transport abstraction (UDP/WebSockets), and collaborative editing. Physics snapshots and camera/perspective state transfer f64 named-frame state; capture/apply automatically convert between each peer's private `ActivePhysicsFrame` and the semantic frame. No `CellCoord` is a public/wire reference-frame identity.

Client prediction, interpolation, and prediction session resources
live in the transport-independent `lunco-networking-core` package. The
WebTransport adapter feeds its snapshot inbox and owns lightyear/server
connection setup, so transport changes do not rebuild the prediction package.

The crate has no UI: `lunco-workbench` shows its `NetStatus` and sends
`JoinServer`, `LeaveServer` and `DismissConnectLink`.

**`lunco-networking-core`**
Transport-independent client netcode. Owns snapshot interpolation, local
ownership prediction, reconciliation, correction smoothing, and the
resources exchanged with the replication wire. It depends on the simulation
and Avian contracts needed to execute prediction, but not on a network
transport; `lunco-networking` supplies incoming snapshots and composes it for
networked applications.

**`lunco-api`**
Transport-free API core. Owns typed command/query contracts, reflection-based discovery and execution, and the process-local entity registry used by external control and inspection. Native HTTP and browser transports live in `lunco-api-transport`.

**`lunco-api-transport`**
Application-bound API transports. Owns the native Axum HTTP listener, asset endpoint, and wasm browser bridge while consuming the transport-free `lunco-api` contracts.

**`lunco-telemetry`**
Reflection-based data extraction engine. Automatically samples and standardizes internal physics and software values for broadcast to external monitoring systems or Mission Control bridges (YAMCS/XTCE).
Sampler plans and delivery queues use registered scene lifetimes; API-created
channel entities are scene-owned. The shared `lunco-signal` registry retires
scene histories and metadata at teardown, preserving only explicit application
signals such as engine health.

**`lunco-telemetry-core`**
Shared typed telemetry contracts and the generic event projection/logging boundary used by
producers, API/status consumers, scripting, and the sampling engine. Projects typed time-owner simulation lifecycle edges into discrete stamped telemetry.

---

### Workbench & UI Tools

**`lunco-workbench`**
The engineering-IDE shell. It renders the concrete egui/bevy docking and publishes the
HTML title bar with its menus, while consuming layout state and perspective materialization from
`lunco-workbench-layout`. File workflow and generic source editing are composed from
`lunco-workbench-file-ops` and `lunco-workbench-text-editor`. Shared
hierarchy-row and text/icon presentation lives in `lunco-workbench-widgets`;
shell-neutral tab, source-view, scene-state, and pending-close contracts live
in `lunco-workbench-core`. It does not own file bytes or backend I/O; those go
through `lunco-storage`, while Twin discovery stays in
`lunco-workspace`/`lunco-twin`. GPU health and presentation recovery live in
the independent `lunco-render-recovery` crate; the workbench only composes its
banner and recovery systems. Persistent context, quick navigation, and document
history consume typed provider/source contracts from workbench core. Hosts that need Twin and Files navigation add the
separate `lunco-workbench-browser` feature package, which does not link this
shell. The shared input keymap is owned by `lunco-input-core`; the recording
overlay is supplied by `lunco-input-ui`, so the shell does not depend on the
full vessel-control adapter.

**`lunco-workbench-perf-ui`**
Reusable performance capability. It owns the persisted HUD preference, typed
toggle command, Bevy frame-time and system-information diagnostics, and live
`PerfStats`; the typed engine-health exposure supplies render FPS, physics
timing, Modelica worker service time per physics step, and process and GPU
memory. The performance tooltip names unmeasured memory as unavailable. The concrete workbench imports this
package for rendering, so status presentation changes do not make the shell the
owner of diagnostics state.

**`lunco-workbench-help-ui`**
Rendered Help/About presentation for the Workbench. It owns the help registry's
egui menu item and version/source view and consumes `BuildIdentity` from
`lunco-core`; LunCoSim host composition stamps it for headless and GUI sessions.

**`lunco-workbench-layout`**
Renderer-independent workbench layout owner. It materializes perspective
presets, maintains per-perspective dock state, sanitizes persisted split
fractions, and synchronizes scene interaction mode. The concrete shell consumes
this package, so layout changes do not rebuild menu and render code.

**`lunco-workbench-file-ops`**
Windowed file-workflow adapters. It owns picker-triggering seams and routes
resolved picker handles into the existing document and workspace commands.
Actual reads, writes, entry inspection, and renames use `lunco-storage`;
folder/Twin admission remains in `lunco-workspace`; domain crates still own
format-specific loading and serialization. `ExportText` retains immutable text
through asynchronous destination selection and writes; `ExportLimits` bounds
pending preparation/I/O admission. Completion and errors use the shared status
owner rather than blocking the UI.
Generated promotion names and rename targets use the shared portable filename
validator; Save All and Save As Twin validate every destination before dispatching
saves or manifest creation. Invalid names reject visibly rather than acquiring a
replacement spelling. Existing title-to-filename mapping remains in this adapter.
Native rename producers reject non-representable command paths; rename resolves
the source parent through Storage and confines it to the admitted canonical Twin
root, without dereferencing the final entry being moved. Public rename/save-plan
admission failures return terminal typed command rejections. An empty Save As Twin
path acknowledges picker admission; completion still uses its pinned request.
Rename uses Storage's exact native no-follow entry inspection: broken final links
can move, and any existing destination, including a dangling link, rejects. Parent
canonicalization is an admission preflight, not an atomic defense against a
concurrent malicious directory replacement.
Promotion and workspace manifest creation also inspect the manifest entry itself;
an existing dangling manifest link rejects before promotion queues any saves.

**`lunco-workbench-text-editor`**
Generic source-editor capability. It owns the source tab state, async source
read/write lifecycle, Twin-close cleanup, and the multi-instance panel while
reusing source commands from `lunco-workbench-core`. The page in its tabs is
`assets/ui/source_editor.html`, and `SaveSourceTab` writes the text of one. Rich Modelica/USD editors remain domain-owned.

**`lunco-workbench-guided-ui`**
Optional application presentation for authored guided scenarios. It owns the
Rhai-facing HUD, spotlight, coach-mark, and recovery surfaces and is installed
explicitly by a host after `lunco-workbench`. The generic `HelpAnchors` and
`ViewportPlaceholder` resources remain in `lunco-workbench-core`, so hosts can
publish empty-state guidance and typed actions without making the shell depend
on a tutorial implementation. Script-owned and explicitly named scene HUD cards
apply one perspective scope to hints, objectives, signals, actions, and input. Their
callback leases retire with card replacement, script retirement, scene reset,
and Twin close; a click dispatches only a live lease, and the shared scripting
queue revalidates its scope and scene generation before execution. The shell
defers its actions until layout render scope ends.

**`lunco-workbench-file-dialog`**
The production file-dialog capability used by the workbench and domain UI.
It owns native `rfd` and browser dialog/download adapters plus the typed
picker request/result events. `lunco-storage` remains an I/O abstraction and
does not acquire dialog or platform-window dependencies.
`request_pick` installs an ECS request carrier and caller-owned typed intent
before enqueueing the backend. File-ops validates original document/session
pins at backend start and resolution; Save All and Save As Twin use the
canonical pinned-owner active-scope predicate. Cancel, source retirement and
App exit retire the carrier. Browser inputs, FileReader callbacks and reads are
request-owned; App teardown detaches handlers and aborts reads. `PickedPath`
carries exact browser bytes, and document domains install fresh pathless
Application sources. Names are display only. Browser downloads use the same
App-owned resource, return admission errors, and retire blob URLs in the next
browser task or on teardown. Native dialog retirement suppresses completion;
`rfd` does not expose forced closure of a displayed OS dialog.

**`lunco-ui`**
The general UI crate. It owns the generic manifest asset
loader, retained tree lifecycle, authored placement and styling bridge, input
regions, render-readiness acknowledgement, and open semantic action transport.
Labelled press controls join keyboard navigation and the accessible View → HUD controls menu;
the workbench forwards platform requests through the active egui tree. Generic
admission validates the exact live, visible, enabled callback lease.
Workspace callbacks pin the active Twin and capture the scene generation when
the action is scene-bound. Application-owned surfaces reserve their IDs
and exposure namespaces across workspace changes. Their callbacks use an
application lifetime with no Twin target.
[Runtime UI surface ownership](architecture/runtime-authored-ui.md#application-and-workspace-surface-ownership)
The `lunco-luncosim-ui` host supplies capture mode and named gates and handles
application actions; `lunco-ui` does not name cameras, terrain, or models.
Domain crates publish typed data and accept typed commands, and never depend on
it. `scripts/check_ui_boundary.sh` fails when either direction is broken and
lists the domain crates that still draw with egui. Runtime surface assets remain under `assets/ui/` and are loaded through
Bevy's asset system rather than embedded in Rust tests.

**`lunco-workbench-window`**
Reusable OS-window capability. It owns typed window commands, merged-titlebar
construction, settings-backed geometry persistence, and explicit native window
placement. Application binaries use this package directly when constructing
their primary window; the concrete Workbench composes its command and
persistence plugins but does not re-export their APIs.

**`lunco-workbench-state`**
Reusable per-Twin session-state capability stored in `<twin>/.lunco/workspace.json`.
It owns persisted document, dock, runtime-surface, camera and graph view schemas,
the domain codec registry, storage-backed load/save lifecycle, and the
layout-provider contract. Isolated acceptance runs (`lunco-twin`) skip both
the load and the save. A codec that reports
`DocumentSessionCodec::holds_unrestored` also holds the save, so the state file
keeps the unsaved text of a document that is not open yet or was refused. The
concrete Workbench implements that contract for
`egui_dock`; state consumers import these APIs directly rather than through the
shell.

**`lunco-workbench-browser`**
Reusable navigation feature for a rendered host. It owns the Twin browser and selected file/library/domain
views, browser query/actions/resources, built-in filesystem and library
sections, while consuming shell-neutral panel, source-view, scene-state, and
rename command contracts from their owning crates. The library section consumes
the asset manifest's monotonic revision and retains its tree between replacements
instead of hashing the inventory at paint. Domain UI crates register their own
`BrowserSection` implementations;
optional dataset controls live in `lunco-workbench-datasets-ui`, which depends
only on the lightweight `lunco-assets-datasets` contract; the native
asset-provisioning runtime is composed separately by the application. This keeps
the base workbench shell and the dataset browser independent of HTTP, archive,
image, and processing dependencies.

**`lunco-capture`**
Render-bound application capability for screenshots and deterministic offline
recording and windowed live camera observations. It owns typed capture/feed commands, GPU readback, frame pacing, image targets and PNG/video sinks. `MeasureScreenshot` publishes the window's luma statistics (`viewport.image.measured`) so a test can judge what a camera shows. The workbench installs it for windowed API hosts; the
offscreen application host installs the same capability without the workbench
shell.

**`lunco-status-core`**
Renderer-independent status and lifecycle substrate. It owns the shared
`StatusBus`, scoped busy/progress handles, tracked async tasks, and telemetry
mirroring: warnings and errors enter Recent Events, and an `Info` event does
only when its map payload carries a `notice` text. The concrete workbench status bar and `lunco-ui` busy widgets are
consumers; headless hosts can publish and inspect the same status without
linking the shell.
The owner registers `StatusBus` as a scene resource; clear, reload and active
Twin closure retire visible history and work handles while retaining counters.

**`lunco-viz`**
Domain-agnostic visualization framework. Collects simulation data into a `SignalRegistry` and renders it via `Visualization` kinds into view targets. Plot tabs, signal grid tabs and scene-scoped independent telemetry HUDs are plot sheets: runtime UI surfaces whose charts are published from the plots, with one options window; HUD windows keep their place and size in the runtime surface layouts and open no document.

**`lunco-canvas`**
The generic model of an editable diagram: scene, viewport, selection, editing gestures and orthogonal wire routing. The Modelica diagram and the USD connection canvas project into it; it draws nothing and links no UI toolkit.

**`lunco-luncosim-edit-core`**
Headless-safe scene-editing mechanisms. Implements spawn and terrain-tool state,
scene picking, editor ECS state, and typed command registration. It has no egui,
workbench, transform-gizmo, or immediate-mode diagnostic dependency. Script-
authored click-tool dispatch is UI-owned because it consumes pointer events and
the UI tool library.

**`lunco-luncosim-edit-ui`**
Transient editor panel snapshots, row indexes, drafts, menus and worker handles
use registered scene resources. Connections retains isolated preview graphs
through document lifetime and fences async results by exact source lease.
Connections uses `lunco-assets-core` to persist stable source identities for
named view documents. Collapsed port labels resolve to their original endpoints,
and the panel is the HTML surface `ui/connections.html` over the diagram element.
Rendered scene-editing presentation. Implements the egui/workbench panels,
selection and USD preview interaction, physics diagnostic visualization, and
the bounded async preparation/commit path for transient curve views and terrain-local annotation sources.
`InspectUsdCurveView` reports request/completion/application revisions,
sparse segment count, projection kind, requested and displayed terrain bindings,
displayed texture identity, local mesh visibility, and terminal errors to API and Rhai
consumers. It depends on
`lunco-luncosim-edit-core` and composes the focused
`lunco-luncosim-edit-gizmo-ui` package; the core package does not depend back on
either UI package.
Scene context menus consume `lunco-scripting-bridge-core` callback leases and
dispatch the selected invocation lease to the shared scripting queue.
Document-scoped pointer-move subscriptions retain surface leases from the same
owner; context replacement and teardown retire the lease, so later samples stop.

**`lunco-luncosim-edit-gizmo-ui`**
Focused transform-gizmo capability. It owns the published Git-pinned
`transform-gizmo-bevy` frontend, render-space proxy lifecycle, camera binding, and live/preview pose
transaction conversion into the existing scene/USD command owners. The
`scene.gizmo.commit` hook chooses the intent of a finished live drag, so a
Twin decides whether moves are kept in its document. `GizmoPointerCapture`
reports when a handle owns the primary button. It has no
panel registration or scene-selection policy, so changes to editor panels do
not recompile the gizmo adapter.

**`lunco-luncosim-edit-inspector-ui`**
Domain-heavy Inspector and authored USD panels. It owns USD parameter, variant,
mount, joint, and animation view models, the rows of the HTML Inspector
(`assets/ui/property_panel.html`) with the edits they make, and the data of the HTML
Environment panel (`assets/ui/environment.html`). It consumes shared selection and viewport contracts without
depending on the broader scene-editing interaction package.

**`lunco-luncosim-edit-inspector-core`**
Renderer-independent Inspector readout capability. It owns the bounded ECS
queries for sun, camera, ambient, and joint facts plus the value-based change
gate that avoids rescanning a quiescent scene. The Inspector and Environment
publishers consume its `InspectorView`.

**`lunco-usd-prim-tree-ui`**
Reusable composed-USD prim hierarchy panel and change-driven view model. It
owns no editor interaction implementation and can be installed by any
workbench host that provides the shared viewport and selection contracts.
Its panel retains the open-row projection per focused preview revision and
paints only the scroll viewport; selection reveal and disclosure changes
invalidate that presentation cache without changing the authored hierarchy.

**`lunco-render`**
Appearance **intent** and persisted Graphics quality policy — **render-free**. The vocabulary a domain crate uses to say what a thing should look like without naming a renderer: `PbrLook` (a plain surface as data — colour, roughness, metallic, emissive, alpha mode, texture channels), `ProceduralSkybox`, `VolumeResolution`, `ScreenConstantMarker` and its view visibility gate, `SceneCamera`, `WorldLabel`, the sun/shadow look settings, and `RenderingQualitySettings` for shared camera, light, sky, terrain, shadow, and tessellation budgets. It also owns the render-free `data_texture` upload contract for sparse RGBA32Float records. It names `Mesh3d` but **never `MeshMaterial3d`** — that one line is the whole rule.

**`lunco-render-bevy`**
The **only** crate that names `bevy_pbr`. Publishes a finalized BigSpace receiver frame for the pinned Bevy directional cascade fitter. Physics feature selection must preserve the renderer's GPU ABI. Binds the intent above to real Bevy materials: `PbrLook` → `StandardMaterial`, `ShaderLook` → `ShaderMaterial` (the one general self-describing `AsBindGroup`, any `.wesl` per-instance), applies the look's `SurfaceDrawOrder` to Bevy's sorted transparent phase, draws marched volumes with a reduced `VolumeResolution` into a smaller image and scales it up along edges, plus `SceneCamera` → camera bundle, `WorldLabel` → billboard text, environment light and horizon shading. It routes native point/spot roots through a compact shared-shadow schedule using native GPU preprocessing and shadow delegates, preserving camera and custom schedules. Source-qualified directional receiver raster bounds scissor native draws without changing projections, texel density or casters; unknown consumers retain full native rasterization. Diagnostics-enabled hosts wrap the native shared and camera shadow passes with GPU timestamps, retaining their dependency sets and command-buffer order. Headless simply never adds this plugin — which is why `--no-ui` links **no wgpu, no `bevy_render`, no `bevy_pbr`, no egui, no winit**. See [architecture/render-decoupling.md](architecture/render-decoupling.md).

**`lunco-render-recovery`**
Render-bound resilience for the presentation boundary. It installs the
uncaptured-error handler, records adapter capabilities and shadow admission
facts, retries shadow allocation failures at lower effective map resolutions
without rewriting saved Graphics settings, escalates unrecovered failures to a
terminal presentation gate, and resets recovery state at the explicit
scene-teardown boundary. It has no workbench layout, panel, Twin, or
domain-policy ownership.

**`lunco-web`**
Shared web frontend for the wasm apps. Provides the streaming loader (`web/lunco-boot.{js,css}`), `WebReadyPlugin`, which signals the HTML loader once the application answers, `web/lunco-start.js`, which opens the first scene and keeps the loading screen until its first complete picture, `web/lunco-journal.js`, which keeps recent events for the error screen, `picture_resolution`, which draws fewer pixels while frames are slow, and `mountRhaiTool`, which mounts trusted HTML/CSS tool bundles whose actions execute through the existing Rhai bridge.

---

### Scripting & Modeling

**`lunco-modelica-compiler`**
Headless Rumoca compiler and source-admission host. It owns the production
`ModelicaCompiler` session, source-root seating and per-root CID source
closures, strict reachable-DAE calls, portable CIDs of the actual participating
source contributions, located diagnostics, and source admission revisions. Workers, runners,
asset tooling, command-line hosts, and the compiler's own tests all call this
same package directly.

**`lunco-modelica-core`**

Its package browser projects admitted source inventories and reads through the
shared library store. Tree nodes contain logical class/package identities;
native filesystem paths stay at the asset/storage boundary. Lazy scan results
carry success or a terminal diagnostic to the UI cache.

Owns Modelica `CloseDocument` in every host: the document registry and the
Modelica participation of linked entities are retired together, including during
workspace replacement. Document-created `EditorModelicaActor`s are despawned;
supplied scene actors keep their entity for the scene owner's teardown
(`lunco_modelica_runtime::retire_modelica_participation`).
The UI owns only tab, canvas, and unfinished editor-preparation cleanup.
Live `SetModelInput` admission and fixed-tick commit both read the target's
`ModelicaModel` identity; USD participants do not require editor registry links.

Modelica document/runtime host. It consumes the headless
contract from `lunco-modelica-document`, owns Bevy lifecycle synchronization and
engine resources, and composes the compiler and source-library capabilities. Its
opt-in `ModelicaLintPlugin` shares asynchronous Rumoca lint snapshots with
authoring surfaces. It does not own Twin/workspace source-root admission,
Rumoca compilation, solver workers, Fast Runs, or browser
transport. API commands are opt-in, and API query providers are owned by
`lunco-modelica-api`.

**`lunco-modelica-source-roots`**
Host-side source-root admission. It inventories authored Modelica assets, resolves
Twin manifest paths, registers roots contributed by opened documents, and queues
demand-driven `LoadSourceRoot` operations. It retains admitted package facts and
publishes the immutable resource-to-asset context used by UI loaders. This lifecycle policy is separate from
the document/runtime core so changing Twin discovery does not rebuild its engine
implementation.

Native rename notifications relocate root/file/package provenance and fence old
admission results. Affected disk sources reload on the existing worker after the
document's class/save transaction, including when no source view is open.

**`lunco-modelica-library`**
Production source-library capability shared by compiler, execution, and UI
hosts. It owns the persisted local-root setting, native admission of the
configured source root with the engine Modelica asset root, native parsed-bundle admission,
wasm manifest/bundle fetch, bounded decode and source unpack, editor-index
handoff, installed-library class/package storage facts, and the typed worker callback seam. It has no compiler session or
solver lifecycle, so changes to library transport do not rebuild the compiler
implementation.

**`lunco-modelica-execution`**
Modelica execution host. It assembles the stateful worker engine, native worker
launch, and the wasm `lunica_worker` transport. It composes the generic
`lunco-worker-transport::WorkerPool` and installs the worker callbacks consumed
by `lunco-modelica-runner`; source-library readiness and per-run routing remain
Modelica-specific here. Compiler-only consumers do not inherit this host.
It configures compiled-DAE artifact retention from startup resources.

It registers the lifecycle-notice queue with scene teardown so unread notices
cannot repopulate cleared presentation state. It also owns the scene-registered
Modelica performance window, publishing total measured worker service per physics
step, per-instance mean service time, and completion throughput through the shared
typed health/exposure boundary.

**`lunco-modelica-worker`**
Stateful Modelica worker engine. It owns public session construction and stepping,
command dispatch, native worker scheduling, checked DAE artifact retention,
and the Bevy response/clock bridge. Keeping this package separate
from the host transport lets worker changes and browser transport changes
rebuild as independent production packages while both native and wasm paths
use the same dispatch implementation.
Native initialization, live and document construction share the checked DAE
artifact cache; this cache contains no solver state or executable code.

Initialization-only jobs share its compiler and checked DAE cache
and bounded session-construction lanes. Their request-scoped replies bypass participant
installation and telemetry. Accepted state overrides initialize an independent
Rumoca session without mutating the shared compiled DAE.
Deferred compile requests validate source and participant retirement before
publishing worker failures or diagnostics; cancelled work cannot fault a successor.

**`lunco-modelica-runner`**
Modelica experiment backend. It owns `ModelicaRunner`, source snapshots,
shared worker compile admission, native scheduling, shared native/browser batch
execution, run-bound resolution, and experiment-side Bevy resources. The runner
consumes typed runtime and solver contracts; the execution host supplies the
native command sender or typed wasm dispatch callbacks during composition.
Jobs receive immutable source snapshots at admission. Current document ASTs
own annotation bounds; the runner retains no class-name source/default map.
Native batch and live compilation share the worker's admitted roots and bounded
artifact cache. `TwinClosed` cancels owned runs and unloads its source roots;
retained source attribution follows bounded experiment history.
The Modelica workbench (`lunco-modelica-ui`) registers the `PlaybackEntities`
scene resource in the World that draws plots; it indexes transient, `SceneOwned`
UI playback entities. Scene reload and document closure retire playback without
deleting completed experiment trajectories.
Fallible annotation readers and the shared `sim_target::validate_run_bounds`
guard reject invalid or over-limit output grids before registration and solver
allocation on both platforms.

**`lunco-modelica-telemetry`**
Render-free execution-side telemetry projection. It retains the current
variables of landed `ModelicaModel` sessions in the shared `SignalRegistry`,
uses `TelemetrySettings` for rate, retention, and channel limits, and attaches
Modelica scalar metadata from the checked DAE and authored provenance
from the generated USD layout. The execution host installs its plugin after
worker responses; compiler/document hosts do not compile this projection.
Participant removal retires its producer cache; scene teardown resets the
registered session resource and shared histories independently of UI presence.
Reset requests one refresh for surviving paused sources. Typed document-to-signal
attribution lets `DocumentClosed` retire that document's live and archived
telemetry without clearing unrelated producers.

**`lunco-modelica-document`**
Headless, render-free Modelica document package. It owns the canonical source
buffer, recovering AST/index cache, typed document operations, source patching,
document-origin/file-backed contract, and low-level document tests. It has no
Bevy, compiler worker, UI, or simulation lifecycle; hosts install its
`ModelicaDocument` through the generic `lunco-doc-bevy::DocumentRegistry`.

**`lunco-modelica-solver`**
Renderer-free Rumoca solver capability. It owns backend registration,
solver-option translation, and the fixed prediction communication schedule.
Each participant uses Rumoca's public `SimulationSession`; the execution host
owns worker placement, typed publication and lifecycle. The solver crate
consumes the backend-neutral experiment solver registry with host features
disabled, so a standalone solver build has no Bevy dependency.

**`lunco-modelica-api`**
Production API capability for Modelica hosts. It registers the domain-owned query providers for bundled sources, source-library classes, compile/run status, experiment results, document source, model metadata, variables, and share links, together with the transport-free document edit commands. The shared `GetDiagnostics` query exposes generation-scoped Modelica parser, compiler, and Rumoca lint findings, including stable codes, locations, and suggestions. `lunco-workspace-api` remains the owner of Workspace queries. Keeping the edit/query surface outside `lunco-modelica-core` keeps compiler-only hosts focused on document and compile mechanisms; API roots install the required capability explicitly.

**`lunco-scripting`**
Language/runtime-neutral scripting host. It owns document lifecycle, backend-neutral scenario execution, scheduling, hot reload, pause, teardown, lifecycle/document commands, and the optional Python one-shot backend. The application host resolves the scenario audience from whether a window presents the run, so the crate stays window-free. It does not own the Rhai interpreter, world bridge, Rhai commands, policies, tools, timelines, or Rhai source assets. Those belong to `lunco-scripting-rhai-world` and `lunco-scripting-rhai-runtime`.

**`lunco-scripting-rhai-runtime`**
Production Rhai application boundary. It owns Rhai command registration, tool/timeline persistence, and the `.rhai` asset/import graph, and composes the language-neutral scripting host with `lunco-scripting-rhai-world`. File requests and USD source paths hold shared simulation admission through root/import loading; exact operation keys retire on replacement, removal, or teardown, then the compilation owner carries admission through startup. Invalid authored source loading faults and holds its operation. Keeping this application closure separate means command/tool/timeline edits do not rebuild the reflected world/policy runtime.

**`lunco-scripting-rhai-world`**
Reusable Rhai world/runtime substrate. It owns the reflected world bridge, the typed per-user mission checkpoint store, `RhaiScenarioRuntime` and its per-entity committed source content closures, authored and inline application/Twin policy activation through one layered owner, policy status projection, optional Twin-scoped native hook providers, script work collected by handle (HTTP and bounded Twin file reads on workers), and the celestial/geodesy functions. Catalog and diagnostics consumers depend on this package directly instead of the application command/tool/timeline composition.

**`lunco-scripting-rhai-core`**
Reusable Rhai backend substrate: module resolution, native math, task-tree
lowering, typed UI request values, persisted-name validation, and the single
Rhai-to-`HookValue`/reflected-write boundary used by catalog and world
consumers. It does not own JSON, scenario lifecycle, document scheduling, or
product-level policy.

**`lunco-scripting-rhai`**
Production Rhai authoring/query package. It owns catalog discovery, script diagnostics, and dataset queries, and is installed alongside `lunco-scripting-rhai-runtime` by Rhai hosts. Keeping these API/editor-facing providers separate limits rebuilds of the language-neutral scripting lifecycle when query surfaces change.

**`lunco-scripting-bridge-core`**
Language-neutral, interpreter-free world bridge for scripting backends. It owns
native value construction, reflected ECS reads/writes, typed `HookValue`
command/query dispatch, hierarchy, authority, capabilities, and the resolved
scenario audience. It also defines explicit `ToolHookBinding` callback leases,
carried by value in tool calls, with surface or invocation retention
and the `ScriptInstanceRetired` lifecycle edge. Scene transaction validation
remains owned by `lunco-core`. It has no JSON transport dependency. Rhai and Python
provide only their native value builders and language bindings. Clock,
spatial/physics/celestial, and USD identity projections live in separate
adapters so a host that needs generic bridge access does not compile those
domain closures.

**`lunco-scripting-bridge-spatial`**
Production spatial bridge adapter for active-frame pose, rotation, navigation, geolocation, and entity enumeration. It is the owner of the BigSpace, celestial, Avian, and steering dependencies required by those projections; the generic bridge remains independent of them.

**`lunco-scripting-bridge-time`**
Production simulation-clock bridge adapter for deterministic tick/delta/elapsed reads and the complete clock-domain snapshot. It owns the physics/time-domain dependencies required by those projections; neither the neutral bridge nor the spatial adapter owns clock policy.

**`lunco-scripting-bridge-usd`**
Production USD bridge adapter for composed document generations and prim-path identity lookups, including `find_path_in_stage(source_gid, path)` for the exact live mount, and `find_path_in_document(doc_id, path)` for a unique live document projection. All path lookups reject ambiguity and exclude previews. It is the owner of the USD document and scene dependencies required by those projections; scene identity remains authored by USD rather than duplicated in scripting policy.

**`lunco-tools`**
Backend-agnostic tool registry. Each App owns one `ToolRegistry` resource (optional `bevy` feature); script engines and workers capture a clone. A *tool* is a named, reusable unit a scenario reaches as a **script-call library** (`name::fn(...)` from rhai). A tool's implementation is pluggable (rhai source, native Rust, or future runtimes). This crate owns only the bevy-free `Tool` trait (discovery metadata + `as_any` downcast hook), the layered standard/core/application/Twin registry, and discovery — no rhai, and bevy only for the resource derive, so the rhai-binding adapter (`lunco-tools-rhai`) stays slim. Behaviour-tree *execution* of a tool (the `run_tool` leaf) is a bevy-aware capability and lives in `lunco-tools-bevy`, not here.

**`lunco-tools-rhai`**
rhai adapter for the `lunco-tools` registry. Provides the two concrete `Tool` impls scenarios use today — `RhaiTool` (rhai source) and `NativeRhaiTool` (native Rust functions) — and `bind_registered_tools`, which binds every registered tool into a rhai `Engine` as a static module so it is callable as `name::fn(...)` from anywhere, including task closures and event/lifecycle hooks. Tools authored in other runtimes are exposed to rhai as a `NativeRhaiTool`.

**`lunco-tools-bevy`**
Bevy dispatch adapter for `lunco-tools` — the engine-action execution half. Defines a bevy-aware `ExecutableTool` supertrait + `ClosureTool` (a closure that triggers its typed command directly via `&mut World`, no JSON/reflect). Observes `lunco_core::tools::ToolFired`, looks the tool up in the registry, downcasts to `ExecutableTool`, and runs it. Tools register declaratively into their App via `register_closure_tool(world, name, sigs, |world, subject, gid, args| { world.trigger(MyCommand{...}); Ok })` — the closure is the tool definition; adding an instrument is one closure, no per-instrument Rust struct.

---

### Applications

**`lunco-luncosim`**
The thin `luncosim` process/CLI shell: it selects headless versus GUI mode and delegates `luncosim test` to the separate production `lunco-scene-runner` package. For Windows package builds, its build script links the icon generated by `lunco-luncosim-ui` into the executable. It contains no renderer/window composition, so changes to presentation do not rebuild this dispatch crate.

**`lunco-scene-runner`**
Production headless runner for authored USD + Rhai scene and Twin verification checks. It owns deterministic stepping, asynchronous Modelica/physics readiness, telemetry verdict capture, diagnostics, and exit codes. Domain assertions and fixture knowledge remain in the authored scene/Rhai assets; the runner only owns the generic process and engine seams required to execute them. It is a production command dependency, not a Rust test-only crate.

**`lunco-luncosim-core`**
Dependency-light host substrate shared by GUI, server, and scene-test hosts. It
owns the headless Bevy plugin group, raw input/state schedules, asset
source/type registration, task-pool policy, stamped build constants and
startup logging, log deduplication, the process record of logged warnings and
errors (`log_record`), and the launch-option list. The shared `lunco-core::BuildIdentity`
resource is installed by host composition. It opts into only the Bevy state
and keyboard/mouse event features it uses; window-backed input focus belongs
to the UI composition. It does not install physics, USD, terrain, Modelica,
celestial, avatar, or scene-command plugins. `build_secondary_core_app` builds
the substrate of a second World in the same process; it leaves the logger,
panic hook and task pools to the first and shares its Twin mount registry
(`TwinRoots`).

**`lunco-luncosim-simulation`**
Renderer-independent domain composition above the host substrate. It owns the
persistent world shell, Avian physics, bounded physical render easing through
the shared time owner and native interpolation endpoint lifecycle, USD
loading/projection, terrain,
celestial, Modelica/cosimulation, mobility, avatar, controller, hardware,
telemetry, scene commands, and the headless execution plugin. Application
services remain in `lunco-luncosim-services` and Rhai integration remains in
`lunco-luncosim-runtime`.

**`lunco-luncosim-runtime`**
Production application integration above the generic simulation substrate. It installs the Rhai runtime, projects and retires USD-authored policies with registered source-cache lifetimes, applies active-Twin globe streaming overrides on Workspace changes, registers `SetRhaiPolicy`, consumes scripting/tool/timeline journal entries, and owns the public headless builders and launcher. Its `PresentationWorld` is a second `App` fed by the simulation through `presentation_channel` (`PresentationFeed` on the simulation side, `PresentationLink` on the presentation side): it follows the committed scene, binds simulation identities by prim path, mirrors snapshot bodies as `MirroredBody` over lock-free `crossbeam` rings, eases their poses with `bevy_transform_interpolation`, and reports `PresentationWorldStatus`. `PresentationThread` steps it on its own thread (see architecture doc 63, stages 5 and 6). Keeping this boundary above core prevents application policy changes from invalidating the generic simulation composition.

**`lunco-luncosim-ui`**
Owns native debug-console startup preferences and `SetDebugConsoleStartup`;
the Windows process shell invokes its console adapter before CLI dispatch.

Windowed LunCoSim application and presentation boundary: Bevy window/render and input-focus plugin composition, CLI render choices, egui workbench, interactive editor composition, typed scene-catalog facts for Rhai application policy, generic Rhai menu/viewport/navigation hosting, status/camera/terrain/environment bridges, GPU-backed offscreen recording, and native desktop integration. The UI host renders policy-authored Scenarios contributions; it does not group scenes or choose selection state. Platform icon rasterization and live window-icon installation are isolated behind the packaging-only `package-icons` feature; `scripts/build_native.sh` enables it for packaged `luncosim` builds. On Linux, AppImage launches use the I/O pool and `lunco-storage` to register a per-user desktop entry and icon, preserving entries owned by other applications. Optional offscreen, networking, and updater edges are feature-scoped; native Velopack update handling is behind the opt-in `updates` feature, which the package script enables for installed desktop builds. The headless application core and ordinary UI builds do not compile the icon graphics toolchain or updater closure.

**`lunco-luncosim-presentation`**
Application-edge presentation composition. It registers environment opinions and projection snapshots at the scene boundary and owns the status/environment,
terrain-horizon, USD camera/light, capture, and scene-presentation bridges that
are needed by the windowed application but are not part of the reusable UI
shell's feature closure. The UI crate installs this package directly at the
application composition boundary. Its status bridge consumes time-owned lifecycle
facts and publishes the first terminal runtime fault as a scene-scoped Error
through the existing Recent Events history.

**`lunco-updater`**
Optional native desktop update capability. It owns the Velopack startup hook
and the update state and draws nothing, so the `updates` feature adds one explicit updater
edge instead of putting updater dependencies into every UI build.

**`lunco-luncosim-exposures`**
Production integration crate for the renderer-independent runtime exposure
projection. `RuntimeExposuresPlugin` registers the single shared path from
authoritative ECS/domain state and authored telemetry to
`lunco_exposure_core::EngineExposures`; HTML, egui, API, telemetry, and remote
clients consume that registry. It captures immutable facts and caller context,
prepares pure policy views through bounded async admission, and atomically
publishes only current source/identity results. It registers the exposure store, refresh state, authored surface/program
caches and trace state with the scene lifecycle. `PresentationExposuresPlugin`
publishes the presenting World's `engine-health` and `camera-status`; a
simulation World marked `PresentationExposuresDelegated` leaves them to its
window World. It owns no UI, renderer, or tutorial policy.

**`lunco-luncosim-server`**
Headless launcher for the luncosim runtime — a three-line binary that depends directly on `lunco-luncosim-runtime`, with the API + networking host enabled. The GUI shell is not in its dependency closure.

Physics uses upstream registry Avian 0.8 and Parry f64 0.31 with Bevy 0.20.
Native plugins own joints, motors, passive damping, contact response and CCD.
`lunco-physics` owns validated domain integration, f64 authored values and frame
boundaries. `lunco-mobility` adds ordered multi-body gear relations through native
solver storage; `lunco-cosim` reads completed native joint reactions. The
registry interpolation package owns render easing. Enhanced determinism remains
enabled. Production behavior and precision qualification are documented in
[the integration review](reviews/upstream-only-physics-integration.md).
Finite-world escape containment is an opt-in `lunco-physics` mechanism, resolved
from system, project, and Twin settings by `lunco-luncosim-runtime`; non-finite
state containment remains unconditional.

Scene download completeness is shared through `lunco-assets-datasets::SceneDatasetRequirements`;
`lunco-usd-bevy-runtime-core` produces it from composed stage facts and owns its
simulation admission hold. UI and scripting consume the same resource.

Stable asset-reference boundaries: `lunco-assets-runtime::discovery::AssetFile`
provides separate public `source_uri` and native `asset_path` fields.
`lunco-scene-catalog::SpawnSource::UsdFile` retains both for stable catalog IDs
and exact worker leases. `lunco-usd-commands` rejects private mount references
before document writes; `lunco-scene-authoring` journals stable shader sources
and retires Twin-owned shader documents on `TwinClosed`.

