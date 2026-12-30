# Authored lessons

## Suggested learning paths

1. **Lunar Rover Lab** (**Scenarios → Tutorials → Start Here**) is a hands-on workshop: take control, reach
   a marker, read measured speed, compare two drive runs, move a scene object,
   and save a personal Twin.
2. **Moon Driving Basics → Slopes & Tip-Over → Rover Variants** builds driving
   skill, then compares the authored tire and motor settings on one shared
   chassis. The variants lesson is a guided comparison; it does not claim that
   the rover profiles have different center-of-mass settings.
3. **How Simulation Works → Model Meets Physics → Lander & Rover Mission** moves
   from the scene/runtime model to a live Modelica/physics connection and then
   an event-driven mission.
4. **Build a Scene** is a guided tour of placement, editing, and saving. The
   assessed placement exercise is **Build a Lunar Base**.

Lesson cards identify tours and exercises explicitly. A tour explains a
workflow and advances with Next/Back; an exercise waits for the learner's real
actions or authored state. Choose an exercise when you want the simulator to
confirm completion.

The default classroom activity is **Scenarios → Tutorials → Start Here → Lunar
Rover Lab**. Its curriculum, model assumptions,
instructor checkpoints, save contract and acceptance commands are documented
in [Classroom onboarding](../../docs/tutorials/06-classroom-onboarding.md).

Lessons are ordinary file-backed Rhai scenarios with optional USD scene
content. The generic text-asset layer publishes asynchronous JSON-scope events;
the application Rhai policy parses the catalog, builds the menu contribution,
and launches a selected entry through the generic `RunScenarioAsset` command.
Rust contains no tutorial catalog or menu implementation, lifecycle crate, or
tutorial-specific USD schema.

```
assets/tutorials/
  catalog.json                 # app-menu metadata and launch references
  basic/                       # rover-driving scenarios, their worlds and timelines
  classroom/                   # Twin of the Lunar Rover Lab
  luncosim/                    # LunCoSim UI/control scenarios
  lunica/                      # Modelica-workbench scenarios
  perspectives/                # workbench-navigation scenarios
  sandbox/                     # scene-building and co-simulation scenarios
```

The catalog is presentation data. Each entry has a unique `source_asset`, may
name a `scene_asset`, and belongs to a `track`; the policy presents entries under
**Scenarios → Tutorials → track → lesson** and keeps authored order. At most
one entry may set `featured: true`; the policy also exposes that lesson as a
direct quick-start action on the empty viewport. An optional
`featured_description` gives that action a shorter summary than the lesson's
menu tooltip. The shipped no-Twin welcome card offers the Crater Cup example
mission and Open Twin. Tutorials remain available through the Scenarios
menu and quick navigation. The menu and quick-navigation rows use the same
authored launch action, so the picker does not maintain a second lesson list.
Twin catalogs follow the same rule: their menu is nested under the Twin's name, and
their quick-start action is visible only while that Twin is active.
Both assets are resolved through the asset system. Lesson actions send
`reload_policy: "restart"` so selecting a lesson always gets a fresh scenario
start after its requested scene is composed. Other applications can reuse the
same generic command with their own catalog or no menu at all.

An opened Twin may contribute the same catalog shape by declaring it as
`tutorial_catalog = "<file>.json"` in its `twin.toml` [documents] table; the
file carries `kind = "lunco.tutorial-catalog.v1"`. The shared asset layer
asynchronously loads the declared documents and sends a complete scope snapshot
and canonical URI root to the application policy. Rhai selects the
`tutorial_catalog` record, checks its kind, validates it, resolves relative references under
that scope root, and contributes the lesson tree under the Twin's name. Closing
the Twin removes its menu and viewport actions. A Twin lesson that needs a
world must name its scene explicitly, so selecting it cannot accidentally keep
an unrelated scene from the previous lesson.

