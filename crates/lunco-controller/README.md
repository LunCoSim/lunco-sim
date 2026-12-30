# lunco-controller

Input mapping and controller translation for LunCoSim vessels.

## What This Crate Does

This crate consumes semantic user input (Keyboard, Gamepad, Mouse) and
translates it into typed command events that Flight Software (FSW) can consume.
The shared persisted keymap is owned by `lunco-input-core`.

- **Intent Translation** — Maps semantic `UserIntent` actions into the shared
  `SetPorts` command surface and authored per-vessel `ControlBinding`s.
- **Context Awareness** — UI focus and session authority gates are applied at
  the shared controller boundary, so input cannot fight a text field or
  another owning session. An active bound user intent requests the existing
  `ClaimControl` transition for a foreign-owned target; the authored authority
  policy decides whether that handoff is allowed.

## Architecture

The controller acts as the **Human-Machine Interface (HMI)** layer, decoupling raw HID events from simulation logic.

```
lunco-controller/
  ├── UserIntent            — shared abstract action vocabulary (from lunco-control-core)
  ├── ControlLink           — Component from lunco-control-core linking a producer to a target
  └── lib.rs                — translation, authority, and input injection
```

The generic `InteractionControlSet` schedule boundary is owned by
`lunco-control-core`; this adapter only installs producers and consumers into
that boundary.

## Usage

```rust
use lunco_input_core::InputBindingsSettings;

app.add_plugins(LunCoControllerPlugin);

// Assign a controller to a rover
commands.spawn((
    ActionState::<UserIntent>::default(),
    InputBindingsSettings::default().input_map().expect("bundled keymap"),
    ControlLink { target: rover_id },
));
```

Tutorials use `input_binding("forward")` / `input_hint("forward")` through the
Rhai bridge, so their labels follow the same resolved settings resource rather
than copying physical key names.

The bundled `speed_boost` intent (`ShiftLeft`/`ShiftRight`) is authored on the
free-flight avatar as a normalized `speed_boost` command port. It is emitted in
the same `SetPorts` batch as `forward`/`side`/`up`, so physical Shift and
`SimulateIntent` use one controller path and cannot split a movement frame.

The settings section is an override layer over the bundled map: omitted semantic
bindings inherit the current defaults, while an explicit empty array means
unbound. This keeps a saved keymap from silently losing a newly added intent.

### Lander control frame

The authored `LanderControls` profile maps semantic intents to the lander's
body-frame command ports: forward/back to `pitch` (`-1`/`+1`), left/right to
`roll` (`+1`/`-1`), yaw-left/yaw-right to `yaw` (`+1`/`-1`), thrust to
`external_throttle`, and release to `release`. The profile selects an `orbit`
camera, so the camera remains in a stable external frame while the vehicle
rotates inside it; changing the camera orientation does not remap the physical
body axes. Opposite intents sum and cancel through `ControlBinding::resolve`,
and releasing an intent writes zero to every authored command port.

The default W/S/A/D/Q/E labels are only the current `input_bindings` projection.
UI help resolves them from `lunco-input-core::InputBindingsSettings`, so remapping changes the
display without introducing a second control scheme.

### Native UI input automation

`InjectWindowInput` is the generic local automation boundary for Rhai, API
clients, playback, and accessibility tooling. It accepts one typed
`WindowInputEvent` at a time: `Key`, `PointerMove`, `PointerButton`,
`MouseMotion`, `Scroll`, or `Pinch`. `Pinch { delta }` uses the native
logarithmic magnification delta (positive enlarges, negative shrinks).
The controller delivers the event through both Bevy's aggregate
`WindowEvent` stream and its typed input messages, matching the
`bevy_winit` delivery boundary. Picking, egui, focus, input bindings, and scene
tools therefore see the same event path as hardware input.

The runtime UI adapter mirrors cursor events around Bevy UI's focus phase and
restores native Window state before winit synchronization. The operating-system
pointer stays unchanged. Bevy Picking's `PointerLocation` is the shared
application cursor state for native and injected events; cursor-driven tools
read it through `lunco_interaction_core::PrimaryMousePointer`.

Rhai owns gesture policy and sequencing. For example, an authored Alt-click is
composed from `input_key_press("AltLeft")`, `input_click("primary", x, y)`,
and `input_key_release("AltLeft")`; no waypoint or editor code is called
directly. The command is client-local and requires a primary window, so it is
not a simulation/network control channel. The native event bridge is gated by
the presence of that primary window, so headless/offscreen scene-test hosts
skip it without creating window-message resources.

