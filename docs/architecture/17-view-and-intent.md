# 17 — LunCoSim View & Intent Architecture

> Status: Active · Audience: contributors on input, camera, and control systems
>
> **TL;DR.** A 5-layer control model that decouples raw input from physical
> execution (UserIntent → … → actuation), keeping the camera and intent
> systems modular and headless-safe.

**Status: implemented in layers.** The `ViewPoint` / `CameraDevice` names
described in §1–§5 remain an aspirational ontology and are not required
components. The reusable implementation is split across focused owners:
`lunco-usd-bevy-camera` decodes standard USD cameras and camera roles,
`lunco-camera-core` carries reusable render-free rig contracts,
`lunco-camera-runtime` realizes generic interactive camera modes,
`lunco-embodiment-core` carries embodiment role contracts, `lunco-scene-camera`
exposes script/API camera transactions, `lunco-avatar-input` is the specialized
owner of raw input translation, `lunco-avatar` owns control authority and scene
interaction, and `lunco-avatar-camera` owns typed subject-binding/release
transactions, follow, celestial BigSpace orbital placement, focus/return
transactions, interactive-camera initialization, surface/orbit lifecycle
commands, vessel spring-arm realization, and collision-aware local locomotion.
Embodiment transition state is in
`lunco-avatar-camera-core`.
Generic input response, the one-writer interaction-easing rule, and clip
precision policy live in `lunco-camera-runtime`/`lunco-camera-core`; Rhai
selects and tunes presentation policy through the reflected command surface.
Camera selection and the viewport follow the single-authority design in §6.

This document provides a technical guide to the modular, action-oriented, and headless-safe camera and intent systems in LunCoSim.

---

## 1. The 5-Layer Control Model
LunCoSim decouples human interaction from physical execution using five distinct layers:

| Layer | Name | Responsibility | Logical Flow |
| :--- | :--- | :--- | :--- |
| **5** | **UserIntent** | **Semantic Mapping**: The specialized input owner translates configured devices into abstract goals (`MoveForward`, `Look`, `Zoom`). | Keyboard/gamepad/mouse -> `lunco-input-core` -> `lunco-control-core::UserIntent` |
| **4** | **Controller** | **Translation**: Translates semantic intents into specific typed commands (e.g., `SetPorts`) or actions for a target entity. | `UserIntent` -> `lunco-controller` -> typed command |
| **3** | **FSW / Subsystem**| **The Brain**: Decentralized observers that execute commands and emit ACK/NACK responses. | `Typed Command` -> `Subsystem Observer` -> `ACK` |
| **2** | **Logic / Device** | **Hardware Logic**: The individual components responding to state changes. | `Subsystem` -> `Component Field` |
| **1** | **Plant / Physics**| **Mechanical Truth**: The `f64` spatial state and physical physics interaction. | `Component Field` -> `DVec3` / `Physics Impulse` |

---

## 2. Vision Components: ViewPoint vs. CameraDevice

> **Status note.** The universal `ViewPoint` / `CameraDevice` ontology below is
> still a design vocabulary, not a reason to add a marker to `lunco-core`.
> Today the concrete rig components (`SpringArmCamera`, `OrbitCamera`,
> `FreeFlightCamera`, `SurfaceCamera`) are backend-neutral contracts in
> `lunco-camera-core`; `lunco-camera-runtime` supplies the generic free-flight,
> surface, input-policy, and clip-plane mechanisms, while `lunco-avatar-input`
> supplies semantic input projection, `lunco-avatar` supplies control authority
> and scene interaction, `lunco-avatar-camera` supplies typed subject-binding/
> release transactions, follow, celestial orbital placement, focus/return
> transactions, interactive-camera initialization, surface/orbit lifecycle,
> vessel follow, and collision-aware local locomotion, and
> `lunco-camera-celestial` supplies surface-frame adaptation. Standard
> USD projection, mounted cameras, camera paths, and selection live in
> `lunco-usd-bevy-camera`. `lunco-render-bevy` binds render intent to a
> `Camera3d`, while `lunco-render` remains render-pipeline-free.

### **ViewPoint (Logical)** — *planned*
The universal logical "eye."
- **Crate**: would live in `lunco-core` (Headless Safe). *Not yet implemented.*
- **Purpose**: Defines where an entity is looking and its FOV. Both bots and players read this component to perform spatial math (e.g., "Is the Earth in the center of my ViewPoint?").
- **Precision**: Uses `f64` for planetary-scale accuracy.

