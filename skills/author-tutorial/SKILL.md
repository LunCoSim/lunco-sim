---
name: author-tutorial
description: Write or change a guided lesson, tour, onboarding flow, coach marks or an objectives checklist in LunCoSim, and list it in the tutorial catalog. Use for "add a tutorial", "make a guided tour", "the lesson does not appear in Scenarios", "the lesson does not advance", spotlight, coach_step, hint, objective and files under assets/tutorials/. Not for a mission without teaching (use author-scenario), pass/fail tests (use author-rhai-tests) or building the vehicle or scene it uses (use build-vehicle or build-usd-scene).
---

# Author a lesson

A lesson is a Rhai file, an entry in a catalog, and at most a normal USD scene. It needs no Rust type, no registry and
no USD schema. Read [`author-scenario`](../author-scenario/SKILL.md) for the script itself, and
[`assets/tutorials/README.md`](../../assets/tutorials/README.md) for the learning paths and all catalog fields. Copy
the closest lesson under `assets/tutorials/`.

## 1. Choose the kind

| | Tour | Exercise |
|---|---|---|
| Learner | reads and presses Next | does something that the script observes |
| Script | `coach_step` with `tutorials::tour_event` | `mission(me, ctx)` with `objective(...)` |
| End | "you have seen", never "you have done" | `tutorials::finish(ctx, message)` after a verified result |

## 2. Add it

1. Write `assets/tutorials/<track>/<name>.rhai`.
2. Add an entry to `assets/tutorials/catalog.json`:

```json
{
  "track": "Sandbox",
  "title": "First Drive",
  "blurb": "Take control of a rover and drive it to a lunar flag.",
  "difficulty": "beginner",
  "lesson_type": "exercise",
  "duration_minutes": 5,
  "source_asset": "lunco://tutorials/sandbox/first_drive.rhai",
  "scene_asset": "lunco://tutorials/sandbox/first_drive.usda"
}
```

- `source_asset` is unique. `track` is the submenu under **Scenarios → Tutorials**; reuse one if it fits.
- `scene_asset`: leave it out for a UI-only lesson. The script never opens a layer itself.
- `twin_asset` (a registered `twin.toml` URI) opens a whole project instead, when the learner edits documents. Do not
  give `scene_asset` too.
- `next_source_asset` links to the next lesson of the same catalog. Missing targets and cycles are refused.
- `featured: true` on at most one entry shows it on the empty viewport.
- A Twin can have its own catalog; declare its role in `twin.toml`
  ([declared documents](../../docs/architecture/13-twin-and-workflow.md#declared-documents)).

The policy `assets/scripting/policy/application_asset_lifecycle.rhai` builds the menu, quick navigation and quick-start
card from the catalog. Never add a second list or a Rust menu.

## 3. Write the script

A tour:

```rhai
fn on_event(me, evt, ctx) {
    if tutorials::navigation(evt, ctx) { return; }
    this = tutorials::tour_event(this, evt, steps(), ctx);
}
```

Set `this.i = 0` and show the first coach step in `on_start`. Skip ends the tour and emits `TUTORIAL_SKIPPED`, not
`MISSION_COMPLETE`.

An exercise:

```rhai
fn mission(me, ctx) {
    [
        objective("take_control", #{
            text: "Take control of the training rover",
            done: |m| {
                let role = controller(find_path("/Training/Rover"));
                role != () && role != "AiAgent"
            },
        }),
        objective("reach_flag", #{
            text: "Drive to the glowing flag",
            requires: ["take_control"],
            requires_event: "flag_reached",
        }),
    ]
}
```

Handle `tutorials::navigation` in its event hook too.

| Helper | For |
|---|---|
| `hint(...)`, `notify_kind(...)` | text on the card, a notice |
| `spotlight(anchor, caption)`, `coach_step(steps, index)` | point at a part of the window |
| `guided_hud_signals(list)` | a live chart or gauge on the card, with a threshold line |
| `input_binding(...)`, `input_hint(...)` | the user's real key for an action |
| `hud_perspectives([])` | show the cards in all perspectives; the default is View only |

Anchors: `panel.center`, `panel.side_browser`, `panel.right_inspector`, `panel.bottom`, or `panel.<id>`. Use one that the
active layout has. `coach_step` brings a named panel to the front.

## 4. Rules

- **Advance on a command, an event or real state.** Never on a key name or a timer.
- **Say exactly what to press and where**: "Click the Take control of rover button below". When a step does not
  advance, say which condition is missing. Taking control and choosing a camera are different things.
- **Keep cards short.** Learners reopen a hidden card with **View → HUDs → Twin HUDs**.
- **Arrival uses a sensor.** Author an Avian sensor in USD, match `SENSOR_ENTER` with `sensor_entered(evt, sensor_id)`,
  check that `evt.value` is the right vehicle or one of its colliders, then emit the lesson event. In `on_start`, read
  `SensorOccupants`: the vehicle may already be inside. Do not use a distance limit, and do not put a tutorial label on
  a shared sensor asset.
- **Do not claim an unverified result.** An accepted command, an open file picker, a save request or a zero trace is not
  a result. For a saved project, check the document's saved state. `QueryUsdPrim` also shows live, unsaved state, so
  check the layer and reopen.
- **A missing measurement stays missing.** Do not replace it with zero. Store measurements as typed values with their
  assumptions.
- **Do not branch on the build profile** (`is_debug()`); `lint.rhai` refuses it. Use `is_unattended()` when a test run
  must behave differently.
- **Restart** goes through `tutorials::start_path` and keeps scene edits. Do not use `RestartScene` for it. An action
  that resets a document says that edits are lost.
- **A lesson in a Twin** finds its document once with `assembly_edit::document_for_entity` and keeps that id. A library
  demonstration stage has no document that can be edited.
- To continue from a saved report, call `tutorials::application_path(source_asset)` and use its titles and path. An
  unknown lesson is refused. Do not call it in a headless check.
- A celestial lesson that must repeat authors an epoch on the scene root
  ([lighting and time](../build-usd-scene/SKILL.md#choose-the-scenes-lighting-and-time-model)). A simple lesson authors a
  `DistantLight` or has no world.

## 5. Test without a rebuild

```bash
"$LUNCOSIM_BIN" --validate assets/tutorials/<track>/<name>.rhai
"$LUNCOSIM_BIN" test --scene scenes/tests/tutorial_first_drive.usda --max-ticks 6000
```

Put the assertions in `assets/scenarios/tests/<name>.rhai` and read the verdict and exit code. Then run the lesson once
as a learner, from the Scenarios menu.

- After a catalog change, run `scenes/tests/application_json_catalogs.usda`.
- For links between lessons: `python3 scripts/api/test_tutorial_navigation.py --port PORT --output FILE`.
- For a tour without a scene, put `// @timing presentation` in the script and launch it with its `owner_twin_id`.
  `InspectGuidedHud.tour` shows owner, step and anchor. Check that it does not return after the Twin is replaced:
  `python3 scripts/api/test_workbench_perspectives.py --scene-free --port PORT`.

**The lesson is missing from both the menu and the empty viewport:** read the `[application-assets]` warnings before you
change the catalog. One invalid root address stops the whole menu.

For a class, use the [Lunar Rover Lab](../../docs/tutorials/06-classroom-onboarding.md). `duration_minutes` is an
estimate; say so.
