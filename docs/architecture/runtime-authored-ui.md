# Runtime-authored HTML/CSS UI

> Status: Active · Audience: Twin authors, UI contributors, and engine maintainers

`bevy_hui` builds retained Bevy UI entities from HTML templates and `bevy_flair` styles them with CSS.
The application's menus, title bar, settings, dialogs and many panels use this path, and a Twin adds or
replaces surfaces the same way. A surface reads named engine values and emits semantic actions or typed
commands. It cannot read the ECS or change the simulation directly.

To write a surface, start with the [`runtime-ui`](../../skills/runtime-ui/SKILL.md) skill. This document is
the reference.

## Version and capability baseline

`Cargo.toml` holds the versions: `bevy_hui` 0.8, `bevy_flair` 0.9 and Bevy 0.20. `bevy_flair_style` is pinned
to the LunCoSim fork, which orders style recalculation after Bevy UI propagation and skips it in frames
without style work.

| Capability | Contract |
|---|---|
| Templates | `<template>`, typed recursive `<property>`, `<node>`, `<text>`, `<button>`, `<image>`, `<input type="text\|number">`, `<checkbox>`, `<slider>`, `<number>`, `<vector>`, `<color>`, `<select>`, `<choice>`, `<menu>`, `<shortcut>`, `<chart>`, `<table>`, row templates, `tag:ui_tooltip`, `tag:ui_rich_text` |
| Events | `on_press` with an action or a command and typed `tag:*` parameters; `on_enter`, `on_exit`, `on_spawn` and `on_change` only for a tested need |
| Styling | `#id` and class selectors, flex and limited grid, overflow clipping, custom properties, transitions, animations, media queries, font imports |
| Bridge | revision-gated typed exposures, view models from Rhai, keyed collections, retained scrolling, explicit placement |

There is no DOM, JavaScript, input placeholder, automatic validation message or form submission. Form values are
strings until a policy validates them.

## The boundary

```text
engine state ─► EngineExposures ─► template properties + CSS variables ─► retained Bevy UI
HTML control ─► RuntimeUiAction or typed command ─► Rhai policy or command owner
```

| Layer | Owns |
|---|---|
| Domain producer | values, sampling, availability and capability names |
| `EngineExposures` | typed named snapshots and a change revision |
| Manifest | surface registration, bindings, gates, actions, input and modal policy, placement |
| Twin policy and Rhai | subject visibility, wording, scalar presentation, recording selection |
| `.html` | retained structure, declared properties, callback names |
| `.css` | appearance, internal layout, transitions |
| Workbench | dock, viewport and scene-pick ownership |

Each kind of fact has one publisher. Do not add a second cache, a HUD-specific reader or a producer for one template:

| Fact | Publisher |
|---|---|
| Scalar participant inputs and outputs | `PortRegistry` |
| Presentation-ready facts | `EngineExposures` |
| Lifecycle and occurrences | typed events and revisioned resources |
| Command and REPL cadence | `ApplicationCadence`, namespace `application-cadence` |
| Frame and physics health | `EngineHealthSnapshot`, `PhysicsHealthSnapshot`, namespace `engine-health`; history through the `EnginePerformance` query |

### Subject surfaces

A prim opts in with `LunCoUiSchemaAPI` and `lunco:ui:surfaceId`, which is also the exposure namespace.
`lunco:ui:visibilityMode` is `possessed` or `always` and is read by the built-in policy. Only prims under the current
primary mount publish; duplicate surface ids are refused. Teardown withdraws scene snapshots.

`runtime.ui.surface` returns `#{visible: bool, properties: map}` for one fact snapshot, checked as a whole. Facts
include the typed `participants` array, `participant_status_counts`, the ordered `SimulationProgress` holds, and
`pause: #{condition, detail}` from the retained `SimulationObjectPaused`. Read a pause from that fact, not from a
model output. Missing, compiling, paused and failed states stay explicit.

### Dataset notices

