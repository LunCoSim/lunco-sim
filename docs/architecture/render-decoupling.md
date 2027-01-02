# Render decoupling — the material is the boundary

> Status: Active · Audience: anyone adding a dependency to a domain crate, or touching rendering

The shipped `--no-ui` server links no GPU stack:

```
$ alias cargo=crates/workspace-hack/shipping_cargo.sh
$ cargo tree -e normal -p lunco-luncosim-server -i wgpu               # warning: nothing to print.
$ cargo tree -e normal -p lunco-luncosim-server -i bevy_render        # warning: nothing to print.
$ cargo tree -e normal -p lunco-luncosim-server -i bevy_pbr           # warning: nothing to print.
$ cargo tree -e normal -p lunco-luncosim-server -i bevy_core_pipeline # warning: nothing to print.
$ cargo tree -e normal -p lunco-luncosim-server -i egui               # warning: nothing to print.
$ cargo tree -e normal -p lunco-luncosim-server -i winit              # warning: nothing to print.
```

The statement is about shipped binaries. On Linux a developer's build of any crate also gets the
shared feature list of `crates/workspace-hack`, so that builds of different crates reuse each other;
that list links the whole graphics stack, into the server too. Every table of that crate is
conditional on `not(lunco_shipping)`, and
[`shipping_cargo.sh`](../../crates/workspace-hack/shipping_cargo.sh) runs cargo with that flag set.
It adds the flag to the compiler flags already in force, so the linker settings of a cargo
configuration stay, and `Cargo.lock` is the same in both modes. **Build every binary that leaves the
developer's machine through it:**

```
crates/workspace-hack/shipping_cargo.sh build --locked --release -p lunco-luncosim-server --bin luncosim-server
```

`scripts/build_native.sh --release` does so itself.

Both flags of `cargo tree` are load-bearing. Absence is reported as `warning: nothing to print.` on
**stdout with exit code 0** — not a non-zero exit — so a check that keys on the exit
status passes unconditionally. And without `-e normal`, `-i` also walks dev- and
build-dependencies, where wgpu legitimately appears (visual examples,
dev-only `bevy_pbr`), reporting a regression that is not one.

`naga` stays in the server through `bevy_shader`, which owns WESL linking and shader-cache
preparation without a GPU. The headless asset plugin installs the native
`ShaderLoader`; `ValidateAsset` uses the shared WESL syntax frontend. The windowed
application passes its shader compiler to `luncosim --validate`. Source edits
retain native dependency handles before publication. GPU compilation and pipeline
validation remain render-owned.