### **CameraDevice (Physical)** — *planned*
Representing a sensing hardware unit.
- **Crate**: would live in `lunco-core` (Hardware Marker). *Not yet implemented.*
- **Purpose**: Attaches a `ViewPoint` to a physical presence. It can optionally have a **Physical Collider** (via `avian`) to prevent terrain clipping.

### **Renderer / Blender (Visual)** — *today: `lunco-camera-runtime` + `lunco-avatar` + `lunco-avatar-ui`*
The rendering bridge.
- **Crates**: `lunco-camera-runtime` (generic camera-mode realization),
  `lunco-avatar-input` (avatar input projection), `lunco-avatar`
  (`LunCoAvatarPlugin`, control authority and scene interaction),
  `lunco-avatar-camera` (celestial/vessel placement, focus/return transactions,
  interactive-camera initialization, and local locomotion), the optional
  `lunco-avatar-ui` egui adapter, and the focused
  `lunco-embodiment-core`/`lunco-avatar-policy` contracts. Sun/shadow in
  `lunco-render`.
- **Purpose**: Drives a Bevy `Camera3d`; the persistent `OriginAnchor` tracks
  the selected camera's f64 cell while camera rigs (spring-arm, orbit,
  free-flight, surface-relative) handle motion between simulation truth and
  the rendered frame.

---

## 3. The Lifecycle: Command -> Camera Mode

### **Typed Command** (The Pulse)
A discrete instruction event.
- **Self-Describing**: Commands are typed structs (derived with `#[Command]`) and carry their own parameters and documentation, discovered via reflection.
- **Feedback**: Result-returning commands preserve success, typed rejection (`Reject`), or handler failure (`String`) for verification.

Typed camera commands in `lunco-camera-core` express generic rig operations;
typed control commands in `lunco-control-core` express producer/target
relationships. Generic authored-camera selection and camera-path commands do
not need an embodiment and are handled by `lunco-usd-bevy-camera`.
`FocusTarget`, `FollowTarget`, `ReturnFromOrbit`,
`AnimateOrbitCameraDirection`, `SetCameraInput`, and `SetCameraLookAt` are
generic camera contracts; `AcquireControl` is the
high-level embodiment composition of the generic control relationship. After
committing authority, avatar emits `BindCameraTarget` when requested;
`lunco-avatar-camera` realizes that presentation transaction.
`ReleaseControlSource` emits `ClearCameraBinding`, so control release and
camera restoration have separate owners.
`MoveAvatarToCamera` moves the local avatar to a camera's pose (the current view
when no camera is given), clears pending return poses, releases the controlled
object and selects the embodiment view. `lunco-avatar-camera` owns it. The View
menu offers it as **Move avatar to this camera** (`camera.move_avatar`).
`lunco-scene-camera` resolves scene/API targets and queues `PendingFocus`, while
`lunco-avatar-camera` consumes that request when its specialized camera
authority is present. Surface/orbit
lifecycle commands remain in `lunco-avatar-camera`. The active behavior owns the complete BigSpace
`(CellCoord, Transform)` pose. The task-tree runtime owns
long-running authored missions separately and does not use a camera-specific
progress component.

`FocusTarget` is consumed by `lunco-avatar-camera`, which keeps the camera's
transient, avatar-owned orbital pose history
per stable celestial body id. A target switch records the current user pose and
restores the target body's saved pose when available; otherwise the orbit
writer derives an arrival from the camera's current radial region in the
resolved inertial frame. Twin teardown and avatar demotion clear this history.

---

## 4. Input Preemption
To provide a natural "human" feel, manual user input always takes precedence
over automated camera ownership:
- `Look`, movement, and zoom are consumed only by the currently active camera
  mode; an explicit pose lock owns the pose until the camera is re-authored.
- A mode transaction removes the competing behavior components atomically, so
  manual input and an automated camera solver cannot write the same pose.

---

## 5. Headless Compatibility
The simulation core (`lunco-celestial`, `lunco-core`) exposes scene facts,
spatial poses, and typed semantic/control values. Camera solvers and device
translation are supplied by focused camera/input adapters, while Bevy's
rendering pipeline is attached by the render adapter.
- **Bots and Modelica** can produce continuous pose/aim/math values through
  authored ports or state, while a camera adapter consumes those values.
- **Server** instances run the full spatial logic without a GPU.
- **Clients** add **`CameraRuntimePlugin`** (`lunco-camera-runtime`),
  **`AvatarCelestialCameraPlugin`** (`lunco-avatar-camera`), and
  **`LunCoAvatarPlugin`** (`lunco-avatar`) for the local avatar's input,
  possession, and camera transitions. Add **`AvatarUiPlugin`**
  (`lunco-avatar-ui`) when egui presentation is needed; post-processing /
  lighting come from `lunco-render`.