Optional `lesson_type` is `tour`, `exercise`, or `challenge`;
`duration_minutes` is a positive integer estimate. `next_source_asset` names
another entry in the same catalog. The application policy rejects missing
targets and cycles, and passes the resolved path as typed scenario parameters.
`featured` is an optional boolean and may be true on only one entry in a
catalog. `featured_description` is an optional string used only by its direct
quick-start action. No lesson title, catalog parser, or lesson-selection rule
is compiled into the Rust UI host.
The shared `tutorials::navigation` and `tutorials::finish` functions consume
that path. Standalone scenario launches omit catalog navigation.
Restart relaunches the selected guide through the same launcher and retains its
path and exact Twin owner. It does not require or reset a mounted scene.
Completion actions are visible across perspectives.

A persisted report can read `tutorials::application_path(source_asset)` to
resume an installed application lesson. This reads `InspectScriptedMenus`'s
current typed action tree, not a second curriculum registry. The report builds
its continuation label from the returned path and passes that path to
`tutorials::start_path` when the learner chooses Next. This is an interactive
presentation operation; headless report validation does not need menu actions.

A project lesson can instead declare `twin_asset`, an exact registered manifest
URI. The launcher submits `OpenTwinAsset`; the manifest selects the scene and
its embedded guide. This gives authoring lessons an admitted document owner.
Do not also declare a `scene_asset` for that entry.

Tours share `tutorials::tour_event`: their Next cursor reviews guidance, Skip
emits `TUTORIAL_SKIPPED`, and a closed tour cannot consume later cursor events.
Only exercises make assessed claims about domain state.

## Authoring a lesson

1. Add a `.rhai` file under a track directory. Use the shared scripting prelude
   for `hint`, `spotlight`, `coach_step`, `mission`, and semantic command/event
   observation. A script does not open USD layers directly.
2. Add one catalog entry in the application catalog JSON. Use a standard
   authored scene under `assets/` when the lesson needs a world; omit
   `scene_asset` for a UI-only lesson. Twin-owned lessons use the same fields
   in a Twin-owned catalog JSON, with Twin-relative source and scene paths.

Scene ownership remains with the USD scene command layer. `RunScenarioAsset`
submits a `SceneTransitionIntent`; USD resolves and composes the scene, then
the generic scenario driver waits for the scene/readiness lifecycle before
starting the script. The command uses the active `WorldRoot` when a catalog
entry omits a host target.

Use USD's existing composition vocabulary in scene assets: `subLayers`,
`references`, `payloads`, `UsdPhysics`, and `UsdLux`. The startup-installed
`scene.time.select` policy runs once after the USD scene and queued visual/mesh
projections settle. It uses an authored non-zero root epoch when present and
current computer UTC converted to TDB otherwise. Time-dependent consumers wait
for that result. A missing epoch for celestial sources warns and is linted;
author one when the scene needs repeatable celestial time. A fixed-light scene
should author its `DistantLight` explicitly. Do not add a lesson-specific
schema.

Tutorial controls use semantic input bindings (`input_hint(...)`) and
progression uses semantic commands or authoritative state. Do not hardcode
physical keys or advance from a timer.

Hints, objectives and action cards show in the perspectives that
`hud_perspectives(ids)` names; `[]` means everywhere. The default is View
(`sandbox_view`), so a lesson that crosses perspectives calls `hud_perspectives([])`.
Coach tours and spotlights are separate from these cards.

## Test without rebuilding Rust

Put runtime assertions in `assets/scenarios/tests/` and execute them through
the production scene-test binary. Keep Rust coverage limited to generic
scripting, asset, USD, and lifecycle seams.

```bash
target/debug/luncosim test \
  --scene scenes/tests/tutorial_first_drive.usda --max-ticks 6000
```

`--validate` checks preflight only; it does not prove runtime behavior. Editing
Rhai, catalog metadata, or authored USD should use the already-built binary
where possible.

The Navigation lesson introduces View, Analyze, Build, Editor, Systems and
Lunica in title-bar order. These are task layouts assembled by the application
Rhai policy. Twins may ship
additional layouts through `workbench.perspectives.twin`; see
[the authored perspective tutorial](../../docs/tutorials/05-twin-perspectives.md).
