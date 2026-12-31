---
name: runtime-ui
description: >
  Author or review an HTML/CSS surface that the running simulator reloads
  without a Rust build: a Twin or application HUD, dock panel, telemetry card,
  mission screen, form, table, chart, tabbed workspace or modal. Use for "add a
  HUD", "show this value on screen", "make a Twin UI", "the button does
  nothing", "the text is blurry", `runtime_surfaces.json`, `EngineExposures`,
  bindings, HUI or Flair, and for what the native HTML supports. Not for menus,
  Settings, perspectives, dialogs or docking (lunco-ui), or for theme values
  (lunco-theme).
---

# Runtime-authored UI

HTML and CSS files are drawn by Bevy through `lunco-ui`, HUI and Flair. There is no
browser, DOM or JavaScript. The windowed `luncosim` loads the application manifest;
do not assume that `lunica` or a headless server has it.

## Read first

- [`runtime-authored-ui.md`](../../docs/architecture/runtime-authored-ui.md) owns
  every element, manifest field and limit. This skill says what to choose and what
  goes wrong.
- [`assets/ui/README.md`](../../assets/ui/README.md) describes the shipped surfaces.

## 1. Choose the owner of the state

Keep screen state out of Modelica and USD. A model whose inputs only feed a screen
ties the screen to the solver: an undeclared input stops the simulation.

| State | Owner | Use |
|---|---|---|
| Selected tab, open form, caption, shown number | Twin screen value | `SetRuntimeUiValues`, `InspectRuntimeUiValues`, `ClearRuntimeUiValues` |
| What the user typed or picked | Twin form | `SetRuntimeUiFormValues`; `<input>`, `<select>`, `<choice>`, `<checkbox>`, `<slider>`, `<number>`, `<vector>`, `<color>`, `<shortcut>` |
| Rows and option lists | Twin data source | `SetRuntimeUiDataSource`; `<table>`, `<select>`, `<menu>`, keyed collections |
| Nodes and wires the user arranges | Twin data sources | `<diagram>`; the Twin answers each edit by publishing again |
| Lasting preference, workspace page | Twin setting | `set_twin_setting`, `selection_setting` |
| A simulated quantity | Its port or exposure | a `port` binding |
| History of a recorded signal | The signal registry | manifest `charts` and `<chart>` |
| A plot the user makes while running | The owner crate | `RuntimeUiCharts::publish`, answered through `RuntimeUiChartFeeds` |
| One surface per item | A surface with `"instances": true` | `RuntimeUiInstances::set`; copy `name` of `plots` is `plots-name` |

- Screen values are typed: `#{ Text: "soil" }`, `#{ Number: 4.25 }`,
  `#{ Bool: true }`, `#{ Timestamp: #{ utc: "...", format: "%d %b %Y" } }`. One bad
  name, time or format rejects the whole write. The namespace must be declared in the
  active Twin's manifest.
- Values survive a scene change and end when the Twin closes. In a scene opened
  without a Twin they end with the scene.
- Do not copy signal samples into screen values, and do not make flat per-cell
  fields (`s0..s10`). Use a chart or a table.

## 2. Write the template and stylesheet

Application files go under `assets/ui/`; Twin files under the Twin's `ui/`.

```html
<template>
  <property name="title">Status</property>
  <property name="altitude">-</property>
  <node id="status-root">
    <text id="status-title">{title}</text>
    <text id="status-altitude">{altitude}</text>
  </node>
</template>
```

```css
@import "lunco://ui/runtime_fonts.css";
#status-root {
  display: flex; flex-direction: column;
  gap: var(--space-item); padding: var(--space-panel);
  border-radius: var(--radius-window);
  background-color: var(--panel-background);
}
```

- Every template, also a row template, has one root `<node>`. A `<button>` or
  `<text>` as root breaks styles on reload.
- Declare every bound name as a `<property>` with a default.
- Write classes as `tag:class="bar wide"`. A plain `class` attribute rejects the
  template.
- Import the bundled font. Do not rely on Bevy's default font or an installed one.
- Take colours, spacing, radii and text sizes from theme variables.
  [`assets/theme/system.css`](../../assets/theme/system.css) lists them. Use
  `--dock-background` for the root of a dock panel.
- Show an element only sometimes with `tag:ui_show="state=ready|failed"`, `busy` or
  `!busy`. Keep a shape with `tag:ui_fit="16/9"`. Let a lesson point at an element
  with `tag:ui_anchor="key"`.
- Do not write Bevy style components under a surface from Rust. Flair owns them.

### Let the window decide the layout

Never scale a finished interface. `scale`, a scaling `transform` or a zoom above
text makes it soft and may clip it; `ValidateAsset` reports `scale-over-text`. Size
text in `rem` and boxes in `%`, `rem`, `vw`, `vh` or `clamp()`, and let rows wrap. Use
breakpoints only where the arrangement changes: compact up to 1365 px, standard to
2559 px, large from 2560 px. The interface scale is the user's setting, not a design
tool. A script that places nodes in `px` reads the measured surface size.