---

## 6. Reference Implementation: Scene Viewport & Active Camera

The camera-*selection* and viewport machinery below is **implemented** (distinct
from the aspirational `ViewPoint`/`CameraDevice` ontology in §2). It reuses Bevy
and USD standards rather than inventing bespoke types, and follows a strict
**single-authority** discipline: exactly one system writes window-camera state.

### 6.1 Cameras are standard USD + Bevy

- A scene camera is a standard USD **`def Camera`** (`UsdGeomCamera`) prim.
  `lunco-usd-bevy-camera` (`camera.rs`) translates each to render-free camera intent;
  `lunco-render-bevy` then creates the **inactive** Bevy `Camera3d` and its
  complete render graph atomically: `focalLength` / `verticalAperture` → vertical
  FOV, `clippingRange` → near/far, `projection` token → perspective/orthographic.
  The optional
  `lunco:cameraLookAt` (double3, parent-local) aims the camera at a point.
- "Which camera renders" is Bevy's own **`Camera::is_active`** — there is no
  bespoke "active camera" marker.
- A *switchable* camera is a `def Camera` with `LunCoCameraAPI` and
  `lunco:cameraRole = "viewport"`, plus the local avatar camera. Instrument
  cameras use `lunco:cameraRole = "sensor"` and are never main-window
  candidates. RTT (`Image`-target) cameras and the egui `Camera2d` are excluded.
- The local avatar is a standard `def Camera` carrying `LunCoCameraAPI` and
  `LunCoAvatarAPI`. `LunCoAvatarAPI` marks only the avatar role; USD simulation
  publishes that role and its spatial identity, while the avatar owner adds the
  generic interactive substrate. Rhai selects camera behavior and parameters
  through typed commands and reflected components.

### 6.2 The Viewport is the single source of truth

`lunco_viewport_core::SceneViewport` models the main window's 3D viewport (à la an
Omniverse Viewport, which owns an active `camera`):

| Field | Meaning | Written by |
| :--- | :--- | :--- |
| `active_camera: Option<Entity>` | resolved camera entity that renders; `None` is an intentional no-camera state | `reconcile_scene_viewport` |
| `visible: bool` | whether 3D renders at all | the workbench (layout perspective) |
| `rect: Option<(UVec2, UVec2)>` | window sub-rect, or full-window | the workbench |

An authored selection is retained as `(stage, USD prim path)` and re-resolved
after re-projection; the ECS entity is only the current realization. A command
or camera track changes the selection intent, while exactly **one** system writes
`lunco_viewport_core::SceneViewport::active_camera`, window-camera `is_active`, and `viewport`:
`lunco-usd-bevy-camera`'s **`reconcile_scene_viewport`**. It actuates the viewport
(`is_active = bound-camera && visible`) and relocates the persistent
`OriginAnchor` to the active camera's f64 `WorldGrid` cell. A
missing, stale, or projectionless explicit request produces no active camera
and a visible status diagnostic; that failed request never falls through to a
different camera.

During scene handoff, the initial-presentation policy runs after a standard USD
camera has been projected with its `SceneCamera` intent. It may select the
unique `LocalEmbodiment` camera or first active-root camera when no explicit
selection or `CameraTrack` exists; the avatar runtime itself does not create or
guess a camera.

An authored camera that fails USD attribute/API validation is a terminal
projection failure: the prim is hidden and carries `UsdSceneProjectionFailed`,
so the scene/UI diagnostic identifies the authored path. It is not reclassified
as an omitted camera, assigned a guessed projection, or replaced by the prior
scene's camera. USD schema defaults are used only for genuinely unauthored
attributes.

### 6.3 Switching

The viewport has explicit presentation ownership:

- **Director:** `SetActiveCamera { name }` (API + Rhai `set_camera("Name")`) and
  `CameraTrack` cuts select authored cameras. Director requests are held while
  the operator owns the viewport.
- **Operator:** `SetUserCamera { name }`, `ObserveAvatar`, or `KeyC` explicitly
  selects a camera and takes ownership. `ObserveAvatar` is an operator intent;
  the presence of an avatar never emits it implicitly. `ResumeCameraDirector`
  returns control to the authored track.

Names match a full USD prim path or its leaf. An authored `CameraTrack` and an
explicit operator/director selection keep priority. When neither exists, the
camera adapter considers candidates under the active scene root and asks the
`camera.default_presentation` Rhai policy to prefer the unique
`LocalEmbodiment` camera, then the first authored camera in stable USD-path
order. Rust validates and realizes that closed decision.

