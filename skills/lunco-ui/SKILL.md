---
name: lunco-ui
description: >
  Build or change LunCoSim's application UI: workbench panels, menus, Settings
  pages, perspectives and docking, dialogs, status bar, the Connections and
  Modelica diagrams, plots, camera windows and the USD editor panels. Use for
  "add a panel", "add a button or menu entry", "add a setting", "change the
  layout", "the panel does not update", or work on `Panel`, `lunco-workbench*`
  or a `*-ui` crate. Not for the HTML, CSS or manifest of a surface or for Twin
  HUDs (runtime-ui), colours and spacing (lunco-theme), or reproducing a UI bug
  with real input (debug-ui-interactions).
---

# LunCoSim application UI

Most panels, the title bar, menus, Settings and dialogs are HTML surfaces in
`assets/ui/`. egui draws the dock, the status bar and a few panels.

## Read first

- [`11-workbench.md`](../../docs/architecture/11-workbench.md): panels, menus,
  perspectives, sessions. Its section 11 says which crate owns what.
- [`runtime-authored-ui.md`](../../docs/architecture/runtime-authored-ui.md):
  every HTML element, binding and manifest field.
- [`simulator-conversation.md`](../../docs/architecture/simulator-conversation.md)
  is a design draft. Nothing of it is implemented.

| Crate | Owns |
|---|---|
| `lunco-ui` | HTML surfaces, trees, forms, dialogs, Settings pages; knows no domain |
| `lunco-workbench-core` | Contracts: `Panel`, `PanelCtx`, `InstancePanel`, `PerspectiveLayoutPlan`, menu registry, `WorkbenchSnapshot`, commands |
| `lunco-workbench` | The shell: docking, title bar and menus, status bar, persistence |
| `lunco-workbench-widgets` | Icons, text fields and empty states of egui panels |
| `lunco-workbench-browser` | Twin browser |
| `lunco-workbench-guided-ui` | Hint cards, spotlights, tours, recovery cards |
| `lunco-*-ui` | Adapter of one domain: publishes rows, handles its commands |

A domain crate publishes typed data and accepts typed commands. It never depends
on `lunco-ui`, egui or HUI, not even behind a feature. The simulation must work
with every UI plugin removed.

## Choose the mechanism