`SetPorts` latches each named command value at the shared port receiver, so a
one-shot API/Rhai write remains deterministic across fixed ticks. External
commands with stable producer identity return their next-tick admission stamp.
Use `ReleasePort` for one input or `ReleaseControl` to return all local input
holds to authored wiring; release commands do not write replacement values.
Twin policy owns safe values and writes them explicitly through `SetPorts`.
The keyboard path continues to replace or neutralize its own values as intents
change. Local kinematic self-drive reuses already committed operator levels
when the live map, hold and successful write receipt match exactly; release,
external changes and faults re-admit the command on the interaction clock.

The fixed-step vessel controller captures physical `ActionState<UserIntent>` into
a by-value `PhysicalIntentFrame` semantic snapshot. Admission requires the
local input `SessionId`, the target's stable `GlobalEntityId`, and a committed
scene generation; the frame also carries the current `SimTick` and a sequence
from the `lunco-control-core::SimulationInputOrderAllocator` used by external
semantic inputs. Admitted external semantic payloads wait in the bounded
`lunco-core-session::PendingSessionInputs` resource, whose owner clears it on
scene teardown. The session coordinator resolves stable targets, captures the
record, and publishes its typed commit event at the assigned fixed tick while
simulation time is running; a pause leaves it queued until play resumes. The
controller applies its semantic payloads before physical input sampling. The
allocator resets on scene teardown
so producers share one per-tick sequence across scene generations. Missing
admission facts and duplicate target/session order keys hold the input with a
structured runtime error; ordering never falls back to Bevy `Entity` bits.
API/Rhai holds remain separately sourced until the binding evaluates an intent.
When `SessionInputStream` capture is active, the admitted frame is retained as
a bounded record of sorted canonical intent ids, producer session, stable
target, scene generation, tick, and shared sequence. Admitted external
`SimulateIntent` and `SimulateIntentEdge` changes are also retained with their
typed payload, correlation id, producer class and stable producer id, and
admission stamp.
`StartSessionInputCapture`,
`StopSessionInputCapture`, and `ClearSessionInputCapture` control the bounded
capture; stop is rejected while admitted inputs await their fixed-tick commit.
`ReadSessionInputStream` exposes its typed state and records. A
completed capture can be persisted on native hosts with
`ExportSessionInputCapture`; its background status, including capture identity,
is available through `ReadSessionInputArchiveExport`. One successful archive
is allowed per capture; a failed export can be retried. The frame itself is
still discarded after translation. API, direct typed, and actorless
Rhai callers provide a stable nonzero `producer_id`; Twin Rhai uses its actor
identity. The archive has no baseline manifest or playback consumer.

`SimulateIntent` remains the level-triggered held-control command. External
commands targeting fixed-simulation state enter the bounded input queue for the
next fixed tick and share a per-tick sequence with discrete edges. The
acknowledgement and `intent.hold` event expose the same correlation id and
admission stamp. Simulation-clock Rhai changes stay in their owning pass, and
local-embodiment input stays on the interaction cadence.

For discrete actions, use `SimulateIntentEdge` (or the Rhai
`intent_edge`/`intent_pulse` helpers) with a target and `pressed`, `released`,
or `pulse`. The controller emits one typed `SemanticIntentEdge` and mirrors it
onto the existing `intent.edge` telemetry/event bus with the target gid,
canonical intent, edge kind, and `correlation_id`. External API, application-
Rhai, and direct typed submissions receive the committed scene generation,
next fixed `SimTick`, and per-tick sequence; the fixed-step owner validates the
target and generation before delivery. The `intent.edge` payload and read-only
`CausalTrace` expose that admission stamp. Simulation-clock Rhai edges remain
derived behavior and do not enter external admission. Use the edge id with
`CausalTrace` to inspect the authored binding, selected `PortRegistry` owner,
USD/Avian admission, and current measured channels. The command does not choose
a port or action policy; the consuming Twin's Rhai/Modelica layer does that.
This avoids requiring callers to emulate a pulse with two ordered
`SimulateIntent` writes.

Keyboard and simulated control intents use the same target-scoped edge. Generic
route guidance consumes a pressed or pulsed non-`Action` edge as a manual
override and stops publishing its guidance setpoint; `Action` retains the
authored route toggle. The default `pause` intent is bound to P and toggles the
shared time transport through the avatar's semantic intent state.

## See Also

- `lunco-mobility` — Consumes the bound `SetPorts` inputs and projects them onto the authored actuator ports.
- `lunco-control-core` — Defines `UserIntent`, `ControlLink` and `ControlBinding`.