The windowed host independently asks `camera.scene_avatar(ctx: Map) -> Map`
for avatar availability. The application Rhai policy supplies a transient local
avatar when the active scene has none, including scenes with authored cameras
or a director track. Its result contains `create: bool` and, when creating,
`bindings: Array<Array>` of `[intent, port, f64 factor]`. The camera owner
validates those entries through the shared control vocabulary and installs
`ControlBinding` and `InputPorts`; the avatar owner realizes free-flight input
and collision-aware movement. Calls use Application/Presentation/Preparation
and the presentation clock. Headless hosts leave provisioning disabled.

The rig is a child of the active scene Grid, with a derived scene-avatar
identity and no `UsdPrimPath`. It never edits a USD document or journals a prim,
so `SaveDocument` and `SaveAsDocument` preserve an avatar-free authored scene.
An authored avatar is reused unchanged. A transient avatar remains available
across camera switches and is removed on authored-avatar takeover or scene
teardown. Placement frames finite projected geometry; a scene with no geometry
uses the explicit `empty_scene_framing_radius` setting around its root origin.
Invalid geometry, settings, or policy results produce camera diagnostics rather
than substitute poses. Provisioning is change-gated; avatar movement does not
reopen it. Convenience lighting is supplied only for scenes without authored
cameras, tracks, or an unscoped directional light.

The production `scene_avatar_presence.rhai` scenario checks both authored and
transient cases, saves a test artifact, and compares the document layers.
`test_hook_policies.rhai` checks declaration and off-cycle rejection. Missing,
faulting, or invalid policies remain structured camera diagnostics. Failed
explicit camera requests never fall through to another camera.
While a valid operator camera owns the viewport, unresolved director-track keys
are dormant warnings; returning control with `ResumeCameraDirector` makes them
active contract errors again.

### 6.4 Rover-mounted cameras

An onboard camera explicitly applies `LunCoCameraAPI` with
`lunco:cameraPose = "mounted"`. `resolve_camera_mounts` in
`lunco-usd-bevy-camera` realises that declared
contract as a **grid-direct follower** (`lunco_spatial::MountFollower { mount,
offset }`), and `follow_mounted_cameras` writes the drawn `mount · offset` once per
frame in double precision. A simulation reader (`SimulationPoseQuery`, a script's
`world_pos`) composes the same offset with the mount's current simulation pose, so
the camera and its rover always belong to one step. This lets
the persistent origin tracker follow the camera without changing its
hierarchy. A nested camera with `cameraPose =
"authored"` remains in ordinary USD composition; hierarchy never infers a mount.

`lunco:cameraPose = "aimed"` is the same kind of follower with a solved
rotation: `aim_cameras` (`camera_aim`) places the eye at the authored place in
its parent, or at `lunco:cameraAim:anchor` plus an offset, and turns the camera
so that `lunco:cameraAim:target` lands at `lunco:cameraAim:framing` in the
picture with a level horizon about the chosen up: the scene's, the local
vertical of a body, the target's or the anchor's. The local vertical is the
shared surface frame of `lunco-celestial-spatial-core`. It runs after
`follow_mounted_cameras` in `SceneCameraPoseSet`, before transform propagation,
and writes nothing when the solve is unchanged. Attribute reference: doc 21, "Camera".

### 6.5 Camera rigs and input ownership

The *behavior contracts* of the free/possession cameras — `SpringArmCamera`,
`OrbitCamera`, `FreeFlightCamera`, `SurfaceCamera` — live in
`lunco-camera-core`. Generic mode exclusivity, free-flight orientation, and
surface-frame pose writing, validated input response, and clip precision live in
`lunco-camera-runtime`/`lunco-camera-core`; semantic input projection is in
`lunco-avatar-input`, avatar-owned control authority and scene interaction stay
in `lunco-avatar`, while typed subject-binding/release transactions, follow,
celestial BigSpace orbital placement, focus/return transactions,
interactive-camera initialization, surface/orbit lifecycle, vessel spring-arm
realization, and collision-aware local locomotion are in
`lunco-avatar-camera`; avatar-only orbit return state is in
`lunco-avatar-camera-core`. Embodiment lifecycle remains in
`lunco-embodiment-core`; generic control relationship commands are in
`lunco-control-core`, and generic camera commands are in `lunco-camera-core`. The
viewport reconciler decides *which* camera is shown; a rig
decides *how* its pose is solved. They compose: possession changes the avatar
camera's rig without changing which camera the viewport shows. World-locked
follow keeps the avatar's bearing and uses the rig's downward entry pitch.
The first possession from free flight or surface navigation captures the
avatar’s grid, cell, transform and navigation mode. Switching subjects retains
that return pose. Release restores
it even when a separate mounted or factory camera occupied the viewport.
Releasing control during an animated return from orbit cancels that transition
and restores the avatar in the same operation. Closing the active Twin retires
both return poses, including on avatars that have never entered orbital view.

