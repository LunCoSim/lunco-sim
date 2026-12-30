# Input, intents and paths

For reproducing a UI bug as a user, use
[`debug-ui-interactions`](../../debug-ui-interactions/SKILL.md). This file holds the
command contracts.

## Semantic intents

Send one `SimulateIntentEdge` for a discrete action. Do not build a pulse from two
requests.

```json
{"type":"ExecuteCommand","command":"SimulateIntentEdge",
 "params":{"target":1234,"intent":"release","edge":"pulse","producer_id":4123}}
```

- Use the target's `api_id`, and one stable nonzero `producer_id` for each caller.
- The reply has `correlation_id` and an `admission` stamp: scene generation, tick and
  sequence. The `intent.edge` event carries the same stamp.
- `CausalTrace {target, correlation_id}` shows binding, port owner, connection and
  measurements of that edge. An empty stage is a real gap in the path.
- An acknowledgement does not prove that a Twin policy acted.

For a held control send `SimulateIntent` with `held: true`, later `false`, and the same
`producer_id`. For simulation state it applies at the next fixed tick and emits
`intent.hold`. Local-avatar commands stay on the interaction cadence.

`SESSION_INPUT_API_PORT=<port> python3 scripts/api/test_session_input_admission.py`
checks fixed-tick input and release. Use a control endpoint without a local self-driver
for release checks: a free avatar keeps writing its own input.

## Native input

- `InjectWindowInput` has absolute `PointerMove { x, y }` for picking and egui, and raw
  `MouseMotion { delta_x, delta_y }` for cameras. To look around, hold
  `input_binding("look_button")`, send raw motion, release. Moving the cursor does not turn
  a camera.
- Before typing, send `Focus { focused: true }` and click. This gives logical focus only;
  it does not activate the desktop window.
- `text` of a physical key is printable input, not paste. egui ignores text with a newline
  or tab: send Enter and Tab as keys.
- Gizmos and picking read Bevy's `PointerLocation`. Do not move the system cursor or change
  the `Window` to make a gesture work.
- Find a camera or avatar by its exact USD path. A retired camera can keep its name.

## File names and paths

- `twin_search_paths` (scene gate) covers search order, imports, tools and timelines with
  `#`, `%` and spaces in file names.
- `LUNCOSIM_API_PORT=<port> python scripts/api/test_path_interoperability.py` covers
  rename, case-only rename, refused targets, save and read back.
- An invalid `LUNCO_ASSET_ROOT` must exit with a diagnostic, not a panic or another
  library.
- Linux runs do not prove Windows behaviour. Report which one you have.
