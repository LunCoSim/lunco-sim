# Operator control, view ownership and camera programs

Status: proposal, not implemented. Engine base `931ea3620`. Records the design
agreed while removing automatic camera switches from the Astrobotic Griffin-1
Twin (model repository commit `620156c`), so the engine work can start from it.

## Problem

Scenario scripts moved the operator's camera as a side effect of control:
DEPLOY FLIP, DISCONNECT TETHERS, the route takeover and the GNC toggle all
switched the view. The Twin now keeps one automatic view (the lander follow at
powered-descent start) and claims vehicles with `bind_camera: false`.

That exposed an engine limit. `AcquireControl` couples four things: the
session ownership claim, the `ControlLink` that routes the operator's intents,
local-avatar resolution, and `BindCameraTarget`. With `bind_camera: false` the
handler returns before resolving the local avatar
(`crates/lunco-avatar/src/lib.rs`), so no `ControlLink` is created and keyboard
input does not reach the target. A script cannot name the avatar instead:
`AcquireControl.source` is `#[sync_local]`, and `convert_value_node`
(`crates/lunco-api/src/executor.rs`) replaces it with `Entity::PLACEHOLDER` for
every caller, including in-process scripts. The Twin therefore keeps one
documented exception: disconnecting GNC binds the camera, because manual flight
needs the pilot link.

## Ownership

| Concern | Owner |
|---|---|
| Devices → intents, keymaps | Rust (`lunco-controller`, leafwing) |
| Per-tick intent → port projection, prediction sequence stamps | Rust |
| Session ownership claim and RBAC; `control.authority.claim` hook | Rust mechanism, Rhai policy |
| Input route: which target a session's intents reach | Rust primitive, set by Rhai |
| Active view per session | Rust primitive, set by Rhai |
| Operator concept, possession, click policy, view policy, HUD | Rhai prelude, overridable per Twin |
| Manual versus guidance authority | Modelica (`piloted`, `RoverCommandAuthority.mo`) |
| Camera behaviour (orbit, chase, gimbal laws) | Camera programs (Modelica or Rhai) |
| Camera safety (collision, terrain, near plane) | Rust view constraint |
| Start view | USD (`CameraTrack` / `lunco:activeCamera`) |

Mission scripts claim control and never change the view.

## Engine primitives

1. `RouteInput { session, target | none }` replaces `ControlLink`-on-avatar as
   the scripted route. The local operator is a role resolved by the engine
   (`TheLocalEmbodiment`), so scripts never carry local entity bits and
   `#[sync_local]` stays a wire rule. Optionally restrict that rule to the
   network codec.
2. `ClaimControl` / `ReleaseControl`: authority only, host-enforced.
3. `SetView { session, Free | Follow(target) | Camera(prim) }`: view only.
4. Events to Rhai: vehicle clicked, intent edge, control changed.

The prelude then defines `possess(v) = claim + route + view`, and
`on_vehicle_clicked` keeps today's click behaviour. `AcquireControl.bind_camera`
retires after one release as an alias. With these, the Griffin GNC exception
and the "click FLIP to take keyboard control" hint are removed.

## Program clocks

The existing clock tree (`lunco-time/src/domain.rs`, architecture 19 §3) is
reused; no second clock concept is added.

- `uniform token lunco:program:clock` on `LunCoProgramAPI`, beside
  `lunco:program:communicationPeriod` (decided). The period is measured in that
  clock's seconds. Modelica sources stay clock-agnostic.
- A clock's class is its root: `Tick` descendants are deterministic, recorded
  and replicated; `Wall` descendants are local to each client.
- One-way rule, checked when the scene loads: a `Wall`-rooted output may reach a
  `Tick`-rooted input only through a command (`SetPorts`).
- Causal (integrating) participants need a cadence separate from the affine
  `offset`/`scale` mapping. On `Tick` clocks that cadence is an integer multiple
  or divisor of the master tick. Causal participants may not bind to driven
  (`Playback`) clocks.
- `Tick`-rooted consumers evaluate the tree at the tick (as
  `CelestialClock::epoch_at_tick` does), not from the per-frame
  `ResolvedDomains` snapshot.
- Rhai: `clock(path) → {t, dt, paused, root}`; a `clock.assign` hook may
  override the USD choice (for example, headless runs skip `Wall` programs).
- Architecture 19 invariant 4 is rescoped to "causal state under the `Tick`
  root advances only on the fixed simulation cadence".
- Later: scene-declared clock prims with fields mirroring `TimeDomain`
  (multirate GNC, thermal).

## Camera programs: propose, constrain, report

1. **Program** (Rhai or Modelica, usually on the interaction clock). Inputs:
   subject pose (interpolated), operator `Look`/`Zoom` intents, query results.
   Output: a desired view in a named frame: `world`, `surface`, `heading` or
   `body`, with eye, aim, up and field of view.
2. **Native view constraint** (generalized spring arm). Composes the relative
   view with the interpolated subject transform at render rate, then applies
   sphere-sweep collision, terrain, near-plane and subject exclusion. Reports
   the actual pose and obstruction facts back to the program.
3. **Declared queries**: `LunCoSightLine`, `range_beam`-style ray and sphere
   sweeps, read-only against the latest completed physics state.

Relative-frame output keeps body following smooth (no 60 Hz stepping) and
keeps big_space precision in Rust. The existing orbit, chase and heading rigs
and the `camera.follow` hook become default programs. Native rigid-body pose
ports (`position_*`, `quat_*`, `yaw/pitch/roll`, `velocity_*`, `angvel_*`) and
`UserIntent::Look`/`Zoom` already exist.

Modelica suits continuous camera dynamics and is the default for behaviour;
Rhai suits discrete logic. For Modelica cameras the per-frame cost is the
worker round trip, not the compiled arithmetic, so interaction-clock programs
need their own scheduler lane outside the simulation barrier and early
dispatch within the frame. Operator-input response then carries at most one
frame of latency; subject following carries none.

## Instrument or viewpoint

An instrument has physical dynamics or feeds the simulation: it stays on the
simulation clock with real joints and is viewed through `SetView(Camera)`. A
viewpoint exists for people: it is a camera program with no physics. The
Griffin `TrackingCameraStation` ("virtual two-axis tracking camera, no rendered
mast or camera body") is a viewpoint but is built from Avian rigid bodies and
revolute-joint drives; as built it cannot move to the interaction clock.

## Order of work

1. `lunco:program:clock` and interaction-clock program stepping, with the
   load-time one-way check and the architecture 19 update.
2. Generalize the spring arm into the view constraint; `camera.follow` becomes
   one program feeding it.
3. Query built-ins as declared camera-program inputs.
4. Rebuild the Griffin tracking camera as a viewpoint program.
5. `RouteInput` / `ClaimControl` / `SetView` and the prelude `possess()`;
   remove the Twin's GNC exception.

## Open decisions

- Whether the operator follow rig is a Modelica program by default or a native
  rig with a program override.
- Whether `#[sync_local]` placeholdering is restricted to the network codec.
- Exact view output fields (frame, eye, aim, up, fov, near plane).