The celestial camera adapter is `lunco-camera-celestial`. It resolves the
camera's body-fixed ENU frame from its own live BigSpace pose and
`GravityBody` binding, then publishes the backend-neutral `SurfaceCameraFrame`.
It also owns the celestial-body query used for adaptive perspective clip
planes. The near plane grows with the distance to the nearest celestial
surface, and it stays at a twentieth of the distance to the subject a spring
arm or orbit camera follows, so a small spacecraft framed from metres away in
orbit is not clipped by a plane sized for the planet below. A followed
subject's rendered bounding radius scales its boom length, height and
scroll-zoom range from the defaults tuned for a 2 m-radius rover; a subject on an
orbit is [aimed at its centre](camera-follow-policy.md). `lunco-avatar-camera` places avatar orbital cameras in explicit
body-centered inertial grids; the avatar runtime does not write
celestial projection precision or orbital placement.
The generic runtime consumes that contract without importing celestial or
BigSpace types, and avatar interaction does not own this conversion.

`lunco-avatar-input` is the default raw-input owner. It is the only layer that
turns the configured keyboard/gamepad/mouse surface into `UserIntent` for the
local avatar. `lunco-usd-sim`, USD composition, celestial, physics, and generic
camera projection must not import an input-map or controller crate. An editor
or networking adapter may read device state only when it is itself the
specialized owner of that interaction, and it must publish the same typed
intent/command surface rather than leaking devices downstream.

The local avatar has one presentation clock. `drive_self_drivers`, free-flight
locomotion, and camera look application run in `lunco_time::InteractionSchedule`,
which is a wall-clock cadence independent of simulation pause and rate. Device
look deltas may be collected during the render frame, but they are accumulated
until that interaction step and drained there beside movement. They must not be
applied directly from `Update`, or movement and orientation acquire different
cadences and can diverge when the simulation clock is paused or rate-scaled.

Live vessel follow settings, the `camera.follow` Rhai decision seam, native
obstruction safety, and semantic camera cycling are specified in
[camera follow policy](camera-follow-policy.md). The rig is editable without
releasing control or advancing paused physics.

### 6.6 Scriptable camera composition

The camera architecture is intended to let Rhai compose many camera styles
without growing a Rust state machine for each one:

1. **USD owns identity and authored facts.** A standard `UsdGeomCamera` owns
   projection, photographic values, and transform. `LunCoCameraAPI` owns the
   LunCo-specific camera role, pose authority, and optional look-at; the
   `LunCoAvatarAPI` only marks the local avatar role.
2. **Rhai owns policy.** Scripts choose cameras, follow/focus targets, start or
   scrub camera paths, and decide when a camera transaction begins or ends.
   Those actions use typed commands and authored scene queries, not raw input
   names or direct ECS mutation.
3. **Rust owns reusable fast substrate.** BigSpace cell-safe pose commits,
   collision-aware spring arms, orbit frame conversion, camera projection, and
   selection reconciliation stay in the specialized runtime crates. They are
   reusable mechanisms, not scenario policy.
4. **Modelica may own continuous camera math.** A Modelica participant can
   publish an authored aim/pose trajectory through generic ports; a camera
   adapter can consume it. Modelica does not become a second camera selector or
   input reader.

The current public surface supports authored camera cuts and paths, avatar
`focus`/`follow` transactions, generic session control claims, and
`SetCameraLookAt` addressed by an explicit camera identity. The command commits
the pose in the active physics frame and establishes the generic explicit pose
owner, so a Rhai-authored rig can target any eligible scene camera. Mounted and
path-driven cameras retain their authored pose owners; a direct command reports
that ownership conflict instead of creating a second writer.

### 6.7 Embodiment identity and ownership

`lunco-embodiment-core::roles` owns the avatar embodiment markers and derived local
lookup. `Embodiment` is an embodiment component, not a user, session, or control authority.
It identifies an entity that can carry a presentation rig and a controller link.
The local/remote distinction is an ownership qualifier on that same embodiment:

- `LocalEmbodiment` is the authoritative marker for the one embodiment that may
  consume this process's input and drive its local interactive camera.
- `RemoteEmbodiment` identifies another session's replicated embodiment. It may be
  rendered, but it is not eligible for local input or camera commands.
- `TheLocalEmbodiment` is a derived entity index maintained by the `LocalEmbodiment`
  lifecycle hooks. It is a read-only lookup cache, not a second ownership
  contract and not a user object; callers never write it.

