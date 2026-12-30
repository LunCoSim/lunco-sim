---
name: debug-ui-interactions
description: Reproduce and verify a LunCoSim desktop UI problem the way a user does it, with real pointer, drag, key and modifier input in a window. Use for "the click does nothing", "the menu opens in the wrong place", "dragging selects instead of moving", "a key sticks", "the button works once", box select, route editing, gizmo, context menus, keyboard focus, shortcuts and camera handover after possession. Not for headless or command-only checks (use test-via-api), writing an HTML surface (use runtime-ui) or changing a panel (use lunco-ui).
---

# Debug native UI interactions

Read [`test-via-api`](../test-via-api/SKILL.md) first: it owns launch, readiness, verdicts and finding a control by
id or label. The input contract is in
[rhai-integration](../../docs/architecture/rhai-integration.md#pointer-and-input-tools). When a screen hit does not
match a world position, use [`coordinate-frames`](../coordinate-frames/SKILL.md).

Read when needed:

- [references/route-and-pointer-tools.md](references/route-and-pointer-tools.md): route points, context menus,
  pointer-move hooks, placement ghosts, picking order.
- [references/camera-and-possession.md](references/camera-and-possession.md): free camera, possession, release,
  mast keys, smooth motion, flashes.
- [references/editing-and-accessibility.md](references/editing-and-accessibility.md): keybindings, Inspector
  drafts, Behaviour Editor, diagram tabs, screen readers, Telemetry browser, menus during loading.

## Steps

1. Launch one windowed production process with your own API port and `--no-throttle`. An unfocused window is
   otherwise slowed down, and a press can become longer than a click.
2. Wait for `/api/ready`. Activate the perspective that the test needs. A restored perspective does not prove that
   its preview is on screen.
3. Let the layout settle, then capture it. A command acknowledgement comes before layout, so it does not prove that
   there is something to click.
4. Find the target:
   - HTML control: `InspectRuntimeUiNodes`, then `PressRuntimeUiNode` or `TypeRuntimeUiNode`
     ([by id or label](../test-via-api/SKILL.md#drive-runtime-ui-by-element-id-or-label)). `issues` lists clipped
     text, overlaps and controls outside the window.
   - Scene context menu: `InspectSceneContextMenu`; click the reported `center`. It is absent until the menu is
     painted.
   - USD preview: `image_rect` and `scale_factor` of `InspectUsdViewport`.
   - Anything else: a current screenshot. Record the window size with it.
5. Send the input in phases (below).
6. Check the result at the public surface that owns it (below), and look at a screenshot.
7. Stop with `Exit`; check that the process and the port are gone.

## Send input

`InjectWindowInput` and the helpers of `prelude/input.rhai` put typed events into the application. Picking, focus,
bindings, HTML, egui and Rhai tools then handle them as usual. Coordinates are logical pixels of the primary window.
They are test input; never compute a USD position from them.

```rhai
input_focus(true);
input_key_press("AltLeft");
input_pointer_move(x, y);
input_pointer_press("primary", x, y);
input_pointer_release("primary", x, y);
input_key_release("AltLeft");
```

- **Click**: use `input_click`. It sends press and release in one phase, so a slow frame cannot stretch it.
- **Drag, modifier or hold**: one phase per frame. Wait with `next_input_frame()` between phases and declare
  `ReadExposures` in `query_reads`. A simulation tick is not a frame.
- **Script timing**: put `// @timing presentation` in the script and use `execution_context().delta_seconds` for
  timeouts.
- **Focus**: send `input_focus(true)` before a drag. Losing focus cancels it. Leave the desktop focus on the test
  window while the test runs.
- **Drag threshold**: a primary drag starts after 6 logical pixels, and its release is not a click. In the
  simulation perspective a plain click takes or activates, so prove "a drag is not a click" with a Shift gesture, as
  `assets/scenarios/tests/box_select.rhai` does.
- **Held key**: send one press, let several frames and fixed ticks pass, then one release. Do not repeat the press.
- **Keys**: read the binding with `input_binding(...)`. Do not assume a physical key such as `KeyF`.
- **Buttons**: test a same-frame click and a held press. Each must dispatch once.

**Limit:** injected events skip the device, the compositor and winit. They cannot prove that a real mouse reaches the
application, and they do not move the desktop pointer. Say so in the report.

## Check the result

| Question | Evidence |
|---|---|
| What is selected? | `InspectSelection` |
| What is in the scene file? | `QueryUsdPrim`; for a saved edit also the owning layer, then save and reopen |
| Did the script get the event? | `ScriptInspect` |
| Who controls the vehicle, and what does it do? | `owner_of(...)`, `is_controlled(...)`, `port(...)` |
| Is the panel visible? | `InspectWorkbench.rendered_panels`, not a checked menu entry |
| Which binding won? | `InspectInputBindings` and Recent Events |
| Does it look right? | `CaptureScreenshot`, opened and inspected |

A missing notification, a command acknowledgement, a spawned entity or an open port proves nothing.

For a repeatable test, put the gesture and the assertions in `assets/scenarios/tests/*.rhai`, start it with
`RunScenarioAsset` in the running session, bound every phase with a timeout, and print one verdict. Drive the input;
do not call the tool function directly. `scripts/run_editor_scene_tests.sh` runs the editor gates: `EDITOR_JOBS` at
once (default 3), and those with injected input or real time one at a time.

## Traps

- **Who took the click?** Decide from the picked hit and the viewport's chrome capture. `EguiFocus` is published after
  picking and still describes the old position in the first event that leaves a menu.
- **Decorative nodes block the scene.** The UI camera is above the scene. Only visible press controls and draggable
  content may be `Pickable`.
- **An authored pass-through object still emits its own pointer event.** Stop its propagation before the gesture is
  de-duplicated, or the target below gets nothing.
- **Input hooks run on the application thread.** `RunRhaiTool` and `RunRhaiToolHook` calls are drained after picking,
  before fixed simulation. Keep them short. Read many prims with one `QueryUsdPrims`, not one query per prim; pass
  `position: false` when you need only metadata.
- **Several documents can mount the same path.** Resolve an entity with its owning document, not with the active tab.
- **A callback can outlive its target.** Test that a button is refused after its Twin, scene or provider is gone, and
  that menus still work while a scene waits for data:
  `python3 scripts/api/test_guided_ui_callbacks.py --port PORT`.
- **Old pixels stay after a load** when the UI camera and the scene camera do not share one main texture: compare
  target, texture usages, HDR format and MSAA. Repair the sharing; do not hide the status card.
- **Spawn, terrain, attachment and camera input have no common gesture owner yet.** The gizmo captures its own drag. A
  passing route test does not prove that two tools never fight.

## Display handling

Windowed sessions open as regular windows on the user's desktop. Use the headless runner for checks that need no
window.

A tiling or maximizing compositor ignores `SetWindowSize`. For an exact size, run on a non-rootless
`Xwayland :<free display> -geometry 2600x1500` with `DISPLAY` set to it and `WAYLAND_DISPLAY`/`WAYLAND_SOCKET`
cleared. Stop that Xwayland process afterwards. For presentation timing on Linux, use the GPU-backed Wayland output
of the [performance driver](../../scripts/perf/README.md).

## Report

Give the binary, port and window size, the input sequence, the queries with their answers, the screenshots you
inspected, the verdict, and what only a physical mouse or keyboard could prove.
