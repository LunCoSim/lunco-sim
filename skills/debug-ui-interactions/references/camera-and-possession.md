# Camera and possession tests

Read this when a camera or vehicle control goes wrong after taking, releasing or switching a vehicle.

## Check by hand or in a scenario

- **Pause.** The free avatar moves while the simulation is paused, and the clock does not. A vehicle that you control
  obeys the pause.
- **Return.** Record the position and heading of the free avatar before the first pick. Switch directly to a second
  subject, release, and compare. Then take it again, enter orbit, ask for a return, and release while
  `CameraPoseLock` is active. After the transition time, position, forward and up must match, and the old follow arm
  must stay detached.
- **Keys.** Release and loss of window focus end a held key. Check the actuator over pause, resume and a rate change.
- **Focus.** A pointer press focuses a button, but only a text field or a control reached with the keyboard may take
  vehicle keys.

## Crater Cup gates

`scripts/run_editor_scene_tests.sh crater_cup` runs each of these alone, in real time and in its own window. In an open
Crater Cup demo, start one with `RunScenarioAsset`, owned by the active Twin.

| Scenario in `lunco://scenarios/tests/` | Verdict name | Checks |
|---|---|---|
| `crater_cup_camera.rhai` | `CRATER CAMERA` | return of the free camera |
| `crater_cup_vehicle_controls.rhai` | `CRATER CUP VEHICLE CONTROLS` | handover after an upward look, steering, saved pose |
| `crater_cup_mast_keys.rhai` | `CRATER CUP MAST KEYS` | mast keys work after a UI button press |
| `crater_cup_simple_interface.rhai` | `CRATER CUP SIMPLE INTERFACE` | the simple interface shows only its own buttons, and they drive and leave a rover |
| `crater_cup_scout_view.rhai` | `CRATER CUP SCOUT VIEW` | V and Shift+V, and every tick shown once |

The last one needs an idle machine: it fails when the simulation falls behind real time.

A scenario with `const TEST_SCENE = "<scene>"` is attached to that unchanged scene and runs alone in real time.

## Flashes and smoothness

For a short pink flash, record continuous desktop frames during quick turns, movement and camera switches; one
screenshot misses it. The Crater Cup haul lanes show it well when tire marks come into view. For speed problems, use
[time and rate](../../inspect-simulation/references/time-rate.md).