```css
#readings { display: flex; flex-direction: column; width: 100%; row-gap: 0.4rem; }
#readings > .reading { width: 100%; }
@media (min-width: 900px) {
  #readings { flex-direction: row; flex-wrap: wrap; column-gap: 0.6rem; }
  #readings > .reading { width: 48%; }
}
```

### Stylesheet capabilities (bevy_flair 0.9)

These work. Test anything else in a real surface before you rely on it.

- **Lengths:** `px`, `%`, `vw`, `vh`, `vmin`, `vmax`, `rem`, `em`. `1rem` is the
  theme's body text size. `font-size` does not take `em` or `%`.
- **Math:** `calc()`, `min()`, `max()`, `clamp()` in box lengths, also with mixed
  units. `font-size` takes no mixed units. `round()`, `sqrt()`, `pow()`, `log()` and
  `exp()` need one unit. A calculated length jumps at the end of a transition.
- **Media queries:** `min-` and `max-width`, `min-` and `max-height`,
  `min-aspect-ratio`, `min-resolution`, `prefers-color-scheme`. They measure the
  window in logical px, not the surface.
- **Custom properties:** `var(--name)`. A fallback, `var(--name, 8px)`, is an error.
- **Selectors:** `#id`, `.class`, element type, descendant, child, `:nth-child()`,
  `:has()` and `:hover`. `:hover` works on a `<button>` with `on_press`, not on plain
  nodes. Specificity follows CSS: `.row:nth-child(2n)` does not override
  `#list > .row`.

One CSS error fails the whole stylesheet.

## 3. Register the surface

`assets/ui/runtime_surfaces.json` only names its `parts`, one file per feature under
`assets/ui/surfaces/`. Add the entry to the file of its feature. A Twin declares its
manifest in `twin.toml`:

```toml
[documents]
runtime_ui = "ui/runtime_surfaces.json"
```

An undeclared manifest is not read; `ValidateTwin` warns `twin-document-undeclared`.

```json
{
  "kind": "lunco.runtime-ui-manifest.v1",
  "surfaces": [{
    "id": "mission-status",
    "title": "Mission status",
    "template": "ui/status.html",
    "stylesheet": "ui/status.css",
    "namespace": "mission-status",
    "bindings": {
      "title": { "source": "title" },
      "altitude": { "port": { "prim": "/Lander", "name": "altitude", "decimals": 1 } }
    },
    "visible_in_perspective": "sandbox_view",
    "interactive": true,
    "placement": { "mode": "window", "anchor": "top_right",
                   "offset": [-16, 16], "width": 260, "height": 84 }
  }]
}
```

