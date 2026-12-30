# 11 — Workbench (UI/UX Architecture)

> Status: Active · Audience: contributors building UI panels and perspectives
>
> The application shell: layout, rendering order, menus, perspectives, panels,
> navigation, persistence, settings and input bindings. HTML surfaces and their
> elements are in [`runtime-authored-ui.md`](runtime-authored-ui.md).

## Contents

- [1. Terms](#1-terms)
- [2. Why our own shell](#2-why-our-own-shell)
- [3. The standard layout](#3-the-standard-layout)
- [4. Perspectives](#4-perspectives)
- [5. Panel system](#5-panel-system)
- [6. Selection](#6-selection)
- [7. Quick navigation and tabs](#7-quick-navigation-and-tabs)
- [8. Closing and export](#panel-visibility-drafts-and-export-snapshots)
- [9. Persistence and settings](#9-persistence-and-settings)
- [10. Theme and input bindings](#10-theme-and-input-bindings)
- [11. Relationship to `lunco-ui` and domain crates](#11-relationship-to-lunco-ui-and-domain-crates)
- [12. Applications](#12-applications)

## 1. Terms

| Concept | Term |
|---|---|
| Application shell | **Workbench** (`lunco-workbench`) |
| Open Twins, documents, recents | **Workspace** (`lunco-workspace`) |
| Task layout | **Perspective** |
| Dockable UI element | **Panel** |
| 3D world, structural, not an ordinary panel | **Viewport** |
| Project on disk | **Twin** |

The full vocabulary is in [`01-ontology.md`](01-ontology.md) § 4d–4f.

## 2. Why our own shell

- **The viewport is not a tile.** The scene must stay central and persistent.
- **Tasks need a layout, not only open panels.** One click changes the whole arrangement.

The shell uses `egui_dock` for tabbed docks. Domain crates use only the contracts
in `lunco-workbench-core` and the controls in `lunco-workbench-widgets`; they do
not link the shell to add a panel.

## 3. The standard layout

```
┌───────────────────────────────────────────────────────────┐
│ File Edit View … │ title │ perspective tabs         – □ × │  title bar
├───────────┬───────────────────────────────┬───────────────┤
│ browser   │ viewport, document or         │ inspector     │
│ (left)    │ analysis view (center)        │ (right)       │
│           ├───────────────────────────────┤               │
│           │ graphs, console (bottom)      │               │
├───────────┴───────────────────────────────┴───────────────┤
│ scene · recent status event · metrics                     │  status bar
└───────────────────────────────────────────────────────────┘
```

- **Title bar**: the HTML surface `workbench_menu_bar` (`assets/ui/menu_bar.html`)
  over a strip of `theme.spacing.titlebar_height`. It is an application surface,
  so no scene, notice or HUD hides it.
- **Center**: chosen by the task. With no center panel or document it is empty:
  the scene or guidance shows without a tab strip.
- **Viewport visibility**: the workbench only contributes visibility to
  `lunco_viewport_core::SceneViewport`. It never sets camera `is_active`; the
  reconciler in `lunco-usd-bevy-camera` does ([17 § 6](17-view-and-intent.md)).
- **Status bar**: shows the scene name, the newest event and the metrics. The
  history popup shows events as selectable text with **Copy all**, or as rows with
  their actions. It opens by itself only for a terminal runtime fault.

Status rules:

- `lunco-status-core::StatusBus` is the one source for status and progress.
  Identical consecutive events are merged there.
- A loading notice appears while a scene transition runs or the main view is
  covered, not for camera-driven terrain streaming. A covered view always has a
  notice. It never uses egui's single popup slot, so menus stay usable.
- The performance readout separates graphics (window frame rate, frame time, p99)
  from simulation (achieved physics rate, physics step and Modelica cost),
  because the simulation has its own thread and clock.
- Offline capture waits for real loading to end. It does not hide the status bar.

### The simple interface

A new user can begin with the scene alone. `SimpleInterface`
(`lunco-workbench`) takes away the title bar, the tabs, the status bar and
the floating panels and starts the View task; the button **All tools** brings them back, and **View →
Simple interface** takes them away again. `ShowSimpleInterface { simple }` is the
user's choice, which later sessions keep. `OfferSimpleInterface` begins with it
unless the user has chosen; the web page sends it when its `scenes.json` says
`"interface": "simple"`. The status bar still appears when the network session is
broken.

A Twin with [an interface of its own](runtime-authored-ui.md#modes) gets the whole
window in the same way.

A surface declares `"interface": "simple"` or `"full"` to belong to one of the two.
The `visitor` surface is the simple one's: `twin_navigation.rhai` publishes its one
button (drive the selected vehicle or the nearest free rover, or leave it) and a
hint.

### 3.1 Rendering contract — how chrome and 3D share the window

The window composites in this order, into one shared main texture:

1. **Scene camera** (order 0) renders 3D full-window and clears the target.
   With `CameraPictureScale` it draws a smaller picture in textures of its own,
   which is enlarged into the shared texture before the next camera draws.
2. **Scene overlay** (`SCENE_OVERLAY_CAMERA_ORDER`): labels that follow the
   scene (billboards, name tags), in a second egui context that runs every frame
   and never captures the pointer.
3. **Workbench chrome** (`EGUI_HOST_CAMERA_ORDER`): the primary egui context and its Bevy UI.
4. **Retained overlay** (`RETAINED_OVERLAY_CAMERA_ORDER`): surfaces with
   `overlay: true`, above the docks. Active only while one is visible.

Traps:

- The egui host is its own camera because scene cameras come and go.
- The cameras must share texture usages, MSAA and HDR format, because Bevy keys
  the texture on them. `sync_egui_host_framebuffer` follows the active scene
  camera. A private UI texture would keep the pixels of removed panels.
- Only the scene camera has tonemapping. The others paint over finished colors
  with `Tonemapping::None`: anything else is one more pass over every pixel of
  the window for each camera.
- egui draws nothing until the pipeline of a new MSAA/HDR format is compiled.
  With no scene camera, the workbench cameras therefore use the Graphics
  settings format (`lunco-luncosim-ui/src/interface_format.rs`).
- With no active window `Camera3d`, the *lowest* workbench camera clears to the
  theme backdrop. A higher camera cannot: MSAA writeback would carry the previous frame.
- Chrome input is masked before picking starts. Preview cameras keep their own rays.
- A diagram overlay is clipped to its own dock leaf.

Stacking, top to bottom: menus, popups (`Foreground`), windows and dialogs
(`lunco_theme::UI_ORDER`), general HUD, specific HUD (`lunco_theme::HudTier`).
Tutorial rings and cards use `GUIDED_OVERLAY_ORDER`, their scrims
`GUIDED_SCRIM_ORDER`. Do not invent another order or a title-bar offset; use the
landmark `menu.bar`.

### 3.1a Interface pass scheduling

The workbench runs the primary egui pass itself (`WorkbenchUiPassSet` in
`PostUpdate`) and skips it when nothing changed. A skipped frame presents the
previous paint jobs again.

- **Content that changes without input must ask for a pass**:
  `ctx.request_repaint()` while it animates, `ctx.request_repaint_after(dt)` for
  its own cadence, `UiRepaint::request()` from a system outside the pass.
- Other world values refresh at the live rate: 30 Hz with **Adaptive** (the
  default), or **Every frame** (`interface_refresh`, Settings → Interface).
- `frame_pacing` sets a target frame rate for the focused window; the default is
  none. Pacing cannot shorten a frame that is too slow. During a covered scene
  load the window draws only its interface, at about 15 FPS. Offline recording,
  `--no-throttle` and `SimulationExecutionMode::MaxSpeed` run unpaced.

### 3.1b Menus

A menu entry is data. A crate registers a function in `WorkbenchMenuRegistry`
that describes the rows as they are now; each row carries what it runs:

```rust
menus.register_custom_menu("Camera", |menu, ctx| {
    menu.item("orbit", "Orbit", |ctx| ctx.trigger(Orbit {}))
        .shortcut("Ctrl+O")
        .enabled(ctx.resource::<Target>().is_some(), "Nothing is selected");
    menu.menu("views", "Views", |menu| { /* a list */ });
});
```

- **A key is a path** made from ids, such as `camera.orbit`; it does not follow
  the label. Rows take `.check(on)`, `.radio(on)`, `.hint(text)` and
  `.stay_open()`. A disabled row always says why.
- **`InspectMenus {menu}`** lists menus or the rows of one. **`ChooseMenuEntry
  {entry}`** runs a row without opening a menu; it refuses an unknown key or a
  disabled row with the reason.
- **Landmarks**: `menu.<key>` for a button or shown row, `menu.perspective.<id>`
  for a tab, `menu.bar` for the bar, `panel.<id>` for a panel, and
  `panel.center`, `panel.side_browser`, `panel.right_inspector`, `panel.bottom`
  for regions.
- A narrow window keeps File and View and moves the rest under **More**. Keys stay the same.
- Closed menus are not described. The editor scene test `network_menu_profile`
  drives the bar.

**Rhai menus.** An asset or Twin policy returns menu trees, Settings submenus,
quick-open entries and empty-viewport actions as typed data. An action is enabled
only while its tool endpoint is registered, and is validated again when chosen.
Replacing a provider or closing its Twin removes its rows and queued actions.
`InspectScriptedMenus` reads the installed trees. A failing policy clears its rows
and reports the error; there is no Rust fallback menu.

`application.scenarios.menu` owns the whole Scenarios menu: library and Twin
scenes, test scenes, restart, downloads and tutorials.

### 3.2 Contract-only integrations

Scheduling labels, tab and source commands, scene display state and close state
live in `lunco-workbench-core`. Networking, browsers and other adapters use these
types without linking `egui_dock`.

### 3.3 Render-time resource ownership

`render_workbench` takes the private `WorkbenchLayout` out of the `World` during
the egui pass. So from panel code:

- **Never read or change `WorkbenchLayout`.** Read
  `lunco_workbench_core::WorkbenchSnapshot`.
- **Send typed requests** (`ActivatePerspective`, `OpenTab`, `FocusPanel`).
  Triggers from `PanelCtx` and `MenuCtx` wait in `DeferredWorldTriggers` until
  the layout is back. Layout requests are applied before tab requests.

## 4. Perspectives

A perspective presents one task over the same Twin, documents and simulation.
The application defaults are authored in
`assets/scripting/policy/workbench_perspectives.rhai`.

| Perspective | Task | Presentation |
|---|---|---|
| View (`sandbox_view`) | operate a mission | full-window live scene |
| Analyze (`analysis`) | compare signals | scene, with Graphs below, Telemetry and Entities left, Ports right |
| Build (`rover_build`) | compose the live scene | Entities and Twin left, scene, Inspector, Environment and Spawn right |
| Editor (`editor`) | edit an opened document | Twin, Prims and Requirements left, empty center, Inspector right, change history below |
| Systems (`systems`) | read the whole vehicle schema | Connections over the full workspace |
| Lunica (`modelica_analyze`) | build Modelica models | Twin and Components left, model workspace, Inspector right |
| Terrain (`terrain_sculpt`), Keybindings (`input_settings`) | special tasks | in View → Perspectives, not in the title bar |

- Selecting the active task does nothing. A visited perspective restores its last
  arrangement and does not reopen closed tabs. **View → Reset Layout** applies the
  authored plan again.
- F1 (`workbench.help`, `OpenPerspectiveHelp`) shows the help of the active task.
  Each application perspective registers a `PerspectiveHelp`;
  `scripts/api/test_perspective_help.py` checks the coverage.
- The perspective also sets the primary click
  (`lunco_interaction_core::SceneInteractionMode`): in `simulation` a plain click
  possesses a vessel; in `editor` it selects.

### Dynamic assembly and Twin policies

`workbench.perspectives.defaults(facts)` returns the application tasks.
`workbench.perspectives.twin(facts)` returns extra Twin tasks; install it from the
Twin's policy manifest with `scope = "twin"`. A Twin task is registered as
`twin/<id>` and can be the manifest's `default_perspective`. Walkthrough:
[Twin perspectives](../tutorials/05-twin-perspectives.md).

Which task opens: a task chosen during startup, then an explicit launch selection,
then the user's saved selection, then the authored default.

Read the real panel ids and instance kinds with `InspectWorkbench` instead of
guessing. `docked_instance_tabs` gives the `kind`, `instance` and title of each
open tab; `OpenTab` and `CloseTab` take `{ kind, instance }`.

Facts: registered panels, `instance_kinds`, `instance_panels`, `twin_id`,
`document_id`, `scene_generation`, `scene_mounted`, `capability_revision`. Use
`scene_mounted`, not the generation, for scene-dependent choices.

A definition contains:

- `id`, `title`, `description`, `interaction` (`editor` or `simulation`), all
  required. Ids use ASCII letters, digits, `_` and `-`. Start the title with one
  icon glyph from the UI font and a space.
- `left`, `left_bottom`, `center`, `right`, `right_bottom`, `bottom`: arrays of panel ids.
- `instances`: `{ kind, instance, slot }`. The domain owns the instance; the shell
  creates nothing for it.
- `floating`: borderless overlays of registered panels. Give `panel`, or `kind`
  and `instance`, then `corner`, `width` (128–8192), `height` (96–8192) and `inset`
  (0–512) in logical pixels. They have no title or close button and stay visible
  in clean capture. A floating panel cannot also be docked.
- `visible` (true), `restore` (true), `scene_visible` (false), `revision` (0).

Limits: 32 definitions per scope, 32 entries per slot, 16 floating overlays. An
invalid Twin plan is rejected as a whole with a diagnostic; the application tasks
stay. Policies run in the background when their facts change, never during paint.

### Scene visibility

A perspective with central content hides the 3D scene unless its plan contains
the viewport panel or sets `scene_visible`. A full-window task such as View keeps
the scene behind panels that open over it.

### Guided presentation ownership

A tutorial track may require a perspective. While the lesson runs, every
activation path is constrained to it, so its anchors stay visible. The constraint
ends on completion, skip, teardown or failure, and is never saved.

Guidance cards are HTML: floating cards are rows of the surface `guided_hud`, and
docked ones are rows of the **Guidance** panel. A script limits its cards with
`hud_perspectives(ids)`; an empty list allows all. Card actions carry a lease, so
a click cannot reach a card of another scene or Twin
([script-driven HUD cards](runtime-authored-ui.md#script-driven-hud-cards)).

## 5. Panel system

Draw new panels in HTML ([HTML dock panels](runtime-authored-ui.md#html-dock-panels)).
Panels declared in a runtime UI manifest enter the same registry, so policies
place them by id. An egui panel implements the trait in
`lunco-workbench-core/src/panel.rs`:

```rust
pub trait Panel: Send + Sync + 'static {
    fn id(&self) -> PanelId;
    fn title(&self) -> String;
    fn default_slot(&self) -> PanelSlot; // SideBrowser, Center, RightInspector,
                                         // RightInspectorBottom, Bottom, Hidden
    fn render(&mut self, ui: &mut Ui, ctx: &mut PanelCtx);
    // Optional: menu_group, preferred_perspective, visible_in_perspective,
    // dynamic_title, closable, transparent_background.
}
```

- `PanelCtx` gives narrowed reads, no raw `&mut World`. Changes are typed events
  applied after paint.
- `visible_in_perspective` adds a panel to a task of another package.
  `preferred_perspective` activates that task before the panel opens.
- **Empty state**: use `lunco_workbench_widgets::empty_state`, or the
  `panel-empty` classes in HTML: a title, one line of guidance, up to three
  actions. Never show it beside a loading spinner.
- **Every disabled control says why** with `on_disabled_hover_text`; egui hides
  the normal hover text there. `scripts/check_disabled_reasons.sh` checks it.
- Use `icon_button` and `icon_text_button`: they give accessible names, focus
  outlines and keyboard help.
- Interface scale has one owner, `WorkbenchAppearanceSettings::interface_scale`
  (0.5–3.0, `SetInterfaceScale`). It scales egui and HTML together.
- A multi-instance tab with session-allocated ids declares
  `requires_instance_remap`, or a saved layout would restore a dead id.

### 5a. Twin browser and domain views

The **Twin** panel (`lunco.workbench.twin_browser`) is one HTML tree. Its selector
offers Files (the default), LunCo Library, Modelica, Generated Modelica, open USD
documents, Connections, Twin resources and Scene files. Only the chosen view makes
rows. Generated Modelica shows read-only synthesized networks; closing their tab
does not remove the network.

A domain adds a view with `BrowserSections::add`: id, title, order, row menus, and
functions that say whether data changed, make rows and act on one.

`SetBrowserSection` chooses a view and refuses an invalid id.
`RevealNavigationSource` selects the row of an exact source and opens its folders.

### 5b. Trees

- New trees are HTML tree panels (`lunco_ui::TreePanels`,
  [Trees](runtime-authored-ui.md#trees)).
- Keep a flattened row index until the source revision, filter or expansion
  changes. Do not clone a domain tree to draw it.
- A hidden panel releases its derived rows and rebuilds them when shown.
- Showing or hiding a prim in the Prims panel is `SetUsdPrimDisplayMode` for that
  preview. It never authors USD `visibility`.

### 5c. Connections

Connections shows the composed dataflow, acausal connectors and physics joints of
a vehicle. Named `.lunco-view.toml` documents store scope and disclosure and
change no USD.

**Scenario access** draws the declared reads and writes of running scenarios as
dashed links (`SetConnectionRuntimeInteractions { view_id, enabled }`,
`InspectConnectionDiagram`). It shows granted access, not proof that a command was
issued. It adds no USD wire and changes no connection count.

## 6. Selection

Selection is shared state that inspectors read. Selecting an entity in any view
updates the Inspector, Ports and model panels. Panels follow document generations,
so an edit in one view appears in the others.

## 7. Quick navigation and tabs

- **Ctrl/Cmd+P** (View → Find files) finds Twin files, library sources, scenes and
  tutorials. **Ctrl/Cmd+Shift+P** finds panels and perspectives. **Alt+Left/Right**
  visits document and perspective history without loading scenes again.
- `NavigationRegistry` holds providers, not an index. Providers read existing
  inventories only on a search or activation, and entries are resolved again when chosen.
- Commands: `SearchNavigation`, `ActivateNavigationEntry`, `NavigateHistory`,
  `RevealNavigationSource`, `SetBrowserSection`, `OpenBrowserFile`; read with
  `InspectWorkbenchNavigation`. Gate:
  `scripts/api/test_workbench_navigation.py --port <free-port>`.
- A right click on a tab opens `workbench_tab_menu`: the entries of its kind
  (`InstancePanel::tab_menu`), Reveal in Twin, Move to its own window, and Close.
  `ChooseTabMenuItem {kind, instance, item}` runs one. "Its own window" floats
  inside the main window. **Separate operating-system windows for panels are not
  built.**
- Links use `UriRegistry`: a domain registers a scheme, `UriClicked` carries the
  resolution, and unknown schemes go to the system browser. Only `modelica://` is
  registered.

## Panel visibility, drafts, and export snapshots

- **Drafts.** The Behaviour editor keeps drafts per entity and script document.
  Running a draft clears it only after a successful compile. Applying it to the
  document is a USD journal action; File → Save writes to disk.
- **Closing the application.** `AppCloseGuards` asks every registered owner first.
  An owner with an unapplied draft blocks the close, warns and reveals the draft.
  Each unsaved document prompts once: Save, Don't save, Cancel. Cancel, a cancelled
  picker or a failed save stops the close; finished saves stay saved.
- `SaveScenario` reports the USD owner's result. A failed application keeps the source.
- Shader Create and Import refuse an existing destination. Use the returned
  `source_uri`; do not predict a filename.
- `ExportText` acknowledges admission, not finished I/O. At most four jobs wait per
  stage. Plot CSV keeps exact sample times and leaves missing samples empty.
- `SaveAsTwin { folder }` writes the documents before the manifest and the scan, so
  the new Twin's index contains the saved scene.

Gates: `scripts/api/test_ui_review.py`, `scripts/api/test_workbench_perspectives.py`.

## 9. Persistence and settings

| What | Where |
|---|---|
| User preferences, window geometry | `settings.json` in `lunco_settings::user_config_dir()` |
| Recents (10 Twins, 20 files) | `recents.json`, same folder |
| Session of a Twin: perspective, docks, open documents, cameras, graphs | `<twin>/.lunco/workspace.json`, not in git |
| Project override of a user preference | `<project>/.lunco/settings.json` |
| Shared Twin settings | `[settings]` in `twin.toml` |

### Session restore

- Without an active Twin, nothing is loaded or saved. Isolated runs
  (`LUNCOSIM_ISOLATED_RUN`) neither load nor save.
- Restore drops panel and perspective ids that this application does not know.
- Clean files are read again from disk; dirty buffers come from the snapshot. A
  clean document whose file is gone leaves the session with a warning. A saved
  buffer equal to its file opens as clean.
- Camera and graph windows are stored per scene and restored when their scene and
  sources exist. Capture waits until a scene transition ends, so teardown cannot
  save an empty layout.
- Close a document's views through its owner and `CloseTab`: the shell then removes
  the tab from every cached perspective, so it cannot come back.
- **Settings → Project → Save and restore View layout** controls the View dock and
  windows (`ui.restore_view_state`).
- Camera and dock state is not journaled: it is not an authored edit.

### 9b. Settings (`lunco-settings`)

Add a preference as a typed section, never as a new file:

```rust
#[derive(Resource, Serialize, Deserialize, Default, Clone, PartialEq)]
struct PerfHudSettings { enabled: Option<bool> }

impl SettingsSection for PerfHudSettings {
    const KEY: &'static str = "perf_hud";
}
app.register_settings_section::<PerfHudSettings>();
```

- The section is then a normal `Resource`; changes are saved atomically.
- The file is one document per process. In the split GUI each World stores only
  the sections it changed. A World that only receives a copy calls
  `follow_settings_section`.
- A corrupt file gives defaults, never a panic.
- `recents.json` and `workspace.json` are separate on purpose: they change often.

### Twin settings

`[settings]` in `twin.toml` is a map of scalars that travels with the project. A
new project setting needs no Rust field. Read it in Rhai with
`get_twin_setting("ui.camera_status")` and change it with `SetTwinSetting`;
`ResetTwinSetting` restores the declared default.

```toml
[settings]
"ui.camera_status" = true
"ui.status_bar" = false      # remove the status bar
"ui.hide_app_tabs" = true    # keep only the View task in the title bar
```

Structured sections such as `[usd]` and `[journal]` belong to their domain. For
scene loading see [13](13-twin-and-workflow.md#default-scene-loading).

### HUDs

View → HUDs lists built-in and Twin HUDs. Each has **Auto**, **Show** and
**Hide**, plus its availability; "Unavailable here" means the choice is on but the
current context does not allow it. Native choices persist; Twin and window choices
last for the scene.

- Graph HUDs: `CreateGraphHud`, `SetGraphHud`, `RemoveGraphHud`, `ShowPlotOptions`
  (up to four channels, each with its own unit and scale).
- Camera views: `AddCameraView`, `CreateCameraFeed`, `ShowCameraInView`,
  `SetCameraFeedResolution`; at most eight.
- Each window belongs to one perspective (`SetCameraHudPerspective`,
  `SetGraphHud { perspective }`); `CreateCameraFeed` and `CreateGraphHud` use View.
- Graph HUDs are not in offline capture.

## 10. Theme and input bindings

- `lunco-theme` owns colours, spacing and typography. egui systems that draw
  before the workbench must run after `ThemeApplySet`.
- `lunco-input-core` owns key and pointer bindings. The authored defaults are the
  `input_bindings` document of `assets/documents.toml`; user changes are the
  `input_bindings` settings section. The same resolved map feeds live input, help,
  input injection and Rhai `input_hint(...)`.
- Change bindings with `SetCommandKeyBinding` and `SetInputIntentBinding`, or in
  Settings → Keybindings. Names and arguments are validated before they are saved.
- A Twin's bindings win while it is active. `InputBindingConflicts` names each
  displaced action; the user's bindings return when the Twin closes.
- A held command chord claims its keys, so Save does not also drive a vessel.
- A press on the main scene takes keyboard focus from a text field.

## 11. Relationship to `lunco-ui` and domain crates

| Crate | Owns |
|---|---|
| `lunco-status-core` | status and progress, without a renderer |
| `lunco-workbench-core` | panel, perspective, menu and snapshot contracts |
| `lunco-workbench-layout` | dock tree and perspective materialization |
| `lunco-workbench` | the shell: composition, viewport, status bar, shell commands |
| `lunco-workbench-widgets` | egui icons, text editors, tree rows |
| `lunco-workbench-browser` | Twin browser (optional) |
| `lunco-workbench-guided-ui` | guidance cards, spotlight, coach (optional) |
| `lunco-workbench-text-editor` | source editor and its tabs |
| `lunco-workbench-file-dialog`, `-file-ops` | file pickers; file and Twin workflows |
| `lunco-workbench-state`, `-window` | per-Twin session; window geometry |
| `lunco-render-recovery` | GPU health and presentation recovery |
| `lunco-ui` | HTML surfaces, styling, input regions, dialogs |
| `lunco-input-core`, `lunco-input-ui` | bindings; input overlay |

Rules, checked by `scripts/check_ui_boundary.sh`:

1. `lunco-ui` depends on no domain crate.
2. A domain crate names neither `lunco-ui` nor a UI toolkit, not even behind a
   feature. It publishes typed data and accepts typed commands.
3. A UI crate changes a document only by sending a command. The window holds copies
   of the simulation's documents, so a change made there is lost.

### Dialogs

`lunco-ui::modal` owns queued dialogs with focus and text input. A policy-driven
dialog, such as dataset consent, is an authored `modal` surface: Rhai
(`assets/scripting/policy/dataset_provisioning.rhai`) owns its rows, labels and
actions; Rust only validates and forwards typed data.

## 12. Applications

- `luncosim`: the simulator with the full workbench. An explicit scene launch opens View.
- `lunica`: the same shell for Modelica only, without a 3D world.
- `luncosim-server`: the same simulation without winit or egui.

On Windows, `debug_console` and `SetDebugConsoleStartup` choose whether the next
launch opens a console ([guide](../apps/luncosim/README.md#windows-debug-console)).