Session/control authority is separate from presentation. A headless API,
autopilot, or mission script can control a vessel without creating an avatar.
Commands that need a local camera accept an explicit complete `LocalEmbodiment`, or
the derived `TheLocalEmbodiment` selection when the avatar is omitted. An invalid
explicit entity or a missing local camera is rejected at the avatar-camera
boundary and remains visible through runtime diagnostics; no entity-order
selection is permitted.

The local avatar also carries an `InputPorts` surface for free-flight movement
(`forward`/`side`/`up`) and its normalized `speed_boost` modifier,
but the `Embodiment` domain marker makes that endpoint ineligible for vessel
possession. Plain-click resolution continues past an avatar endpoint and gives
an enclosing authored control root (`ControlBinding` or `MobilityRoot`)
priority over nested component input surfaces, so clicking any part of a vehicle
rebinds the camera and controller to the vehicle. Standalone non-avatar input
surfaces remain direct click targets. The resolver reads the `PossessionRole`
the avatar owner derives from those facts, which a split window mirrors from
the simulation. Render markers such as `SceneCamera` do
not participate in this control decision.

For a discrete control investigation, `SimulateIntentEdge` returns the command
correlation id and publishes the same id in `intent.edge.value.correlation_id`.
Pass that id with the target to the read-only `CausalTrace` query. The query
joins the semantic edge to the authored control binding, selected
`PortRegistry` owner, USD connection/native-joint admission, and current
`SignalRegistry` measurements. Its classified Rhai origin includes the owner
route, phase, generation, logical sequence, and scenario actor id. External
discrete edges also include the committed scene generation, effective tick,
and per-tick sequence. Deterministic Rhai simulation edges carry no external
admission stamp. The query is diagnostic composition, not another control or
telemetry path.

