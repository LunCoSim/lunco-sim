# Proposal: operator control, view ownership and camera programs

Not implemented.

## Problem

Taking control and moving the camera are one action. `AcquireControl` couples four things: the session claim, the
`ControlLink` that routes the operator's input, local-avatar resolution and `BindCameraTarget`. With
`bind_camera: false` the handler returns before it resolves the avatar (`crates/lunco-avatar/src/lib.rs`), so there is no
`ControlLink` and the keyboard does not reach the vehicle. The Griffin Twin therefore keeps an exception: disconnecting
GNC moves the camera.

**Rule wanted:** mission scripts claim control and never change the view.

## Ownership

| Concern | Owner |
|---|---|
| Devices to intents, key maps, intent to port projection | Rust |
| Session claim and authority | Rust mechanism, Rhai policy (`control.authority.claim`) |
| Which target gets a session's input; active view of a session | Rust primitive, set by Rhai |
| Possession, click policy, view policy, HUD | Rhai prelude, a Twin can override it |
| Manual or guidance authority | Modelica |
| Camera behavior | camera programs in Modelica or Rhai |
| Camera collision, terrain, near plane | Rust view constraint |
| Start view | USD |

## Engine primitives

`ClaimControl` and `ReleaseControlClaim` exist (`crates/lunco-core-session/src/commands.rs`): authority only. Still to add:

1. `RouteInput { session, target | none }` replaces `ControlLink` on the avatar as the scripted route. The engine resolves the
   local operator, so scripts carry no local entity.
2. `SetView { session, Free | Follow(target) | Camera(prim) }`: view only.
3. Rhai events: vehicle clicked, intent edge, control changed.

The prelude defines `possess(v)` as claim, route and view. Replace `AcquireControl.bind_camera` and its callers in the
same change.

## Program clocks

Reuse the clock tree of `crates/lunco-time/src/domain.rs`
([time and clock](../architecture/19-unified-time-and-clock.md)). Do not add a second clock concept.

- `uniform token lunco:program:clock` on `LunCoProgramAPI`. The communication period counts in that clock's seconds.
- Clocks under `Tick` are deterministic, recorded and replicated. Clocks under `Wall` are local to each client.
- A `Wall` output reaches a `Tick` input only through a command. Check it when the scene loads.
- A causal program on a `Tick` clock runs at an integer multiple or divisor of the master tick. It may not use a
  `Playback` clock.
- `Tick` consumers evaluate the clock at the tick, not from the per-frame snapshot.

## Camera programs

1. **Program.** It reads the subject pose, `Look` and `Zoom` intents and query results. It returns a wanted view in a named frame:
   `world`, `surface`, `heading` or `body`.
2. **View constraint** in Rust, a general form of the spring arm. It composes the view with the interpolated subject at render rate,
   applies collision, terrain and near plane, and reports the real pose and obstruction.
3. **Queries** are declared and read-only.

A view relative to the subject keeps following smooth and keeps big_space precision in Rust. Programs on the interaction clock
need their own scheduler lane outside the simulation barrier.

**Instrument or viewpoint.** An instrument has physical dynamics or feeds the simulation, so it stays on the simulation clock with
real joints. A viewpoint exists for people, so it is a camera program without physics.

## Order of work

1. `lunco:program:clock`, program stepping on the interaction clock and the load-time check.
2. The view constraint. `camera.follow` becomes one program that feeds it.
3. Declared camera queries.
4. The Griffin tracking camera as a viewpoint program.
5. `RouteInput`, `SetView` and `possess()`; remove the Twin's exception.

## Open decisions

- Is the default follow rig a Modelica program, or a native rig that a program can override?
- The exact fields of a view: frame, eye, aim, up, field of view, near plane.
