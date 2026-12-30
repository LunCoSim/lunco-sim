# UI, window and pixel tests

## Test an HTML surface or dock panel

Build a task tree from the nodes of `assets/scripting/prelude/ui_test.rhai`. Do not write
your own `ask`, `press` or step counter.

```rhai
fn task(me, ctx) {
    seq([
        ui_step("the panel opens", [
            ui_do("FocusPanel", #{ id: "field-notes" }),
            ui_see("field-notes", "its headline shows", |view| ui_text(view, "headline") == "Plot 7"),
        ]),
        ui_step("the button reports", [
            ui_press("field-notes", "field-mark"),
            ui_see("field-notes", "the action arrives", |view| this.actions == ["field.mark"]),
        ]),
        ui_finish("FIELD NOTES", "FIELD_NOTES"),
    ])
}
```

| Node | Does |
|---|---|
| `ui_step(name, [nodes])` | Names a part; failures carry the name |
| `ui_do(command, params)` | A window command that must be accepted |
| `ui_refused(command, params, reason)` | One that must be refused with `reason` |
| `ui_see(surface, what, \|view\| …)` | Waits until the closure holds for `InspectRuntimeUiNodes` |
| `ui_see_docked(surface, what, \|view, bench\| …)` | Also with `InspectWorkbench`; declare it in `query_reads` |
| `ui_press(surface, id)`, `ui_press_label(surface, label)` | Waits until it is visible and enabled, then presses |
| `ui_key(name)`, `ui_type(text)`, `ui_input(event)` | Keyboard and raw input at the focus |
| `ui_pause(answers)` | Lets the window answer before you check that nothing happened |
| `ui_shot(path)` | Saves a screenshot |
| `ui_finish(title, channel)` | Reports every check |

In a closure use `ui_node`, `ui_labelled`, `ui_shown`, `ui_text`, `ui_visible` and
`ui_inside`. A wait counts window answers (900, or `this.ui_patience`). The first wait that
gives up records what the surface held and skips the rest.
`assets/scenarios/tests/workbench_html_panel.rhai` is the example.

## Talk to the window World

A scenario runs in the simulation World. The window owns panels, cameras and input.

- A window command returns `pending`. Its outcome comes as the `command_settled` event:
  `#{ id, command, ok, status, error }`. A test that steps every tick may use
  `window_command(key, name, params)` or `command_result(id)`. A refusal does not fail the
  test by itself: assert it.
- The blocking `query()` rejects a window query. Use `request_query(name, params)` and
  `query_answer(id)`. Production scenarios subscribe to `query_answered` instead of polling.
- `engine_panels.rhai` shows an applied command, a refused command and a refused path.

`query("PresentationWorldStatus")` shows how the window follows the simulation:
generation, projected prims, `stalled`, `pose_error_m`, `stage_error`, `signals_demanded`,
`transport_rate` and `presented_rate`. `cmd("StallPresentationWorld", #{ seconds })` holds
it for at most 10 s. The simulation runs ahead of it, so limit waits by `timestamp()`, not
ticks. `ReadPresentationAttribute` reads one composed value. The gate is
`presentation_world`; `signal_demand_mirroring.rhai` and `fast_physics_sync.rhai` are
examples.

## Measure pixels

Measure the picture when the contract is what a camera shows.

1. Wait until `this.window_query("loaded", "GetReadiness", #{})` answers `ready == true`.
   The view stays covered until its pipelines are compiled, however many frames that takes.
2. Send `cmd("MeasureScreenshot", #{ threshold, region, request })`.
3. Handle `viewport.image.measured` (`mean_luma`, `mean_rgb`, `max_luma`, `lit_count`,
   `lit_fraction`, `lit_bbox`) or `viewport.image.failed` with the same `request`.
4. Compare two measurements that differ only in the subject, for example shown and hidden
   with `SetSceneView`.

A shader panel that reports with exact colours is drawn without air
(`lunco:atmosphere:enabled = false` on the root), because haze tints it. The display
transform still softens a pure colour, so compare channels with each other, as
`scripts/run_render_scene_tests.sh` does with `IS_GREEN`.

One capture runs at a time. The offline recorder owns the target in a `graphics` run, so
use `TEST_KIND = "editor"`, or `"render-contract"` when no window is needed.
`orbit_follow.rhai` is the example.

To prove that a control is drawn and not only laid out, measure its `rect` from
`InspectRuntimeUiNodes`, close the surface and measure again: lit first, dark after.
`offscreen_ui_drawn.rhai` is the example.

For a visual requirement fix the camera, light, time, reference and measurable criterion.
"Looks good" is not a verdict.

## Route curves

Get the identity with `waypoint_editor::ribbon_entity(doc, route)`. Wait with
`InspectUsdCurveView` until the applied revision equals the requested one, and fail on
`state == "failed"`. Expect one `result_segment_count` per leg. Fewer than two points hides
the curve and reports zero.
