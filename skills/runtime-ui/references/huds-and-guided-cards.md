# HUDs, camera insets and guided cards

## Visibility

**View → HUDs** lists **Built-in HUDs** (`built_in_hud: true` in an application
manifest) and **Twin HUDs** (found automatically). Each row offers Auto, Show and Hide.
A checked HUD may still be unavailable in this perspective or scene.

- Read permission, eligibility and mounted state with `InspectRuntimeHuds`. Change one
  with `SetRuntimeHudVisibility { id, visible }`; omit `visible` for Auto. After a
  temporary change for a recording, restore the captured `override`.
- Choose a menu row with `ChooseMenuEntry { entry: "view.huds…" }`; `InspectMenus`
  lists the keys.
- Give the surface a readable `title`. Modals, dock panels and surfaces with
  `"user_dismissible": false` are not in the list.
- Changing visibility never edits a Twin file.

Gate: `scripts/api/test_hud_visibility.py --port <free-port>`.

## Dragging and saved layout

Only a `window` surface may set `draggable: true`. The position is stored per Twin,
clamped to the window, and removed by a double click. Twin close clears it and unknown
ids are pruned. Do not correct positions every frame. Settings → Project has **Save and
restore View layout** (`ui.restore_view_state` in `.lunco/settings.json`) and **Reset
saved View layout**.

## Camera insets

- Bind a feed with `tag:camera_feed="1"` in an admitted surface. A descendant marks an
  exact prim with `tag:camera_marker="/World/Site"`. Set `minimum_scene_items` when an
  empty view is wrong.
- Create a feed with `CreateCameraFeed`, then
  `SetCameraFeed { feed, source, label, width, height }`; without `feed` it means view
  1. `SetCameraFeedResolution` sets fixed pixels or follows the window.
  `RemoveCameraFeed` frees it. The limit is eight.
- An invalid request keeps the last valid image. Capture only when the view reports
  `ready`; `visual_pending_reasons` says what is missing. Do not replace a feed with
  periodic screenshots.
- For stereo use two separate sensor cameras and check both images.

Gates: `scripts/api/test_camera_views.py --port <free-port>` and
`assets/scenarios/tests/camera_feed_live.rhai`. The owner contract is in
[live camera observations](../../../docs/architecture/render-decoupling.md#live-camera-observations);
windows and image controls are in
[`lunco-ui`](../../lunco-ui/SKILL.md#camera-windows-and-image-controls).

The camera-status picker is a generic dropdown over published rows. Its visibility gate
`interactive_scene_view` follows the main viewport, not a perspective id. It reacts to
`CameraSelectionStatusChanged`; do not add a timer or `on_tick`. Rejected camera
commands may show a toast; findings about cameras go to Recent Events as warnings.
Register an open egui dropdown with `ScenePickGate`, or clicks fall through to the
scene.

## Script-driven hint, objective and action cards

[Script-driven HUD cards](../../../docs/architecture/runtime-authored-ui.md#script-driven-hud-cards)
owns the identity and lifetime rules. The most used facts:

- Without `hud`, a call uses the calling script's card. When several producers share a
  card, all pass the same id: `hint("mission-controls", text)` and
  `guided_hud_actions("mission-controls", tool, hook, actions)`.
- Cards show in View. `hud_perspectives(ids)` or `hud_perspectives(hud, ids)` changes
  that; `[]` means every perspective. An unknown id rejects.
- Show one live value with `guided_hud_signals(list)`: small charts or gauges bound by
  prim and signal. Do not format numbers into `hint`. For a dashboard use `<chart>` in a
  Twin surface.
- `SetGuidedHudLayout { hud, title, width, text_scale }` sets the layout for this
  scene.
- Press buttons with `ActOnGuidedHudCard { card, act, action }`; `card` is the `key` of
  `InspectGuidedHud`.
- `ClearGuidedOverlay` clears the caller's card, coach marks and spotlight, not other
  cards. A stop hook may clear but never create cards.
- A press belongs to the exact Twin, scene and callback that drew the button. Never
  resolve "the active Twin" for an older event.

Gates, in an owned windowed session:

- `scripts/api/run_rhai_test.sh <port> assets/scripting/tests/test_guided_hud.rhai`
- `python3 scripts/api/test_guided_ui_callbacks.py --port <port>` for popups, menus,
  replacement, reset and Twin change.
- `assets/scenarios/tests/guided_hud_teardown.rhai` reports `HUD_TEARDOWN`.
- `assets/scenarios/tests/guided_hud_layout.rhai` for layout limits.

Register the `hud_binding_probe.rhai` library only in an isolated test Twin. A headless
acknowledgement does not prove that a card is visible.

## Keyboard and assistive access

Pointer, keyboard, the HUD controls menu and assistive clicks share one admission.
`tag:ui_tab_index` sets the order. Moving a control out of a live surface, or removing
its callback, retires it everywhere. See
[keyboard and assistive access](../../../docs/architecture/runtime-authored-ui.md#keyboard-and-assistive-control-access).
After a change here, also run a windowless recording.

## Vehicle and lander cards

- Resolve the prim named by `lunco:ui:schemaNode`, then read its `ModelicaModel` and
  `SimComponent` state and authored ports. Do not infer guidance from a prim name or
  the generic `Autopilot` actor, and do not keep a second status store.
- Add operator channels with `LunCoTelemetryAPI` on the guidance component, so the card
  and the Signals panel read the same samples.
- Show unavailable, compiling, ready, active, paused, handoff and failure. A missing
  sample is no reason to hide the card.
- Only the active `SceneMountState` root feeds operator HUDs, never a preview, an added
  mount or an outgoing scene. Report a duplicate projection of one prim at the
  projection owner.

## Program browser and mission site

- To diagnose a row of `program-browser`, check the composed child or `programs` target
  and its projection under the primary mount. `program_editor` owns selection and
  source switching for every kind of program.
- The mission-site card of `celestial-view` needs a site anchor and the Moon's orbital
  pin, not a possessed vessel. Rhai sends `AnimateOrbitCameraDirection`; the camera
  keeps its radius.