[`scripts/check_render_decoupling.sh`](../../scripts/check_render_decoupling.sh) enforces all of the
above on the shipped graph; with `--developer` it reads the developers' graph and must fail, which
shows that the check can. **Run it after any dependency change; do not delete it** — see
[Why this needs a machine, not vigilance](#why-this-needs-a-machine-not-vigilance). The nightly
tests workflow (`.github/workflows/tests.yml`, `checks` job) runs it once a night on `main`; no
workflow runs it on a push or a pull request.

**Goal:** a headless build (`--no-ui`, the wasm worker, every integration test) that does not link
wgpu or `bevy_render` — achieved **without a single `#[cfg(feature = "render")]` inside domain
code.** The gate is *which plugins you add*, not conditional compilation sprinkled through the
simulation.

## Native presentation handoff

The pinned Bevy renderer returns its render world after submission and render
schedule finalization, before native swapchain presentation. The same render
thread retains the acquired texture, queue, surface and native window leases
until that frame is presented. A single bounded batch prevents a subsequent
acquire or surface reconfiguration from overtaking presentation. Non-pipelined
rendering consumes the same batch synchronously; shutdown closes admission and
joins the presentation owner. Main-world extraction and application work can
therefore overlap the outgoing native present without dropping frames, changing
simulation admission or accessing simulation state from the render thread.

Interactive windows present uncapped by default: Mailbox, with supported
Immediate then FIFO selection by Bevy. `--vsync` selects display-paced FIFO. The actual configured mode and supported modes are
logged at surface configuration; Tracy `surface_acquire` and `surface_present`
measure their separate costs. Surface throughput can still bound interactive
frame cadence; this is not a separate simulation clock.

The Vulkan adapter identifies the rendering device. The window system also
participates in presenting its images. Attribute native waits by comparing
the same binary, camera and physical target on identified surfaces. Measure
acquire and present on the render thread, then use a separate uninstrumented
process for application frame intervals. An isolated Weston GL output
exercises native Wayland buffer exchange. Physical scanout timing requires
evidence from the display compositor or monitor. See the
[performance driver](../../scripts/perf/README.md).

FIFO measurements use the application's normal pacing and record the selected
surface mode. For a private Weston output, its completed repaint timestamps
measure output cadence. An uncapped Mailbox client can submit several images
between repaints. Keep the client frame intervals and the output repaint
intervals as distinct measurements when comparing presentation paths.

## Reuse of presentation work

`mesh_picking` in `lunco-luncosim-ui` finds the meshes under each pointer with
Bevy's `MeshRayCast`. It casts at once when a pointer moves, presses or scrolls,
and 30 times a second under a still pointer, where only the scene can move; in
between it repeats its hits. Cameras without render layers, as those of the
interface are, get no cast. Terrain picking follows
its own analytic oracle; reuse requires the same grid ray and exact oracle and
active-frame pose identities. Both backends continue emitting ordinary pointer
hits each frame so hover and click dispatch are unchanged.

Screenshot cleanup visits only captured screenshot entities. The transform-gizmo
backend creates grouped gizmos only when targets exist and rebuilds draw data
only for changed configuration, interaction, target transforms or active drag.
Blueprint material bindings retain unique unscoped material identities; mesh
membership changes rebuild that set, and frame or material edits revisit only
its current identities. A missing render projection invalidates the inventory
so recovery admits the live bindings. None of these caches alters the
rendering quality settings or simulation cadence.

### Parts that are drawn together

Every drawn mesh costs time in culling, shadow views and extraction of each
frame, and a vehicle has many more parts than moving groups. `part_merge` in
`lunco-render-bevy` draws the plain parts below one moving node with one mesh.
It changes how parts are drawn and nothing else: the entity, `Mesh3d`,
`Transform`, name and colliders of a part stay, and a World without the render
binder never runs it.

- **Group.** The root is the nearest ancestor that is a body which is not static, a
  BigSpace cell or grid, or a node that was seen moving. Parts below it that
  differ only in colour, roughness and metallic share a piece per cell of
  `cell_m`. Those three values stand in a table of half floats that all pieces
  read. Copies of an object share the merged mesh.
- **Waiting.** A part joins after it has been still for `still_seconds`. A node that
  moved or changed twice keeps what is below it apart for good: a standing wheel
  turns again. Meshes are built on the async compute pool, four at a time.
- **Handover.** The piece is drawn beside its parts until the pipelines are
  ready. Then the parts lose `ViewVisibility`, without which Bevy neither culls,
  shadows nor extracts them. Two identical opaque surfaces show one picture.
- **Leaving.** `release_disturbed` runs after transform and visibility propagation
  and before the visibility checks. A part that moves, is hidden or gets
  another look, mesh, parent or material dissolves its piece, and all its parts are
  drawn by themselves in the same frame.
- **Kept separate:** see-through, textured, shader-driven and
  animated looks, skinned meshes, previews, terrain, rocks and trails.

A reader that asks whether a merged part is on the screen follows
`MergedInto` to its piece. A ray hit on a `MergedPiece` names the part through
`part_at(triangle_index)`.

A recording merges nothing: merging follows the clock of the computer, and each
take of a scene has the same pictures. A broadcast (`--record-bitrate`) follows
that clock itself and merges like a window. The path tracer traces the parts and ignores
the pieces.

The Graphics setting "Draw still parts together" and the command
`SetPartMerging` switch merging for one viewer. An author decides with
[`lunco:draw:merge`](50-usd-driven-visuals.md#parts-drawn-together--luncodrawmerge).
`RenderInventory.merging` reports the merged parts, the pieces, their distinct
meshes and why each other part is separate.

## Initial scene presentation

The interactive application keeps the workbench progress backdrop visible
during scene replacement and initial simulation preparation. The physically
admitted selected camera can prepare terrain and GPU pipelines behind it;
interaction and window capture use only the exposed viewport. Terminal failures
remain visible through the status and diagnostic surfaces. Later runtime edits
and individual participant waits leave the view available. Offscreen enables the
same authored selection and origin contract without a workbench; its capture
image stands in for the window, and the selected authored camera, which holds
a lease on that image, draws it. The render-free
headless host does not require a presentation camera.

The World that draws the scene also decides where an entity is on screen. A
simulation script's `viewport_position(id)` adds the entity to
`ViewportPositionRequests` (`lunco-camera-core`); the feed carries the request
set to the window as `RequestedViewportPositions`. After transform propagation
the window projects those entities with `Camera::world_to_viewport`, camera and
entity at the poses of the same frame, and sends the result in
`PresentSceneCamera` with the revision of the request set it answers. The
simulation ignores an answer to another revision. It never combines its own
pose of an entity with the camera of an earlier frame. A request is dropped
with the scene, or after 300 simulation updates without a read
(`retire_after_updates`).

## Live camera observations

`lunco-capture::camera_feed` owns `CreateCameraFeed`, `SetCameraFeed`,
`SetCameraFeedResolution`, `RemoveCameraFeed` and `InspectCameraFeeds` in windowed hosts installing
`CameraFeedPlugin`. Up to eight independent scene-scoped views observe the
active physical world. Each selects an exact live `GlobalEntityId` with a
projected `Projection`, its exposure and render layers. Selection validates the
source, label and resolution before replacing that view's target. Dimensions
must be 64–8192 pixels, with at most 8,294,400 pixels per view and 16,588,800
pixels across allocated targets. Missing/non-camera sources and invalid budgets reject terminally.
Omitting `feed` selects primary view 1, creating it if absent. Omitting `source`
stops that view's render target; removing a view closes its window entirely.

Each view owns one bounded image and a scene-owned camera child at the source
pose. It never opens or projects another USD stage. `CameraFeedCamera` carries
look intent in `lunco-render`; `lunco-render-bevy` binds the pipeline. It has no
`SceneCamera` marker and cannot replace the main viewport. Native USD sensor
cameras retain authored exposure and can also be selected explicitly as the main
viewport through the standard camera projector and viewport reconciler.
Optics are sampled when selected; physical source and joint motion remain live.
Stereo uses two real camera prims at their authored baseline, without image
shifting or a second physical solver.

The native UI provides an independent camera picker, new-view button, resize,
move and close for each image window. It reads projected camera identities,
uses weak egui textures and submits typed commands. A scene-scoped catalog
reuses camera labels and groups when projected identity metadata is unchanged;
no floating-window catalog is built when every feed is hidden or embedded.
Selection and equipment
validity policy remain authored Rhai. The capture collection resets at scene
teardown. A retired source releases its view's image/camera and clears its
selection; other views continue. Bevy/egui retire released textures. No source
identity lives in application preference state.

`SetCameraFeedResolution` changes one target in place. Fixed presets and an
app-window physical-size snapshot select fixed pixels. The default live mode
matches the view's available image area in physical pixels after pointer
release. Camera selection retains that resolution policy when dimensions are
omitted. Rejected resizing keeps the last valid image and exposes its error;
the UI retries the same measured size only when allocation capacity changes.
The UI measurement cache is scene scoped and retires with the collection.

`assets/scenarios/tests/camera_feed_live.rhai` is the parameterized production
render-host acceptance: concurrent identities, switching, independent close,
rejected sources/resolution, bounded allocation and complete release. Supply
two camera identities and a non-camera from the owning scene. Pixel evidence
requires a windowed screenshot; allocation alone does not prove pixels. Scene
replacement must empty `InspectCameraFeeds.views` before new scene selection.

## Camera image controls

`SetCameraImageEffects` replaces the settings of exactly one `feed` or native
camera `source` identity. Omitted settings fields use `CameraImageEffects`'s
clean-color defaults; this is replacement, not a patch. `InspectCameraImageEffects`
and each `InspectCameraFeeds.views[].effects` return the admitted f64 values.
Settings survive view source/resolution changes and retire with that scene or
view. Invalid ranges, noise fractions, quantization or targets reject before
mutation. Source-camera settings affect its main viewport; each feed is an
independent consumer with its own settings.

Optional `exposure_ev100` sets a fixed photographic exposure for that output.
The renderer applies it during native camera extraction, before lighting and
tonemapping. The main viewport inherits the saved **Fixed viewport exposure** setting
(shared by Settings → General and Graphics → Camera look) when its
camera's fixed EV100 is off. It uses scene exposure when both controls are off.
The Graphics profile EV is the calibration for newly constructed unauthored
cameras, not a separate operator exposure control. Feeds with fixed EV100 off
use their source exposure. **Reset to … EV100** restores the inherited EV100 as the fixed value; unchecking fixed exposure follows the inherited value dynamically. These controls preserve the source's physical exposure and have no effect on the depth display.

`lunco-render` owns this validated presentation intent. `lunco-render-bevy`
converts it at the named GPU boundary and runs the standard-library
`lunco://shaders/camera_sensor.wesl` after tonemapping. The existing scene-depth
owner supplies Bevy's native opaque depth prepass only while a consumer needs it.
Depth reconstructs axial metres from the source projection; near red passes
through amber to far green, with sky black. The editable near/far interval is a
display range, not the optical clipping interval. Transparent surfaces are not
represented by the opaque depth buffer. This is rendered ground truth, not a
stereo-disparity algorithm or calibrated depth sensor.

The normalized image model exposes read Gaussian noise, intensity-dependent
shot noise, row noise, black pixel dropout and intensity quantization. A full
u32 seed and an animation toggle control procedural noise. These are illustrative
image effects; they do not alter Modelica equipment, storage, CPU or power.
The shader interface is group 0: color texture (0), filtering sampler (1),
`CameraImage` uniform (2), native depth texture (3). `CAMERA_MULTISAMPLED`
selects the depth binding. The uniform carries inverse projection, physical viewport, near/far/mode,
noise fractions and seed/frame/levels. Choose an explicit WESL/WGSL asset in
**Shader workflow** and use `ReloadShader` after editing it; shader failures
remain visible through the native renderer diagnostics.

The main Camera picker and each image window group mounted cameras by their
nearest controlled USD ancestor in the same composed stage. Native physics
reparenting does not change this authoring identity. Search includes full paths
and group names. **Image controls…** opens the selected main camera's controls;
each window's **Style** menu configures only that image. All choices submit
typed commands and all drafts/search state retire with the scene.

`CaptureCameraFeed { feed, path, request }` saves the exact view target, including
its image effects, through the existing screenshot/readback owner. Paths obey the
same local screenshot boundary. The caller supplies a nonempty request token;
`camera.image.saved` or `camera.image.failed` carries that token and the exact
source identity. HTTP completion waits for the write. Rhai uses the discrete
completion event to associate an artifact with its admitted observation pose.
Pending feed captures are scene owned. Artifact completion does not feed PNG
size or worker timing into continuous physical equations.

Camera HUDs draw in `lunco_theme::hud_window_frame` with one toolbar: source
selection, resolution, Style for the image, `+` and `×`. Camera titles are
in that toolbar rather than a second native title bar. Graph HUDs are runtime
UI window surfaces with the same `+` and `×` controls.

Live line-plot decimation uses the visible time interval and absolute-time
buckets. Appending samples or sliding the time window preserves every completed
interior bucket. The async cache keys include that interval; zooming/history
selection changes sampling density explicitly. Phase-space trajectories retain
their full ordered points. Pure decimation regressions compare shared intervals
before and after append/scroll and preserve single-sample spikes.

Camera capture admission requires the exact image-effects configuration and
physical target dimensions to have rendered. A scene-owned render token is
replaced when either changes, so a retired render frame cannot admit a new
capture. `InspectCameraFeeds.views[].ready` exposes that boundary. Capturing
before readiness rejects without creating a PNG. Feed targets explicitly admit
GPU copy-source readback.

Camera image capture rejects retained rendering failures from RuntimeDiagnostics,
as well as an unpresented configuration. A completed frame alone cannot admit
evidence while the renderer reports invalid output. The windowed production
gate is `python3 scripts/api/test_camera_views.py --port <free-port>`; it runs
the authored camera contract and inspects depth, repeatable noise, live reset
and a stationary Sun in one view while another camera tilts. The explicit
balanced preset bounds concurrent GPU allocations for this gate.

## Presentation health and performance evidence

`lunco-render-recovery` owns native GPU failure and presentation-stop state.
Its change-gated diagnostic projection publishes `RenderWarning` as a warning
and `RenderGaveUp` as the `presentation-stopped` error through the existing
`RuntimeDiagnostics` owner. Render warnings and failures appear in Recent
Events without a floating viewport banner. API, authoring review and performance consumers read
that same diagnostic; the renderer does not raise a simulation fault or change
physics or authored settings. A shadow-map allocation OOM reduces only that
map's effective runtime resolution by one power of two, retries rendering, and
publishes an Error in Recent Events describing the requested and effective
sizes. It repeats down to 64 pixels if necessary. The saved Graphics values and
authored light state remain intact; changing that map size or retiring the
scene clears the runtime override. This recovery keeps the viewport and
workbench available when shadow allocation alone exhausted GPU memory. Other
persistent render failures still replace their warning with the terminal error
and stop presentation. Repair removes only this producer's findings. Scene
teardown resets ordinary recovery; device loss survives that boundary and
republishes after scene diagnostics clear.

The `render-shadow` exposure reports `directional_map_size` and
`point_map_size` as the effective live sizes; the corresponding
`requested_directional_map_size` and `requested_point_map_size` retain the
saved Graphics values while a runtime override is active.

`EnginePerformance` retains application-frame timings, which can continue while
presentation has stopped. A numeric FPS alone does not prove rendered output.
Performance acceptance requires clear `RuntimeDiagnostics`, complete visual
readiness and a valid screenshot from the same measurement cohort. Native GPU
failure transitions are covered without exhausting hardware by the renderer's
resource/lifecycle seam test.

## Composition is a crate boundary

The dependency rule is enforced twice: in Cargo and at runtime.

`lunco-luncosim-core` requests only the asset/image/mesh/shader stores needed to
project USD data. Its `default_plugins()` is built from Bevy's
`MinimalPlugins`, with the schedule runner disabled until the headless host
chooses its execution mode. It adds only logging, diagnostics, raw input and
state schedules, `AssetPlugin`, and the USD data stores. The workspace Bevy
baseline omits state and input-focus features. The host substrate opts into
`bevy_state` and the keyboard/mouse event data it uses, while windowed UI
compositions opt into `bevy_input_focus` (`lunco-luncosim-ui` and the `ui`
feature of `lunco-modelica-ui`). This keeps Bevy's window-backed focus plugin
out of headless package closures. It never constructs `DefaultPlugins`,
`RenderPlugin`, `PbrPlugin`, `PostProcessPlugin`, a window backend, or a GPU
resource. The application-level Rhai/policy integration is supplied by
`lunco-luncosim-runtime`, so scripting changes do not belong to the generic
core's source or dependency closure. This remains true when a GUI package is
built in the same Cargo feature-unified invocation.

The windowed `lunco-luncosim-ui` boundary owns `DefaultPlugins`, Bevy
light/window features, the `LuncoRenderPlugin`, workbench, and render recovery. The scripted
render-shadow policy is supplied by the application-edge render recovery and
its owning UI/workbench crates; the default Rhai/world bridge does not depend
on the render-recovery crate. Likewise, `lunco-usd-queries` disables
`lunco-doc-bevy`'s egui default because query providers are shared by API and
headless hosts.

The application presentation closure is kept in lunco-luncosim-presentation.
It owns status/environment projection, terrain horizon, USD camera/light
composition, capture integration, and the final scene presentation bridges.
The UI shell calls that package at the application composition boundary instead
of retaining those bridges as private modules. The updater is a second explicit
edge in lunco-updater, enabled only by the updates feature; ordinary UI builds
do not acquire Velopack or its native update surface.

The outward API follows the same split. `lunco-api-contracts` owns only the
serializable request/response envelopes. `lunco-api-transport` owns server-side
conversion and ECS bridge delivery. `lunco-api-client` owns native HTTP
request mechanics, and `lunco-rhai-repl` is only a terminal adapter that sends
the reflected `RunRhai` command. No client may hand-format HTTP or instantiate
another scripting runtime.

## Visibility work follows adapter capability

The workspace pins its maintained Bevy crates to compatible revisions in the
root manifest and lockfile. `bevy_render`, `bevy_pbr` and `bevy_sprite_render`
retain the same borrowed batch-data contract across those revisions.
Every workspace consumer uses that source through Cargo's shared patch table;
profiling does not require a local path override. The light/PBR owner excludes
exactly zero-output local lights from clustering and extraction without changing
authored visibility. Native changed-light extraction restores their light and
shadow state when output becomes nonzero, including the smallest positive value.

Only cameras that show the 3D scene (`Camera3d`) get shadow cascades of a
directional light; `sunlit_cameras` drops those of the interface cameras.

CPU culling reads two compact tables that stay from frame to frame: one of all
objects for the cameras, one of the shadow casters for suns and lamps. A system
updates only the objects that changed; an object written again with the same
values does not count. Each camera, cascade and lamp face keeps which objects it
reached. While it rests it tests only the changed objects. Otherwise it goes
through the table in order with a quick test of four planes at a time, which
decides about every object that is surely outside or whose center is inside. The
full test decides about the objects at an edge, so the lists are those of a full
test of every object. A list is written only when an object entered or left it.
Small tables are tested on one thread, because handing out the work costs more.

`ViewVisibility` is the union of all views. An entity keeps the mark of the
cameras until their view of it changes; suns, lamps and other systems mark theirs
in every frame. A value that another system inserts lacks the mark, and the next
frame restores it.

The desktop host selects `PbrPlugin::use_gpu_instance_buffer_builder = false`
for native CPU mesh-instance preparation. This bounds per-view preparation
overhead in the interactive scene workloads. Native GPU drawing, material
shaders and shadow maps consume the prepared instance data. Windowed and
offscreen hosts use the same plugin group. The render boundary derives effective
preparation and camera-culling eligibility from the actual native builder and
device support.

Material extraction runs before mesh extraction on the native render schedule.
The CPU instance builder reads the current visible entity's material
association to pack its bindless slot. A mesh entering the view can otherwise
sample slot zero and briefly show Bevy's pink default material.

The CPU extractor also precedes GPU material preparation. If a material
acquires its binding in the same render frame, the renderer reconciles the
native CPU instance's slot after `PrepareAssets` and before specialization
and queuing, gated by the material-binding resource change. The allocator's
published slot is authoritative; an absent prepared material is not a
renderable substitute. USD surfaces never deliberately bind Bevy's default
debug material. The standard material binder waits for explicitly supplied
image dependencies, retaining the previous valid binding while preparing a
replacement. Missing authored material data reports a projection diagnostic
instead of publishing the mesh with a debug surface.

The native CPU instance owner retains dense visible-instance and prepared-uniform
vectors behind one generation-aware main-entity index. Extraction updates
changed rows and reconciles required/optional component removals against the
final source state. It removes hidden or retired rows and repairs the dense
index after a swap. A new owner admits the complete visible inventory; render
recovery requests reextraction of retained rows. The material owner publishes
association deltas after both sweeps; binding-table changes refresh retained
slots. Previous-skin and previous-morph flags are frame-scoped and cleared only
on rows that carried them. Prepared uniforms remain aligned with the dense
instance rows. Only changed transform bits invalidate their prepared transform
data; after material, morph and skin preparation, a compact dense input vector
compares independent allocation, material binding, lightmap, skin and morph
facts before rebuilding a uniform.
Each rebuilt uniform has a distinct immutable data revision. Per-mesh uniform offsets
and slab identities are published
by `MeshAllocator` when its allocations settle and retired when a mesh is freed
or re-extracted. Slab growth preserves the resident offsets. Shadow, opaque and
sorted CPU batches borrow the prepared uniform and revision through
`GpuArrayElement`. The storage-buffer owner retains encoded bytes at the native
batch indices across frames. Matching revisions skip encoding; changed slots
are encoded directly into `BufferVec`. The upload covers the bounding extent
of dirty slots, or the complete active array on GPU allocation growth. Draw
indices, bin membership and ordering are still determined by the native phase
owners on every frame. Devices
without storage buffers retain their native owned dynamic-uniform array and
offset contract. Phase order, batch admission, GPU preprocessing, native shader
layout and render quality are unchanged. These hot-path ownership mechanisms
require no scenario or Rhai policy hook.

GPU-only output buffers allocate the shader array stride through
`<[T; 1]>::SHADER_SIZE`, including alignment padding. Rust's native type layout
does not determine the storage-buffer layout. This matters with scalar math,
which remains enabled for deterministic physics: `MeshUniform` occupies 168
native bytes but requires a 176-byte shader stride. The pinned `bevy_render`
owner implements this allocation contract, including vector-array alignment.
Materials, geometry, lighting, shadows, MSAA and quality settings retain their
existing owners.

The render boundary opts `SceneCamera` entities into Bevy's camera-level
`NoCpuCulling` path only when native `RenderMeshInstances` uses its GPU builder,
the active adapter reports GPU culling support and the camera permits indirect
drawing. A CPU instance builder or `NoIndirectDrawing` retains CPU frustum tests;
device support alone does not establish an active GPU culler. After native
`RenderStartup` refreshes device support, this owner caps the effective native
preprocessing mode to `None` when `RenderMeshInstances::CpuBuilding` is active.
Camera and shadow phases consume that same mode; they must not request GPU
batch sets when their instance builder supplies CPU buffers. Device recovery
repeats the native initialization followed by this active-path admission.
For eligible GPU views, Bevy sends camera mesh-frustum work through GPU
preprocessing. Keep the
marker on cameras, not `Mesh3d` entities: Bevy's per-light visibility systems
exclude marked meshes from their CPU-built shadow lists. Camera-level opt-in
therefore preserves the existing per-mesh light and shadow visibility path and
does not change render layers, authored cameras, or quality settings. Adapter
capability is published from `RenderStartup` to the main world through one
shared atomic flag. One reconciliation pass handles scene cameras already
present; structural observers handle `SceneCamera` and `NoIndirectDrawing`
addition/removal through one reconciliation function. Removal is reconciled
after the structural operation so it consumes the final component set.
Unsupported adapters stay on the default CPU-culling path, and a capability
transition removes only
markers owned by this adapter.

Keep this optimization in `lunco-render-bevy`. Scene-camera reconciliation
remains the sole owner of which authored window camera is active; Bevy's
auxiliary shadow subviews are not extra scene cameras and remain intact.

Before Bevy's visibility and spotlight-frustum systems consume propagated
light transforms, `lunco-render-bevy` validates that each spotlight has a
finite transform and a finite unit direction. An invalid light is hidden and
its shadow map is disabled before Bevy can construct a `Dir3`; the owning
runtime also receives a terminal `RuntimeFaults` record and a
`render-light-transform-safety` diagnostic. This keeps malformed simulation
state visible while preventing a renderer system from panicking on it.

### Blocks of graphics memory

The hosts ask wgpu for `MemoryHints::MemoryUsage`, which reserves graphics memory
in blocks of at most 64 MiB. Mesh buffers grow by replacement: in blocks of
256 MiB the replaced buffers leave holes too small for the next one, and another
block is reserved. A buffer larger than a block gets memory of its own, and the
driver has it back as soon as the buffer is replaced.

A mesh whose USD prim authors no `primvars:st` has no UV attribute. A shader reads
`in.uv` only under `@if(VERTEX_UVS_A)`.

### Immutable mesh assets

`lunco-usd-bevy-mesh::UsdMeshAssets` owns content-keyed CPU preparation
and native mesh identity for analytic USD primitives. Its key retains canonical
f64 dimension bits, shape/axis and the five primitive tessellation counts.
Equal requests share one worker task. Authored `Mesh` and untrimmed `NurbsPatch`
geometry is built per prim, then shared by its content, so copies of a part have
one asset and one draw call; an entity that edits its geometry takes a private
copy first (`SharedMeshAsset`). Curves stay private, because their views write
them in place. `lunco-usd-bevy` retains each prim's
stage, path, canonical generation and full-profile admission fences before
polling or attaching a result. Worker completion does not choose authoritative
simulation order, physics geometry or scene readiness.

The owner holds weak native handles and weak reader interests. Cancelling one
prim does not cancel another reader; reader/asset retirement prunes abandoned
entries through removal events. Missing native assets reject consumption.
Quality edits resolve one replacement asset per content key at the existing
quality-edit boundary, leaving previous keyed geometry immutable. Transient
curves and physics retain their distinct owners.
The terrain/globe caches have different content/lifetime contracts, and the
renderer material cache owns backend material assets; none owns analytic
primitive preparation or weak mesh lifetime.

`lunco-render::SharedMeshAsset` marks an entity using immutable shared geometry.
Entity-specific writers must attach a private mesh and remove the marker before
editing it. Horizon UV installation and NURBS conversion obey this contract.
Point instances record their last inherited asset ID, follow prototype handle
replacement while still inheriting it, and preserve instance appearance and
private mesh edits. Synthetic point-instance children have no public entity
identity; their handle binding is verified as a low-level component seam.
The authored `primitive_mesh_sharing.rhai` gate checks actual reflected native
mesh identity in the production application, including unlike-dimension isolation.
Sharing admits native renderer batching; performance improvement still requires
a matched measurement rather than an asset-count inference.

### Shared shadow-view schedule

`lunco-render-bevy` routes native point/spot `RootNonCameraView` entities from
`Core3d` to `SharedShadowView` after Bevy prepares lights and applies its view
commands. The route is refreshed when native preparation reinserts its label.
The shared schedule is installed during plugin finish, before the pipelined
render thread starts; local-light visibility configuration retains its own
cleanup lifecycle.
Custom schedule labels, output cameras and directional cascades retain their
existing schedules. This continuous render mechanism requires no Rhai policy
hook and does not change simulation admission or authoritative state.

The shared schedule composes Bevy's native uniform allocation, bin unpacking,
early/late GPU preprocessing, indirect preparation and shared shadow systems.
Uniform allocation runs before bin unpacking, establishing each batch's output
offset and clearing its indirect instance counts before preprocessing writes
mesh uniforms. Local-light roots require this stage independently of camera
and directional-cascade preparation.
GPU passes use the native plugin setting and device capability admission, with
the native global prepass query conditions. The admitted GPU systems form
a dependency chain, so this schedule uses Bevy's `SingleThreadedExecutor`
without worker dispatch between stages. The two-pass CPU preparation mode uses
the same executor and native early-before-late order. The window also runs the
frame-level Render schedule single-threaded; Core3d retains its executor. CPU preparation remains in the
frame-level Render schedule. Automatic intermediate deferred flushes are off,
as in native Core3d; final buffer application retains the preparation and draw
order. Camera passes and post-processing do not enter this schedule. Shadow
draws, maps, resolutions, visibility and quality settings remain native-owned.
The `shared_shadow_allocation` graphics fixture uses one point light and
different caster meshes. Its lit and shadowed probes must both appear, with no
red disagreement pixels; the authored camera also enables all three native
prepasses. The schedule test checks native system identities and execution order
without relying on optional debug names.
Production pass inventory, visible shadows and a normal artifact comparison
are required to establish correctness and a performance gain.

### Selected directional-light response

The maintained Bevy PBR owner exposes two numerical `PbrInput` fields:
`directional_light_scale_mask` selects native directional-light indices by bit,
and `directional_light_scale` multiplies their front-surface radiance after
native shadows, before exposure. The constructor initializes mask zero and
scale one. The native buffer admits at most ten directional lights, fitting
the 32-bit mask. Unselected lights, indirect lighting, emissive light and
transmission retain their native accumulation. Clearcoat remains part of the
native front-surface BRDF. No material policy or scene identity enters Bevy.

Application shaders configure the response through the shared
`terrain_set_sun_response` before calling `apply_pbr_lighting`. The material
owner bounds photometry and visibility. The scene Sun query publishes its identity
in `MaterialResponseLight`. During per-view light packing the renderer sets
`material_response_light_mask` for that entity after render-layer filtering and
the native light limit. Two coincident directional lights retain distinct responses. Cascade-debug rendering
retains native visualization. The response is fragment-local numerical data;
it has no scene cache or teardown state. The root workspace manifest selects
the maintained native source required by these shader consumers.

The `directional_light_response.rhai` graphics observer sets up two lights
through typed transient USD operations. Its GPU shader checks native default
identity, linear accumulation, independent fill lighting, missing-Sun identity
and bounded negative/visibility controls. Run
`scripts/api/test_directional_light_response.py` with `LUNCOSIM_BIN`, an explicit
free `--port`, and `--output`. It checks the authored setup verdict, both positive
pixel colors, no failure pixels, diagnostics, unchanged fixture source and owned
API shutdown. `LuncoRenderPlugin` registers native `RenderLayers` for the existing
Rhai component API: adding its default value scopes a preview light out of
structural Sun selection while retaining visibility on layer zero.

### Shadow GPU diagnostics

When Bevy's `RenderDiagnosticsPlugin` is enabled, `LuncoRenderPlugin::finish`
composes each native shared and per-camera early/late shadow system between
timestamp systems with Bevy's system pipe. The native delegate retains its
implicit dependency set and runs exactly once in its selected schedule. Shared
passes are instrumented in both Core3d and SharedShadowView; camera passes are
instrumented in Core3d.

PBR's system-local before/after rules are reapplied to each pipe: early shadows
follow early indirect preparation and precede depth downsampling and late
shadows; late shadows follow late indirect preparation and precede main indirect
preparation and the main pass. Removal preserves dependencies targeting the
native implicit set, but deletes rules attached to the removed system itself.
The schedule seam test covers both forms of dependency. The begin system
validates all of the delegate's parameters, including its `ViewQuery`, before
opening a span;
an unrelated root therefore skips before any timestamp. The pipe's read-only
World access keeps those facts stable through the native call. Both timestamps
run on the same CPU thread through Bevy's existing recorder.

The pipe queues its three render contexts in begin/native/end order, preserving
GPU submission order. No dependency source, shadow draw,
cascade, map resolution or simulation schedule changes. Ordinary builds without
render diagnostics retain the native systems. The four `lunco_shadow_*` spans
cover shared point/spot maps and camera-owned directional cascades separately.
Late spans can contain only timestamp overhead when occlusion culling has no
late work. Timestamp support and Bevy's per-frame query budget limit GPU
coverage; CPU-only or missing GPU spans do not establish zero GPU cost.

Each admitted early shared pass also nests `lunco_light_depth/<pass_name>`
inside `lunco_shadow_shared_early`. Native exports include the parent prefix;
these child spans attribute individual depth passes and must not be added to
their parent totals. The paired `lunco_shadow_view_work` CPU span records the
render entity, native pass label, viewport size, optional phase presence and
emptiness, and native bin/set counts. It measures the admission snapshot, not
the native pass's CPU execution. Bin counts are not draw or instance counts;
unchanged counts do not establish unchanged caster inputs. Pass labels and
render entities identify the current render allocation, not authored asset
identity. The child closes before its parent on the same queued end context.

### Local-light shadow relevance

Bevy shares each local light's shadow map across active 3D cameras, but its
default view preparation can still schedule the map when the light cannot
affect any output. Before `prepare_lights`, `lunco-render-bevy` checks every
extracted 3D camera frustum and render layer against a conservative bound for
the light's influence: a point light uses its finite range sphere, while a
spotlight uses a sphere enclosing its finite cone frustum. False positives keep
extra maps; a map is skipped only when the bound is disjoint from every
layer-compatible camera. Boundary tests include a floating-point error pad,
and missing or malformed bounds keep the map for layer-compatible cameras.
Disjoint render layers prove irrelevance without requiring a cone bound.

The adapter changes only `ExtractedPointLight.shadow_maps_enabled` in the render
world for that frame. A typed `LocalLightShadowIntent` component is extracted
from changed main-world point/spot lights and render identities. The filter
restores that intent before each frame's relevance check, including when no
output camera remains: Bevy's native light extraction is incremental, so camera
reactivation cannot depend on another light edit. It does not mutate the authored point/spot light, suppress
direct illumination where it can reach visible geometry, alter shadow
resolution, or change quality settings. It considers all active extracted 3D
cameras, including offscreen capture cameras, rather than assuming the primary
window is the only output. This removes only irrelevant local-light shadow-view
preparation and rendering; Bevy's main-world per-light caster visibility pass
runs before extraction whenever any point or spot light exists. The renderer
installs that native delegate with Bevy's current-population query condition
through the public schedule replacement API, preserving its implicit type set,
visibility set and native preparation/visibility ordering edges. With no local
lights the pass has no output and is skipped;
adding either light type wakes it on the next update. Native local visibility
retains exact per-face memberships and their per-frame visibility union.
Changed caster membership, bounds, transforms, masks, visibility ranges and
component retirement reconcile affected stable light views. When light poses,
frusta or widely changed inventories require a full rebuild, all admitted
local views share one parallel caster traversal and separate per-light result
queues. The native sphere, oriented-bound and frustum tests remain authoritative;
only changed sorted memberships advance the extracted visibility component.
Directional caster work and native shadow-LOD extraction retain their own schedules. The native
execution-tick regression covers empty and directional-only worlds, point/spot
addition and removal, and installation into both uninitialized and initialized
schedules.

An extracted local light and its shadow-view tracker share one lifetime.
When Bevy removes an invisible `ExtractedPointLight`, the adapter retires its
`PointAndSpotLightViewEntities` only if the light is still absent at deferred
commit. Removing that native tracker invokes Bevy's existing shadow-view cleanup;
re-extraction supplies a fresh required tracker. Parked lights therefore cannot
leave render-graph roots behind, and same-boundary re-extraction retains live
views. Main-world light and document lifetimes are unchanged. Native shadow
extraction updates only changed lights; table retirement separately checks
the complete current shadow-enabled source inventory. An unchanged light
keeps its extracted caster table, and a renewed render-entity mapping
re-extracts it. Zero-output, invisible, or shadow-disabled sources retire
their tables without disturbing unchanged neighbors.

Native point and directional/spot depth arrays are GPU-owned allocations
retained while their complete texture descriptors match, including their
sampling views. Every local shadow view records the exact texture identity and
array-layer index. Texture replacement, changed point-light ordering and
changes to the directional cascade reservation rebind affected shadow views
even when the light itself is unchanged. GPU recovery reinitializes the array
owner. Shadow depth is still drawn using the native pass; allocation retention
does not admit depth-content reuse. Moving lights require new projections,
and any future content reuse must prove the complete caster, material, shader,
deformation and draw-completion contract as well as the allocation lease.

### Raytracing geometry admission

Bevy Solari retains mesh compatibility metadata independently of instance
admission. The render-world raytracing mesh instances request acceleration
structures for compatible resident meshes, including meshes extracted before
the backend was selected. Multiple instances share one BLAS. Mesh replacement
or retirement invalidates the corresponding BLAS and compatibility state;
retirements keep the native TLAS lifetime contract. The preparation system
never encodes or submits an empty build. Ordinary raster-only meshes do not
cause acceleration-structure construction.

### Checking a new crate

When adding a crate to the simulation core, check both sides before merging:

```sh
cargo tree -e normal -p lunco-luncosim --no-default-features --features server -i bevy_render
cargo tree -e normal -p lunco-luncosim --no-default-features --features server -i bevy_egui
```

Both commands must print `warning: nothing to print.`. A new render or UI edge
belongs in the GUI composition root, or in a separately named optional feature;
do not repair the failure by initializing render resources in the headless
group.

## Ownership map

The host substrate and domain composition are separate production packages;
keep additions in the smallest package
whose dependency closure can express the contract:

| Package | Owns | Must not own |
| --- | --- | --- |
| `lunco-luncosim-core` | headless Bevy substrate, raw input/state schedules, asset source/type registration, task-pool policy, stamped build constants and startup logging, and log deduplication | input-focus/window plugins, domain plugins, GPU resources, egui, or render policy |
| `lunco-luncosim-simulation` | renderer-independent simulation composition, physics, USD load/projection, terrain, Modelica/cosim, and headless execution | windows, GPU resources, egui, or render policy |
| `lunco-luncosim` | process/CLI dispatch | simulation rules or renderer/window composition |
| `lunco-luncosim-ui` | window/render composition, input-focus plugins, and interactive shell assembly | headless simulation rules, application presentation bridges, or a second runtime loop |
| `lunco-luncosim-presentation` | application-edge status, environment, camera/light, terrain-horizon, capture, and scene presentation bridges | headless simulation rules or reusable shell contracts |
| `lunco-updater` | optional native update startup, checks and installation | presentation, ordinary UI builds, headless runtime, or update policy in simulation core |
| `lunco-scripting-bridge-core` | interpreter-free language-neutral world bridge mechanism | authored policy, language runtimes, or render/UI dependencies |
| `lunco-scripting-bridge-spatial` | active-frame pose, navigation, geolocation, and entity projections | generic reflection, language runtime, or render/UI policy |
| `lunco-scripting-bridge-time` | deterministic simulation-clock and clock-domain projections | spatial pose, authored policy, language runtime, or render/UI dependencies |
| `lunco-scripting-bridge-usd` | composed USD document-generation and prim-path projections | authored policy, language runtime, or render/UI dependencies |
| `lunco-scripting` | language-neutral documents/lifecycle plus optional Python backend | Rhai world runtime, authored Rhai policy, or unconditional render/UI dependencies |
| `lunco-scripting-rhai-world` | Rhai world bridge, scenario runtime, policies, and native hook-provider lifecycle | render/UI dependencies or a second scripting lifecycle |
| `lunco-scripting-rhai-runtime` | Rhai commands, tools, timelines, and source assets; composes the world package | render/UI dependencies or a second scripting lifecycle |
| `lunco-usd-queries` | UI-free document/query providers | egui defaults or workbench state |
| `lunco-doc-bevy` | ECS document/journal lifecycle | presentation widgets (its egui bridge is opt-in) |
| `lunco-render-*` | GPU composition, render-recovery policy, and the concrete USD prim contour pass | simulation state or USD topology |
| `lunco-api-contracts` | pure serialized API envelopes | ECS, Bevy, HTTP, or command-specific behavior |
| `lunco-api-client` | generic native API endpoint and HTTP request/response mechanics | Rhai evaluation, ECS access, or simulator policy |
| `lunco-rhai-repl` | terminal input/output adapter for `RunRhai` | HTTP framing or a second Rhai engine |

When a new capability does not fit one row, split the *contract* first (data
types and events in a small, UI-free crate), then add one adapter at each edge.
Do not make the core depend on an application adapter merely to avoid a missing
resource: a missing edge must fail loudly at the composition boundary.

## Which Bevy crates are render-free

Bevy separates shader assets and compilation from the renderer. Check a crate with `cargo tree -p <crate> --depth 1`:

| render-FREE — safe below the line | forces `bevy_render` → wgpu/naga |
|---|---|
| `bevy_mesh` — `Mesh`, **`Mesh3d`**, `Indices` (depends only on `wgpu-types`) | **`bevy_pbr`** — `MeshMaterial3d<M>`, `StandardMaterial` |
| `bevy_camera` — **`Camera`, `Projection`, `Visibility`** | `bevy_core_pipeline` — `Camera3d`, `Bloom`, `Tonemapping` |
| `bevy_light` — `DirectionalLight`, `PointLight`, cascades | |
| `bevy_shader` — shader assets, loader and renderer-independent cache; WESL frontend | |
| `bevy_image`, `bevy_asset`, `bevy_scene`, `bevy_gltf`, `bevy_picking` | |

So a headless world can hold geometry, transforms, cameras, lights, visibility, glTF and picking.
**The one thing in the common spawn path that drags in the GPU is the material.**

> **Rule: a domain crate may name `Mesh3d`. It may not name `MeshMaterial3d`.**

`cargo tree` can check that rule.

## The shape

The domain crate states *intent* and stops:

```rust
// domain crate — render-free
commands.spawn((
    Mesh3d(mesh),                 // bevy_mesh — free
    PbrLook { .. },               // a plain Component: our data, no bevy_pbr
    Transform::from_translation(pos),
));
```

`lunco-render-bevy` observes the intent and binds the material. It is the only crate that names one.

Headless simply never adds `LuncoRenderPlugin`. No `#[cfg]` anywhere in the domain crates. The
appearance components stay in the world either way — they are simulation-visible *intent*, which is
also what makes them serializable to USD and replicable over the wire.

## The intents

`lunco-render` (render-free) and `lunco-materials` (render-free) hold the whole vocabulary.
`lunco-render-bevy` is the material-binding crate. `lunco-render-recovery` owns the
render-bound GPU error handler, adapter capability admission, transient shadow
resolution recovery, and presentation gate. The
GUI-only `lunco-workbench` consumes those capabilities for its rendered shadow-settings
surface, but neither recovery nor the workbench is reachable from the headless server.

| intent | in | binds to | notes |
|---|---|---|---|
| **`PbrLook`** | `lunco-render` | `MeshMaterial3d<StandardMaterial>` | a plain surface as data: colour, roughness, metallic, emissive, IOR, clearcoat, specular tint, `SurfaceAlpha::{Opaque,Mask,Blend,Add}`, and all five `Handle<Image>` texture channels (`bevy_image` is render-free) |
| **`ProceduralSkybox`** | `lunco-render` | fullscreen background pass | a scene-owned marker that tells the render binder to use the accompanying shader look as a camera background without projecting a finite mesh |
| **`ShaderLook`** | `lunco-materials` | `MeshMaterial3d<ShaderMaterial>` | a custom `.wesl` with an **open, user-defined parameter set** and typed `ShaderTexture` native/prepared sources; live inputs use predeclared `lunco-port-core` slots — see [shader-layers-and-params.md](shader-layers-and-params.md) |
| **`SceneCamera`** | `lunco-render` | `Camera3d` + tonemapping + MSAA + bloom + Bevy `ClusterConfig` | the query filter for "which camera is the scene one?", so domain crates need no GPU stack to ask it; the render binder uses Bevy's single-cluster topology when no clusterable object exists and follows light lifecycle events |
| **`PartMerge`** | `lunco-render` | one mesh for several parts | the author's choice whether parts are [drawn together](#parts-that-are-drawn-together) |
| **`WorldLabel`** | `lunco-render` | `Text2d` + font + colour | a spacecraft's *name* is simulation data; the glyphs are not |

`PbrLook` states the **physics**, not one backend's parameterisation of it. IOR is the
worked example: `PbrLook` carries `ior` (as does `UsdPreviewSurface`), while Bevy's
`reflectance` — Filament's remap of the same quantity, `F0 = 0.16·r²` against Fresnel's
`F0 = ((1−ior)/(1+ior))²` — is derived in `lunco-render-bevy::bevy_reflectance_from_ior`
and known nowhere else. A second backend would remap from the same `ior`. Carrying both
would let a look reflect like diamond and refract like glass, and would need to persist a
`reflectance` that USD has no attribute for.

### Shadow filtering ownership

`lunco-render-bevy` owns the backend choice for sampling the cascaded shadow maps.
Planar tent filtering uses four hardware depth comparisons for a phase-correct
3×3 kernel and uses hardware comparison on cubemaps. Gaussian uses nine
comparisons on planar maps.
Every non-fast `Camera3d`, including one projected asynchronously from USD, receives
the selected Graphics shadow filter unless its owner already supplied one.
`High` uses the 3×3 tent, `Balanced` uses Gaussian and `Low` uses the hardware 2×2 filter. Graphics edits update only filters that
Graphics supplied. Temporal filtering is not offered because scene cameras do not use
temporal anti-aliasing, and PCSS remains behind Bevy's experimental feature. The
physical `UsdLuxDistantLight.inputs:angle` remains owned by USD and the horizon-shadow
path. Fast mode deliberately does not attach the standard PBR shadow filter.

The shadow portions of the Graphics presets balance range and caster memory as
follows:

The concrete Low, Balanced, and High profile maps are authored by the
deterministic `render.quality_profile` policy in
[`assets/scripting/policy/render_quality_profiles.rhai`](../../assets/scripting/policy/render_quality_profiles.rhai).
The same source authors `render.default_quality_profile`, which selects the
initial profile for fresh settings. `lunco-render` declares both typed hook
contracts and its `RenderQualityPolicyPlugin` loads and validates all three
maps before quality-dependent scene projection in graphical and headless hosts.
The GPU recovery crate consumes the same catalog for presentation recovery.
CLI requests are applied from that catalog, and saved custom Graphics values
are preserved. Rust owns field conversion, range and memory checks, and
applying validated values; it does not contain a second Low/Balanced/High
settings table or default choice.

| Preset | Directional map · cascades · near split · range | Point map · caster caps (directional / point / spot) | Filter | Estimated depth maps / ceiling |
| --- | --- | --- | --- | --- |
| Low | 512 px · 1 · 20 m · 600 m | 512 px · 1 / 2 / 2 | Hardware2x2 | 15 / 32 MiB |
| Balanced | 2048 px · 3 · 40 m · 1500 m | 1024 px · 1 / 4 / 4 | Gaussian | 208 / 256 MiB |
| High | 4096 px · 4 · 30 m · 3000 m | 2048 px · 2 / 8 / 16 | Tent 3×3 | 1792 / 2048 MiB |

Estimates cover the configured maximum caster counts and Depth32Float map textures;
all spot maps share at most
`SPOT_SHADOW_LAYERS` (8) layers of the directional map size. The ceiling is a logical shadow-allocation
limit, not a prediction of total GPU memory use. Scenes without shadow attributes use
the selected Graphics profile, so Low, Balanced, and High keep their own far range and
first-cascade bound.

High also raises streamed terrain to depth 9 with 65 vertices a side and a budget of 432
tiles. Across a 1 km crop a deepest-level tile spans about 1.95 m, about 3 cm per
interval, which is the scale of rover-size detail.

`ProceduralSkybox` is a render-free scene intent owned by `lunco-render` that may accompany `ShaderLook` from `lunco-materials`.
The USD projection reads the registered `LunCoProceduralSkyAPI` on its `Xform`
owner, stamps this intent, and projects no `UsdGeomGprim` for that background.
The sky shader remains an ordinary bound `UsdShade.Material`; it opts into
celestial Sun uniforms by declaring `sun_dir_world` and `sun_tan_radius` as
`//!@engine` inputs. The engine writes those uniforms from the causal
`WorldTime` Sun light direction, independently of camera poses, only
when their reflected values change. Shader schema reflection can finish after
the sky material is first bound, so a change to the sky's `ShaderMaterial`
also refreshes the uniforms once the fields become available.
This is continuous render data, so the Rust render adapter owns the update;
Rhai remains available for authored scene and lesson policy. There is no
shader-filename switch. The `lunco-render-bevy` binder keeps the same reflected
`ShaderMaterial` and parameter values, but queues that material as one non-mesh
item in Bevy's built-in `Opaque3d` phase. The phase renders it after opaque
geometry in the same render pass, so Bevy owns the color/depth lifecycle and
reverse-Z depth testing leaves the already-rendered scene in front while the
clear value admits the background. It therefore has no mesh, radius, culling
bound, or camera far-plane dependency. The binder tracks the owner, shader,
target format, and MSAA sample count for each queued item, removing its prior
opaque-phase item before queuing a changed specialization. A scene must have at
most one active procedural background owner; multiple owners disable the pass
until authoring is corrected. Textured `DomeLight` remains the separate
environment-lighting path.

`ShaderLookReady` is the render binder's dependency-presence latch. A shader
`Added`/`Modified` event invalidates the latch because reflection and material
packing may have changed; a referenced image `Removed`/`Unused` event does the
same because the material can no longer bind its declared texture. Image
`Added`/`Modified` events are in-place content publication and do not invalidate
an already-ready material. Toggling the latch for those ordinary updates hides
streamed meshes for an ECS turn and can present as terrain flicker. When a
content-key change selects another cached material, the binder applies the same
rule: an already-ready replacement preserves the latch, while a replacement
whose shader layout or declared images are not ready clears it until the normal
readiness pass proves the dependency contract again. This keeps terrain edge
stitch variants from entering a deferred remove/re-add cycle.

Stage readiness is a positive contract: the fragment source must expose
`@fragment`, and an authored optional vertex source must expose `@vertex`.
Combined WESL modules are valid. A missing stage is not converted to a PBR or
neutral material; the shader owner removes the invalid concrete binding and
publishes a `RuntimeDiagnostics` error. Any recovery is an explicit USD/Rhai
authoring decision, not a renderer fallback.

### Three rules you must not break

1. **Identical looks share one material.** The binders cache by the look's *content*
   (`PbrLook::key()` / `ShaderLook::key()`, floats quantised to 1e-4 so a rounding error cannot mint a
   second material). 6000 rocks that look alike cost **one** material and **one** bind group.
   **Corollary: never vary a look per-instance.** Bucket the value first (see the terrain LOD band and
   the rock radius buckets for the pattern), or you get a material and a draw call per instance.

2. **Anything ANIMATED must set `unshared: true`.** A look whose value changes every frame re-keys the
   content cache every frame — minting a material per frame and freeing none. That is an unbounded leak
   that presents as a slow memory climb, not a crash. `unshared` gives it a private material the binder
   mutates in place. (USD `displayColor` timeSamples hit this immediately.)

3. **An entity must never carry `PbrLook` and a shader material at once**, or the mesh **draws twice**.
   Taking the shader path must `remove::<PbrLook>()`, not merely replace the material.

## What has no intent form

Not everything visual is *appearance*. These live in `lunco-render-bevy` directly:

- **`horizon_shade`** — a per-frame heightfield/sun **uniform feed** into the terrain shader. It is
  not a look. The horizon **maths** is render-free and stays in `lunco-environment`.
- Camera binding realizes the bloom intent published by the environment owner.
- **Terrain map source reconciliation** remains a render-free `ShaderLook` update in
  `lunco-terrain-surface`; this crate only turns that intent into a GPU material.

For non-terrain shader materials, the same binder performs a full material pass
only on initial binding, when the sun becomes available/unavailable, or when its
direction or angular radius crosses the existing uniform tolerance. Between those
changes it visits only newly added or reassigned material bindings. This changes
CPU-side discovery work, not the shader values or terrain quality settings.
The terrain path rebuilds membership from the live LOD-tile query but reuses its
per-terrain handle vectors and unique-material set; invalid-sun clears inspect
before mutable access so already-clear assets are not marked modified again.

Screenshots do **not** live there either. `CaptureScreenshot` needs `bevy_render`, so its GPU half
lives in **`lunco-capture`**, and `lunco-api` has no `render` feature. It is not in
`lunco-render-bevy`, because `lunica` takes screenshots but has no 3D renderer: it links `bevy_render`
through egui and never adds `LuncoRenderPlugin`. Never make a render dependency a default feature:
every consumer would then have to remember `default-features = false`.

`lunco-api` keeps only the DISPATCH, because raw-PNG mode must defer the HTTP response until the capture
lands and only the executor knows the correlation id. That deferral is now **generic**
(`register_deferred_command::<T>()`), so the substrate names no domain command. The owning
handler is responsible for emitting exactly one completion event; the executor does not invent a
result when that contract is violated.

**Feature placement trap:** enable `lunco-capture/api` from a rendered host's **`ui`** feature, never
from its `api-transport` feature. The headless server enables `api-transport` too, and enabling capture there
drags GPU readback and image I/O straight back in. `lunco-workbench/api` remains the shell's separate
workspace-query feature; it is enabled by the GUI host alongside `lunco-capture/api`.

## Why this needs a machine, not vigilance

The failure is **invisible to code review**. Cargo unifies features across the whole graph, so a
single missing `default-features = false` anywhere silently re-links wgpu into every
binary. Typical causes are a default `ui` feature that pulls `bevy_egui`, and one `Text2d` label in a
domain crate, because `bevy_sprite_render` pulls `bevy_render`. Only `cargo tree` shows either.

Hence [`scripts/check_render_decoupling.sh`](../../scripts/check_render_decoupling.sh):
it asserts the server links none of `wgpu`/`bevy_render`/`bevy_pbr`/`bevy_core_pipeline`/`egui`/`winit`/`bevy_input_focus`,
and that `bevy_pbr` remains confined to the explicit render boundaries (`lunco-render-bevy`,
`lunco-workbench`, the GUI application, and USD visual dev targets).

## What this is not

It is **not** a "headless renderer" or a second render path. `lunco-render-bevy` remains the only
material binder using `bevy_pbr`. Material binding happens in an observer after the spawn, so no code may expect the material in the
same tick as the mesh.

The GUI is **not** feature-gated into the domain. Renderer/window selection is
owned by the `lunco-luncosim` application shell, while
`lunco-luncosim-core` contains no UI feature or renderer dependency. The
renderer-independent domain composition is installed by
`lunco-luncosim-simulation`; the simulation crates contain no GUI conditionals.

## Directional shadow reference frames

A leased scene camera selects the BigSpace grid of its source. The active orbital
view uses its target body's fixed frame. Observation mirrors use
their own finalized viewpoints. Preview studios use their private render world.
After BigSpace propagation, the camera binder presents the nearby grid cell
centre, its absolute grid coordinates and its render orientation to Bevy's
`DirectionalShadowReference`.

The native fitter transports the light-plane axes with the Sun in the receiving
frame. The first active view establishes a nearby physical datum for that light
and frame. Simultaneously admitted views use stable entity order. Each view
projects its cell displacement from the shared datum in double precision and
reduces the result modulo its own cascade pitch. Closing or reopening a view
preserves the datum while its light and receiving frame live. The fitter
reserves space for the centre snap, effective normal offset and filter support
in XY, and for normal and depth bias in Z. Culling, cropping and lighting use
the published projection.
The light crate's reference-grid test exercises render translation, rotation,
patch handoff, frustum coverage and a Sun crossing the orientation pole.

## Directional shadow range fit

The Graphics profile, authored USD and `SetEnvironmentLight` select the shadow
range, usually for terrain: the first Balanced cascade spans 40 m, so one texel
is about 4 cm. A satellite 10 cm across, seen from a metre away in empty space,
would get a shadow a few texels wide, displaced by biases as large as itself.

`lunco-render-bevy::shadow_range_fit` covers that case. When every receiver
inside the selected range lies within the selected first cascade, all cascades
are fitted to the farthest of them, with the same cascade count. The metric
depth bias scales with the range; the normal bias is in texels and follows by
itself. Range steps are a factor of √2 with hysteresis, so a turning or
drifting object does not change its texel size. One receiver beyond the first
cascade, such as terrain, keeps the selected range exactly.

The selection remains the only stored setting. The fit is written just before
Bevy builds the cascades and taken back in the next `First`, so commands, the
inspector and saved settings never read a fitted value. A mesh that is drawn
far away but receives no shadow, and is not meant to, should carry
`NotShadowReceiver`. The `object_shadow` editor scene checks the size of a
small object's shadow and that it holds while the object moves.

## Shadow maps that stay

The shadow pass of the Bevy fork (`bevy_pbr`, `render/shadow_retention.rs`) draws
a map only when the result would differ from what its texture layer holds. The
layers live across frames, and a large one is expensive to clear even when no
caster is in it. `RetainedShadowMaps` describes the contents of each layer by
value: the shadow view, the light's matrices, the scissor rectangle, the identity
of every pipeline, and a revision of the casters. The revision changes when a
caster joins or leaves the phase, when an instance gets another transform or mesh
(compared by value, since change ticks also report equal writes), and when mesh
data is uploaded again. A map without casters equals every other empty map, so it
stays even while the light moves.

A map is drawn in every frame if one of its casters can change without a trace in
that description: a depth pass that reads the material (alpha masks, a material's own
vertex stage without the declaration below), a skin, morph targets, a visibility range, occlusion culling, or an
item that is not a mesh. A depth pass of opaque meshes has no fragment stage, so a
material without a vertex stage of its own is not bound in it, and meshes of
different materials share one draw. `ShaderMaterial::uses_prepass_vertex_shader`
reports whether a vertex stage was authored.

Streamed ground has such a vertex stage: it moves a vertex by its distance from the
camera, but only between `morph_start` and `morph_end`. The shader says so with
`//!@capability lunco.vertex.lod-morph.v1`. The capability promises that the place of
a vertex depends on nothing but the mesh, the transform, `stitch_edges`,
`morph_floor` and that distance. `ShaderMaterial` then reports the band to the
renderer (`Material::lod_morph`), and a map with ground in it is drawn again only
when the camera moves while a tile lies in its band, or when one of those values
changes. A vertex shader that reads anything else for a position must not declare it.

Things at rest in a simulation creep by micrometres. `ShadowMapTolerance` says how
far a lamp or a caster may move from the place it was drawn at before the map is
drawn again: 0.02 mm, and for the direction of a lamp 1/64 of a texel. Small motions
add up, so a slow drift is drawn as soon as it exceeds the limit. The owner is
`lunco-render-bevy` (`shadow_view_schedule.rs`). While a recorder holds the clock the
tolerance is zero: a picture of a take must not depend on what was drawn before it.

Usually only a few casters move in the light of a lamp. The fork then keeps a copy of
the map that holds only the casters at rest. The pass starts from that copy and draws
the moving casters on top; the nearer depth wins, as it does when all are drawn. A
caster counts as moving from its first motion beyond the tolerance until it has stood
still for 30 frames. A copy is made once the casters at rest and the lamp have not
changed for two frames, and dropped when it is no longer of use. A take draws all
casters in one pass instead.

The cascades of the Sun follow the camera, which would give new maps whenever it moves.
With Bevy's `CascadeRest` a cascade stays in place instead while its slice of the view
fits into it, and its map holds a margin around that slice. Its texels are as large as
without that. These maps are kept as those of lamps are, with two differences:

- A caster may be off by 1/64 of a texel of its cascade. Ground that changes its shape
  with the distance counts too. `LodMorphSlope`, which the terrain stream sets when it
  publishes tiles, says how far a vertex moves at most per metre of the camera, so the
  map is drawn again before that exceeds the limit. Rocks fade over hundreds of metres
  and wait until the camera has moved by four texels.
- To copy a whole cascade takes as long as to draw it. So a copy is made after eight
  quiet frames, and while only some casters move, the pass restores and draws just the
  rectangle that they left or entered.

A camera that goes more than 1/1024 of the map in a frame gets its cascades placed anew
in each frame, with no margin. So does a take, which must not depend on earlier frames.
The owner of the limits is `rest_sun_cascades` in `shadow_view_schedule.rs`.

`RenderInventory.shadow_maps` reports the maps `drawn` and `kept` in the last
rendered frame, how many of the drawn ones began with a copy (`drawn_on_copy`), and
`spot_sizes`. `drawn_in_total` and `drawn_on_copy_in_total` count over all frames so far,
so two reads tell what was drawn between them. The scene test `shadow_map_retention` holds both sides: all maps
are kept while nothing moves or a caster only creeps, and the shadows follow a
caster that moves, disappears or returns, and a light that moves.
`shadow_map_terrain` does the same for ground under a lamp and a camera that flies.

## Sizes of the shadow maps of spot lights

Lamps, headlamps and all other spot lights share a texture array with the cascades of
the Sun, in layers of their own behind the cascades. A map is a square tile in such a
layer. The Sun's cascades and the shadows of the terrain horizon do not take part in
this. The owner is `render/spot_shadow_tiles.rs` in `bevy_pbr`.

- **Size.** No texel may cover more than a pixel on any lit point that a view can see.
  For a point at the distance `a` from the lamp and `b` from the camera this depends on
  `a / b`, whose largest value over the cone has a closed form. The size is the next
  power of two, from 512 to `directional_shadow_map_size`; with the camera inside the
  cone it is the full size. A lamp whose cone no view sees gets the smallest map.
- **Changes of size.** A map grows at once. It shrinks when 1.25 times the need fits in
  the smaller size, so it does not flip back and forth. In a take the size follows from
  the current frame alone.
- **Place.** Tiles are placed by falling size along a Z-order curve, so they fill the
  layers without gaps, and the layout is the same for the same sizes. The maps share at
  most `lunco_render::SPOT_SHADOW_LAYERS` layers; beyond that the largest are halved.
- **Edges.** Four texels around the cone belong to the tile but not to the cone. The
  filters reach three texels far and never read the map of another lamp.

`shadow_map_retention` flies the camera away and back: the map becomes as small as
allowed, then as large as before, and the picture is the same again.

## Directional shadow receiver raster bounds

`lunco-render-bevy::shadow_receiver_crop` owns conservative raster culling for
native directional cascades. It projects the native camera-frustum slice into
the unchanged native cascade, then applies an outward scissor rectangle around
all possible receiver reads. Casters, projection matrices, texel density, depth
bias, cascade overlap, material shading and shadow filtering remain native.
The error envelope includes f32 matrix cancellation, normal/depth bias and the
native fixed filter footprint, including the four-comparison tent. Perspective coverage includes the
apex; orthographic coverage starts at the actual near plane.

A native StandardMaterial is eligible when unlit or without diffuse
transmission. A custom material's current reflected layout must match its loaded source and
carry the receiver capability. Its fragment source explicitly declares
`//!@capability lunco.shadow-receiver.surface.v1` through the existing shader
reflection owner. This contract covers every conditional entry point and its
imports: directional shadow reads use the rasterized surface world position,
its matching view-space depth, normals of length at most one, and the native
configured `fetch_directional_shadow` filtering path, or perform no directional
shadow reads. Direct texture reads and independent filtering footprints require
full native rasterization. Arbitrary displaced lookup positions, custom cascade
selection and transmitted back-surface reads do not satisfy the contract.
Fragment sources without the capability remain fully supported with native
full-map rasterization. The owner caches admission by material and Shader
asset identity, updates on asset/schema changes, and uses typed asset IDs in
the render loop. The scene-scoped receiver-domain proof is the union of render
layers containing a visible receiver with an unbounded material. It updates on
material admission, receiver membership, visibility, layers, and enable/disable
lifecycle changes. Each camera tests its own mask against that proof rather
than scanning the entire receiver inventory again. It does not parse sources
or hash shader paths per frame.

A Shader source modification retires all current custom-source proofs before
extraction, including consumers of imported or embedded libraries without a
second import resolver. A retired proof cannot be readmitted during its Shader
asset's lifetime: an earlier compiled pipeline
can remain in use while a replacement compiles. Asset removal retires the
source record. This application asset lifetime differs from the scene lifetime
of projected rectangles. `ReceiverCropInputs` is a registered SceneResource;
the main world computes the exact rectangle map in reusable scratch and
publishes only changed entries or removals. Camera-owned reflected
`DirectionalShadowRaster` facts retire with the camera. The render world hands the
rectangles to the native pass through `ShadowMapScissors`, which applies them after
the clear. These facts report
main-world projected work, not proof that the GPU accepted a rectangle.

Temporal filtering, camera jitter, sub-camera/custom projections and unknown
material consumers retain the native raster. At the render consumer, PCSS or a
native shadow viewport with a different allocation size also declines the crop.
An early pass that draws clears the full map first. Receiver rectangles restrict
rasterized draws, not the attachment clear, so a removed caster or a moving
receiver cannot leave old depth in a later sampled region, and another rectangle
makes the map another one. The late pass loads the result of the early one.
Point and spot maps never have a rectangle. The native pass sets the scissor once,
after the clear, so no draw function is wrapped and nothing has to be restored:
every render pass starts with the complete one.

The native `TemporalJitter` component is registered for ordinary typed
reflection. The authored `shadow_receiver_crop.rhai::set_shadow_test_control`
helper uses explicit zero jitter to exercise full/cropped raster admission in
one process. This changes no projection or quality setting. Pixel equality must
be established while paused; normal FPS acceptance resumes authoritative
physics before alternating the control. Shader-source editing is a different
operation and still retires source proofs.
No dependency Rust implementation or second shadow pass is copied.

Run `scripts/api/test_shadow_receiver_crop.py --port <free-port> --output
<evidence-dir>` against the production `LUNCOSIM_BIN`. It exercises the authored
Rhai admission verdict, an unbounded shader source and source restoration,
displaced shadow/lit probes, exact GPU image equality and camera retirement through `ClearScene`.
Use a separate matched, uninstrumented lunar-base-model run for FPS acceptance.