`assets.provision` (declared by `lunco-core-session`) turns registry and scene facts into the `startup-assets` card and
the required-data notice. Rhai owns wording and actions; the host validates the view. The hook grants no network access:
user actions send typed dataset commands. Dismissing a notice keeps the holds and the transport state, and a new
requirement opens it again. Gates: `test_download_policies.rhai`, `presentation_readiness`. See
[asset processing](asset-processing.md#desktop-startup-assets).

## Where to work

| Path | Contents |
|---|---|
| [`assets/ui/runtime_surfaces.json`](../../assets/ui/runtime_surfaces.json) | the application manifest; it names its parts in [`surfaces/`](../../assets/ui/surfaces/) |
| `assets/ui/*.html`, `*.css` | templates and styles; [`README.md`](../../assets/ui/README.md) is the short reference |
| `crates/lunco-ui/src/` | the reusable bridge |
| `crates/lunco-luncosim-ui/` | the application host: gates, capture mode, application actions |
| `crates/lunco-luncosim-exposures/src/lib.rs` | projection of engine facts, without domain calculation |

## Application and workspace surface ownership

Each application or open Twin scope declares one `runtime_ui` document
([declared documents](13-twin-and-workflow.md#declared-documents)) of `kind` `lunco.runtime-ui-manifest.v1`.

| `owner` | Declared in | Lifetime |
|---|---|---|
| `application` | application manifest only | survives scene teardown and Twin replacement; actions run with application ownership and no Twin target |
| `system` | application manifest only | as `application`, in the [system layer](#layers): above everything, with the bundled theme. No pages, gate, perspective, dock placement or HUD switch |
| `workspace` (default) | application or Twin manifest | belongs to the current workspace. A Twin can add one or replace a shared one by id |

- Choose the owner by what the control acts on. `"overlay": true` only controls paint order and pointer priority.
- An application surface needs its own `id` and `namespace`, published with `retain_across_scenes(namespace)`.
  `SetRuntimeUiDataSource` and `setting` work only for workspace surfaces.
- A Twin manifest that claims application or system ownership, or reuses an id, namespace or callback of such a surface,
  is refused, and so are duplicate manifests in a scope. The fault is `runtime-ui-manifest-invalid` (`/api/ready`
  `presentation_fault`). Simulation keeps running.
- Paths are relative to the scope's asset root. A Twin stylesheet may import `lunco://ui/runtime_fonts.css`.
- `TwinClosed` removes the Twin's source, callbacks and rows. Late snapshots of a closed Twin are refused.

## Interface packages a Twin can replace

An interface is made of files a Twin already ships: surfaces (`runtime_ui` in `[documents]`), layouts (the policy
`workbench.perspectives.twin`), `default_perspective` in `twin.toml`, and Rhai policies.

### Modes

The manifest has one optional field, `"mode"`.

| `mode` | Result |
|---|---|
| `extend` (default) | the default interface plus the Twin's surfaces and layouts |
| `replace` | only the Twin's surfaces over the 3D view, without title bar, status bar and floating panels |

- `"keep": ["vessel-hud"]` names built-in surfaces that a `replace` manifest still shows. An unknown id is refused.
- The system layer, dialogs and surfaces with `"essential": true` always stay. Only the application manifest can declare
  `essential`; it is for what the user must not miss: notifications, downloads and terrain progress.
- `"place"` moves an `essential` surface in either mode, so that it does not cover the Twin's own. Without it the surface
  stays where the application puts it. The value is a `window` [placement](#placement-and-workbench-coexistence) of at least 240 x 80 pixels, and the
  surface always stays inside the window. Notifications fill their area from the top:

  ```json
  "place": { "notifications": { "mode": "window", "anchor": "top_right", "offset": [-16, 440], "width": 320, "height": 220 } }
  ```

- The interface starts in the scene view. Layouts of the Twin work in both modes.
- The window has no title bar, so a Twin offers its own controls: `tag:ui_window_drag="true"` on a node, and buttons with
  `tag:command="MinimizeWindow"`, `MaximizeWindow` and `CloseWindow`. It should also name the F10 key.
- A `replace` package applies without asking, because the system layer always offers the way back. That choice lasts until
  the Twin closes. An invalid package shows the complete default interface and the reason. The simulation keeps running in
  every case.
- `lunco_workbench_core::TwinInterface` tells the workbench that the mode is in use.

### Layers

| Layer | Contents | Can a Twin change it? |
|---|---|---|
| System (top) | permission and download prompts, fatal and interface errors, Exit, Close Twin, Use default interface | no |
| Interface | the default package or the Twin's | yes |
| 3D view | the scene | through the scene and its cameras |

- **F10** always opens the system layer. An input profile, binding command or recorder that names it is refused
  (`lunco_input_core::SYSTEM_KEY`).
- System surfaces use their own camera and the bundled theme. One modal system surface shows at a time, in manifest order.
  It holds the focus, and no key reaches the scene. Escape closes the menu first.
- `system.*` actions work only from a system surface. `SystemLayerAction` carries actions such as `system.update.install`
  to their owner.
- `DefaultInterface` sets the active Twin's surfaces, layouts and theme aside; data it publishes is still accepted.
- Close Twin and Exit ask for a second press when documents are unsaved. The second press always works.
- The layer protects the interface. It does not limit scripts: a script can issue any command, including `Exit`.

#### Application dialogs

A dialog is a `ModalRequest` in `lunco_ui::modal::ModalQueue`: title, body and buttons. The owner keeps the `ModalId`,
polls for the outcome and sends its own command. New dialogs need no HTML and no egui.

- `ModalBody::Text` is a message. `ModalBody::Rows` shows [property panel](#property-panels) rows.
- Buttons are `Confirm`, `Cancel` or `Destructive`. A destructive button comes last and never starts focused;
  `tag:ui_focus_start="true"` names the first focus.
- Escape and `CloseModal` answer as Cancel. `AnswerModal { button }` presses by label and refuses an unknown one.

### Standard panels

A Twin places these panels in its layouts by id. It cannot redefine one. The ids are part of the contract; others that
`InspectWorkbench` lists may change. Layout slots are in
[Dynamic assembly and Twin policies](11-workbench.md#dynamic-assembly-and-twin-policies).

| Panel | ID | Panel | ID |
|---|---|---|---|
| 3D view | `workbench::viewport` | Console | `modelica_console` |
| Entities | `entity_list` | Diagnostics | `modelica_diagnostics` |
| Inspector | `sandbox_inspector` | Change history | `modelica_journal` |
| Environment | `sandbox_environment` | Modelica Workspace | `modelica_workspace` |
| Spawn | `spawn_palette` | Welcome | `modelica_welcome` |
| Tools | `tools_palette` | Component Library | `modelica_component_palette` |
| Programs | `rover_models` | Component Properties | `modelica_diagram_inspector` |
| Authoring Review | `authoring_review` | Model State | `modelica_inspector` |
| Camera & Control | `avatar_status` | Experiments | `modelica_experiments` |
| Cinematic | `cinematic_tools` | Documentation (in a model tab) | `modelica_documentation` |
| Ports | `port_inspector` | Toolbar (one per model tab) | `modelica_toolbar` |
| Port Details | `port_details` | Modelica settings | `modelica_settings` |
| Signals | `telemetry_browser` | Model icon (in a model tab) | `modelica_icon` |
| Graphs (instance kind) | `modelica_plot` | Twin settings | `lunco.workbench.twin_settings` |
| Joint State | `sandbox_joint_state` | Keybindings | `input_keybindings` |
| Command Deck | `command_deck` | | |

### Version

`kind` carries the version. It covers elements, attributes, theme values, published data, actions, commands, standard
panel ids and layout slots. Adding an optional one keeps the version; removing, renaming or changing one needs the next.
An unknown field or version is refused by name.

## Authoring a surface

### 1. Register the surface

```json
{
  "id": "mission-status",
  "template": "ui/status.html",
  "stylesheet": "ui/status.css",
  "namespace": "mission-status",
  "bindings": { "state": { "source": "state" } },
  "actions": [{ "callback": "mission_status_open", "action": "view.body.moon" }],
  "visible_in_perspective": "sandbox_view",
  "interactive": true,
  "placement": { "mode": "window", "anchor": "top_right", "offset": [-16.0, 16.0], "width": 260.0, "height": 84.0 }
}
```

| Field | Meaning |
|---|---|
| `id`, `namespace` | unique identity, and the exact `EngineExposures` key. Name a capability, not a widget |
| `template`, `stylesheet` | asset paths |
| `bindings` | template property → `source` (an exposure property) or `port` ([port bindings](#port-bindings)). `map` translates exact rendered values; `css: true` writes a CSS variable |
| `actions` | unique callback name → semantic action |
| `title` | menu label; required for `panel` placement, where it is the tab title |
| `built_in_hud` | application only: list under Built-in HUDs even before the scene admits it |
| `visible_in_perspective` | one id or 1–32 distinct ids; omitted means all |
| `expected_in_scenes` | 1–32 Twin-relative scene patterns. Other scenes may leave the namespace unpublished without `surface-unbound`. It decides only that finding |
| `gate` | a named host gate; an unknown one is closed. `interactive_scene_view` follows the main viewport and stays closed on the loading backdrop. Gates are open for a Twin's surfaces in a `--record-ui` take |
| `interface` | `full` or `simple`: only with [that interface](11-workbench.md#the-simple-interface); omitted means both |
| `setting`, `setting_default` | a boolean in the Twin's `[settings]`, and its value when absent |
| `owner`, `overlay` | see [ownership](#application-and-workspace-surface-ownership) |
| `requires` | application only: a capability from `RuntimeUiCapabilities::provide`, such as `simulator`, `scene-editor` or `modelica` |
| `instances` | see [surfaces with several copies](#surfaces-with-several-copies) |
| `interactive` | enables input for authored controls. Only their rectangles block the scene, never the whole surface |
| `modal` | interactive viewport surface that blocks the whole scene |
| `dismiss_action` | action emitted by Escape while visible |
| `user_dismissible` | `false` keeps an essential surface out of the HUDs menu |
| `draggable` | a `window` surface moves by a descendant with `tag:ui_drag_handle="true"`; a double click restores the authored place |
| `resizable`, `resize_min_size` | a `window` surface resizes by `tag:ui_resize_handle="true"`; the minimum defaults to `[320, 200]` |
| `placement` | see [placement](#placement-and-workbench-coexistence) |

Unknown fields, duplicates, unsafe paths and non-finite geometry refuse the manifest before anything mounts. User position
and size are stored per Twin in `RuntimeSurfaceLayouts`, clamped to the window and cleared when the Twin closes.

Only visible controls and the nodes of movable windows are pickable. Layout nodes let scene clicks through, and a
collection takes the pointer only when it scrolls.

#### Manifest parts

```json
{ "kind": "lunco.runtime-ui-manifest.v1", "parts": ["surfaces/camera.json", "surfaces/guidance.json"] }
```

A part has the same `kind` and its own `surfaces`, and is named relative to the manifest's folder. All parts validate as
one manifest: ids, namespaces and callbacks are unique across them. A part names no parts. A path that leaves the folder,
repeats, is not `.json` or cannot be read refuses the whole manifest and names the part. Editing a part reloads the
manifest. A Twin manifest takes parts the same way.

### Visibility

- **View ▸ HUDs** combines native and authored surfaces. Show or Hide sets a scene-local override and **Auto** clears it.
  `SetRuntimeHudVisibility { id, visible }` does the same; omit `visible` for automatic. It ends with the scene.
- `InspectRuntimeHuds` reports permission, eligibility, real visibility and rectangle. `ChooseMenuEntry { entry }` presses a
  menu entry. `InspectCameraHudWindows` locates camera windows.
- Project presentation policy belongs in the Twin manifest: `get_twin_setting(key)` and `set_twin_setting(key, value)`.
  Do not store progress, selection or network state there.
- A take shows the scene alone unless launched with `--record-ui` or `--windowed-ui`
  ([the interface in a take](../offline-recording.md#the-interface-in-a-take)). `runtime.ui.recording` then returns the
  surface ids that the take waits for. An unknown, hidden or duplicate id is a readiness error. Readiness needs a mounted
  tree with a real snapshot, a camera target, nonzero layout and render extraction.

### Values

A property must be declared by the template, or its value is ignored. It takes the exposure property of its own name. Add a
binding only for a `map`, a CSS variable, a port or another name; a bound property takes its value only from the binding.

#### Script-owned screen values

`SetRuntimeUiValues { namespace, values }` stores typed values (`Text`, `Number`, `Bool`, `Timestamp { utc, format }`) for a
namespace that the active Twin's manifest declares. `InspectRuntimeUiValues` reads them and `ClearRuntimeUiValues` removes
them. The Twin that set them owns them: they survive a scene change and end with `TwinClosed`.

A namespace fed only by programs of one scene shows only in that scene; the first write in the next scene shows it again. A
Twin program keeps it shown until the Twin closes. Timestamps are RFC 3339 UTC. Nothing reaches Modelica, USD or the
simulation clock.

#### Port bindings

`"port": { "prim": "/Path", "name": "port_name", "decimals": 2, "unit": true }` shows one port without a policy. It is read
once per tick through `PortRegistry`; `unit` appends the port's unit. A missing prim or port raises
`runtime-ui-binding-source-missing`. A port without a sample shows nothing. Find names with `ListPorts`.

### 2. Declare properties and structure

```html
<template>
  <property name="title">Status</property>
  <property name="state">offline</property>

  <node id="status-root">
    <text id="status-title">{title}</text>
    <text id="status-state">{state}</text>
    <button id="status-open" on_press="mission_status_open">
      <text>Show the Moon</text>
    </button>
  </node>
</template>
```

- Give every bound `<property>` a non-empty default (`—` for an absent text). HUI does not register an empty one, so its
  binding never applies. The producer may later publish an empty string.
- A `tag:` value takes a property only as the whole value: `tag:x="{label}"`.
- Every template, row templates included, has one `<node>` as its root. A typed leaf at the root can panic on reload.
- The outermost element of a row template takes no `{property}` values. Put the element that names its row inside a plain
  `<node>`.
- A button caption is a nested `<text>`. Raw text under `<button>` can render as an empty control.
- Test any HUI feature outside this document in a real surface before you rely on it.

A press becomes a `RuntimeUiAction`. For a dynamic action, use `on_press="runtime_ui_authored_action"
tag:action="{action}"`; other `tag:*` values form a typed `HookValue` map. An action that no built-in claims becomes the
`runtime.ui.action` event for a workspace surface, and an error for an application or system surface. An action ends with
the outcome of the command it issued, so a policy must return the result of `cmd`. The user sees a refusal or failure as a
notification.

#### Controls that run a command

A control whose press means exactly one typed command names it, and no Rhai forwards it:

```html
<button on_press="runtime_ui_authored_action" tag:command="RemoveCameraFeed" tag:arg_feed="{feed}"/>
<menu tag:ui_source="resolutions" tag:ui_command="SetCameraFeedResolution" tag:arg_feed="{feed}"
      tag:arg_match_window="$choice.match_window" tag:arg_width="$choice.width" tag:arg_height="$choice.height"/>
```

- A pressed element uses `tag:command`; a control that reports a value uses `tag:ui_command`. Name an action or a command,
  not both.
- `tag:arg_<field>` gives one field: a literal, or `$key`, `$value`, `$fields.<field>` or `$choice.<field>`. It is read as
  the field's declared type: integers, ids, floats, booleans and text, each also optional. Empty text omits an optional
  field. Another type needs an action.
- An unknown command or field raises `control-invalid`. `scripts/check_ui_actions.sh` finds unknown commands without the app.
- Engine code opens a `<menu>` at the pointer with `lunco_ui::OpenContextMenu`.

Keep an action where the press needs a decision.

#### Scrolling

`tag:ui_scroll_area="vertical"`, `"horizontal"` or `"both"` makes a `<node>` scroll. Nodes out of view are laid out but not
drawn. Layout and stacking run only on frames that change an input listed in `crates/lunco-ui/src/layout_gate.rs`; a system
added to `UiSystems::Layout` or `UiSystems::Stack` adds its inputs there.

### Showing an element only sometimes

`tag:ui_show` names a published value: `state=ready|failed`, `state!=idle`, `busy` or `!busy`. It reads the surface
namespace or the fields of the row, without a `<property>`. While the value is unpublished the element is hidden. A shown
element gets `display: flex`, so its stylesheet must not set `display`. Publish what is true, not how it is drawn. A
condition that cannot be read is `control-invalid` and the lint error `ui-condition-invalid`.

`tag:ui_anchor="key"` makes a landmark for a lesson's `coach` or `spotlight`; `InspectWorkbench` lists `landmarks`.
`tag:ui_tab_strip="true"` marks an engine strip above a tab's page.

### Keyed HUI collections

```json
{ "source": "settings", "container": "rows", "key": "key",
  "template": "ui/text_row.html", "template_field": "kind",
  "row_templates": { "group": "ui/group_row.html" } }
```

One retained row exists per stable key. Changed properties update in place and the order follows the published array.

- Engine lists publish through `EngineExposures`. A Twin publishes string maps with `SetRuntimeUiDataSource`, checked
  against the manifest, so a startup script may publish before the surface mounts. Missing or duplicate keys and oversized
  payloads are refused. Rows end with the owner Twin, or with the scene when no Twin is open.
- A `data_sources` entry gives the same rows to controls without a list.
- `row_height` (logical pixels) builds only rows near the view and the focused one. `RevealRuntimeUiRow` scrolls to a key.
- `css` lists row fields that become `--ui-<field>` variables; undeclared row text never enters CSS.
- `scrollbar` names a track node; the thumb uses the theme.
- When a row is added at the end, it scrolls into view. The first snapshot and other changes do not move the form.
- `RuntimeUiFolds` remembers open rows; a heading sends `ToggleRuntimeUiRow { list, row }`, and the publisher asks
  `is_open(list, row, first)`.
- `tag:ui_drag_action` emits its action when a primary drag starts on the element. Put a press button beside it, not around it.

### Native searchable dropdowns

`dropdowns` declares a searchable popup over a published array: `id`, `trigger_action`, the record fields for key, label and
action, and exactly one source per dimension (`width_source` or `width_px`, `max_height_source` or `max_height_px`).
`parameters` copies string fields of the chosen record into the action. The popup anchors to the pressed trigger and blocks
scene clicks under it. A missing dimension is an authored error.

### Select fields

`<select>` is a form field over a data source: `tag:ui_form`, `tag:ui_field`, `tag:ui_source`, `tag:ui_placeholder`. Rows
carry `key` and `label`; `disabled` = `true` cannot be chosen. A form exists once it is published; before that a choice is
not stored and `form-missing` names it. A choice stores the key and, with `tag:ui_action`, emits it with `key`, `choice` and
the form's fields. Controls in a row list share one source: each names its options with `tag:ui_list="{key}"`, matched
against the rows' `list`. Classes: `select`, `select-label`, `select-chevron`, `select-popup`, `select-option`,
`select-option-label`, `selected`, `focused`, `disabled`.

`<choice>` takes the same tags and draws every option inline, as a segmented control or an on/off toggle. Classes: `choice`,
`choice-option`, `choice-option-label`, `selected`, and `choice-empty` for `tag:ui_empty`. Gate: `runtime_ui_probe`.

### Text fields and application forms

An `<input>` with `tag:ui_action` emits its text as `value` on Enter or when it loses the keyboard, if it changed. Escape
restores it. Without an action the form follows each keystroke.

A Twin publishes forms with `SetRuntimeUiFormValues`. An engine panel's form belongs to the application: use
`RuntimeUiForms::publish_application`, `application_value` and `retain_application_fields`. For values that change on their
own call `follow_application` at the publication cadence: a field being edited keeps the user's value until the command had
time to act, then shows the real one. A Twin cannot write an application form.

### Property panels

The Inspector, Component Properties, Model State, Experiments, Authoring Review and Camera & Control share
`ui/property_panel.html`. Their Rust owners describe rows to `lunco_ui::property_panel::publish_property_panel` with
`Rows::number`, `vector`, `flag`, `choice`, `pick`, `color`, `text`, `checked_text`, `search`, `action`, `task`, `item` and
`hint`. A new property is one more call with its edit. `EditPropertyRow` answers by panel and row key, and refuses an unknown
row or a value outside its limits. A closed section publishes no rows.

The Settings panel (`settings`) has one page per area. Add rows with
`lunco_ui::settings_panel::register_settings_page(app, id, title, describe)` and link another panel with
`register_settings_link`. `OpenSettings { page }` opens one.

A dock panel with an HTML body cannot be dragged out into its own window.

### Emphasis, code and links in a text

`<text tag:ui_rich_text="{text}"></text>` accepts only `<b>`, `<i>`, `<code>` and `<a href="…">` (classes `rich-strong`,
`rich-emphasis`, `rich-code`, `rich-link`). A link goes to its scheme's owner through `UriRegistry`, or to the browser. Pass
other text through `lunco_ui::escape_rich_text`.

### Images that the owner loads

`<image tag:ui_image="{address}" />` shows an image requested with `RuntimeUiImages::request`, decoded off the main thread
within a byte budget. Call `retain` with the addresses still shown.

### Boxes that keep a shape

`tag:ui_fit="16/9"` makes a node the largest box of that ratio inside its parent; `"fill"` fills it. Publish the shape, never
a pixel size. Give the node `flex-shrink: 0` and let the parent centre it.

### Recording a key

```html
<shortcut tag:ui_form="keys" tag:ui_field="chord" tag:ui_label="Record shortcut" tag:ui_action="keys.recorded" />
```

The next key with its modifiers is stored as text such as `Ctrl+Shift+P`. `tag:ui_keys="single"` records one physical key.
Escape or losing the keyboard cancels. While it records, no other consumer gets the key. Classes: `shortcut`, `recording`,
`shortcut-label`.

### Checkboxes, sliders, menus and tooltips

```html
<checkbox tag:ui_form="view" tag:ui_field="grid" tag:ui_label="Show grid" tag:ui_action="view.grid" />
<slider tag:ui_form="rover" tag:ui_field="speed" tag:aria_label="Speed"
        tag:ui_min="0" tag:ui_max="2" tag:ui_step="0.1" tag:ui_action="rover.speed" />
<menu tag:ui_label="Add part" tag:ui_source="parts" tag:ui_action="part.add" />
<button tag:ui_tooltip="Starts the pump" on_press="pump_start"><text>Start</text></button>
```

| Element | Keys while focused | Stores | Action parameter | Classes |
|---|---|---|---|---|
| `<checkbox>` | Enter, Space | `true` or `false` | `value`, a boolean | `checkbox`, `checked`, `checkbox-box`, `checkbox-mark`, `checkbox-label` |
| `<slider>` | Left, Right, Home, End | the number as text | `value`, a float | `slider`, `slider-track`, `slider-fill`, `slider-thumb` |
| `<menu>` | Enter, Space or an arrow opens; arrows, Home, End move; Escape closes | nothing | `key`, and `choice` as text | `menu`, `menu-label`, `menu-popup`, `menu-item`, `menu-item-label`, `menu-shortcut`, `menu-opens`, `menu-mark`, `menu-mark-on`, `menu-note`, `menu-separator`, `focused`, `disabled` |
| `tag:ui_tooltip` | shown while focused | nothing | none | `tooltip` |

- **Form values are text; actions are typed.** Read `value` for the boolean or number.
- **Slider**: 0 to 100 in steps of 1 by default, at most 1,000,000 steps, horizontal. The form follows a drag; the action is
  emitted once, at its end. Show the number with a `<text>` that has `tag:ui_form` and `tag:ui_value`.
- **Menu rows** carry `key` and `label`, and optionally `disabled`, `shortcut`, `hint`, `mark` (`check`, `checked`, `radio`,
  `chosen`), `stays` (`true` keeps the menu open), `kind` (`note`, `separator`), `anchor`, and `opens`, which leads to the
  rows whose `list` is that name.
- Menus with the same `tag:ui_menu_group` form a bar. With `tag:ui_rows="on_open"` a press raises `lunco_ui::MenuOpening`; the
  application publishes the rows and answers with `ShowMenu`.
- Style both states of a class such as `checked`: a property that no rule sets any more keeps its last value.
- An unusable range or stored value disables the control and raises `control-invalid` until it is repaired.
- A control used with the pointer gives the keyboard back to the scene; one reached with Tab keeps it.

Gate: `scenes/tests/runtime_ui_controls/runner.usda`.

### Numbers, vectors and colours

```html
<number tag:ui_form="well" tag:ui_field="depth" tag:ui_label="Depth" tag:ui_unit="m"
        tag:ui_min="0" tag:ui_max="40" tag:ui_step="0.5" tag:ui_action="well.depth" />
<vector tag:ui_form="part" tag:ui_field="position" tag:aria_label="Position"
        tag:ui_unit="m" tag:ui_step="0.1" tag:ui_action="part.move" />
<color tag:ui_form="part" tag:ui_field="paint" tag:ui_label="Paint" tag:ui_action="part.paint" />
```

| Element | Stores | `value` | Classes |
|---|---|---|---|
| `<number>` | the number | a float | `number`, `invalid`, `number-label`, `number-input`, `number-unit`, `number-error` |
| `<vector>` | two to four numbers separated by spaces | an array of floats | `vector`, `axis` and the above |
| `<color>` | linear red, green and blue | an array of three floats | `color`, `color-swatch`, `color-label`, `color-popup`, `color-area`, `color-hue`, `color-cursor`, `color-code` |

- Typing is taken on Enter or when the field loses the keyboard. The unit may be typed; another unit is refused.
- Up and Down change by `ui_step`. Dragging a label, axis or unit changes one step per four pixels. One gesture is one action,
  so one document command gives one undo step.
- Numbers are `f64`, and a step keeps its decimals. An empty limit is no limit.
- Refused text changes nothing, shows why below the field and sets `invalid`.
- `ui_whole="true"` takes whole numbers up to 2^53 − 1. Edit larger ones, such as entity ids, as text.
- `ui_axes` names the parts, `X Y Z` by default. `ui_axes="R G B"` on a colour's field edits exact components.
- Colours are linear, as in USD; the picker has no transparency.
- Tests address parts as `<id>.value`, `<id>.x`, `<id>.shade`, `<id>.hue` and `<id>.code`.

Gate: `scenes/tests/runtime_ui_numbers/runner.usda`.

### Charts

`<chart tag:ui_chart="id">` draws recent signal history. Declare it under `charts`:

```json
{ "id": "height", "window_s": 20,
  "series": [ { "prim": "/Scene/Probe", "signal": "position.y", "label": "Height", "color": "accent" } ],
  "reference": { "value": 40, "label": "Release check" },
  "markers": [ "probe.mark" ], "y_min": 0 }
```

| Option | Meaning |
|---|---|
| `series` | up to 16, each a prim and a recorded signal path (`ListTelemetryChannels`); all share the chart's unit |
| `window_s` | simulation seconds up to the newest sample; omitted shows everything recorded |
| `color` | `accent`, `ok`, `caution`, `danger`, `text`, `muted` |
| `reference`, `markers` | a dashed line; telemetry events drawn as vertical lines |
| `y_min`, `y_max`, `y_include`, `log_y` | axis limits, values always covered, logarithmic axis. Omitted limits follow the data through `lunco_viz_core::SteadyRange` |
| `unit` (`symbol`, `scale`, `offset`), `line_width`, `dashed`, `show_latest` | drawing |
| `interactive` | wheel and Up/Down zoom, drag and Left/Right pan, double click resets, Home shows the newest |
| `accepts_signals` | elements with `tag:ui_signal_prim`, `tag:ui_signal` and `tag:ui_signal_label` can be dropped on it; `SetRuntimeUiChartSignals` replaces the added series |
| `time_axis` | charts with the same name and `window_s` share span and cursor |

`interactive` and `accepts_signals` need an interactive surface. Zoom, cursor and added series last until the scene closes.
Signal history is decimated off-thread to 256 points per series that keep each bucket's minimum and maximum. A missing prim or
signal raises `binding-source-missing`, and another unit `value-dropped`. `InspectRuntimeUiCharts` reports what is shown.

A plot the user makes is published by its owner with `RuntimeUiCharts::publish` and drawn by the same `<chart>`.

Classes: `chart-legend`, `chart-series`, `chart-reference`, `chart-plot`, `chart-axis` (`chart-axis-max`, `-min`, `-span`,
`-latest`), `undrawn`, `added`, `drop-target`, `drop-refused`, `chart-cursor`, `chart-readout`, `chart-signal-drag`. Lay it out as a
column with a size. Gates: `runtime_ui_chart`, `runtime_ui_chart_explore`.

### Surfaces with several copies

An application surface with `"instances": true` is shown once for each copy its owner names with `RuntimeUiInstances::set`.
Copy `name` of `plots` is the surface, namespace and panel `plots-name`. It declares no pages, charts or dock tab. A crate
with curves of its own publishes a `PlotOverlay` instead of a second chart (`crates/lunco-viz/src/plot_sheets.rs`).

### Tables

`<table tag:ui_table="id">` shows the rows of a data source. Declare it under `tables`:

```json
{ "id": "plots", "source": "plots", "empty": "No plots surveyed yet", "row_action": "plot.open",
  "columns": [
    { "field": "name", "header": "Plot", "width": "8rem" },
    { "field": "harvest", "header": "Yield t/ha", "width": "7rem", "align": "end" } ] }
```

- 1 to 12 columns; widths in `px`, `rem` or `%`, others share the rest. The last may be `fit`, which never cuts its text.
- **Limits**: 32 fields per row and 2048 characters per value. A source that only tables show holds 10,000 rows and 4 MiB; any
  other holds 128 rows and 256 KiB. A publication over a limit is refused, the shown rows stay and `data-rejected` names it.
- One script value holds 64 KiB of text. Publish a long list in parts with `merge: true`, which also updates or appends single
  rows. Publishing thousands of rows again costs one long frame.
- Only rows near the view are nodes, so every row has one line height. Focus and selection belong to the key.
- Up, Down, Page Up, Page Down, Home and End move; Enter, Space or a press emits `row_action` with `key` and `table`.
- `tag:ui_table_keys="<table id>"` lets a text input drive the table.
- `row_class` adds `table-row-<value>`. `follow_end` keeps a log at its end until the user scrolls up.
- `live` names a second source with only changed fields. Publish values for the rows in `RuntimeUiTableViews::keys` or
  `mounted_rows` of `InspectRuntimeUiTables`.

Classes: `table-header`, `table-heading`, `table-body`, `table-row`, `table-row-odd`, `table-row-selected`, `table-cell`,
`table-empty`. Give `table-row` and `table-cell` a value for everything `table-row-selected` changes. Gate: `runtime_ui_table`.

### Trees

A table with `"tree": { "selected": "chosen", "menus": "menus" }` is a tree. Rows come in display order, and a closed branch
leaves out its content. Row fields: `key`, `depth`, `open` (absent on a leaf), `menu` (the `list` of its menu items), `rename`
(starting text), `drag` (`true`) and `hint`.

`selected` and `menus` are data sources of the tree's owner; a press selects nothing by itself. `row_action` is required and
gets `tree`, `table`, `row` and `act`:

| `act` | Sent by |
|---|---|
| `press`, `add` | a click or Space; the same with Shift or Ctrl |
| `open` | a double click, Enter |
| `toggle` | the branch sign, Left and Right |
| `menu` | a menu item, with its `key` (right click, long press or menu key) |
| `rename` | Enter in the name that F2 or `RenameRuntimeUiRow { tree, row }` edits, with `value` |
| `drag` | the pointer moving with the button down |

An application panel that is one tree uses `lunco_ui::add_tree_panel(app, panel, menus, handler)`. Its owner hands rows to
`TreePanels::show` and the selection to `TreePanels::select`, both before `TreePanelSet`; `set_notes`, `set_text` and
`set_menus` update parts. `ActOnTreeRow { tree, row, act, value }` does the same from a script. Extra classes: `table-sign`,
`table-rename`. Gates: `runtime_ui_tree`, `editor/tree_panels`.

### Diagrams

`<diagram tag:ui_diagram="id">` shows nodes and wires. Declare it under `diagrams`:

```json
{ "id": "cooling", "nodes": "parts", "wires": "pipes",
  "edit_action": "cooling.edit", "select_action": "cooling.select",
  "menu": { "action": "cooling.menu", "node": "part_commands", "canvas": "canvas_commands" },
  "kinds": {
    "pump": {
      "template": "ui/part.html", "width": 150, "height": 90,
      "ports": [ { "id": "in", "x": 0, "y": 45 }, { "id": "out", "x": 150, "y": 45 } ],
      "icon": [ { "outline": { "ellipse": [98, 27, 36, 36] }, "stroke": "text", "stroke_width": 2 } ] } } }
```

A node row has `kind`, `x`, `y` (top left) and the fields its kind shows. A wire row has `from` and `to`, each
`<node key>.<port id>`. One unit is one logical pixel at zoom 1. At most 128 nodes and 128 wires.

| Where | Fields |
|---|---|
| Kind | `width`, `height`, `ports`, `template`, `icon` (`line`, `polygon`, `box`, `ellipse`), `picture`, `css`, `behind` (a frame under the rest), `inert`, `resizable`, `far` (the row field with the colour of the box drawn while the node is far or too small) |
| Node row | own `width`, `height`, `carried_by` (a frame that moves it), `menu`, `picture` |
| `ports` source | `node`, `port`, `x`, `y`, `label`, `color`, `shape` (`dot`, `diamond`, `none`), `gives`, `takes` |
| Wire row | `color`, `arrow`, `route` (`direct`), `label`, `points`, `width`, `smooth`. With node keys as ends it is a dashed link |
| `labels` source | keyed by wire: `text`, `active`, `flow` (`forward`, `back`), for values that change while wires do not |
| Diagram | `trace`, `feedback_over_nodes`, `wire_stub`, `zoom_max`, `bends`, `open_action` |

Colours are the chart colours plus `input`, `output`, `signal`, `physical` and `mechanical`.

An edit emits `edit_action` with `diagram` and `edit`: `move` (`nodes`), `resize` (`node`, `x`, `y`, `width`, `height`),
`connect` (`from`, `to`, `points`), `bend` (`wire`, `points`) or `delete` (`nodes`, `wires`). Answer by publishing the source
again: changed to confirm, unchanged to refuse. Without `edit_action` the diagram is read-only. `tag:ui_editing` limits it to
`layout` or `none`, and `tag:ui_snap` sets a grid.

- Node HTML is mounted for layout, then drawn in a batch. A node with a `<chart>`, image, control, gradient, shadow or extra
  tag stays mounted and costs time each frame.
- Size the element with `overflow: clip`, and style `diagram-node` and `diagram-node-<kind>`. Text is drawn above every node.
- Publish new nodes before their wires, and remove wires before nodes. An invalid row raises `value-dropped`; the rest is drawn.
- `InspectRuntimeUiDiagrams` reports places, zoom and selection. Application panels use `RuntimeUiDiagrams` and
  `RuntimeUiPictures`. Gate: `runtime_ui_diagram`.

### Code editors

`<code id="…" tag:ui_code="name" tag:aria_label="…" />` shows text that the panel's Rust owner opens:

```rust
texts.open("notes", RuntimeUiCodeText::new(source, CodeOptions::default()));
```

`RuntimeUiCodeTexts` keeps caret, undo and scroll while the panel is hidden. The owner compares `revision()`, replaces text with
`set_text` and sets messages with `set_marks`. Only lines in view have elements.

The usual keys work, with Ctrl+F, F3 and Ctrl +/−/0. With `tag:ui_action`, Ctrl+Enter reports `text`.
`EditRuntimeUiCode { surface, id, command }` and `SelectRuntimeUiCode` do the same from a button or script;
`InspectRuntimeUiCode` and `TypeRuntimeUiNode` serve tests.

An egui instance panel that shows one page per tab calls `tab_page::leave_room`, and the publisher asks `tab_page::shown`. A
floating dock window cannot show such a page and says to dock the tab.

### Twin-authored tabbed workspaces

A surface with `workspace` holds several pages in one window. The surface owns geometry; each page has its own template,
stylesheet, namespace, bindings, collections, data sources and dropdowns.

```json
"workspace": {
  "host": "workspace-page",
  "default_page": "recipes",
  "selection_setting": "ui.factory_page",
  "pages": [
    { "id": "recipes", "label": "Recipes", "template": "ui/recipes.html",
      "stylesheet": "ui/recipes.css", "namespace": "factory-recipes" },
    { "id": "materials", "label": "Materials", "template": "ui/materials.html",
      "stylesheet": "ui/materials.css", "namespace": "factory-materials" }
  ]
}
```

`host` is a node id in the shell template. Rhai writes the page id to the Twin setting; an absent or unknown one shows
`default_page`. Do not mix `selection_setting` with per-page boolean `setting` fields. `tag:ui_tab_id` gives the selected tab
the class `is-active`. A page switch recreates controls and reapplies form values. The selected page's exposure must be visible.
A surface with a workspace declares no charts, tables or diagrams.

### 3. Style the contents

Use `#id`, type, class, descendant and child selectors, `:hover`, `:active`, `@import`, custom properties, transitions and
keyframes over flex or grid layout, box lengths, borders, colours, opacity, z-order, transforms and text.

- Classes come from `tag:class="a b"`. A plain `class` attribute makes HUI reject the template.
- `apply_runtime_theme` writes the `lunco-theme` colours, spacing (`--space-item`, `--space-panel`, `--button-padding-x/y`,
  `--titlebar-height`), radii (`--radius-window`, `--radius-button`, `--radius-panel`) and text sizes (`--font-display` …
  `--font-code`) into each root. `rem` is the theme's body text size.
- For a value that changes, set `"css": true` on its binding and read `var(--ui-<name>)`; underscores become hyphens. A mapped
  value may be a CSS value such as `var(--accent-color)`.
- A variable that nothing defines raises `style-variable-unknown`.
- Flair owns the style. Do not write `Node`, `BackgroundColor`, `TextColor` or HUI style components from Rust under a surface.

### 4. Publish capabilities

```rust
let mut ui = exposures.writer("mission-status");
ui.visible(has_mission);
ui.property("title", mission_title);
ui.property("state_color", "var(--ok-color)");
```

Schedule the producer with a gate from `lunco-exposure-core`:

```rust
// Live values: at most once per exposure period (EXPOSURE_UPDATE_HZ, 20 Hz).
app.add_systems(Update, publish_live.run_if(lunco_exposure_core::publication_due()));

// Values that all come from resources: only when one changed or nothing is published.
app.add_systems(Update, publish_workspace.run_if(lunco_exposure_core::republish_when!(
    WORKSPACE; WorkspaceResource, ModelicaDocuments, WorkbenchSnapshot
)));
```

Name every resource the publisher reads, including `WorkbenchSnapshot` when visibility matters. A producer with queries, or one
that uses `follow_application`, keeps its own fingerprint under `publication_due()`. Use an observer for discrete facts.

- Namespaces have scene lifetime unless declared with `retain_across_scenes`.
- `EngineExposures.revision` advances only when a surface changes. It is not a frame counter.
- Subject policies run on captured facts through the shared async admission, with one job and the latest pending input per surface.
  A new surface starts `pending`; an invalid policy result is `failed` and stays so until its source changes.
- Do not reread composed USD at the publication cadence. Authored metadata is cached behind the active root and
  `UsdStageRevision`.

Read a running session with `ReadExposures`:

```sh
curl -s -X POST http://127.0.0.1:4101/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"ReadExposures","params":{"surface":"mission-status"}}'
```

It returns `revision` and per surface `state` (`pending`, `ready`, `failed`), `error`, `visible` and typed properties. Wait for
`ready`; inspect `failed` instead of waiting again.

## Placement and workbench coexistence

| Mode | Use |
|---|---|
| `viewport` | full-window overlay |
| `window` | fixed rectangle at a corner or centre with `offset`, `width` and `height`; in a smaller target it gets smaller and keeps its distance to that edge |
| `panel` | a dock tab of its own; see [HTML dock panels](#html-dock-panels) |
| `dock_panel` | aligned to a panel that another owner registers, with an optional `inset` |

- `"fit_content": true` makes a window as tall as its content, up to `height`. It cannot be `resizable`.
- `"region": "scene_viewport"` keeps a window inside the main viewport.
- `"overlay": true` draws above dock panels through `WorkbenchOverlayCamera`.
- The manifest owns the outer rectangle and clips overflow; CSS owns the inside. Do not add a per-frame placement system.
- Rust reads `RuntimeUiSurfaceRects::get(id)` for the rectangle of a visible surface.
- A viewport root leaves the scene open to clicks. Only pressable controls and explicitly pickable nodes reserve their area.

### HTML dock panels

New workbench panels are HTML. Write an egui `Panel` only when it needs something this runtime lacks, such as a live 3D image,
and state the reason in its module documentation.

```json
{
  "id": "field-notes", "title": "Field notes", "namespace": "field-notes",
  "template": "ui/notes.html", "stylesheet": "ui/notes.css", "interactive": true,
  "placement": { "mode": "panel", "slot": "right", "group": "analysis" }
}
```

| Field | Meaning |
|---|---|
| `slot` | `left`, `center`, `right`, `right_bottom`, `bottom` or `hidden` |
| `group` | View-menu group: `builder`, `analysis`, `editor`, `lunica`, `other` (default) or `hidden` |
| `perspective` | a perspective that shows the panel without a policy placing it |
| `closable` | `true` by default |
| `inset` | margin inside the tab, in logical points |

The surface `id` is the panel id. Policies, layouts, the View menu and `FocusPanel` treat it as any other tab. The dock decides
when it shows, so `overlay`, `setting`, `gate`, `interface`, `visible_in_perspective`, `dismiss_action`, `built_in_hud`, dragging and
resizing are refused, and so is the id of a compiled panel. Paint the root with `background-color: var(--dock-background)` and
set its padding, or the scene shows through. Until the HTML is ready the tab shows “Waiting for data” or the failure reason.
Gates: `workbench_html_panel`, `workbench_html_panel_invalid`.

#### Moving an egui panel to HTML

`assets/ui/{joint_state,command_deck,console,diagnostics,journal}.html` are references.

1. **Publish the data** from the domain crate with the old panel id as namespace, `retain_across_scenes`, at most 20 Hz and only
   while `WorkbenchSnapshot::is_panel_visible`. Format numbers there; leave titles and colours to the HTML.
2. **Turn buttons into typed commands** that return an error they can report.
3. **Register the surface** in a part under `assets/ui/surfaces/` with the old id, `"owner": "application"`, `requires`, and the
   old slot, group and perspective. Saved layouts and tutorial anchors (`panel.<id>`) then keep working.
4. **Write the HTML and CSS.** Import `engine_panel.css` for the shared classes.
5. **Route remaining actions** in `on_action` of `assets/scripting/tools/runtime_ui.rhai`, and return the result of `cmd`.
6. **Delete the egui panel**, its registration and its view resource in the same change.
7. **Check it** docked, in each perspective and application that shows it, and while editing its files. Compare
   `InterfaceTimings` with `scenes/tests/interface_cost/runner.usda`.

The window World has no simulation components. A panel reads the mirrored role, snapshot or port replica.

### Units and interface scale

Every authored length is a **logical point**. Physical pixels per point = window scale factor × interface scale.

`workbench_appearance.interface_scale` in `settings.json` (1.0; range 0.5–3.0) is the user's one accessibility preference. Change
it in **Settings ▸ Appearance**, with Ctrl + and Ctrl −, or with `SetInterfaceScale { scale }`. It scales egui and the HTML
interface together. A surface must not fit itself to a window with a scale factor, a zoom or a design size: use relative units
and `@media` breakpoints ([runtime UI skill](../../skills/runtime-ui/SKILL.md#stylesheet-capabilities-bevy_flair-09)). Do not
enlarge text with a transform.

`InspectRuntimeHuds` gives `rect` in points, `scale`, and `physical_rect`, which is the `CaptureScreenshot` `region` of the
surface. Offscreen recording keeps the system scale.

## Reloading without relaunching

| Edit | Result |
|---|---|
| HTML, CSS, fonts, manifest or part | reloads in the running desktop session |
| Rhai policy | reloads without an HTML rebuild |
| Rust producer or observer | needs a new binary |

If reloading a nested component breaks its parent, reload the parent template too. Avoid recursive imports. The headless server
does not link the runtime UI, and the web build has no file watcher.

## Performance rules

1. Publish only values a surface reads, and keep identical values identical. The revision gate is the invalidation boundary; do
   not hash JSON or rebuild HTML per frame.
2. Do not publish a new string every render frame. Let the 20 Hz cadence coalesce telemetry.
3. Prefer CSS variables and text changes to rebuilding the hierarchy. Measure large animations.
4. Hide what is not needed: a hidden surface has no nodes.
5. Find a slow surface with `ResetInterfaceTimings`, then `InterfaceTimings`. `surface <id>` rows give the cost and `count` of new
   values; a count that grows while nothing changes is a publisher without a gate. `surface <id> (<cause>)` rows are projections
   that something else asked for.

## CSS and font limitations

- One stylesheet per subtree; use `@import` to share. No global stylesheet. `!important` is ignored.
- `var(--name, 8px)` is a parse error: there are no fallback values.
- `calc()`, `min()`, `max()` and `clamp()` may mix length units in box lengths, but not in `font-size`. A calculated length does
  not interpolate in a transition. A unit that is not a length fails the stylesheet with `stylesheet-invalid`.
- `em` sizes boxes, but `font-size` takes `px`, `rem` and viewport units only.
- No `text-decoration`.
- Import `runtime_fonts.css`. Characters it lacks come from DejaVu Sans; one that neither has shows as a box.

## Surface diagnostics

`RuntimeUiDiagnostics` holds one entry per surface, kind and subject, with the file and reason: `template-invalid`,
`stylesheet-invalid`, `policy-failed`, `surface-unbound`, `binding-source-missing`, `data-rejected`, `form-missing`, `control-invalid`,
`style-variable-unknown` and `value-dropped`. An entry is raised once in Recent Events and withdrawn when repaired. None of them
holds the simulation. Gate: `scenes/tests/runtime_ui_diagnostics/runner.usda`.

`ValidateTwin` and `RunLint { scope: "twin" }` check a Twin's manifests before a run; see [lint-substrate](lint-substrate.md).

## Debugging checklist

- Start with `GetDiagnostics { scope: "runtime" }` or `ReadRecentEvents { source: "runtime-ui" }`.
- **Surface absent**: check the namespace, `visible`, perspective, gate and rectangle.
- **Blank value**: check that the `<property>` is declared and non-empty, and that the name matches. `map` keys are exact strings.
- **Button does nothing**: compare the callback in HTML and manifest, then find what handles the action.
- **Style reverts**: remove Rust writes below the surface.
- **Engine side**: compare `ReadExposures` before you look at rendering.

## Script-driven HUD cards

`lunco-workbench-guided-ui::hud` owns hint, objective and action cards, apart from coach tours and spotlights.

- `hint(hud, text)`, `objectives_hud(hud, records)` and `guided_hud_actions(hud, tool, hook, actions)` address a named card that
  several producers share. Without `hud` the card belongs to the calling script.
- `hud_perspectives(ids)` chooses where cards show; `[]` means everywhere. The LunCoSim default is `sandbox_view`.
- `guided_hud_signals(hud, list)` shows up to six recorded signals:

```rhai
guided_hud_signals("descent", [
    #{ kind: "chart", prim: "/World/Lander", signal: "position.y", label: "Height",
       window_s: 30.0, threshold: 5.0, threshold_label: "Landing" },
    #{ kind: "gauge", prim: "/World/Lander", signal: "position.y", label: "Height left",
       min: 0.0, max: 80.0 },
]);
```

  The list replaces the previous one and one invalid entry refuses all. A gauge needs `min` and `max`. A signal that nothing
  records shows the reason and raises `guided-hud-signal-missing`.
- `InspectGuidedHud` reports cards, signals and visibility. `ActOnGuidedHudCard { card, act, action }` presses a button.
  `SetGuidedHudLayout` sets title, width and text scale. `ClearGuidedOverlay` clears the caller's card and coach presentation.
- A stopped script loses its card at once. A scene transition clears all cards and `TwinClosed` those of its Twin. Stop hooks
  cannot create a card.

Gates: `assets/scripting/tests/test_guided_hud.rhai`, `scenes/tests/guided_hud_signals/runner.usda`,
`assets/scenarios/tests/guided_hud_layout.rhai`.

### Callback leases

Every card action, popup item and installed menu entry carries a `ToolHookBinding` lease. Replacing or clearing the owner ends
it, so a click held over a replacement does nothing. `RuntimeUiActionScope` captures Twin and scene at input time.
`InteractionLifetime::Owner` pins an application or Twin menu, which works during scene preparation; `Scene` pins one live scene.
Naming a target Twin does not turn an application tool into Twin code.
`scripts/api/test_guided_ui_callbacks.py --port PORT` drives real window input for this.

### Mission card layout and camera windows

- `<node tag:camera_feed="1">` shows the live image of camera view 1 inside a surface and hides the floating camera window. The
  existing GPU image is bound, without a second render.
- `<node tag:camera_feed="1" tag:camera_marker="/World/Site">` places a marker over a prim in that image. It tests the frustum,
  not terrain occlusion. A missing or out-of-frame target stays pending.
- `RuntimeUiImagePending` keeps the surface unready until its image renders, and the recorder waits for it.
  `GetOfflineRecordingStatus` reports `visual_preparation_ready` and `visual_pending_reasons`.
- `SetCameraFeed.minimum_scene_items` is 0 by default; ask for a positive minimum when the picture must have content.
- Camera names in menus come from `lunco-usd-bevy-camera::camera_switch::camera_display_labels`; the USD path stays the identity.
- Surface coordinates come from `SurfacePoseQuery`: body-fixed latitude (north positive), longitude (east positive) and height
  above the mean sphere. Do not label them `MOON_ME` or `MOON_PA`: those need an explicit frame transform. Without a site anchor
  the mode is world metres.

See [camera observations](render-decoupling.md#live-camera-observations).

## Keyboard and assistive control access

- Tab reaches every pressable control and input; Enter and Space press it. Every route — pointer, keyboard, View → HUD controls
  and assistive click — uses the same `ActivateControl` admission.
- A label comes from descendant text or `tag:aria_label`; `tag:aria_description` adds context. The runtime never invents one from
  a callback name. `tag:ui_tab_index` sets the order.
- Tests use `InspectRuntimeUiNodes` (roles, labels, rectangles, layout `issues`), `PressRuntimeUiNode` and `TypeRuntimeUiNode`.
- egui's AccessKit tree and Bevy's are not merged. The native adapter accepts actions only while Bevy owns the tree. This is an
  interaction contract, not a claim of screen-reader conformance.
- `scripts/api/test_runtime_accessibility.py --port PORT` checks the real AT-SPI application on Linux.

## Text rendering

HUI text is drawn by the LunCoSim forks of `bevy_text` and `bevy_ui_render`. Carry these changes over when upgrading Bevy:

- glyphs are rasterized at four horizontal subpixel positions and their quads sit on whole pixels;
- unrotated, unscaled text origins are rounded to the pixel grid;
- coverage is corrected for linear-space blending, which otherwise makes dark text thin and grey.