Control authority has two independent layers. The generic session layer's
`SessionRegistry` answers *which session controls which stable target id*; the
backend-neutral `lunco_control_core::ControlLink` answers *which local producer
projects semantic input onto which entity*. Neither layer knows what a vessel,
avatar, or camera is. A producer can therefore be an avatar, an autopilot, a
remote-control adapter, or another specialized controller. `ClaimControl` and
`ReleaseControlClaim` expose the session transition directly for those
headless/authored producers; each accepted transition emits
`ControlAuthorityChanged`. Authority updates change who may provide manual
input. The co-simulation owner releases controller-owned port holds and the
controller clears held semantic intents at the next fixed tick; authored
program setpoints and physics state remain intact. The
[control-release policy](hook-policies.md#control-release) then chooses any stop
setpoint; the shipped policy parks a vessel that has a brake.

`AcquireControl` is the avatar-level composition of those primitives: its command
validates the target's writable input surface, asks the session authority to
commit the claim, installs the local `ControlLink`, and optionally performs the
camera transaction. `FocusTarget` and `FollowTarget` are likewise reachable
high-level avatar camera commands; Rhai selects when and which target to request,
while Rust enforces the local-avatar boundary and the BigSpace-safe pose update.
Rhai can call `set_camera_input(...)` to tune pointer response, including the
orbital near-surface scale, full-speed clearance, and altitude-curve exponent.
Orbital rotation starts at 0.00002 of normal angular response at the body's
reference surface, uses a 2.5 altitude-curve exponent, and reaches full response
at 1,000,000 m by default. The low surface response accounts for the large
body-centred camera radius when translating angular input into ground travel.
These values live in the persisted `CameraInputSettings` section and can also
be updated through `SetCameraInput`. The
`set_camera_surface_mode_altitudes(...)` and
`set_orbit_direction_animation_duration(...)` helpers update the persisted
`CameraInputSettings` properties. The default surface/orbit handoff is 1,000 m
above sampled local DEM terrain where the active terrain covers the camera, and
uses the body's reference radius outside terrain coverage. Surface mode releases
at 2,000 m by default under the same clearance rule.
Returning from orbit to the local view uses a 1.2 s smooth transition by
default; tune it with `CameraInputSettings.orbit_return_transition_duration_s`
or `SetCameraInput`.
Mission-site direction animation defaults to 0.6 s. Rust validates these
generic settings and consumes the engage altitude for both surface-mode entry
and the orbital zoom floor; Rhai reads the animation duration when dispatching
the mission-site action.
The generic command/value surface remains `SetPorts` for a controller that does
not need an avatar camera. `AcquireControl` uses the same `SessionRegistry`
transaction rather than maintaining a parallel ownership path.

A possession handoff releases prior claims for the session except the selected
target, then commits the new link. Releasing possession removes the local
control and camera bindings and updates the authority presentation. The ordered
release clears controller holds and held semantic intents; it does not clear
authored autopilot inputs or change velocity. The
[control-release policy](hook-policies.md#control-release) runs after it.
Wire-applied commands update authority without binding a remote avatar to the
local camera.

Free-flight and surface movement are kinematic camera motion and use the shared
BigSpace/Avian collision contract described in
[`45-big-space-correct-usage.md`](45-big-space-correct-usage.md#physics-boundary).
The avatar is not given a second authored USD body or collider. Its lens-centred
sphere encloses the near-plane footprint, and checked shape casts consume the
standard prop colliders. The terrain owner's typed full-source sphere sweep
excludes the native DEM collider realization, so terrain navigation is independent
of the physical support ring. The presentation query also certifies the actual
retained draw geometry. Pending detail holds the current pose and requests a
stable refinement patch; invalid geometry or exhausted capacity rejects movement
visibly. Lateral input never generates an upward step. Explicit source-certified
upward recovery from initial overlap remains available with props checked.
Through-soil traversal is disabled unless the
active Twin explicitly sets `avatar.allow_through_soil = true` through the
existing generic Twin-settings command.

### 6.7 Vehicle control frame

The input stack has one shared input path: `lunco-input-core` resolves persisted `input_bindings` from raw
devices to semantic `lunco-control-core::UserIntent`s, then the vessel's authored
`lunco-control-core::ControlBinding` resolves those intents to named command
ports. `lunco-control-core` is the reusable contract package for input state,
focus gating, authored bindings, and semantic edges; the controller and avatar
are producers/consumers around that contract. A vehicle profile owns the second
mapping; Rust does not add key-specific or vehicle-kind exceptions.

The free-flight avatar uses the same contract: the configured `SpeedBoost`
intent maps to its normalized `speed_boost` command port and is emitted in the
same `SetPorts` batch as movement. The avatar actuator consumes that command
frame, so modifier transitions cannot bypass controller ordering or diverge
from Q/E movement.

`LanderControls` is body-relative. Its forward/back, left/right, and yaw
intents write the authored lander's body `pitch`, `roll`, and `yaw` ports; thrust
and release write their corresponding vehicle ports. It selects
`lunco_camera_core::CameraFollow::Orbit`, which keeps a stable external/gravity frame while a
6-DOF lander rotates inside it. Camera yaw, pitch, or roll therefore never
changes the signs or axes of the physical command. An authored `Chase` camera
may follow the full vehicle attitude for presentation, but it still does not
alter the body-frame control contract.

The bundled W/S/A/D/Q/E and other key labels are not the control contract. They
are the current projection of `lunco-input-core::InputBindingsSettings`; UI help and tutorials
must resolve labels from that resource so remapping updates presentation while
the semantic profile and physical actuator ownership remain unchanged.

An omitted look-button override uses the authored input default, with `Right`
as the valid schema default before that asset loads. An explicit invalid value
is rejected; the input owner clears live semantic maps and the Workbench reports
that controls are disabled until the setting is corrected. Persisted invalid
sections are removed with a warning by `lunco-settings` before authored defaults
are applied.

If another session owns the target, the first active intent in its authored
`ControlBinding` requests the generic `ClaimControl` transition once for that
held input. The existing `control.authority.take` Rhai policy decides whether
the local session may take the endpoint; the controller stays silent until the
claim succeeds, then applies the held command on the next fixed tick. This
handoff applies to any entity with the shared control surface, without vehicle
or autopilot type checks.

Every `claim_control` transaction also consults `control.authority.claim`, after
the ownership/takeover floor and before releasing any previous owner. It receives
`claimant`, `target` and nullable `current_owner`. The default policy permits
normal claims; an isolated recording deployment can deny claims to keep a native
scenario in charge, including when an operator clicks an initially unowned car.
Denial leaves both ownership and the caller's camera/control binding unchanged.
`AcquireControl` and `ClaimControl` return a terminal command rejection and a
warning for a denied claim, rather than acknowledging an unapplied takeover.
An absent hook preserves normal behavior; a fault or non-boolean fails closed.
This is claim admission, not a second port writer or simulation clock. It does
not change the camera/analysis commands or a scenario's authored `SetPorts`.

The default P binding resolves to `UserIntent::Pause`. The avatar hotkey
consumes that intent and toggles `SetTimeTransport`, so pausing and resuming
follow the persisted semantic input map rather than reading a raw key in the
simulation.

The generic `route_follow` policy consumes the same target-scoped
`intent.edge` events only when the event is from the route subject and that
subject is currently possessed. `Action` keeps its route toggle, while a pressed
or pulsed vehicle control intent stops route guidance and clears any pending
start. Input from the free avatar or another unpossessed control surface does
not affect the route. The shared controller keeps applying the bound operator
frame on subsequent input ticks. A future authored autopilot uses this shared
edge contract to yield without adding a vehicle-specific Rust path.

A press in the main scene is also the keyboard-focus handoff: the workbench
surrenders retained egui editor focus before publishing `EguiFocus`, so a
possessed vessel receives the shared input map immediately after the scene click.
Text fields retain keyboard ownership until that explicit scene press.

### 6.8 Atomic semantic intent edges

Held controls and discrete actions use separate contracts. `SimulateIntent` is
the level-triggered command for a target-scoped held intent. External API,
application-Rhai, and direct typed commands targeting a fixed-simulation entity
require a stable target id and committed scene generation, then enter the
bounded `lunco-core-session::PendingSessionInputs` queue for the next
`SimTick`. Held changes and discrete edges receive order from the shared
`lunco-control-core::SimulationInputOrderAllocator`,
which resets at scene teardown. The acknowledgement returns a correlation
id, producer id, and admission stamp; fixed-step commit publishes `intent.hold`
with the same producer id and stamp. API and direct typed producers supply a
nonzero `producer_id` stable for that caller's session. Actorless application
Rhai supplies one too; Twin Rhai uses its stable actor identity. Deterministic
Simulation Rhai changes remain in their owning pass, and local-embodiment
interaction input remains on the interaction cadence.

The bounded queue and its scene-teardown lifecycle belong to
`lunco-core-session::PendingSessionInputs`. At the fixed-tick boundary,
core-session validates and captures each due record, then publishes its typed
commit event in sequence order while simulation time is running; paused input
remains queued for its admitted tick after play resumes. The controller applies
the semantic payload variants. Runtime spawns and physical-frame admission have
not joined that commit boundary, so total cross-domain effect order remains
open.

For a single transition, use `SimulateIntentEdge` with `edge` set to `pressed`,
`released`, or `pulse`:

```rhai
intent_pulse(lander, "release");
// equivalent: intent_edge(lander, "release", "pulse");
```

The controller validates the shared `UserIntent` vocabulary and emits one
`SemanticIntentEdge { target, intent, kind }`. It does not select a port or
mutate the Twin. Authored Rhai/Modelica policy consumes the edge and decides
whether it means a latch, release, toggle, or other action. Rhai `on_event`
hooks receive the same edge on the existing telemetry bus as `intent.edge`,
with typed `value.correlation_id`, `value.intent`, `value.edge`, and
`value.target_gid`; API/direct/actorless Rhai events also include
`value.producer_kind` and `value.producer_id`. The event source is also the
target gid. The target remains subject to the normal command authority policy,
so two spawned vehicles cannot receive one another's edge.

### 6.9 Editor keyboard input

The workbench host owns one app-level semantic input surface in addition to the
local avatar's input surface. Both use the same `lunco-input-core::InputBindingsSettings` map and
publish `UserIntent`; editor-only views therefore do not need an avatar merely
to receive `Cancel`. `CancelIntent` reads the app-level surface when present and
still reads the local avatar for simulation camera/possession behavior. Egui
text focus remains the single suppression gate, so Escape/Backspace is ignored
by scene/editor consumers while a text field owns the keyboard.

---

## Technical Reference

- [**Application Guide**](../README.md#application-guide) — How to run the various binaries and tools.
- [**API Documentation**](12-api.md) — Detailed list of API endpoints, typed commands, and queries.
- [**Crates Index**](../crates-index.md) — Navigation guide for the workspace structure.

## Auxiliary actuator controls

`UserIntent::Auxiliary1` through `Auxiliary4` provide four generic held actuator
channels with canonical names `auxiliary_1` through `auxiliary_4`. The shared
input settings assign physical keys; a vessel's authored `ControlBinding`
assigns each channel to a port. The controller records them in the same
physical semantic frames and applies the same ownership, capture, release and
fixed-tick ordering as primary controls. They carry no built-in vehicle physics
or editor/camera action, so a vessel can expose additional actuators without
borrowing Pause, Cancel or selection commands.

Keyboard settings may author `key_chords` for semantic actions, using a list of
physical key lists. The input owner projects these through Leafwing's native
chord resolution. Empty single-key bindings can remove an old shortcut while
preserving a held actuator key (for example `P` versus `Ctrl+P`). Help labels use
the same keymap. Chord members should be pressed modifier-first.

The static hold of a braked wheel belongs to `lunco-mobility`; see
[`ParkingHold`](../../crates/lunco-mobility/README.md#drivetrain-ownership).