| Need | Use |
|---|---|
| New dock panel, HUD or card | HTML surface: [`runtime-ui`](../runtime-ui/SKILL.md) |
| Panel that is a tree | `lunco_ui::add_tree_panel` with `TreePanels`; the owner hands over rows |
| Rows of properties | A property panel. In the Inspector, add a row in `lunco-luncosim-edit-inspector-ui`; no new HTML |
| Dialog | `lunco_ui::modal::ModalQueue`: title, text or property rows, buttons; poll the outcome. A script answers with `AnswerModal` or `CloseModal` |
| Menu entry | `WorkbenchMenuRegistry`, see [Menus](#menus) |
| Preference | A Settings page, see [Settings](#settings) |
| Task layout | `workbench.perspectives.*` Rhai policy, see [Perspectives](#perspectives) |
| Source text | HTML `<code>`; its owner keeps the text in `RuntimeUiCodeTexts` |
| New view in the Twin panel | `BrowserSections::add` |

Write an egui `Panel` only for a
[stated exception](../../docs/architecture/runtime-authored-ui.md#html-dock-panels).
When you move a panel to HTML, delete its egui version in the same change.

## Rules for every surface

1. UI code lives in `src/ui/` of its crate, behind a `*UiPlugin`.
2. A surface reads published state and sends typed commands. It never changes
   domain state.
3. A button names an action (`tag:action`). `on_action` in
   `assets/scripting/tools/runtime_ui.rhai` turns it into a command and returns
   the result of `cmd`. The user is notified when the command fails or the
   action is unknown.
4. A disabled control says why.
5. An empty panel names its state, says in one line how to fill it, and offers at
   most three actions that send real commands. HTML uses the `panel-empty`
   classes of `assets/ui/engine_panel.css`. Do not show it beside a spinner.
6. Work a user starts or waits for runs through
   `lunco_status_core::tracked_task::spawn_tracked`, which keeps a status bar
   entry until the task ends.
7. Read layout facts from `WorkbenchSnapshot`, never from the private
   `WorkbenchLayout`.
8. Show source text with the Twin's display name and relative path
   (`asset_path::display_source_path`, `display_source_text`). Keep `twin://`
   addresses in commands, `CurrentScenePath` and readiness labels.
9. For catalogue IDs, authored references and saved tabs use
   `AssetFile.source_uri`. Use `asset_path` only for loading.
10. No I/O, parsing, stage traversal or file checks while painting. Cache facts,
    consume change events, and make rows only for what is visible.
11. Release state with its owner: scene resources at scene teardown, Twin state at
    `TwinClosed` of the *active* Twin, document drafts at `DocumentClosed`.
    Closing an inactive Twin must leave active state alone.

To find an existing command, search
[`commands-reference.md`](../../docs/commands-reference.md). To add one, follow
["Authoring a typed command"](../../docs/architecture/12-api.md#authoring-a-typed-command).

## Menus

A menu entry is data. Register `Fn(&mut MenuRows, &MenuCtx)` in
`WorkbenchMenuRegistry`. Describe the rows as they are now with `.item`, `.menu`,
`.check`, `.radio`, `.shortcut`, `.stay_open` and `.enabled(on, why_not)`, and
trigger a typed command from the row's action.

From outside, read a menu with `InspectMenus {menu}` and choose with
`ChooseMenuEntry {entry}`. Keys are paths such as `view.huds.show_all`. Each shown
row is the landmark `menu.<key>`.

Give a panel one `PanelMenuGroup`: `Builder` for live construction, `Analysis` for
telemetry, graphs and ports, `Editor` for document editing, `Lunica` for Modelica,
`Other` when it has no workflow home, `Hidden` for internal panels.

The Scenarios menu is Rhai policy. Read
[workbench shell](references/workbench-shell.md) before changing it.

## Settings

A crate with preferences adds a page, not a menu:
`lunco_ui::settings_panel::register_settings_page(app, id, title, describe)`.
`describe` calls `Rows` methods, and `property_panel::change` edits one field of
the settings resource. Open a page with `OpenSettings { page }`, change a row with
`EditPropertyRow { panel: "settings", row, value }`, and cover it in
`assets/scenarios/tests/engine_panels.rhai`.

- A Twin's settings are not user settings. Read the active manifest through the
  workspace resource and change it with `SetTwinSetting`.
- Scene loading has three levels: General (user), Project (local override) and
  Twin settings (shared override). Show the inherited value and any override that
  wins. Verify with `GetSceneLoadingSettings`.
- `usd.runtime_persistence` is the one Twin setting for reading and writing the
  `.lunco/runtime` cache. Do not add a global autosave.
- **Show console on next start** (Debug page, Windows) sends
  `SetDebugConsoleStartup` and applies at restart. See the
  [console guide](../../docs/apps/luncosim/README.md#windows-debug-console) and
  `scripts/api/test_windows_console.py`.
- Shortcuts live in the input-bindings document, edited in Keybindings. Never
  handle a command key in a panel. Labels come from `ActiveInputBindings::label`.

## Perspectives

Rhai assembles layouts through `workbench.perspectives.defaults`
(`assets/scripting/policy/workbench_perspectives.rhai`) and
`workbench.perspectives.twin`. Rust validates and applies the plan; do not add a
Rust preset. The schema and lifetime are in
[Twin perspectives](../../docs/tutorials/05-twin-perspectives.md).

- Take panel, instance kind and instance ids from `InspectWorkbench`. Do not guess
  the next plot number; use `docked_instance_tabs`.
- Increase the perspective revision when you change a default placement, or saved
  layouts keep the old one.
- `default_slot()` counts only before the first perspective is active. To put a
  plugin's panel into another package's perspective, declare
  `visible_in_perspective()`.
- The first sentence of `description` is the hint in the View menu.
- A new application perspective also needs `register_perspective_help` at the owner
  of its panels.
- For a panel floating over the scene, author `floating` in the same policy with
  `panel`, or `kind` and `instance`, plus corner, size and inset. Do not dock the
  same panel too.
- Do not seed empty editors. Editor starts with an empty centre.

## Layers

Top to bottom: application HTML surfaces such as the title bar and its menus;
egui menus and popups (`Foreground`); windows, dialogs and guided cards
(`UI_ORDER`, `GUIDED_OVERLAY_ORDER`); `HudTier::General`; `HudTier::Specific`;
guided scrims (`GUIDED_SCRIM_ORDER`). Ordinary Twin HTML surfaces paint before
egui. Create egui HUD areas with `HudTier::area` or `HudTier::layer`. Never give a
lasting overlay `Foreground`.

## Panels that are still egui

These are the USD viewport and preview, the Modelica model view, the source editor,
and the hosts of plot sheets and HTML panels. In them:

- Implement `Panel` or `InstancePanel` and register with
  `WorkbenchPanelAppExt::register_panel`.
- Read through `PanelCtx`; send with `ctx.trigger(...)`. The shell takes its layout
  out of the `World` while panels draw, so intents run after the pass. Do not call
  an observer event directly from a render callback.
- Use `lunco_workbench_widgets::text_editor::{singleline, multiline, code}` instead
  of `egui::TextEdit`, `icon_button` or `icon_text_button` for painted buttons, and
  `empty_state` for an empty panel. The tooltip of an icon button is its accessible
  name.
- Chain `.on_disabled_hover_text(...)` on every `add_enabled`; egui hides
  `on_hover_text` on disabled widgets.
- Use the mapped text styles or `TypographyRole`, never a font size.
- Give a scroll area a stable `id_salt`.

## Camera windows and image controls

- **View → HUDs → Built-in HUDs → New camera view** opens a camera window, up to
  eight. Each is a copy of the surface `camera_view`, owned by
  `crates/lunco-luncosim-ui/src/ui/camera_views.rs`.
- Scripts use `CreateCameraFeed`, `ShowCameraInView { feed, camera }` and
  `SetCameraHudPerspective { feed, perspective }`. A view shows only in the
  perspective it was added in; one made by `CreateCameraFeed` shows in View
  (`sandbox_view`).
- **Image** opens that view's controls (`ShowCameraImageSettings { feed }`). They
  change that feed only. The main camera's **Image controls…** must open with no
  camera view open.
- The main camera's fixed EV100 wins over the setting **Fixed viewport exposure**.
  **Reset to … EV100** restores the inherited value and keeps fixed exposure on.
- Choosing or viewing a camera never switches physical power.

Owners, ranges, shader bindings and completion events are in
[camera image controls](../../docs/architecture/render-decoupling.md#camera-image-controls).
Verify rendered pixels and rejected `SetCameraImageEffects` values: an allocated
image is not pixel evidence.

## Verify

Run the static checks that match the change:

```bash
scripts/check_ui_boundary.sh       # after a dependency change
scripts/check_ui_actions.sh        # after adding an action
scripts/check_disabled_reasons.sh  # after adding a disabled egui control
scripts/check_no_bare_spawn.sh     # after starting background work
```

Then run the gate of the area. Every script takes `--port <free-port>`.

| Changed | Gate |
|---|---|
| Perspectives, graph placement | `scripts/api/test_workbench_perspectives.py`, `test_perspective_help.py` |
| Settings, keybindings, Twin settings | `assets/scenes/tests/settings_panels/runner.usda`, `scripts/api/test_command_keybindings.py` |
| Scenarios menu, welcome card | `scripts/api/test_scene_loading_ui.py` |
| Scene-loading settings, untitled stage, reopen | `scripts/api/test_scene_loading_settings.py` |
| Panels over live values | `assets/scenes/tests/engine_panels.usda` |
| Plots, Signals, graph HUDs | `assets/scenes/tests/plot_sheets.usda` |
| Navigation, Twin browser | `scripts/api/test_workbench_navigation.py` |
| Saved session | `scripts/api/test_session_scene_reopen.py` |
| Close prompts, accessibility | `scripts/api/test_runtime_accessibility.py` |
| Shader create or import, editor drafts | `scripts/api/test_ui_review_followup.py` |
| Connections | `scripts/api/test_connection_workspace.py` |

Look at screenshots at 1280×800 and 960×540. For real pointer and keyboard input
use [`debug-ui-interactions`](../debug-ui-interactions/SKILL.md).

## References

- [Workbench shell](references/workbench-shell.md): read when you change the
  Scenarios menu, status bar and loading notice, saved sessions, navigation, tabs,
  close prompts, input or shortcuts.
- [Plots and telemetry](references/plots-and-telemetry.md): read when you change
  Graphs, Signals, signal grids, graph HUDs or the timing readout.
- [Connections diagram](references/connections-diagram.md): read when you change
  the Connections panel, its layout, groups, wiring or saved views.
- [Editor panels](references/editor-panels.md): read when you change Prims,
  Entities, Ports, the USD preview, selection, the authoring review, the Modelica
  diagram or vehicle trails.
