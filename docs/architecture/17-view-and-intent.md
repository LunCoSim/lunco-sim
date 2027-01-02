# 17 — View and Intent

> Status: Active · Audience: contributors on input, cameras and control
>
> Devices become semantic intents; authored bindings turn intents into port writes. One
> system decides which camera the window shows, and a separate rig decides how it moves.

## 1. From key to physics

| Step | Owner | Output |
|---|---|---|
| Device to intent | `lunco-input-core` (bindings), `lunco-avatar-input` (local avatar) | `UserIntent` |
| Intent to port | `lunco-controller`, with the vessel's authored `ControlBinding` | `SetPorts` |
| Port to effect | Modelica, Avian and other port owners | forces, joint targets, values |

- Only the input owner reads devices. Simulation, USD and camera projection must not
  import an input map. An editor or network adapter that reads a device publishes the
  same intents and commands.
- Key labels in help and tutorials come from the bindings, never from fixed text.
- Simulation crates never depend on a camera or a window, so a server runs without a GPU.

## 2. Crates

| Crate | Owns |
|---|---|
| `lunco-control-core` | `UserIntent`, `ControlBinding`, `ControlLink`, control commands |
| `lunco-camera-core` | rig components and generic camera commands, without rendering |
| `lunco-camera-runtime` | mode exclusivity, free-flight look, surface pose, clip planes |
| `lunco-camera-celestial` | surface frame and clip distances near celestial bodies |
| `lunco-usd-bevy-camera` | USD cameras, camera paths, mounts, and the viewport's camera choice |
| `lunco-scene-camera` | API and script camera commands |
| `lunco-avatar` | control authority, click to possess, scene interaction |
| `lunco-avatar-camera` | follow, orbit, focus and return, pivot, surface mode, collision-aware movement |
| `lunco-embodiment-core` | the avatar roles |
| `lunco-avatar-ui` | optional UI |

## 3. Camera rules

- **One mode at a time.** Free flight, orbit, spring arm, surface and
  [pivot](pivot-camera.md) exclude each other. A mode change removes the old mode in the
  same operation, so two writers never move one camera.
- An explicit pose lock holds the camera until it is authored again.
- `FocusTarget` moves to a body or object. Each body remembers the avatar's last orbit
  view; closing the Twin clears that.
- `AcquireControl` takes control and can bind the camera. Releasing control also clears
  the camera binding and restores the view from before the first possession, also when
  another camera was shown in between.
- `MoveAvatarToCamera` puts the avatar at a camera's pose and releases the controlled
  object. The View menu has it as **Move avatar to this camera**.
- `SetCameraLookAt` places any scene camera. A mounted or path-driven camera refuses it,
  because its pose has another owner.
- Follow settings and the `camera.follow` policy: [camera follow](camera-follow-policy.md).

**Rhai chooses** cameras, targets, paths and timing through commands. **Rust owns** poses in
double precision, collision, orbits, projection and selection. Modelica may compute a
continuous aim or path through ports, but it does not select cameras.

## 4. Clock

The local avatar moves in `lunco_time::InteractionSchedule`: a wall clock that runs while
the simulation is paused and does not follow its rate. Mouse look is collected in the frame
and applied in that schedule, beside movement. Never apply it in `Update`: look and
movement would then run at different rates.

## 5. Movement and terrain