| Placement | Meaning |
|---|---|
| `viewport` | Fills the window. The only mode for `modal: true` with `dismiss_action` |
| `window` | Size, anchor, offset. May be `draggable` or `fit_content`; `"region": "scene_viewport"` keeps it inside the scene area |
| `panel` with `slot` | A dock tab that perspectives place by id. See [HTML dock panels](../../docs/architecture/runtime-authored-ui.md#html-dock-panels) |
| `dock_panel` | Over an existing dock panel, with an inset |

- `owner`: `workspace` (default) for scene and Twin controls; `application` for what
  must survive a Twin change; `system` only for what a Twin must never cover or
  restyle, such as a permission prompt. A Twin may replace shared `workspace`
  surfaces by id.
- `"overlay": true` draws above dock panels. It does not change the lifetime.
- `"mode": "replace"` beside `surfaces` in a Twin's manifest makes its surfaces the
  whole interface. `"keep"` lists built-in surfaces that stay, and `"place"` moves the
  notifications and other `essential` ones. See
  [interface packages](../../docs/architecture/runtime-authored-ui.md#modes).
- Ids and callback names are unique in a manifest. Unknown fields reject.
- `map` translates exact text, such as `true` or a body id. It has no expressions.
- Only a binding with `"css": true` becomes `--ui-<name>`. Never use it for labels or
  messages. For collection rows, list the fields in the collection's `css` array.
- A surface made only of port bindings needs no publisher. Find names with
  `ListPorts`.
- A preference: declare `setting` and `setting_default` on the surface; Rhai uses
  `get_twin_setting` and `set_twin_setting`. A wrong type is reported as
  `twin-setting-wrong-type`.
- Tabs in one workspace: one `selection_setting` holds the active page id. Do not mix
  it with per-page boolean settings.

## 4. Connect the controls

**One press, one command: write no Rhai.**

```html
<button on_press="runtime_ui_authored_action"
        tag:command="RemoveCameraFeed" tag:arg_feed="{feed}"><text>Close</text></button>
```

Use `tag:ui_command` on a menu, select, choice, slider or input. An argument is text
or a parameter of the press (`$key`, `$value`, `$choice.<field>`). An unknown command
or field raises `control-invalid` as soon as the control is drawn. See
[Controls that run a command](../../docs/architecture/runtime-authored-ui.md#controls-that-run-a-command).

**Anything else: name an action** with `tag:action="{action}"`. Other `tag:*` values
arrive as a typed map in Rhai (`runtime.ui.action`), which calls a command or sets a
value. Do not add a Rust callback per item, encode arguments in a name, or pass
JSON. One gesture of a number, vector or colour field emits one action, so answer it
with one document command.

`interactive: true` lets visible controls take the pointer. The rest of the surface
stays transparent to the scene. Do not add your own pointer blocker.

### Forms

An input is editable only when all of these hold:

1. The surface has `interactive: true`.
2. The input has `tag:ui_form` and `tag:ui_field`, and `type="text"`, `"number"` or
   `tag:ui_input`.
3. The Twin is active.
4. The form exists: the Twin's policy sent `SetRuntimeUiFormValues { form_id, values }`.

Values are text until Rhai checks them. `SetRuntimeUiFormStatus` sets the text of a
`tag:ui_status="true"` node. `InspectRuntimeUiForm` reads the form.

### Long lists

A table takes up to 10,000 rows and mounts only those in view. Publish long lists in
parts, change single rows with `merge: true`, and use `live` with a second data source
for changing values. A publication over a limit is refused (`data-rejected`). For a
scrollbar on a collection, add a sibling track and name it in `scrollbar`. Keep
actions and status outside the scrolling list.

## 5. Reload

Keep one session and save the file.

| Edit | Effect |
|---|---|
| `*.html` | Rebuilds the surface |
| `*.css` and imports | Restyles it |
| Manifest or a part | Replaces surfaces and actions |
| `.rhai` of a mounted Twin | Reloads |
| Rust producer or observer | Needs a new binary and session |

The watcher covers `assets/` and every mounted Twin in the windowed native app. It is
off in offscreen, server and web hosts. After changing a nested component template,
reload the top-level template too. Templates cannot import themselves.

## 6. Verify

1. `ValidateTwin` (or `luncosim --validate <twin folder>`) finds a missing file
   (`ui-file-missing`), undeclared names (`ui-binding-undeclared`,
   `ui-property-undeclared`) and a bad condition (`ui-condition-invalid`).
2. `GetDiagnostics { scope: "runtime" }` or
   `ReadRecentEvents { source: "runtime-ui" }` shows runtime findings. Each names the
   surface, file and reason, and clears when repaired. List the scenes that publish a
   namespace in `expected_in_scenes` when others need not.
3. `ReadExposures` shows the values; wait for `state == "ready"`.
   `InspectRuntimeUiNodes` shows nodes, rectangles and `issues`.
4. Press with `PressRuntimeUiNode`, type with `TypeRuntimeUiNode`. Commands do not
   prove pointer input: use
   [`debug-ui-interactions`](../debug-ui-interactions/SKILL.md) for that.
5. Capture screenshots at a small and a large window. `InspectRuntimeHuds` returns
   `rect` in points and `physical_rect`; use `physical_rect` as the `region` of
   `CaptureScreenshot`.
6. Write a test with the helpers of `assets/scripting/prelude/ui_test.rhai`; see
   [`author-rhai-tests`](../author-rhai-tests/SKILL.md).

Check workspace controls after direct open, after reopening the same Twin and after
another Twin. Check application controls before a Twin opens and after it closes.
Changes to the system layer need `assets/scenes/tests/hostile_twin/runner.usda` and
`impostor_twin/runner.usda`.

Copy from these tests in `assets/scenarios/tests/`: `runtime_ui_values.rhai`,
`runtime_ui_chart.rhai`, `runtime_ui_chart_explore.rhai`, `runtime_ui_table.rhai`,
`runtime_ui_tree.rhai`, `runtime_ui_theme_sizes.rhai`.

| Symptom | Look at |
|---|---|
| Surface missing | Namespace, visibility, perspective, gate, placement, file paths |
| Value blank | `<property>`, binding source, exact `map` key |
| Button dead | Callback spelling, `interactive`, action handler |
| Boxes for letters | Font import |
| Soft text | A `scale` or `transform` above it |
| Style keeps reverting | Rust writing style components |
| Slow frame | `ResetInterfaceTimings`, wait, `InterfaceTimings`: rows `surface <id>` |

## Not supported

JavaScript and the DOM, `!important`, global stylesheets, font fallback chains, rich
text editing, a calendar picker (offer dates as `<select>` or `<choice>` rows), and
screen-reader conformance. Add a tested engine contract before you extend the
language. For a rich dialog use `lunco_ui::modal`, see
[`lunco-ui`](../lunco-ui/SKILL.md).

## References

- [Exposures and policies](references/exposures-and-policies.md): read when a value
  has no publisher, or you write a Rust producer or a `runtime.ui.surface` policy.
- [HUDs, cameras and guided cards](references/huds-and-guided-cards.md): read when you
  change HUD visibility, dragging, camera insets, script-driven hint cards, or
  vehicle and lander cards.
- [Dataset consent surface](references/data-consent-surface.md): read when you change
  the download prompt, startup downloads or their policy.