Free flight and surface movement are kinematic, without an avatar body or collider. A
sphere around the lens is swept against props and the terrain source
([physics boundary](45-big-space-correct-usage.md#physics-boundary)). Pending terrain
detail holds the pose. Sideways input never lifts the avatar. The Twin setting
`avatar.allow_through_soil = true` allows movement through the ground.

Orbit response is slower near the surface. By default surface mode starts 1,000 m above the
ground and ends at 2,000 m; the return from orbit takes 1.2 s. These are
`CameraInputSettings`, changed with `SetCameraInput` or the Rhai helper `set_camera_input(...)`.

## 6. Reference Implementation: Scene Viewport & Active Camera

### 6.1 Cameras are standard USD + Bevy

- A camera is a USD `Camera` prim. `lunco-usd-bevy-camera` reads it, and
  `lunco-render-bevy` creates an inactive Bevy camera with its full render graph.
- `LunCoCameraAPI` with `lunco:cameraRole = "viewport"` makes it selectable.
  `"sensor"` marks an instrument camera, which the main window never shows.
- The avatar is a `Camera` with `LunCoCameraAPI` and `LunCoAvatarAPI`.
- An invalid camera is a visible projection failure on its prim. No other camera replaces it.

### 6.2 One system selects the camera

`lunco_viewport_core::SceneViewport` holds the state:

| Field | Meaning | Written by |
|---|---|---|
| `active_camera` | the camera that renders; `None` is allowed | `reconcile_scene_viewport` |
| `visible` | whether 3D renders | the workbench |
| `rect` | part of the window, or all of it | the workbench |

`reconcile_scene_viewport` in `lunco-usd-bevy-camera` is the only writer of the active
camera, of `Camera::is_active` for window cameras, and of the position of the
`OriginAnchor`. A selection is stored as stage and prim path, and resolved again after a
scene change. A missing camera gives no picture and a diagnostic, never another camera.

### 6.3 Switching

| Who | How | Effect |
|---|---|---|
| Director | `SetActiveCamera { name }`, Rhai `set_camera("Name")`, `CameraTrack` | selects authored cameras; waits while the operator owns the view |
| Operator | `SetUserCamera { name }`, `ObserveAvatar`, the camera keys | takes ownership |
| Back | `ResumeCameraDirector` | returns to the authored track |
| Whoever cuts | `PrepareCamera { name }` | names the camera that is shown next; the terrain of its view is made while another one is shown, and is kept at the cut |

Without a selection or track, the Rhai policy `camera.default_presentation` prefers the
local avatar's camera, then the first camera in path order.

**A scene without an avatar gets a temporary one** in a windowed host. The policy
`camera.scene_avatar` decides (`create`, and `bindings` of intent, port and factor). This
avatar has no USD prim and is never saved. It frames the scene's geometry, or uses the
`empty_scene_framing_radius` setting. An authored avatar replaces it. Gate:
`scene_avatar_presence.rhai`.

### 6.4 Mounted and aimed cameras

- `lunco:cameraPose = "mounted"` makes a camera follow its parent part in double precision.
  Simulation readers use the same offset with the simulation pose, so camera and vehicle
  belong to one step. A nested camera without this token is ordinary USD composition; being
  a child is not a mount.
- `"aimed"` also turns the camera, so that a target sits at a chosen place in the picture
  with a level horizon. Attributes: [USD domain](21-domain-usd.md), "Camera".

## 7. Avatar and control authority

- `LocalEmbodiment` marks the one avatar that uses this process's input and camera.
  `RemoteEmbodiment` is another session's avatar. `TheLocalEmbodiment` is a derived
  lookup; never write it.
- **Control does not need an avatar.** `SessionRegistry` says which session controls which
  target. `ControlLink` says which local producer drives which entity. An autopilot or an
  API client uses `ClaimControl` and `ReleaseControlClaim`.
- Clicking a part of a vehicle selects the enclosing `ControlBinding` or `MobilityRoot`. An
  avatar can never be possessed.
- Policy `control.authority.claim` can refuse any claim. Without the hook, claims pass; a
  fault or a wrong result refuses. `control.authority.take` decides whether a session may
  take over a target that another one controls. The first active intent asks once.
- When control ends, held intents and the controller's port holds are released at the next
  fixed tick. Authored autopilot inputs and velocity stay. The
  [control-release policy](hook-policies.md#control-release) then chooses a stop value; the
  shipped one parks a vessel with a brake.
- An authored route stops when its possessed vehicle gets a control intent.

## 8. Intents

**Held and discrete input are different commands.** `SimulateIntent` holds or releases an
intent. `SimulateIntentEdge` sends one `pressed`, `released` or `pulse`:

```rhai
intent_pulse(lander, "release");   // same as intent_edge(lander, "release", "pulse")
```

- External input enters `lunco-core-session::PendingSessionInputs` and applies at its
  admitted fixed tick, in order; paused input waits. The answer has a correlation id. Give
  the id to `CausalTrace` to see the path from intent to effect. See
  [session input](command-journal.md).
- An edge does not choose a port. Scripts receive it as `intent.edge` with
  `correlation_id`, `intent`, `edge` and `target_gid`.
- **Vehicle axes are body axes.** Turning the camera never changes the direction of a command.
- `Auxiliary1` to `Auxiliary4` are held actuator channels without built-in meaning. Bind
  them to ports instead of borrowing Pause or Cancel.
- `key_chords` binds combinations. Author the modifier first. An empty key list removes a
  shortcut.
- An invalid binding disables controls and is reported; it is never replaced by a guess.
- **Text fields keep the keyboard** until a press in the scene. The workbench has its own
  intent surface, so `Cancel` works in an editor without an avatar.
