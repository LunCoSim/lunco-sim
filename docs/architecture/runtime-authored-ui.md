# Runtime-authored HTML/CSS UI

> Status: Active · Audience: Twin authors, UI contributors, and engine maintainers

LunCoSim has a small runtime-authored presentation layer for application and
Twin HUDs, telemetry cards, and progress overlays. `bevy_hui` builds retained
Bevy UI entities from HTML-like templates. `bevy_flair` applies styles as Bevy
`Node` and visual components.

The design goal is a fast, reloadable interface boundary that can be shared by
native and web-facing presentation work without moving simulation authority into
markup. A surface may read a named engine capability and emit a semantic action;
it cannot inspect ECS state or directly mutate the simulation.

## Version and capability baseline

The committed dependency baseline is `bevy_hui 0.8.0`, `bevy_flair 0.9.0`, and
Bevy `0.20.0`. Keep the committed `Cargo.lock` as the version
evidence and re-check upstream release notes before changing this contract.
The workspace pins `bevy_flair_style` to the LunCoSim Flair fork, which orders
the style recalculation set after Bevy UI propagation.
[Flair fork commit](https://github.com/LunCoSim/bevy_flair/commit/554b2344ec5f5ade2dcc75199b56932a7718dd94)

The shipped contract deliberately uses the smallest stable subset:

| Capability | Runtime contract |
|---|---|
| HUI templates | `<template>`, typed recursive `<property>` values, retained `<node>`, `<text>`, `<button>`, standard `<input type="text|number">`, `<checkbox>`, `<slider>`, `<number>`, `<vector>`, `<color>`, data-source `<select>`, `<choice>` and `<menu>`, `tag:ui_tooltip` on any element, `tag:ui_rich_text` on a `<text>`, signal `<chart>`, data-source `<table>`, and authored row templates |
| HUI events | semantic `on_press` callbacks, including Rhai-authored `tag:action` values and typed `tag:*` parameters; `on_enter`, `on_exit`, `on_spawn`, and `on_change` remain available for a tested surface-specific need |
| Flair styling | authored `#id` selectors, flex/limited grid layout, overflow clipping, custom properties, transitions, animations, media queries, and bundled font imports where supported by the current Bevy style components |
| LunCo bridge | revision-gated typed exposures, Rhai-owned view models, keyed collections, retained scrolling, explicit placement, and typed command/event dispatch |

The runtime maps standard authored `<input type="text">` and
`<input type="number">` elements to Bevy's editable text widget. Inputs support
pointer focus, caret/selection editing, character limits, numeric character
filtering, and authored tab order. Put `tag:ui_form` and `tag:ui_field` on the
element; values are strings until the Twin's Rhai policy validates them. This
also works in keyed collection templates: `{property}` values in dynamic
`tag:*` attributes are resolved against the owning row before the field is
attached. This completes HUI 0.8's custom-element attribute path for standard
`<input>` without requiring a browser DOM. The form contract remains small:
browser placeholder behavior, sliders, automatic validation messages,
and form submission are not provided. Simple authored viewport modals use the generic
`modal`/`dismiss_action` surface fields; the application's own dialogs go through
[one queue](#application-dialogs).

## The boundary

```text
authoritative engine state
        │  change detection + bounded presentation cadence
        ▼
EngineExposures  ────────────────► ReadExposures / telemetry / remote clients
        │
        │ named snapshot, revision-gated
        ▼
HUI template properties + Flair CSS custom properties
        │
        ▼
retained Bevy UI tree ───────────► WorkbenchEguiHost / window

HTML button ─► HUI callback ─► RuntimeUiAction(action, HookValue map)
          ─► Rhai policy ─► typed command/event
```

Each side owns one concern:

| Layer | Owns | Does not own |
|---|---|---|
| Engine/domain producer | authoritative values, sampling, visibility, capability names | HTML ids, CSS, layout, widget-specific code |
| `EngineExposures` | typed named snapshots and change revision | renderer or presentation policy |
| `runtime_surfaces.json` | reusable surface registration, bindings, gates, actions, modal/input policy, placement | simulation state, subject selection, and visibility policy |
| active Twin `LunCoPolicy` / Rhai | subject visibility, scalar presentation, recording selection | retained tree, simulation authority, and renderer details |
| `.html` template | retained tree shape, declared properties, callback names | ECS queries, domain commands, CSS layout |
| `.css` stylesheet | appearance, internal layout, transitions, custom-property mapping | engine state and command dispatch |
| workbench / egui | shell, editors, complex panels, docking tree | runtime surface content |

The generic exposure namespace is the contract. Do not create a special
`domain_to_view` path or a Rust producer for one particular HTML template. Ports,
telemetry, physics, scripts, and derived capabilities all publish through the
same registry.

Runtime surface facts expose the subject's retained `SimulationObjectPaused` as
`pause: #{condition, detail}`, or unit when that subject is running. This is a
typed snapshot of the existing co-simulation owner state, installed with the
ordinary runtime-properties hook and invalidated when the marker changes. The
active Twin's Rhai policy chooses failure wording from this retained condition;
it must not infer a paused state from a transient model output. Scene teardown
retires the subject and its prepared exposure lease. The Roadster overload gate
checks coupled pause and its windowed HUD consumer.

Runtime surface facts include the ordered owner/reason pairs from
`SimulationProgress`. The active Twin's Rhai properties policy chooses the
visible status wording, while the typed producer remains domain-neutral.
The vessel status shows `WAITING FOR TERRAIN` while required ground is held,
including while a download awaits user action. Changes to these holds
invalidate surface properties through the existing
exposure refresh path. Preparation updates status content but does not reveal
an unpossessed scene surface. The built-in Rhai policy shows an available
surface only when its authored mode permits it: `possessed` requires local
control, while `always` remains visible when its subject is available.
Explicitly possessed HUDs therefore remain visible through preparation, and
the default unpossessed HUD stays hidden at startup.

The application dataset surfaces use the `assets.provision` hook declared by
`lunco-core-session`. Its `startup` fact selects the built-in asset view, and
`include_optional` includes the full catalog in Settings. The typed input map
contains scope identity, scene requirements, and
registry dataset states, including unsigned byte counters and processing/failure detail.
It also receives simulation admission, transport, derived terrain map and
camera-cover progress from their owners. A completed artifact row means its
files are available. The window labels that count as datasets installed and
states the work still in progress while scene admission or terrain presentation
is pending. Terrain preparation can continue after simulation admission.
The policy selects semantic theme colors for blocked, active and completed
states. The stylesheet animates the activity ring while work is active,
independently of simulation time.
Its closed output map contains visibility, title, description, scoped rows,
and semantic actions. `lunco-luncosim-ui` validates and publishes that view;
Rhai owns labels, progress formatting, retry/cancel actions, and completion.
The hook is optional at the host boundary: absence or an invalid result warns
and publishes no consent view, while the native resource panel and registry
remain available. It does not authorize network activity; user actions dispatch
the typed dataset commands.

The desktop startup card uses the application policy layer and the
`startup-assets` exposure. The layouts for the startup and scene-data
notices live in `assets/ui/`. Both use the authored `overlay` layer to remain
above dock panels during welcome and scene loading. The startup card appears
when a dataset from the [startup selection](asset-processing.md#desktop-startup-assets)
needs work. It reports transfer, preparation, completion and recovery from
the same dataset registry. `assets.provision` receives the current scene
notice visibility and startup activity. When scene data needs attention,
its controls take the foreground and the built-in card returns after
scene notice dismissal. A cached launch keeps the built-in card hidden.

Requirement and registry changes reconsider every non-ready required scope,
including work already in flight; an explicit dismissal remains effective until
the scene requirements change. An accepted download stays visible through
transfer, preparation and failure. UI actions
validate owner and target lifetime independently of simulation readiness.
`InteractionLifetime::Owner` pins the application/Twin/provider; `Scene` pins
an exact live scene lifecycle, including its load. Only simulation work requires
a committed scene. Source nodes dispatch their callback leases only while the
publisher is live, and the queue validates them again before execution.
Registered tool ownership
selects the default execution route; naming a target Twin does not change an
application tool into Twin code. An inherited caller retains its route, clock,
phase and exact target.

The data window is non-modal and can be dismissed while its work continues.
The application's menus, editors and diagnostics stay available. The card
uses HUI's `pickable` style to reserve its measured rectangle in
`ScenePickGate`. Completion stays visible until dismissed.
A required-data hold preserves transport Play/Pause. New runtime requirements
reopen the window. `TwinClosed` retires the exact scope.

Interactive runtime surfaces transfer HUI `on_press` metadata to the runtime's native
`PointerPress` observer. The observer uses HUI's public function registry;
HUI no longer samples these same callbacks. Short press/release pairs dispatch
once even within one host frame, and held presses do not repeat.

The user can dismiss the surface to continue in the background; completion remains
explicit until dismissal. Dismissal preserves required-data holds and transport
pause; a new scene or runtime dependency reopens the window. Required-data
consent has no persistent suppression setting.
`TwinClosed` retires the scope and queued presentation. The production Rhai
gates are `test_download_policies.rhai` for policy states and
`dataset_provisioning_surface.rhai` for live scope/action and dismissal behavior.

The same rule applies to engine health. The core runtime publishes the latest
frame and physics facts once as typed `EngineHealthSnapshot` and
`PhysicsHealthSnapshot` resources. The engine snapshot also retains a bounded
raw frame-time history for app-level performance presentation. The
read-only `EnginePerformance` query exposes that same bounded history and its
process-scoped sample counter for render-cadence measurements while paused.
Simulation-clock telemetry retains its own sampling cadence. The
renderer-independent exposure layer projects the latest facts into the ordinary
`engine-health` namespace. Native egui, authored HUI, API readers, telemetry
adapters, and recorders consume those publications; none of them scans
`DiagnosticsStore` or the physics schedule for their own copy. A new HUD value
therefore requires a producer-side exposure property and a normal authored
binding, not a HUD-specific reader.

Application interaction has two distinct wall-clock cadences. Typed commands
advance the application `command` clock when the shared `CommandOccurred` fact
is published. One-shot Rhai/REPL work advances the independent `repl` clock
when the queued script is actually evaluated by `drain_world_scripts`. A queued
`RunRhai` request therefore appears once in each relevant phase, with no
simulation-time or UI-time substitution. Their sequence, elapsed time, last
interval, and rate are published through the generic `application-cadence`
namespace for status, HUD, telemetry, and recording consumers.

This is a set of owned publication boundaries, not a catch-all event bus:

| Fact class | One publication owner | Readers |
|---|---|---|
| Scalar participant inputs/outputs | `PortRegistry` | co-simulation, commands, inspector, telemetry, scripts, API |
| Presentation-ready engine/domain facts | `EngineExposures` | HUI, egui adapters, API, telemetry/recording views, remote clients |
| Lifecycle and discrete occurrences | typed events and revisioned resources | the owning schedule's observers |
| Application command/REPL cadence | `ApplicationCadence` → `EngineExposures` | status, HUI, telemetry, recording |

Readers must use the boundary for their fact class and must not recreate a
parallel cache or direct source query for a presentation surface.

Subject-scoped surfaces are discovered from composed USD. A prim opts in with
`lunco:ui:surfaceId`, and `lunco:ui:visibilityMode` supplies the mode consumed
by the built-in Rhai policy (`possessed` or `always`). The surface ID is the
exposure namespace; Rust does not construct names from model classes, slots, or
vehicle counts. A Twin may author, override, or omit this metadata on its
scene-level opinions. Keep these fields on a prim with `LunCoUiSchemaAPI`.
Live edits invalidate authored-surface discovery at the USD stage-revision
boundary; they do not recreate the prim subtree or reset simulation state below
the same scene scope. Direct program children and targets of the authored
`programs` relationship resolve through the stage-scoped USD prim index. Only
a projection under the current primary mount can supply its runtime state.

## Where to work

The shipped luncosim surfaces live in [`assets/ui/`](../../assets/ui/):

- [`runtime_surfaces.json`](../../assets/ui/runtime_surfaces.json) is the
  declared manifest. It names its parts, and each file under
  [`surfaces/`](../../assets/ui/surfaces/) registers the surfaces of one
  feature (see [manifest parts](#manifest-parts)).
- `*.html` files describe retained structure and declared properties.
- `*.css` files describe the presentation and import
  [`runtime_fonts.css`](../../assets/ui/runtime_fonts.css).
- [`assets/ui/README.md`](../../assets/ui/README.md) is the short asset-level
  reference.

The reusable runtime bridge is in
`crates/lunco-ui/src/`; the application host in
`lunco-luncosim-ui` supplies capture mode and app-specific action handling.
Runtime snapshot projection is in
`crates/lunco-luncosim-exposures/src/lib.rs`; it is intentionally independent
of domain calculations. Modelica and Rhai own domain values and
policy, while `lunco-workbench` supplies the
egui host camera, dock rectangles, and scene-pick ownership.

## Application and workspace surface ownership

The shared `JsonAssetScopeChanged` lifecycle admits the `runtime_ui` document
each application or open Twin scope declares
([declared documents](13-twin-and-workflow.md#declared-documents)); its `kind`
is `lunco.runtime-ui-manifest.v1`.

| `owner` | Where to declare it | Lifetime and interaction |
|---|---|---|
| `application` | Application manifest only | The retained surface survives scene teardown and Twin replacement. Its semantic actions run with application ownership and no Twin target. |
| `system` | Application manifest only | As `application`, and part of the [system layer](#layers): drawn above everything else with the bundled theme. It cannot have pages, a gate, a perspective, a dock placement or a HUD switch, and its files are application files. |
| `workspace` (default) | Application or Twin manifest | The active Twin can replace a shared workspace surface by ID or add one. The runtime reconciles these surfaces for the current workspace and retires callbacks from the outgoing Twin. |

Choose the owner by what the control acts on. The built-in download card is
application-owned and sets `"overlay": true` to draw above dock panels. This flag
controls paint order and pointer priority independently of the owner. The
required-data notice is a system surface, which always draws above both.
[Shipped manifest entries](../../assets/ui/surfaces/system.json)

For an application surface, reserve a dedicated `id` and `namespace` and
publish the snapshot through `EngineExposures` with
`retain_across_scenes(namespace)`. The manifest field controls the retained UI
and callback lifetime. The publisher controls the snapshot lifetime.
Application surfaces get their collection data from the application exposure
publisher. Native dropdowns can read application-owned exposure arrays or
engine exposure sources. `SetRuntimeUiDataSource` publishes Twin-owned rows to
declared workspace collections or standalone data sources, and the `setting`
field binds workspace surfaces to the active Twin's settings.

The runtime rejects a Twin manifest that claims application or system ownership,
reuses an ID or namespace of such a surface, or redefines a callback one of them
uses: callbacks share one table of names. It raises the
`runtime-ui-manifest-invalid` presentation fault (`PresentationFaults`,
reported as `/api/ready` `presentation_fault`) and keeps valid
application-owned surfaces available; simulation keeps running. Duplicate
manifests in one scope also raise this fault.

Template, stylesheet and collection-template paths in a manifest are relative
to that scope's asset root. The owner qualifies them with the exact `lunco://`
or `twin://` authority before publishing the retained tree. Explicit logical
URIs are also accepted; a Twin stylesheet can import shared fonts with
`@import "lunco://ui/runtime_fonts.css";`. The native asset readers own subsequent
HTML/CSS dependencies and reloads.

The manifest cache belongs to open source scopes. Scene teardown retires
workspace roots and republishes the current workspace layer even while paused.
Exact `TwinClosed` identity removes that Twin's source. Late snapshots from a
retired Twin are rejected. Reloading the application manifest refreshes its
retained roots through the same asset owner.
Rhai owns exposure contents, visibility and action meaning. Rust owns source
admission, validated composition and retained-tree lifecycle.

## Interface packages a Twin can replace

> Status: agreed 23 December 2026. The system layer and F10 are in place. The
> manifest does not accept `mode` yet, so a Twin extends the interface as
> described above, and the choice of the default interface lasts until the Twin
> closes.

An interface is the set of files a Twin already ships; it needs no new file
type:

| Part | Declared in |
|---|---|
| Surfaces: HTML, CSS, data and actions | the manifest named by `runtime_ui` in `[documents]` of `twin.toml` |
| Layouts | the Twin policy `workbench.perspectives.twin` |
| First layout | `default_perspective` in `twin.toml` |
| Behaviour | the Twin's Rhai policies |

The application's default interface uses the same parts and has no private
features.

### Modes

The manifest takes one optional top-level field, `"mode"`:

| `mode` | What the user sees |
|---|---|
| `extend` (also when omitted) | The default interface plus the Twin's surfaces and layouts. A Twin surface with the ID of a shared application surface replaces that one. |
| `replace` | Only the Twin's surfaces and layouts, over the 3D view: no application menus, perspective tabs, status bar, HUD surfaces or layouts. |

A `replace` package supplies at least one layout, and `default_perspective`
names one of them. A downloaded Twin replaces the interface without asking,
because the system layer always offers the way back. With several Twins open,
the interface is the active Twin's.

### Layers

| Layer | Contents | Can a Twin change it? |
|---|---|---|
| System (top) | Permission and download prompts, fatal and interface errors, Exit, Close Twin, Use default interface | No |
| Interface | The default package or the Twin's | Yes |
| 3D view | The scene | Through the scene and its cameras |

The system layer gets input first and stays hidden until it is needed. **F10**
always opens it. A Twin cannot bind or capture F10, or claim the ID of a system
surface. The required-data notice (`asset-consent`) belongs to this layer, so a
Twin cannot supply its own.

| Part | How it is kept |
|---|---|
| Drawing | Surfaces with `"owner": "system"` use their own camera, above the one for other overlays, and the bundled theme instead of the live one |
| F10 | `lunco_ui` reads it from the keyboard. An input profile, a binding command or a shortcut recorder that names it is refused (`lunco_input_core::SYSTEM_KEY`) |
| One at a time | Of the modal system surfaces that are open, only the first the manifest declares shows: the menu, then what the application must ask, then quick navigation |
| Keyboard | While a modal system surface shows it holds the focus, and no key reaches the scene or the rest of the interface. Escape closes the menu first |
| Actions | `system.*` actions mean something only from a system surface, and no command opens the menu or chooses the interface. `system.update.install` and the like go to the part they name, which observes `SystemLayerAction` |
| Files | Relative paths in the application's manifest; another scheme is refused |
| Default interface | `DefaultInterface` sets the active Twin's surfaces, layouts and theme aside. Data the Twin publishes is still accepted |
| Application dialogs | The `dialog` surface belongs to this layer, so it lies above a Twin's overlays, uses the bundled theme and holds the keyboard. The system menu covers it |

Close Twin and Exit ask for a second press when documents have unsaved changes.
The second press always works: it does not depend on a dialog or on the close flow
of the window, which may refuse. A scene
fault or a refused interface shows the `system-notice` surface with a way to the
menu.

#### Application dialogs

A dialog is a `ModalRequest` in `lunco_ui::modal::ModalQueue`: a title, a body and
buttons. The owner keeps the `ModalId` and polls the queue for the outcome, then
sends its own command. The `dialog` surface shows one request at a time.

- A `ModalBody::Text` is a message. A `ModalBody::Rows` describes the same rows as a
  [property panel](#property-panels), which change the owner's state while the dialog
  is open. The Fast Run setup shows the Experiments panel's rows this way.
- `Confirm`, `Cancel` and `Destructive` are the kinds of button. A destructive button
  comes last, and the keyboard never starts on it: `tag:ui_focus_start="true"` in a
  system surface names the control that takes the focus.
- Escape and the `CloseModal` command answer as Cancel does. `AnswerModal { button }`
  presses a button by its label and refuses one that is not there.
- An owner that finds the answer unusable asks again, with a row that says why.

New dialogs need no HTML and no egui.

The layer protects the interface. It does not limit what a Twin's scripts may do:
a script can issue any command, including `Exit` and simulated input.

### Standard panels

In both modes a Twin places standard panels in its layouts by ID. It cannot
redefine one: a changed panel ships under a new ID. These IDs are part of the
contract; the others that `InspectWorkbench` lists may change.

| Panel | ID |
|---|---|
| 3D view | `workbench::viewport` |
| Entities | `entity_list` |
| Inspector | `sandbox_inspector` |
| Environment | `sandbox_environment` |
| Spawn | `spawn_palette` |
| Tools | `tools_palette` |
| Programs | `rover_models` |
| Authoring Review | `authoring_review` |
| Camera & Control | `avatar_status` |
| Cinematic | `cinematic_tools` |
| Ports | `port_inspector` |
| Port Details | `port_details` |
| Signals | `telemetry_browser` |
| Graphs (an instance kind) | `modelica_plot` |
| Joint State | `sandbox_joint_state` |
| Command Deck | `command_deck` |
| Console | `modelica_console` |
| Diagnostics | `modelica_diagnostics` |
| Change history | `modelica_journal` |
| Modelica Workspace | `modelica_workspace` |
| Welcome | `modelica_welcome` |
| Component Library | `modelica_component_palette` |
| Component Properties | `modelica_diagram_inspector` |
| Model State | `modelica_inspector` |
| Experiments | `modelica_experiments` |
| Model documentation (inside a model tab) | `modelica_documentation` |
| Toolbar (one for each model tab) | `modelica_toolbar` |
| Modelica settings | `modelica_settings` |
| Model icon (inside a model tab) | `modelica_icon` |
| Twin settings | `lunco.workbench.twin_settings` |
| Keybindings | `input_keybindings` |

An application offers the panels whose capabilities it has. The layout slots are
those of [Dynamic assembly and Twin policies](11-workbench.md#dynamic-assembly-and-twin-policies).

### Version

The manifest's `kind` carries the version, now `lunco.runtime-ui-manifest.v1`.
It covers the elements and attributes, theme values, published data, actions and
commands that this document describes, the standard panel IDs above, and the
layout slots.

- Adding an optional field, element, theme value, data name or panel keeps the
  version.
- Removing, renaming or changing the meaning of one needs the next version.
- An unknown field or version is refused with a message that names it, so an
  older application refuses a newer package instead of showing part of it.
- The application reads one version. A new version ships with conversion
  instructions for Twin authors.

### Switching and failure

Activating a Twin loads and checks its package in the background: version,
files, elements, data names, actions, panel IDs and layouts. The current
interface stays usable, and the new one appears in one step. Closing the Twin
removes everything it owned and shows the next active Twin's interface, or the
default. Editing a file updates the running application and keeps scroll and
selection by stable ID where possible. A switch does not affect simulation time
or physics. The user can choose the default interface for a Twin; the choice is
saved in the user's settings, not in the Twin.

| Failure | Result |
|---|---|
| The package is invalid when the Twin opens | The complete default interface shows, and the system layer reports the reason |
| An edit makes a working package invalid | The last valid version stays, with the same report |
| A layout names a missing panel | The check fails and names the ID |
| A surface fails after it was shown | The rest stays, and the system layer reports it |

The simulation keeps running in every case.

### Existing overrides

| Override | `extend` | `replace` |
|---|---|---|
| A surface with the ID of a shared application surface | Kept, except system surfaces | Not needed: application surfaces are not shown |
| Twin layouts (`workbench.perspectives.twin`) | Kept | Kept; they are the only layouts |
| `ui.hide_app_tabs`, `ui.status_bar` | Kept | No effect, and reported as such |

A Twin without `mode` needs no change unless it supplies its own
`asset-consent`.

## Authoring a surface

### 1. Register the surface

Every surface needs a stable `id`, template, stylesheet, namespace, and placement. The
following is a minimal interactive window surface:

```json
{
  "id": "mission-status",
  "template": "ui/status.html",
  "stylesheet": "ui/status.css",
  "namespace": "mission-status",
  "bindings": {
    "title": { "source": "title" },
    "state": { "source": "state" }
  },
  "actions": [
    { "callback": "runtime_status_focus_moon", "action": "view.body.moon" }
  ],
  "visible_in_perspective": "sandbox_view",
  "interactive": true,
  "placement": {
    "mode": "window",
    "anchor": "top_right",
    "offset": [-16.0, 16.0],
    "width": 260.0,
    "height": 84.0
  }
}
```

The fields are:

| Field | Meaning |
|---|---|
| `id` | Stable manifest identity; unique within the manifest. |
| `template`, `stylesheet` | Asset paths under the normal Bevy asset root. |
| `namespace` | Exact key in `EngineExposures`; use a capability name, not a widget name. |
| `bindings` | Optional map from template property name to a value source: either `source`, an exposure property name, or `port`, `{ "prim": "/Path", "name": "port_name", "decimals": 2, "unit": true }`, which reads a declared port directly (see below). A `map` translates exact rendered values. `css: true` explicitly projects a binding into a CSS custom property; prose stays in template text. |
| `actions` | Maps a unique HUI callback name to a built-in semantic action or a Twin-authored action identifier. Built-ins are handled by the host or shared Rhai action policy; unclaimed identifiers become the typed `runtime.ui.action` event for the Twin. |
| `title` | Optional nonblank human-readable HUD menu label. Required for `panel` placement, where it is the tab title. The stable identity is still `id`. |
| `built_in_hud` | Application manifest only: lists a dismissible surface in Built-in HUDs even when scene composition has not admitted it. Twin layers cannot assign this classification. Other dismissible runtime surfaces list under Twin HUDs for the active Twin. |
| `visible_in_perspective` | Optional workbench perspective id or array of 1–32 distinct nonempty ids. The same filter gates interactive rendering and capture readiness; omission means unrestricted. |
| `expected_in_scenes` | Optional 1–32 Twin-relative scene path patterns (`*` within a folder, `**` across folders, as in `[usd] scenes`), for a surface only some scenes publish: `["media/film/*.usda"]`. Any other scene may leave the namespace unpublished without a `surface-unbound` finding; omission means every scene must publish it. It decides only the finding: a surface shows wherever its namespace is published. |
| `gate` | Optional named host gate. Unknown gates are closed. In LunCoSim, `interactive_scene_view` follows the main scene viewport’s visibility in the interactive workbench, including Twin-authored perspectives. It stays closed while the viewport shows the loading backdrop or the empty-scene card, so scene HUDs appear with the rendered scene. In the pictures of a take with `--record-ui`, gates are open for the Twin's surfaces. |
| `setting` | Optional namespaced boolean in the active Twin's `[settings]` table. The surface is hidden when the value is false. |
| `owner` | `workspace` by default. See [surface ownership](#application-and-workspace-surface-ownership) for application lifetime, callback scope, and reserved identities. |
| `overlay` | `false` by default. Set `true` for a surface that must paint above the desktop dock shell. Authored pickable regions reserve the matching pointer areas in the shell. Use `owner` independently for lifetime. |
| `setting_default` | Value used when `setting` is absent, including when no Twin is active. This is authored per surface; Rust has no per-setting field. |
| `requires` | Application manifest only: a capability the application must provide (`RuntimeUiCapabilities::provide`), such as `simulator`, `scene-editor` or `modelica`. LunCoSim and Lunica read the same shipped manifest; an application without the capability does not have the surface. |
| `interactive` | Enables input ownership for authored controls carrying HUI `on_press`; only those controls' computed Bevy UI rectangles enter the existing chrome/scene pick gate. The surface root and a `viewport` placement never claim the full window. |
| `modal` | Requires an interactive viewport surface and makes its visible root claim the full-window scene-pick gate. This is the generic simple-modal primitive, not a rich dialog queue. |
| `dismiss_action` | Optional authored semantic action emitted by Escape while the surface is visible. Rhai owns what dismissal means. |
| `draggable` | Allows a `window` surface root to move with primary-button dragging. The user position is clamped to the live logical target, keyed by stable `id`, and reset to the authored anchor with a primary-button double click. `viewport`, `panel` and `dock_panel` roots cannot opt in. The shipped `celestial-view` switcher opts in and also has a surface-specific reset in View ▸ HUDs ▸ Built-in HUDs. |
| `resizable` | Allows a `window` surface root to resize from a descendant tagged `tag:ui_resize_handle="true"`. The runtime clamps the minimum and live-target size and stores it with the Twin's existing layout override. |
| `resize_min_size` | Optional `[width, height]` logical minimum for a resizable window; defaults to `[320, 200]` and cannot exceed the authored window size. |
| `placement` | The outer rectangle and its relationship to the workbench. A `window` placement with `"fit_content": true` is as tall as its content, up to the authored `height`; see [placement](#placement-and-workbench-coexistence). |

#### Manifest parts

A manifest can keep its surfaces in several files, so that a feature is added
by adding files and two features do not edit the same one:

```json
{
  "kind": "lunco.runtime-ui-manifest.v1",
  "parts": ["surfaces/camera.json", "surfaces/guidance.json"]
}
```

Each part is a document of the same `kind` with its own `surfaces`, named by
a path relative to the manifest's folder. The declared document stays the one
entry point: the surfaces of the parts follow its own in the order named, and
the result is validated as one manifest, so ids and namespaces are unique
across parts. A part names no parts of its own. A path that leaves the folder,
is listed twice or is not a `.json` file, and a part that cannot be read or
has another `kind`, refuse the whole manifest with a message naming the part.
Editing a part reloads the manifest like editing the declared file. A Twin's
manifest takes parts the same way.

The manifest loader rejects unknown fields, duplicate surface IDs/namespaces or
callbacks, unsafe relative paths, empty contract names, and non-finite or
non-positive window geometry before any surface is mounted. Resize handles are
admitted only for resizable window surfaces. A `modal` surface
must be interactive and use viewport placement; its optional `dismiss_action`
is an authored semantic action shared with non-modal surfaces. Authored semantic actions are intentionally
open-ended; their meaning belongs to the active Twin Rhai program, not to the
runtime UI crate.

The retained UI picker uses Bevy's marker filter because its camera renders
after the scene camera and otherwise every visible UI node blocks the scene,
including decorative or transparent layout nodes. The runtime marks only
visible `on_press` controls on interactive surfaces and visible HUI nodes in
draggable or resizable window surfaces, including their roots, as `Pickable`;
those are the retained nodes that own pointer input. The active presentation camera is marked
for UI picking when a runtime surface is mounted. This keeps ordinary HUI
controls and surface dragging on the native pointer path while allowing
unmarked UI layout to pass scene hits through. The container of a collection is
such layout: it takes the pointer only when it scrolls, so the empty
notification list never covers the scene.

Window surfaces may opt into movement with `draggable: true`. Only a descendant
tagged `tag:ui_drag_handle="true"` can move or reset the surface, so dragging a
button or input never moves the whole panel. The manifest
remains the default and visibility authority; the workbench stores only a
validated logical top-left override in the active Twin's existing workspace
state file. Overrides are pruned when a manifest no longer authors their stable
surface id, are clamped after a resize or DPI change, and are cleared when the
Twin closes. This keeps runtime layout preferences per-Twin without adding a
second UI persistence store. A double click on the drag handle restores the
authored anchor and removes the override. Dragging uses Bevy picking events on the retained HUI
tree and the existing pointer propagation path; it does not add a parallel
egui hit-test or per-frame correction loop. The shipped `celestial-view` surface
uses a top-centre authored default; View ▸ HUDs ▸ Built-in HUDs removes only its override,
leaving the shared layout store and other draggable surfaces unchanged.

Resizable windows use the same retained pointer path. A descendant tagged
`tag:ui_resize_handle="true"` changes the outer width and height from its
bottom-right corner; ordinary controls do not resize the surface. Position and
size are saved together in the existing Twin-scoped `RuntimeSurfaceLayouts`
workspace snapshot. Older position-only snapshots deserialize with no size
override, and a surface without `resizable: true` continues to use its authored
dimensions.

When rows are added at the end of a list that keeps other rows, the first of them
requests `ScrollIntoView` after its new HUI template has a computed layout. The shared widget event scrolls the nearest authored
scroll area, including an enclosing form when the collection host itself does
not overflow. Each collection's first published snapshot establishes its
initial contents without moving the form, even when the snapshot arrives after
the panel mounts. A row added higher up, or a list replaced as a whole, does not
move the form either. Collection hosts claim
wheel events only when their authored style actually sets vertical overflow to
scroll; visible-overflow hosts let wheel input reach the enclosing form.

### Twin settings and camera policy

Project-owned presentation policy belongs in the active Twin manifest, not in a
Rust field or the user's global settings file. The generic scalar map is
available to Rhai as `get_twin_setting(key)` and is changed through
`set_twin_setting(key, value)`, which persists through the workspace command
owner. A surface opts into that policy with `setting` and declares its omitted
value with `setting_default`.

The lunar mission-site action is a distinct HUI card, separate from the body
mode selector, while both remain children of the movable `celestial-view`
surface. Its visibility follows the typed `mission_view_available` exposure.
Its animation duration and surface-mode engage/release altitudes are persisted
user camera settings in `CameraInputSettings`; Rhai reads the animation duration
through `get_setting`, and `SetCameraInput` updates all three values.

The camera-status surface is the reference composition. Rust publishes the
full current camera fact (`active_name`) and a deterministic compact identity
projection (`active_label`) through the generic `camera-status` exposure. The
`driven` fact names what the local avatar controls and is empty in free flight;
the shipped policy shows it as `Avatar (name)`. Rhai
adds a typed option array and authored dimensions to that snapshot. The
manifest declares only the option field names and the trigger action; the
authored HUI button is the stable trigger, and the shared egui renderer reads
the generic records. It forwards the selected action to the leased shared Rhai router. Actions of
workspace surfaces that it does not know are published as `runtime.ui.action`
to the Twin. Rhai uses the normal typed
command bridge, so the runtime UI crate does not know camera names, camera
commands, or camera selection rules. HUI 0.8 has no native select control; the
generic egui primitive is therefore the low-level dropdown option, not a
camera widget.

The same contract is usable for any option list: the exposure value is an
array of maps, the manifest identifies the key/label/action fields plus
`width_source` and `max_height_source`, and Rhai supplies both records and
dimensions. HTML/CSS can bind those dimensions for the authored trigger while
the egui popup uses the same values for its bounded content area. Missing or
malformed dimensions are an authored UI error and do not silently fall back to
a Rust size. While the popup is open, its bounds are registered with the shared
scene-pick gate so option clicks stay in the popup instead of reaching the 3D
scene underneath.
The shared `lunco-usd-bevy-camera::camera_switch::camera_display_labels` policy
is used by the exposure, Camera menu, USD prim tree, entity tree, and
Inspector: unique authored leaves stand alone; duplicate leaves gain the
nearest owner context and then additional ancestors; generated
hexadecimal/UUID-like owner suffixes are omitted; an unavoidable normalized
collision gets a small ordinal. The full USD path remains the selection
identity and is available through tooltips, diagnostics, and `active_name`,
never replaced by the display projection.

Rejected camera actions are shared runtime errors, which the application
records as warnings in Recent Events without a popup. The camera owner keeps one canonical
contract finding set and projects it to `RuntimeDiagnostics` and Recent Events.
An unresolved director track is an error while director control is active, and
a warning while a valid operator-selected camera owns the viewport. Recent
Events presents camera findings as warnings. Standalone-framing failures use this same contract
projection instead of publishing a second camera diagnostic.

Camera and exposure updates are reactive: camera status is rebuilt after its
selection, viewport, camera-entity, or track inputs change; it emits a
`CameraSelectionStatusChanged` event; and the camera exposure observer updates
the retained snapshot from that event. The exposure registry advances only
when a value changes, and the retained UI applies only new exposure revisions
or lifecycle changes. Production Rhai does not use `on_tick` for this path.

The `celestial-view` surface applies the same boundary to the lunar map. The
engine resolves the authoritative local avatar and driven vessel, reads the
canonical `SurfacePose.geodetic`, and publishes a pure equirectangular
projection plus explicit loading, no-fix, and valid-fix properties through the
existing `celestial-view` namespace. HUI/Flair owns the map grid and marker
presentation. Twin policy owns only the boolean `[settings] ui.lunar_map`
setting; omission means hidden. The workbench's existing Twin-scoped
`RuntimeSurfaceLayouts` owns the map window override and clears it on
`TwinClosed`, so camera/world transforms cannot alter its rectangle. The map
must not derive coordinates from transforms, duplicate pose state, or keep a
stale marker across avatar, Twin, or scene lifecycle changes.

The same surface shows a separate Focus mission site card only while the Moon
orbital pin is active and the scene has a valid lunar site anchor. It publishes
the site's position as a typed f64 vector in the Moon inertial frame,
independently of rover possession. Rhai computes the target direction, reads
the persisted camera animation-duration setting, and sends the generic
`AnimateOrbitCameraDirection` command. The camera moves along its existing
orbit while preserving its current distance and vertical offset.

### Ownership and visibility

Moving every overlay into the Twin would mix persistent project policy with
transient session state. The correct split for the shipped surfaces is:

| Surface/state | Owner |
|---|---|
| reusable template, style, binding, action, and placement | `runtime_surfaces.json` |
| subject identity and surface membership | composed USD `lunco:ui:surfaceId` |
| `possessed` / `always` visibility | built-in Rhai policy, selected by authored `lunco:ui:visibilityMode` |
| model-specific presentation and telemetry selection | active Twin/model Rhai policy and authored USD/Modelica outputs |
| recording surface selection | active Twin `runtime.ui.recording` policy |
| schema, terrain, tutorial, notification, and performance state | their existing authoritative lifecycle/resources |
| user preferences and window overrides | existing settings/workspace owners |

The workbench's **View ▸ HUDs** submenu combines native and authored
visibility owners through the shared `HudVisibility` contract. User
permission and actual authored eligibility are independent: a checked HUD
can be unavailable in the current scene or perspective. Runtime surfaces
accept a human-readable `title`, independent of their stable `id`.
A dismissible HUD follows its authored Twin setting by default. Its Show or Hide choice
sets a scene-local override; **Auto** clears that override.
The override does not change exposure, perspective, gate or the Twin manifest;
mounting and capture honor the same effective permission. Modal, dock-panel
and essential surfaces declaring `user_dismissible: false` remain
lifecycle-controlled. Camera-status uses this generic rule; celestial-view
uses its native application preference.
Scene-local overrides retire with the scene and never persist into another Twin.
`SetRuntimeHudVisibility {id, visible}` applies the same scene-scoped display choice to a dismissible surface. Omit `visible` to restore automatic behavior. A capture can retain the initial `override` value and restore it after the take.
`InspectRuntimeHuds` reports the user permission, authored eligibility, actual
retained root visibility, group, and actual rectangle for each
dismissible surface. `ChooseMenuEntry {entry}` makes the menu choices. A window placement may opt into `"region":"scene_viewport"`;
its authored anchor and saved user override then stay within the measured
main viewport leaf, or the full render target in a scene-only layout. Camera
status and the celestial view switcher use this region so their HTML input
regions cannot occupy the Guidance dock. Camera status uses the host
`interactive_scene_view` gate rather than a fixed perspective identity; a
Twin-authored scene perspective can retain camera selection. Native camera image
controls, graph HUDs and camera windows share the same interactive scene
visibility condition; `InspectCameraHudWindows` reports where the camera view
windows and the image controls are on screen.

Surface policy is authored in Twin Rhai where it is project-specific. Do not
persist live progress, current selection, or network state in the Twin merely
because the pixels are rendered by HUI.

Modelica values remain authoritative at their authored network boundaries.
Rhai presentation policy may select and label those typed telemetry values for
a surface, while the generic exposure registry preserves authored units and
availability states.

The same policy boundary applies to simulation participants: Rust exposes
typed participant facts and authored public outputs, while Twin Rhai chooses
which values become a presentation property. Missing, compiling, paused, and
failed states remain explicit instead of being hidden until a sample exists.
The single `runtime.ui.surface` hook returns `#{visible: bool, properties: map}`
for one captured fact snapshot. Both fields are validated before the surface
is published, so malformed visibility or properties fail the whole decision.
There is one backend fact conversion and one hook call per admitted surface
snapshot. Rhai owns camera visibility as well as runtime subject visibility.
The same captured participant facts supply a typed `participant_status_counts`
map keyed by raw status. The built-in Rhai projection formats those counts
without copying each nested input/output map. Custom policies retain the
complete typed `participants` array at the existing hook boundary.

Subject-scoped publication is lifecycle-scoped. It accepts only prims below the
current primary `SceneMountState::active_root`; preview, additive, and outgoing
roots cannot keep publishing after a replacement begins. Duplicate composed
projections and duplicate authored surface IDs are rejected visibly so one
retained namespace cannot represent two subjects. Scene-derived snapshots are
withdrawn synchronously at teardown, then rebuilt from the next active scene.

A take shows the scene alone unless it is launched with `--record-ui` or
`--windowed-ui` ([the interface in a take](../offline-recording.md#the-interface-in-a-take)).
The host states this once, as `RuntimeUiGates::audience`, and the visibility
predicate below applies it.

Which surfaces a take waits for is Twin-owned. While a take that shows surfaces is active, the
`runtime.ui.recording` policy receives typed lists of stable manifest IDs and
currently visible IDs, and returns the IDs required in the shot. Candidate
visibility uses the same exposure, perspective, named gate and Twin setting
predicate as mounting and rendering. A perspective or gate change refreshes
the contract even when exposure values stay unchanged. Mounting and render
acknowledgement are subsequent readiness checks, not candidate filters.
The runtime
validates that selection and acknowledges actual retained/rendered surfaces
through the status bus. Unknown, hidden, duplicate, or malformed selections
produce an explicit readiness error; capture selection is not stored in the
reusable manifest.

Initial recording readiness requires a mounted tree that has consumed a real
exposure snapshot, camera targeting, nonzero layout and render extraction.
Later global exposure revisions do not invalidate that initial projection:
live producers may publish after the UI update phase. Property updates keep
using the revision fast path independently of the presentation lifecycle.

A property must first be declared by the template; otherwise the bridge ignores
its value. Every declared property takes the exposure property of its own name.
A binding is for the rest: a `map`, a CSS variable, a port or another name. A
property that a binding targets takes its value from the binding only.

#### Script-owned screen values

`SetRuntimeUiValues { namespace, values }` stores typed screen values
(`RuntimeUiValue::Text`, `Number`, `Bool`, `Timestamp { utc, format }`) for a
namespace the active Twin's manifest declares; `InspectRuntimeUiValues` reads
them back typed and `ClearRuntimeUiValues` removes them. `RuntimeUiValues` in
`lunco-ui` owns them for the Twin that set them: they survive
a scene change, are not shown while another Twin is active and are dropped on
`TwinClosed`. A namespace that only programs of one scene feed is shown in that
scene (the writer's generation is in its command origin). In the next scene its
values can still be read, and the first write of a program there shows all of
them again, so a scene without the screen's program does not show the screen. A
Twin program, which outlives scenes, keeps the namespace shown until the Twin
closes. A user's or API write changes a value but not how long the screen
shows; on a namespace without values it shows it until the Twin closes. A timestamp is validated as RFC 3339, kept as a UTC instant and
shown through its strftime format. The publisher writes them into
`EngineExposures` through `lunco_exposure_core::HeldProperties`, so a surface
binds them like any property, a projection that replaces the namespace gets them
back at once, and a namespace no producer presents is shown while it holds a
value. Nothing reaches Modelica, USD or the simulation clock. A surface with no
other producer is reported unbound only after the scene's programs have had one
simulation tick to publish.

#### Port bindings

A binding with `port` shows one port of one prim without a projection policy.
The surface records a `PortReadoutRequest` in `lunco_exposure_core::PortReadouts`.
The application reader (`lunco-luncosim-exposures::port_readouts`) resolves the
prim in the mounted scene through `UsdPrimIndex` and reads the port through
`PortRegistry`. It runs once per simulation tick, and when the requests or the
mounted scene change. It writes the formatted value into the surface namespace:
`decimals` fixes the number of decimals, and `unit` (default true) appends the
unit from the port's `PortMetadata`. A namespace that no producer presents
(`ExposureSurface::presented`; form data-source rows do not present one)
belongs to the reader, which shows it while it carries a value; if another
producer hides it, that producer decides. A missing prim
or port withdraws the value and raises `runtime-ui-binding-source-missing`,
naming the binding and the port. A port with no sample yet shows nothing.
Requests come from the applied manifest, so closing a Twin or unmounting the
scene withdraws its readouts. Discover port names with `ListPorts`.

### 2. Declare properties and structure

The stable runtime contract uses a deliberately small HUI vocabulary:

```html
<template>
  <property name="title">Status</property>
  <property name="state">offline</property>

  <node id="status-root">
    <text id="status-title">{title}</text>
    <text id="status-state">{state}</text>
    <button id="status-pause" on_press="runtime_status_pause">
      <text>Pause</text>
    </button>
  </node>
</template>
```

Give every bound `<property>` a non-empty default (`—` for a text that starts
absent): HUI does not register an empty one, so its binding never applies. A
`tag:` value takes a property only as the whole value, `tag:x="{label}"`.

Use `<template>`, `<property>`, `<node>`, `<text>`, and `<button>` with stable
`id` values, property interpolation (`{title}`), and `on_press` callbacks. A
button's visible caption must be a nested `<text>` node; raw text directly under
`<button>` is not part of the retained HUI contract and can render as an empty
control.
Every template, including a keyed collection row, must use `<node>` as its
single root and put `<button>` and `<text>` elements beneath it. HUI reuses the
template scope entity during reload, while Flair retains selector metadata on
that entity; a typed leaf element at the root can therefore panic when its type
is applied again. Leaf controls below the root are recreated with the subtree.
HUI supports more template features, but features outside this contract need a
real surface test before they become a shared interface convention. A surface
callback receives only the pressed entity. The manifest turns it into a
`RuntimeUiAction`; admitted actions enter the same ordered hook queue as
scene-pointer actions. Built-ins are consumed by their owner, while unclaimed
actions of workspace surfaces are forwarded as `runtime.ui.action` to the Twin.
An unclaimed action of an application or system surface is an error.

An action ends with the outcome of the command it issued: the policy returns the
command's result, also while that is still pending. If the command is refused or
fails, or the policy throws, the user sees the reason in a notification
(`assets/ui/notifications.html`), which Recent Events keeps. Rhai owns program/path
selection, editor focus, source switching, and USD transactions; the template
never writes simulation state.

For dynamic controls, HUI supports the project convention
`on_press="runtime_ui_authored_action" tag:action="{action}"`. The
`action` tag value is a dynamic scalar property supplied by the active
exposure/Rhai policy, and the typed event resolves it from the pressed HUI
node. Other `tag:*` values form a typed `HookValue` map on the event. The
runtime transports this map without concatenating it into the action name;
Rhai owns the interpretation. This supports Twin-defined actions without
JavaScript or a JSON payload.

#### Controls that run a command

A control whose press means exactly one typed command names the command instead
of an action, and no Rhai forwards it:

```html
<button on_press="runtime_ui_authored_action" tag:command="RemoveCameraFeed" tag:arg_feed="{feed}"/>
<menu tag:ui_source="resolutions" tag:ui_command="SetCameraFeedResolution" tag:arg_feed="{feed}"
      tag:arg_match_window="$choice.match_window" tag:arg_width="$choice.width" tag:arg_height="$choice.height"/>
```

- A pressed element names the command in `tag:command`; a control that reports
  a value (`<menu>`, `<select>`, `<choice>`, `<slider>`, an input) in
  `tag:ui_command`. A control names an action or a command, not both.
- Each `tag:arg_<field>` gives one field. Its text is the value, or `$name` is
  a parameter of the press: `$key`, `$value`, `$fields.<field>`, and for a
  chosen row `$choice.<field>`.
- The value is read as the field's declared type: integers (also `DocumentId` and
  `GlobalEntityId`), floats, booleans and text, each also when optional. Empty
  text leaves an optional field out. A field of another type needs an action.
- `lunco-scripting-ui` publishes the application's commands in
  `RuntimeUiCommandCatalog` and runs the command for the user through the
  command dispatcher, like a command from the API. A failure is shown as a
  notification.
- Engine code that sees a right click itself, such as on a dock tab, opens a
  `<menu>` at the pointer with `lunco_ui::OpenContextMenu`: it names the surface
  that has the rows, which shows while the menu is open, and gives the tags of
  the menu.
- A control that names a command or a field that does not exist, or gives a
  literal the field cannot hold, raises `control-invalid` when it is drawn.
  `scripts/check_ui_actions.sh` finds an unknown command without running the
  app.

Keep an action where the press needs a decision: a choice between commands, a
value computed from several parameters, or a Twin's own meaning.

There is no DOM query, JavaScript execution, direct resource mutation, or
widget-specific Rust callback in an authored template. Standard text and
number inputs, Twin-scoped forms, editable text, keyed collections, current
value/status labels, and vertical scrolling are part of the runtime contract.
Keyboard and assistive
access covers authored press controls. A visible authored modal blocks the shared scene-pick gate and Escape
emits its declared semantic dismiss action. The application's dialogs, with their
queue and outcomes, are [described above](#application-dialogs).

Put `tag:ui_scroll_area="vertical"`, `"horizontal"`, or `"both"` on a
scrollable `<node>`. A horizontal-only area maps an ordinary vertical mouse
wheel to horizontal movement; trackpad and Shift-wheel horizontal deltas retain
their native direction. Nodes out of view are not drawn, but they are laid out and
stay reachable by keyboard, assistive technology and `InspectRuntimeUiNodes`; a long
collection also saves their layout with a `row_height`. The whole interface is laid
out and stacked only on frames that change one of its inputs, which
`crates/lunco-ui/src/layout_gate.rs` lists; a system added to `UiSystems::Layout` or
`UiSystems::Stack` adds its inputs there.

### Showing an element only sometimes

`tag:ui_show` names the published value an element depends on:

```html
<node tag:ui_show="state=ready|failed">…</node>
<node tag:ui_show="state!=idle">…</node>
<text tag:ui_show="busy">Working…</text>
<button tag:ui_show="!busy" …>
```

The value is a property of the surface's or page's namespace, or a field of the
row the element is in. It needs neither a `<property>` nor a binding. `busy`
means `busy=true` and `!busy` means `busy=false`. While the value is not
published the element stays hidden. A shown element gets `display: flex`, so its
stylesheet must not set `display`. Publish what is true (`has_messages`, `state`),
not how it is drawn.

`tag:ui_anchor="key"` makes an element a landmark: a lesson's `coach` or
`spotlight` finds it under that key while it is on screen, and `InspectWorkbench`
lists it in `landmarks`. `tag:ui_tab_strip="true"` marks the content of an engine
strip above the page of a tab, such as the model toolbar; the dock leaves as much
height as it takes (`lunco_ui::tab_page::leave_strip`).

A condition that cannot be read is a `control-invalid` diagnostic and the lint
error `ui-condition-invalid`.

### Keyed HUI collections

Declare a collection on a runtime surface with its exposure `source`, HTML
container id, row-template asset, and stable record `key`. The row template is
ordinary authored HUI markup with a single `<node>` root. Its scalar properties
may populate text, ids, and `tag:*` action/input attributes. The runtime keeps
one retained row per stable key, updates changed template properties in place,
removes retired keys, and orders children to match the published array.

Engine-owned lists use their normal `EngineExposures` producer. Twin Rhai
policies can publish UI-owned rows with `SetRuntimeUiDataSource`, which accepts
an ordered array of string maps. A collection declaration adds a HUI row host;
a `data_sources` declaration exposes the same typed records directly to native
controls without mounting a hidden list. The command
checks the namespace and source against the active authored manifest, rejects
missing or duplicate keys, and bounds row/field/payload sizes. When manifest
state is unavailable, only a mounted collection declaration can authorize the
publication. Validation uses the manifest declaration before waiting for HUI
to mount its surface tree, so startup scripts can publish initial rows without
racing presentation creation.
The runtime retains the typed rows with their Twin owner and uses that snapshot
when the keyed host mounts, including after an exposure rebuild. Publications
are removed when the owner Twin closes or another Twin takes ownership. A scene
opened without a Twin, such as the host's scene on a network client, owns the
publications of its programs, and they end with it. This
keeps application code, Rhai policy, and HTML templates on the same generic
data path without giving scripts direct resource access.

An element with `tag:ui_drag_action` emits that action when a drag with the primary
button starts on it, with the element's other tags as parameters. The action's
command names what is dragged; its owner takes it on release. Put a button that acts
on a press beside the dragged element, not around it.

A row template's outermost element takes no `{property}` values: put a button that
names its row inside a plain `<node>`.

A list of unlike rows names a `template_field` and its `row_templates`; a row
whose field has another value uses `template`. A row whose template changes is
replaced, the others stay:

```json
{ "source": "settings", "container": "rows", "key": "key",
  "template": "ui/text_row.html", "template_field": "kind",
  "row_templates": { "group": "ui/group_row.html", "flag": "ui/flag_row.html" } }
```

A long list gives the usual height of its rows as `"row_height"`, in logical
pixels. Only the rows within half a view of the visible part, and the one with the
keyboard focus, are then built; an empty node of the same height stands for each of
the others, so the scroll position stays right and the cost of a frame follows what
is shown. Tab reaches the rows that are built and scrolls more into range.
`RevealRuntimeUiRow` scrolls a row into view by its key, for tests and automation
that need the controls of a row far away.

`RuntimeUiFolds` remembers which rows of a list are open. A heading row carries its
list's name and sends `ToggleRuntimeUiRow { list, row }`; `ui/list_group.html` is
such a row with the shared action `row.toggle`. The list's publisher asks
`is_open(list, row, first)`, where `first` is how the row starts, and publishes
the rows below an open one.

### Native searchable dropdowns

Declare a dropdown on a surface or workspace page with a unique `id`, a
`trigger_action`, and the record fields for its key, label, and selected action.
Twin-owned option arrays must be declared as a collection or data source;
application controls can read engine-owned exposure arrays. Its search box
filters option keys, labels, and optional group headings. `width_source` and
`max_height_source` read presentation values from the namespace exposure;
`width_px` and `max_height_px` provide fixed logical pixels when the Twin has no
scalar producer. A dropdown must declare exactly one source for each dimension.
The native popup anchors to the bounds of the pressed HUI trigger.

The optional `parameters` map copies named string fields from the selected
record into the semantic action's typed `HookValue::Map`. The action identifier
and parameter names are manifest-owned; option rows and their meaning remain
Twin-authored. This keeps searchable selection reusable without moving recipe,
material, or other domain policy into Rust.

### Select fields

`<select>` is a form field whose choices come from a published data source. Put
`tag:ui_form`, `tag:ui_field`, `tag:ui_source` and `tag:ui_placeholder` on it;
source rows carry `key` and `label`. A form exists once the Twin publishes it
with `SetRuntimeUiFormValues`; until then inputs do not attach and a choice is
not stored: a `form-missing` diagnostic names the surface, form and field, and
publishing the form withdraws it. Choosing a row stores its key as the form
value and, with `tag:ui_action`, emits that action with the select's tags, `key`,
the chosen row's published fields as `choice` and the form's fields. The list opens and takes keys as a `<menu>` does, starting
on its first row, and a row with `disabled` set to `true` cannot be chosen.
Selects, choices and menus that a row list draws share one source: each names its
own options with `tag:ui_list="{key}"`, and only source rows whose `list` field
has that value are offered. A select
is drawn with retained nodes and styled by the surface's stylesheet through
`select`, `select-label`, `select-chevron`, `select-popup`, `select-option`,
`select-option-label`, `selected`, `focused` and `disabled`.

### Text fields and application forms

An `<input type="text">` with `tag:ui_action` emits that action with its text as
`value` on Enter or when it loses the keyboard, if the text changed. Escape
restores the text last reported. Without `ui_action` the form follows every
keystroke and nothing is emitted.

A Twin publishes its forms with `SetRuntimeUiFormValues`. An engine panel's form
belongs to the application: its Rust owner publishes the fields with
`RuntimeUiForms::publish_application`, reads them with `application_value` and
drops them with `retain_application_fields`. A panel over values that change on
their own, such as Environment, calls `follow_application` at its publication
cadence instead: a field the user is changing keeps the user's value until the
command it became has had time to take effect, and then shows what the engine made
of it, so a refused edit returns to the real value. It exists without a Twin, survives a
Twin change, and the command refuses to write it, so a Twin cannot change what an
engine panel is about to save.

### Property panels

The Inspector (`sandbox_inspector`), Component Properties, Model State, Experiments,
Authoring Review and Camera & Control have no markup for a particular property. They share `ui/property_panel.html`, and
`lunco_ui::property_panel::publish_property_panel` shows the rows their Rust owners
describe with `Rows::number`, `vector`, `flag`, `choice`, `color`, `text`, `search`
and `action`. Each row's kind picks its `ui/property_<kind>.html` template, and
`Rows::hint` gives the next row a tooltip. `Rows::item` starts a section with a
checkbox and a colour mark, for one thing of a list, and `Rows::checked_text`
refuses a text with the reason its check gives. A new property is one more call with the
edit it makes. `EditPropertyRow` carries an answer back by the panel and the row's
key and refuses an
unknown row, text the row cannot hold and a number outside its limits. A pressed
section title closes or opens the section; a closed one publishes no rows.
`Rows::number` takes any number type and refuses what the type cannot hold,
`Rows::pick` offers typed values, `Rows::task` puts a button beside a value, and
`property_panel::change` makes the edit of one field of a resource.

The Settings panel (`settings`) is a property panel with one page for each area. A
crate adds rows with `lunco_ui::settings_panel::register_settings_page(app, id,
title, describe)`; pages with the same id are one page. An area with a panel of its
own, such as Modelica, is listed by `register_settings_link`. The Settings menu and
the page chooser show the same list, `OpenSettings { page }` opens a page and refuses
an unknown one with the ids there are, and `EditPropertyRow` on the panel
`settings` changes a row.

A dock panel with an HTML body cannot be dragged out into its own window: the
body lies behind egui, and the fill of a dock window would hide it.

### Emphasis, code and links in a text

`<text tag:ui_rich_text="{text}"></text>` shows markup limited to `<b>`, `<i>`,
`<code>` and `<a href="…">`. Its parts take the classes `rich-strong`,
`rich-emphasis`, `rich-code` and `rich-link`. A pressed link goes to the owner of
its scheme through `UriRegistry` and `UriClicked`, or to the browser when no owner
has it. Text that is not markup must pass `lunco_ui::escape_rich_text`.

### Images that the owner loads

`<image tag:ui_image="{address}" />` shows an image an application panel asked for
with `RuntimeUiImages::request`, which reads and decodes it off the main thread
within a byte budget and reports a failure as text. The owner resolves addresses
of its own scheme, such as `modelica://`, and calls `retain` with those it still
shows.

### Boxes that keep a shape

`tag:ui_fit="16/9"` on a node makes it the largest box of that width to height
ratio that fits inside its parent, whatever the parent's size, and
`tag:ui_fit="fill"` makes it fill the parent. The value can be a template
property, so the owner publishes the shape and never a pixel size:

```html
<property name="aspect">fill</property>
<node tag:class="camera-frame">
  <image id="camera-image" tag:class="camera-image" tag:ui_fit="{aspect}" />
</node>
```

Give the node `flex-shrink: 0` and let the parent centre it. The runtime sets
the node's width and height when the parent's size or the tag changes; a value
that is neither `fill` nor two positive numbers raises `control-invalid`.

### Recording a key

```html
<shortcut tag:ui_form="keys" tag:ui_field="chord" tag:ui_label="Record shortcut"
          tag:ui_action="keys.recorded" />
```

A press, Enter or Space starts recording and the button shows `tag:ui_prompt`.
The next key with its held modifiers is stored as text such as `Ctrl+Shift+P` and
emitted as `value`. `tag:ui_keys="single"` records one physical key, a modifier
included. Escape, losing the keyboard or hiding the panel cancels. While it
records, the key reaches neither egui, the scene nor the command shortcuts, which
check `RuntimeUiShortcutRecording`. Classes: `shortcut`, `recording` and
`shortcut-label`; style both states.

`<choice>` takes the same tags and rows but draws every option inline, so the
current one is always visible: a segmented control, or an on/off toggle over a
two-row source. Pressing an option stores and emits exactly like a select.
Classes: `choice`, `choice-option`, `choice-option-label`, `selected` on the
stored option, and `choice-empty` for the `tag:ui_empty` text shown while the
source has no rows. A date picker is a select or choice over a source of the
dates the Twin offers, for example the acquisition dates of an imagery
catalogue. `UI test commands` list choice options as buttons by label. The
editor scene test `scenes/tests/runtime_ui_probe/runner.usda` covers choosing,
the empty text and the `form-missing` diagnostic.

### Checkboxes, sliders, menus and tooltips

These elements work with the pointer and the keyboard and are drawn with
retained nodes, so the surface's stylesheet styles them. They are built on the
`bevy_ui_widgets` controls.

```html
<checkbox tag:ui_form="view" tag:ui_field="grid" tag:ui_label="Show grid"
          tag:ui_action="view.grid" />
<slider tag:ui_form="rover" tag:ui_field="speed" tag:aria_label="Speed"
        tag:ui_min="0" tag:ui_max="2" tag:ui_step="0.1" tag:ui_action="rover.speed" />
<menu tag:ui_label="Add part" tag:ui_source="parts" tag:ui_action="part.add" />
<button tag:ui_tooltip="Starts the pump" ...><text>Start</text></button>
```

| Element | Keys while focused | Stores in the form | `ui_action` parameter | Classes |
|---|---|---|---|---|
| `<checkbox>` | Enter, Space | `true` or `false` | `value`, a boolean | `checkbox`, `checked`, `checkbox-box`, `checkbox-mark`, `checkbox-label` |
| `<slider>` | Left, Right, Home, End | the number, as text | `value`, a float | `slider`, `slider-track`, `slider-fill`, `slider-thumb` |
| `<menu>` | Enter, Space or an arrow opens; Up, Down, Home, End move; Enter or Space choose; Escape closes | nothing | `key` of the chosen row, and `choice`, its published fields as text | `menu`, `menu-label`, `menu-popup`, `menu-item`, `menu-item-label`, `menu-shortcut`, `menu-opens`, `menu-mark`, `menu-mark-on`, `menu-note`, `menu-separator`, `focused`, `disabled` |
| `tag:ui_tooltip` | shown while the element has keyboard focus | nothing | none | `tooltip` |

- **Form values are text; actions are typed.** `fields` in an action and
  `InspectRuntimeUiForm` carry text. Read `value` for the boolean or number.
- **Checkbox and slider** need `ui_form` and `ui_field`. An unset field is off,
  or the start of the range.
- **Slider range** defaults to 0 to 100 in steps of 1, with at most 1,000,000
  steps. Values are `f64` and exact decimals of the authored step: the widget
  itself only counts steps. The field follows a drag; the action is emitted once,
  when the drag ends. The slider is horizontal. Show its number with a
  `<text>` that has `tag:ui_form` and `tag:ui_value`.
- **Menu rows** carry `key` and `label`. A row with `disabled` set to `true` is
  shown but cannot be chosen. `tag:ui_empty` is shown when there are no rows.
  A row with `opens` shows the rows whose `list` is that name instead, below one
  that leads back; rows with a `list` appear nowhere else.
  Further fields: `shortcut` and `hint` (text beside the label and in a tooltip),
  `mark` (`check`, `checked`, `radio` or `chosen`), `stays` (`true` leaves the menu
  open), `kind` (`note` for text, `separator` for a line) and `anchor` (a landmark).
  Changed rows show at once in an open menu.
- **A bar of menus**: give its menus the same `tag:ui_menu_group`. While one is open,
  resting on another opens that, and Left and Right go to the next.
- **Rows made on demand**: `tag:ui_list` names the list a menu starts with, and with
  `tag:ui_rows="on_open"` a press raises `lunco_ui::MenuOpening`. The application
  publishes the rows and answers with `ShowMenu`.
- **Tooltips** appear after the pointer has rested on the element for half a
  second. They are plain text and take no input.
- Style both states of a class such as `checked`: a property that no rule sets
  any more keeps its last value.

A control whose range or settings are unusable, or whose form value is not a
boolean or number, takes no input and raises `control-invalid`. The diagnostic is
withdrawn when the value is repaired. A control used with the pointer gives the
keyboard back to the scene, one reached with Tab keeps it, and an open menu takes
the keys until it closes. While retained UI has the keyboard, egui receives only
key presses with a command modifier. The editor scene test
`scenes/tests/runtime_ui_controls/runner.usda` covers each control and these
negative cases.

### Numbers, vectors and colours

```html
<number tag:ui_form="well" tag:ui_field="depth" tag:ui_label="Depth" tag:ui_unit="m"
        tag:ui_min="0" tag:ui_max="40" tag:ui_step="0.5" tag:ui_action="well.depth" />
<vector tag:ui_form="part" tag:ui_field="position" tag:aria_label="Position"
        tag:ui_unit="m" tag:ui_step="0.1" tag:ui_action="part.move" />
<color tag:ui_form="part" tag:ui_field="paint" tag:ui_label="Paint" tag:ui_action="part.paint" />
```

| Element | Stores in the form | `value` in `ui_action` | Classes |
|---|---|---|---|
| `<number>` | the number | a float | `number`, `invalid`, `number-label`, `number-input`, `number-unit`, `number-error` |
| `<vector>` | two to four numbers separated by spaces | an array of floats | `vector`, `invalid`, and the classes above; an axis label also has `axis` |
| `<color>` | linear red, green and blue, separated by spaces | an array of three floats | `color`, `color-swatch`, `color-label`, `color-popup`, `color-area`, `color-hue`, `color-cursor`, `color-code` (`invalid`) |

- **Typing** is taken on Enter or when the field loses the keyboard. The unit may
  be typed after the number; another unit is refused, not converted. Escape
  restores the field.
- **Up and Down** change a number by `ui_step`, 1 by default. **Dragging** a label,
  axis or unit sideways changes it by one step every four pixels.
- **One gesture is one action.** The form follows a drag and the action is emitted
  once, at its end. A policy that answers an action with one document command
  therefore gives one undo step for each drag.
- **Precision.** Numbers are `f64` from the typed text to the action. A step keeps
  the decimals of the value and the step, so 0.1 and 0.2 make 0.3.
- **An empty limit** is no limit, so one row template can bind `ui_min`, `ui_max`
  and `ui_step` for rows with and without them.
- **Refused text** changes neither the form nor anything else. A message below the
  field says why, and the field has the class `invalid`. A colour code that is no
  colour is marked in the same way. The stored value has to match the element,
  or the field raises `control-invalid`.
- **`ui_whole="true"`** takes only whole numbers, up to 2^53 - 1, the largest `f64`
  holds exactly. Edit larger ones, such as entity ids, as text.
- **`ui_axes`** names the parts of a vector; it is `X Y Z` by default. A vector with
  `ui_axes="R G B"` on a colour's field edits its exact components.
- **Colours** are linear, as USD stores them. The picker rounds to six decimals,
  shows `#rrggbb` codes and has no transparency; use a `<slider>` for that.
- The test commands address the parts as `<id>.value`, `<id>.x` (the axis in lower
  case), `<id>.shade`, `<id>.hue` and `<id>.code`.

The editor scene test `scenes/tests/runtime_ui_numbers/runner.usda` covers these
elements, their negative cases and the undo of a drag.

### Charts

`<chart tag:ui_chart="id">` draws recent signal history. The surface manifest
declares each chart under `charts`:

```json
{ "id": "height", "window_s": 20,
  "series": [ { "prim": "/Scene/Probe", "signal": "position.y", "label": "Height", "color": "accent" } ],
  "reference": { "value": 40, "label": "Release check" },
  "markers": [ "probe.mark" ], "y_min": 0 }
```

A chart has up to sixteen series (the points of all of them fill one 32 KiB GPU
uniform; for more signals use more charts on one time axis), each a prim path and a recorded signal path
from the signal registry (`ListSignals`), and a window of simulation seconds
ending at the newest sample; without `window_s` it shows everything recorded. Series share the chart's unit. `color` names a
theme colour (`accent`, `ok`, `caution`, `danger`, `text`, `muted`);
series without one take the first four of those in order, then the theme's plot
colours. `reference` draws a dashed horizontal line. `markers` names telemetry events
(`emit(...)` in Rhai) that are drawn as vertical lines at their simulation time.
`y_min`/`y_max` fix axis limits; omitted ones follow the visible data and the
reference. A chart that follows its newest samples holds the value axis still
while the data moves inside it: the limits are round, grow with headroom when a
value leaves them, and are fitted again when the data needs less than a quarter
of them. Until the samples span the window, the axis covers at least 0.1 % of
the values' magnitude, so a tiny drift does not look like a cliff.
`lunco_viz_core::SteadyRange` owns this rule. A surface with a workspace declares no charts.

Further options change how the values are drawn. `y_include` names two values the
axis always covers, `log_y` makes it logarithmic (values up to zero are gaps),
`unit` (`symbol`, `scale`, `offset`) draws `v * scale + offset`, `line_width` is
in logical pixels, `dashed` belongs to one series, and `show_latest` writes the
newest value of a single line in the plot (`chart-axis-latest`).

Three options let the user work with a chart. The first two need an
`interactive` surface:

- `"interactive": true`: the wheel zooms the time axis at the pointer, a drag
  moves it and a double click shows the authored window again. With the plot
  focused, Up and Down zoom, Left and Right move and Home shows the newest
  samples. A line follows the pointer, and the time and each series' nearest
  sample are written in the plot. The value axis follows the visible data. The
  view stays within the samples the signal registry still holds and
  follows the newest sample again when it reaches it.
- `"accepts_signals": true`: an element with `tag:ui_signal_prim`,
  `tag:ui_signal` and optionally `tag:ui_signal_label` can be dragged onto the
  chart. The added series has a legend entry that removes it when pressed. Such a
  chart may start with no `series`. A full chart, or one that already shows the
  signal, refuses it. `SetRuntimeUiChartSignals` replaces the added series.
  A drag that begins on something else, such as a row of a tree panel, carries
  the signal its owner puts in the resource `RuntimeUiHeldSignal` when the drag
  begins; the resource is emptied when the button is released.
- `"time_axis": "name"`: charts of the surface that name the same axis share the
  time span and the cursor. They need the same `window_s`.

Zoom, cursor and added series last until the scene closes.

A plot the user makes is in no manifest. Its owner publishes it as the same
definition with `RuntimeUiCharts::publish`, and the template of the surface draws
it with the same `<chart>`. Such a chart can also draw against a signal instead of
time, mix units, mark a picked time and give a series an exact colour. The owner
answers the requests in `RuntimeUiChartFeeds` and applies the user's edits, which
arrive as `RuntimeUiChartSignalEdit` and `RuntimeUiChartPicked`.

The surface asks `ChartFeeds` (`lunco-exposure-core`) for the series. The
application feeder (`lunco-luncosim-exposures`) resolves each prim in the
mounted scene, snapshots its history when the requests, scene or recorded
signals change (at most at the exposure cadence) and decimates it on the async
compute pool to at most 256 points that keep each bucket's minimum and maximum.
A zoomed chart asks for its own span, so it gets the detail of that span.
The plot is one `MaterialNode` drawn by `assets/shaders/runtime_ui_chart.wesl`:
lines, gaps for non-finite samples, a grid, the reference line and markers, so
it resizes with its node and costs one draw call. The legend and the axis
labels (the top and bottom of the axis with the unit, and the window) are text
nodes. The stylesheet lays out the chart (`flex-direction: column` and a size)
and styles `chart-legend`, `chart-series`, `chart-reference`, `chart-plot` and
`chart-axis` (`chart-axis-max`, `chart-axis-min`, `chart-axis-span`); series
and the reference line colour their own legend entries. A series whose prim or signal is missing raises
`binding-source-missing`, and one in another unit `value-dropped`; neither is
drawn, and its legend entry has the class `undrawn`. The interactive parts have
the classes `chart-cursor`, `chart-readout`, `chart-readout-time`,
`chart-readout-value` and `chart-signal-drag`; an added legend entry has
`added`, and a chart with a signal held over it `drop-target` or `drop-refused`. `InspectRuntimeUiCharts` reports what each chart shows. The editor scene
test `scenes/tests/runtime_ui_chart/runner.usda`
(`assets/scenarios/tests/runtime_ui_chart.rhai`) checks a falling probe, the
negative cases, resizing and the frame time with six charts;
`runtime_ui_chart_explore` checks zoom, pan, the cursor, a shared axis and
dropped signals with real input.

### Surfaces with several copies

An application surface with `"instances": true` is shown once for each copy its
owner names with `RuntimeUiInstances::set`: one for each plot, say. The copy
`name` of surface `plots` is the surface `plots-name`, with that exposure namespace
and, in a `dock_panel`, that panel. A surface with instances declares no pages,
charts or dock tab. The plot sheets are the example: `plots` has one copy per
open plot or signal grid tab and `graph_hud` one window per graph HUD, each with
a collection of cells whose `<chart tag:ui_chart="{chart}">` names a chart the
owner published (`crates/lunco-viz/src/plot_sheets.rs`). A crate that has
curves of its own for a plot does not draw a second chart: it publishes them as
a `PlotOverlay` and answers the chart feed's requests for its source names,
as the Modelica Graphs tabs do for the runs of an experiment.

### Tables

`<table tag:ui_table="id">` shows the rows of one data source under a header.
The surface manifest declares each table under `tables`:

```json
{ "id": "plots", "source": "plots", "empty": "No plots surveyed yet",
  "row_action": "plot.open",
  "columns": [
    { "field": "name", "header": "Plot", "width": "8rem" },
    { "field": "crop", "header": "Crop" },
    { "field": "harvest", "header": "Yield t/ha", "width": "7rem", "align": "end" } ] }
```

`source` is one of the surface's `data_sources`; the Twin publishes its rows
with `SetRuntimeUiDataSource`, or an engine producer writes them as an array of
maps under that name in the surface's `EngineExposures` namespace. Published
Twin rows win. A table has 1 to 12 columns, each a row field and
header text, with an optional width (`px`, `rem` or `%`; columns without one
share the rest) and alignment (`start`, `center`, `end`). The last column may
have the width `fit`: its texts are never cut, and the body scrolls sideways when
the widest one does not fit. `empty` is shown while
the source has no rows or has not been published. A publication over the data
source limits is rejected: the rows already shown stay and a `data-rejected`
diagnostic names the source until it is published within its limits. A row has
at most 32 fields and a value 2048 characters. A source that only tables show
holds up to 10,000 rows and 4 MiB; every other source holds 128 rows and
256 KiB, because all its rows become UI nodes.

A script value holds at most 64 KiB of text, so a script publishes a long list
in parts: the first part replaces the rows and the next ones set
`merge: true`. A merged row whose key is already published takes that row's
place, and the others follow the last row. Use `merge` also to change a few rows
of a long list or to add lines to a log; publishing 5,000 rows again costs one
long frame.

Only the rows in view, a few on either side and the focused row exist as nodes.
Every row therefore has the height of one line in the stylesheet's
`table-row` and `table-cell`, and a text wider than its cell is cut.
Focus and selection belong to a row's key and stay with it through scrolling
and publication until the row is gone. Every row is a control: Tab, the pointer
and the View → HUD controls menu focus it; Up, Down, Page Up, Page Down, Home and
End move between rows and scroll the focused row into view; Enter, Space or a
press selects the row and emits `row_action` with the row's `key` and the
`table` id. The body scrolls with the wheel.

A search field drives a table with `tag:ui_table_keys="<table id>"` on the text
input of the same surface. The keyboard stays in the field: each publication
selects the first row, Up, Down, Page Up and Page Down move the selection, and
Enter activates the selected row. `ui/navigation.html` is an example.

`"row_class": "state"` adds the class `table-row-<value>` for each row's `state`
field, for example to colour errors. `"follow_end": true` is for logs: while the
last row is in view, new rows keep it in view; after the user scrolls up, the
table stays where it is.

`"live": "notes"` is for a long table whose values keep changing. It names a
second data source of the surface. The owner publishes the rows once, and to the
live source only rows with a `key` and the column fields that changed; a field
given there replaces the row's own. An engine owner reads
`RuntimeUiTableViews::keys(namespace, table)` for the rows the table has mounted
and publishes values for those only, so the work per update follows what is on
screen and not the length of the list. A script reads the same rows as
`mounted_rows` of `InspectRuntimeUiTables`.

The stylesheet lays out the table (`flex-direction: column` and
a size, or `flex-grow` with `min-height: 0px`) and styles `table-header`,
`table-heading`, `table-body`, `table-row`, `table-row-odd`,
`table-row-selected`, `table-cell` and `table-empty`. A property that no rule
sets any more keeps its value, so give `table-row` and `table-cell` a value for
everything `table-row-selected` changes. `InspectRuntimeUiTables` reports the
headings, the number of rows, the keys of the mounted rows and of those in view,
the cells of those in view and the classes of the first one, the scroll offset and its limits,
the focused row and the selected one. A surface with a
workspace declares no tables. The editor scene test
`scenes/tests/runtime_ui_table/runner.usda`
(`assets/scenarios/tests/runtime_ui_table.rhai`) checks the empty state, 5,000
rows, scrolling, focus and selection, the row action from pointer and keyboard,
and the rejected publication.

### Trees

A table with `"tree": { "selected": "chosen", "menus": "menus" }` shows its rows
as a tree. The rows come in the order they show, a branch before what it holds,
and a closed branch leaves out what it holds, so a branch can load when it opens.
These fields of a row are the tree's own; all but `key` may be missing:

| Field | Meaning |
|---|---|
| `key` | names the row |
| `depth` | how many branches it is inside |
| `open` | `true` or `false` for a branch; without it the row is a leaf |
| `menu` | the `list` of its menu items |
| `rename` | the text that editing its name starts with |
| `drag` | `true` when it can be dragged |
| `hint` | shown while the pointer rests on it |

`selected` is a data source whose rows' `key` names the selected rows, the one
chosen last at the end; a new one scrolls into view. The items of `menus` have
`key`, `label` and `list`. Both belong to the owner of the tree: a press selects
nothing by itself. `row_action` is required and has the parameters `tree` (the
namespace), `table`, `row` and `act`:

| `act` | Sent by |
|---|---|
| `press` | a click, Space |
| `add` | the same with Shift or Ctrl |
| `open` | a double click, Enter |
| `toggle` | the sign of a branch, Left and Right |
| `menu` | an item of the menu that a right click, a long press or the menu key opens, with its `key` |
| `rename` | Enter in the name, which F2 edits, with the new `value` |
| `drag` | the pointer moving with the button down |

Up, Down, Page Up, Page Down, Home and End move between rows as in a table. Left
also goes to the branch a row is in and Right into an open one. Escape leaves a
name as it was. `RenameRuntimeUiRow {tree, row}` edits a name as F2 does. The
column header is hidden when no column has a `header`. Style `table-sign` and
`table-rename` besides the classes of a table. `InspectRuntimeUiTables` adds the
`chosen` rows and the one in `renaming`. The editor scene test
`scenes/tests/runtime_ui_tree/runner.usda` checks all of this with real input.

An application panel that is one tree uses `lunco_ui::add_tree_panel(app, panel,
menus, handler)`, `ui/tree_panel.html` and the manifest entry of `entity_list`.
Its owner hands all rows to `TreePanels::show` when they change or
`wants_rows` says that the panel appeared, and the selection to
`TreePanels::select`, both before `TreePanelSet`. A tree whose notes keep
changing gives its rows without notes, declares `"live": "notes"` on its table
and hands the notes of the mounted rows to `TreePanels::set_notes`; text beside
the rows that changes without them goes to `TreePanels::set_text`. The Signals
panel does so. Folding, searching, opening
the branches around a new selection and dropping the rows of a hidden panel
happen there. `handler` is told what the user did (`TreeAct`), and
`ActOnTreeRow {tree, row, act, value}` does the same from a script; a row, act or
menu item that is not there is refused. A panel that shows different trees changes
their menus with `TreePanels::set_menus` before `show`; the Twin panel does so.
`scenes/tests/editor/tree_panels/tree_panels.usda` checks Entities, Prims and Twin.

### Diagrams

`<diagram tag:ui_diagram="id">` shows nodes and wires the user can select,
move, connect and delete. The surface manifest declares each one under
`diagrams`:

```json
{ "id": "cooling", "nodes": "parts", "wires": "pipes",
  "edit_action": "cooling.edit", "select_action": "cooling.select",
  "menu": { "action": "cooling.menu", "node": "part_commands", "canvas": "canvas_commands" },
  "kinds": {
    "pump": {
      "template": "ui/part.html", "width": 150, "height": 90,
      "ports": [ { "id": "in", "x": 0, "y": 45 }, { "id": "out", "x": 150, "y": 45 } ],
      "icon": [
        { "outline": { "ellipse": [98, 27, 36, 36] }, "stroke": "text", "stroke_width": 2 },
        { "outline": { "polygon": [[108, 34], [132, 45], [108, 56]] }, "fill": "ok" } ] } } }
```

`nodes` and `wires` name two of the surface's `data_sources`, whose rows the
Twin publishes with `SetRuntimeUiDataSource`. A node row has `kind`, `x` and
`y` (its top left corner) and the fields its kind shows; a wire row has `from`
and `to`, each `<node key>.<port id>`, and may have a `color`. One diagram unit
is one logical pixel at zoom 1. A kind gives:

- `width` and `height`, and `ports` measured from the top left corner;
- `template`, HTML filled with the row's fields as properties. It may hold a
  `<chart>` of the surface;
- `icon`, vector shapes drawn over the HTML in order: `line` and `polygon` list
  points, `box` and `ellipse` are `[x, y, width, height]`. Colours are the
  chart colours: `accent`, `ok`, `caution`, `danger`, `text` and `muted`, and
  those of a wire: `input`, `output`, `signal`, `physical` and `mechanical`;
- `picture`, `[x, y, width, height]` of the picture a row names in its field
  `picture`. Without it the picture keeps its own size and starts at the
  node's corner. A picture has shapes, images and texts, which
  `.diagram-picture-text` styles except for their size and colour;
- `css`, the fields the stylesheet reads as `var(--ui-<field>)`;
- `behind`, for a frame drawn under wires and other nodes;
- `inert`, for a node that is only its picture: nobody can select or move it;
- `resizable`, for a node the user sizes by its lower right corner;
- `far`, the row field with the colour of a plain box that stands for the node
  while it is outside the view or too small to read. Its HTML and icon exist only
  near the view, so a diagram of thousands of nodes stays affordable.

A node's HTML is mounted only to lay it out. Its boxes and texts are then drawn
together with those of the other nodes, and its elements are removed; they are
mounted again when the row, the template or the stylesheet changes. This needs
nothing from the author. An element that is more than a box or a text stays
mounted with its whole node and costs time in every frame: a `<chart>`, an
image, a control, a gradient or shadow, corners of different radii, and any
element with a tag besides `class`.

The stylesheet sizes the element with `overflow: clip` and styles
`diagram-node` and `diagram-node-<kind>`, the box behind a node's HTML.

Nodes that differ in more than their fields say so in their rows. A node row may
give its own `width` and `height`, and `carried_by`, the key of a frame that
moves it along. `ports` names a source with the ports of single nodes: `node`,
`port`, `x`, `y`, and optionally `label`, `color`, `shape` (`dot`, `diamond` or
`none`) and the kinds of connection it `gives` and `takes` as words. A wire may
have `arrow`, `route`: `direct` and a `label`; the `points` it bends at, as
`x,y x,y` in diagram units; a `width` relative to the other wires; and `smooth`:
`true` for a curve. Its `color` is a name from the list above or `#rrggbb`. One
whose ends are node keys is a dashed link that cannot be selected.

`labels` names a source keyed by wire with its `text`, whether it is `active`,
and `flow`: `forward` or `back` for marks that move along the wire. It is for
values that change while the wires do not. The shader moves the marks, so a flow
costs nothing between two changes. `trace` dims what the selection is not
connected to, and `feedback_over_nodes` leads wires back to an earlier node over
the cards. `wire_stub` is the length of the first and last piece of a wire
without `points`, and `zoom_max` the largest zoom, which `tag:ui_zoom_max`
replaces while the diagram is shown; a diagram in small units sets both.
When the menu source for nodes has rows with a `list`, each node row names its
own in `menu`.

The rows belong to the Twin. The left button selects, moves nodes, draws a wire
from port to port and spans a selection box; Delete removes the selection. An
edit emits `edit_action` with `diagram` and:

| `edit` | Parameters |
|---|---|
| `move` | `nodes`: a list of `key`, `x`, `y` |
| `resize` | `node`, `x`, `y`, `width`, `height` |
| `connect` | `from`, `to`: `<node key>.<port id>`; `points`: a list of `x`, `y` where the user bent it |
| `bend` | `wire`, `points` |
| `delete` | `nodes` and `wires`: lists of keys |

A user bends wires only with `bends`, by dragging the handles of a selected one.
When a node moves, the pieces of a bent wire next to it keep their direction.
`tag:ui_snap` gives the step of a grid for nodes and bends. A move, size, bend or
deletion shows at once and a connection only when its wire is published. The Twin answers by publishing the source again: with the change to
confirm it, or with the rows as they were to refuse it. Without `edit_action`
the diagram is read-only; `tag:ui_editing` limits it to moving nodes (`layout`)
or to nothing (`none`). A double click emits `open_action` with the `node`.
The element's own tags go with every action. `select_action` reports the selected `nodes` and
`wires` whenever they change. A right click opens the menu for a node, a wire or
the empty canvas; its rows have `key` and `label`, and choosing one emits the
menu's `action` with `key`, `diagram`, the `node` or `wire`, and the place as
the texts `x` and `y`. A row with `opens` leads to the rows with that `list`, as
in any `<menu>`. The wheel zooms, the middle or right button pans and
Home fits the diagram. Publishing rows keeps the view and the selection, and
waits for a gesture to end.

A row of an unknown kind, without a finite place, or with an end that is no
port raises a `value-dropped` diagnostic that names it; the other rows are
drawn. Publish new nodes before their wires, and remove wires before their
nodes. The data source limits apply, so a diagram has at most 128 nodes and 128
wires.

Boxes, icons, wires and text are drawn at their size on screen; what stays
mounted in a node is scaled and softens at a high zoom. Text is drawn above every node, so
overlapping nodes both show theirs. A surface with a workspace declares no
diagrams. `InspectRuntimeUiDiagrams` reports the places of nodes, ports and
wires in window pixels, the zoom, the selection and the text sizes. The element
is `crates/lunco-ui/src/diagram.rs`, with its shapes in `diagram_draw.rs`, the
nodes' HTML in `diagram_html.rs` and all text in `diagram_text.rs`; it
uses the scene, viewport and tools of `lunco-canvas` and knows no document type.
An application panel publishes its rows as facts instead. It asks its diagram
through `RuntimeUiDiagrams` to fit, show a node, restore a view or select, reads
from it where the diagram is and what it looks at, and gives `RuntimeUiPictures`
the pictures its rows name. It can also tell what the pointer rests on: `hovered`
gives the key of that node or wire, and `set_hint` the text of its tooltip. The editor scene test
`scenes/tests/runtime_ui_diagram/runner.usda`
(`assets/scenarios/tests/runtime_ui_diagram.rhai`) drives every gesture with the
pointer and keyboard, a refused move and size, and a row of an unknown kind.

### Code editors

`<code id="…" tag:ui_code="name" tag:aria_label="…" />` shows a text to read,
select and edit. The text belongs to the Rust owner of the panel, which opens it
under that name in the resource `RuntimeUiCodeTexts` and keeps it as long as it
is needed; the element shows it while it is on the page, so caret, undo history
and scroll place survive a hidden panel.

```rust
texts.open("notes", RuntimeUiCodeText::new(source, CodeOptions::default()));
```

`CodeOptions` says whether it is only read, breaks long lines, copies the
indentation, its scale, and its `CodeLanguage`: the words, comments and quotes
to colour. The owner compares `revision()` to notice typing, replaces the text
with `set_text`, which keeps the caret and can be undone, and gives the lines
messages with `set_marks`; `CodeMark::of` makes one of a diagnostic. Marks
follow their lines while the text is edited.

Only the lines in view have elements, so the length of the text hardly costs
anything. Size and frame come from the class `code`; `form_controls.css` lets it
fill the panel. The font is the application's monospaced one.

The keys are the usual ones: Ctrl+A, C, X, V, Z, Y and Shift+Z; Ctrl+F searches,
F3 and Shift+F3 go on, Escape ends the search and then leaves the editor; Tab
and Shift+Tab indent; Ctrl with +, − or the wheel changes the scale and Ctrl+0
resets it. With `tag:ui_action` Ctrl+Enter reports that action with the
parameter `text`. A button gives the same commands through
`EditRuntimeUiCode { surface, id, command }`, and `SelectRuntimeUiCode` goes to
a line and column. `InspectRuntimeUiCode` reports text, caret, lines in view,
marks and search to a test; `TypeRuntimeUiNode` types into the element.

A panel with several tabs shows one page in the tab that is worked in: the egui
instance panel calls `tab_page::leave_room` and the publisher asks
`tab_page::shown` which tab that is. The Modelica source, `assets/ui/modelica_code.html`,
and the generic source editor, `assets/ui/source_editor.html`, work this way.
A page needs nothing of the dock painted over it, so it shows in a docked tab
and in a floating host that a perspective keeps over the scene
(`viewport::SceneHost`); any other floating window says to dock the tab.

### Twin-authored tabbed workspaces

Use a manifest `workspace` on one runtime surface when several page templates
belong to the same working area. The surface `id` is the single geometry,
drag/resize, and persisted-layout owner. Its shell template authors the tab
controls and declares the page host node with the configured `id`; each page
keeps its own HTML template, stylesheet, exposure `namespace`, bindings,
collections, data sources, and dropdowns. The runtime replaces the host's page
child when the selected Twin setting changes, without replacing or
repositioning the shell.

The workspace lists a `default_page` and two or more pages. Each page has a
stable `id`. Prefer one workspace `selection_setting` that stores the selected
page id as Twin text; Rhai owns the route action and writes that key, and the
runtime mounts the matching authored page. If the setting is absent or names
no declared page, the runtime uses `default_page`. Older workspaces may retain
per-page boolean `setting` fields, but a workspace cannot mix both selection
contracts. A shell tab control may set `tag:ui_tab_id` to a page id; the runtime
adds the CSS class `is-active` to the selected control. The button's
`on_press`, `tag:action`, and other parameters remain Twin-authored. This keeps
layout identity and composition in the generic runtime while page copy,
content, styles, data, and process rules stay in the Twin.

```json
{
  "id": "factory-workspace",
  "template": "ui/factory_workspace.html",
  "stylesheet": "ui/factory_workspace.css",
  "namespace": "factory-workspace",
  "workspace": {
    "host": "workspace-page",
    "default_page": "recipes",
    "selection_setting": "ui.factory_page",
    "pages": [
      {
        "id": "recipes",
        "label": "Recipes",
        "template": "ui/recipes.html",
        "stylesheet": "ui/recipes.css",
        "namespace": "factory-recipes"
      },
      {
        "id": "materials",
        "label": "Materials",
        "template": "ui/materials.html",
        "stylesheet": "ui/materials.css",
        "namespace": "factory-materials"
      }
    ]
  },
  "placement": {
    "mode": "window",
    "anchor": "top_left",
    "offset": [254, 58],
    "width": 900,
    "height": 820
  }
}
```

Page IDs and namespaces must be unique. The selected page's exposure must be
visible for the shell to mount. Runtime UI forms remain Twin-scoped, so a page
switch recreates its HUI controls and reapplies retained form values. Keep
secondary pickers and modal workflows as separate surfaces when they need to
overlay the working page.

### 3. Style the contents

Flair is CSS-like and maps properties to Bevy UI components. The practical
surface subset includes:

- `display`, flex layout, supported grid layout, absolute positioning,
  dimensions, `margin`, `padding`, and gaps;
- borders, radii, backgrounds, colors, opacity, z-order, and transforms
  (never to enlarge text; see [units and interface scale](#units-and-interface-scale));
- text size, weight, color, alignment, and inherited font properties;
- `#id`, type, class, descendant/child, state selectors such as `:hover` and
  `:active`, `@import`, custom properties, `var(...)`, transitions, and
  keyframe animations.

Keep the outer rectangle in the manifest and use CSS for the contents of that
rectangle. Size the contents from the theme: `apply_runtime_theme` writes the
`lunco-theme` colours, spacing (`--space-item`, `--space-panel`,
`--button-padding-x/y`, `--titlebar-height`), radii (`--radius-window`, `--radius-button`,
`--radius-panel`) and text sizes (`--font-display` … `--font-code`) into each
surface root when it mounts and when the theme changes, and
`sync_runtime_rem_size` sets Bevy's `RemSize` to the theme's body text size, so
`rem` is the type scale. The theme stylesheets are the only source of these
values (see `crates/lunco-theme/README.md`). For a value that changes at runtime, expose a property and consume
its explicitly selected `--ui-<property-name>` custom property (`"css": true`
on the manifest binding):

```css
#status-root {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 12px;
  background-color: var(--panel-background);
}

#status-state {
  color: var(--ui-state-color);
}
```

The bridge projects bound values to HUI template properties. A binding with
`css: true` additionally writes a CSS variable named `--ui-<property-name>`
(underscores become hyphens). Text-only bindings and properties bound by their
name never enter the CSS token stream. A stylesheet that reads a variable
nothing defines raises `style-variable-unknown`, naming the file and the
variable: the theme, a `--name:` declaration in the stylesheet or a file it
imports, and the manifest's `css` bindings and `css` row fields define them. Mapping
values can themselves be CSS values, for example `var(--accent-color)`.
HUI property declarations need a nonempty initial text value to register the
property. The producer may subsequently project an empty string; an empty
declaration is omitted by the template parser and cannot receive a root binding.

Collection definitions may list scalar row fields in `css`, for example
`"css": ["min_height"]`. These fields retain their ordinary template
values and also publish inherited `--ui-min-height` CSS custom properties
on that row. Flair consumes these in the stylesheet; dynamic layout does not
use HUI inline style attributes. Undeclared row text never enters CSS.
The dataset policy supplies collapsed/expanded card minimum heights through
that same row CSS boundary, so scrolling collections retain readable controls
and source details instead of compressing each card's contents.

The runtime retains HUI's compiler style context outside its active style
system. Property updates restore that context for the public HUI compiler,
flush dynamic text/tags/actions, and retire it before style application.
Flair remains the only rendered style owner; collection controls therefore
update their semantic action with their label, including Cancel and Retry.
The context is an entity-owned component and retires with its presentation tree.

The Update-phase style handoff follows HUI Build, exposure compilation, surface
interactions and collection reconciliation, then precedes HUI Style. It assigns
selector names and caches/removes runtime `HtmlStyle` before HUI can apply its
inline defaults to retained nodes. Flair prepares and applies CSS in PostUpdate;
an Update ordering edge to a Flair set does not order that later schedule.
Non-runtime HUI templates retain their inline styles. The low-level
`hui_rebuild_preserves_retained_runtime_styles_only` regression exercises the
real HUI style system and the shared production handoff configuration.

Authored HUI nodes use stable `id` attributes and `#id` selectors. Class
selectors come from `tag:class="a b"`, which the runtime maps to Flair's
`ClassList`. A plain HTML `class` attribute is not a class: HUI 0.8 parses it
as an unknown style property and rejects the template.

### 4. Publish capabilities

An engine producer resolves authoritative state and writes generic values:

```rust
let mut ui = exposures.writer("mission-status");
ui.visible(has_mission);
ui.property("title", mission_title);
ui.property("state", state_label);
ui.property("state_color", "var(--ok-color)");
```

Schedule the producer with one of the two gates of `lunco-exposure-core`
instead of writing its condition by hand:

```rust
// Live values: at most once per exposure period (`EXPOSURE_UPDATE_HZ`, 20 Hz).
app.add_systems(Update, publish_joints.run_if(lunco_exposure_core::publication_due()));

// Values that all come from resources: only when one of them changed, and
// while the namespace has nothing published (at the start, after a scene change).
app.add_systems(
    Update,
    publish_workspace.run_if(lunco_exposure_core::republish_when!(
        WORKSPACE; WorkspaceResource, ModelicaDocuments, WorkbenchSnapshot
    )),
);
```

A publisher behind `republish_when!` does not run while idle. Name every
resource the publisher reads; when it also has a visibility condition, name
`WorkbenchSnapshot`, so that showing the panel publishes. A producer with inputs
the macro cannot name, such as queries, keeps its own fingerprint in a `Local`
under `publication_due()`. So does one whose result depends on time: a
publisher that calls `RuntimeUiForms::follow_application` releases a field the
user has just changed only on a later run. Discrete lifecycle facts should use an event
observer. The preparation
owner compares the complete typed facts, telemetry, derived vessel data and
caller identity before admitting work. Equal snapshots retain their published
view; advancing the caller's time sample or sequence alone does not rerun a
data projection. Clocked animation belongs to the presentation owner. Policy
generation, source lifetime, caller route/phase/clock/producer and changed
inputs still admit a fresh projection. The immutable admitted snapshot is
shared with its worker and is retired with its surface or scene.
Camera status uses event observers. `EngineExposures.revision` advances only when a complete surface
changes (including its preparation state) or is retired; it is not a frame counter.

`lunco-luncosim-exposures` captures immutable facts and typed caller context,
then evaluates pure visibility and property policies through shared bounded
async admission. Headless and windowed consumers use this same path. The owner
retains one job plus the latest pending input per surface, and atomically commits
validated results. Policy generation, active source revision and subject identity
fence stale completions; closing a Twin retires its surfaces immediately.
Existing ready samples remain available during continuous refresh, and a
stage edit or policy reload in the same scene re-prepares every surface while
its last values stay mounted; only another scene root resets them. New surfaces
or replaced identities start `pending`, hidden with no properties. Invalid
policy results become `failed`, with an error and no partial view. Such failures
remain terminal until the source or identity changes. Native synchronous domain
producers publish `ready` views through the same registry.

Participant output capture copies sampled scalar values in live slot order and
shares one immutable name array per port layout with the worker. Samples retain
their original names through value changes, removal and compaction. The authored
public-name set accompanies each participant.
The worker constructs the ordered `outputs` and `public_outputs` maps from
that capture. A later port write, removal or scene replacement cannot change
the values supplied to an admitted invocation. Unsampled ports appear in neither map.

Only owned values and pure hook registrations leave the application thread.
The native host uses workers; wasm currently schedules the same kernel as a
cooperative local task. Neither path changes simulation clocks or permits UI
completion to choose an authoritative simulation transition.

The registry and authored metadata caches follow the shared
[scene resource lifetime contract](61-scene-lifecycle-and-teardown.md).
Namespaces default to scene lifetime, with application retention declared at
the producer through `retain_across_scenes`.

The runtime-surface producer keeps authored USD metadata behind its existing
active-root and `UsdStageRevision` cache. That includes surface membership,
program source metadata, per-participant declared public output names,
participant membership and authored telemetry descriptors. Component membership,
parent, identity and descriptor changes invalidate the derived inventories;
unchanged simulation components share immutable participant captures across
publications. Telemetry samples, changed participant outputs, simulation status
and Rhai policy results remain live at the bounded publication cadence. Do not reread composed USD to
rebuild those static facts on each publication or add a second revision owner.
Public output projection resolves that authored name set through
`PortMap::slots_for_names` and reads the selected live samples in map order.
Missing or unsampled names produce no value. The complete output map remains
available to policy alongside this subset; scalar values retain their exact
`f64` representation. Selection needs no retained handles or second index.

The render-world readiness acknowledgement keeps its derived set of visible
required namespaces at that same revision boundary. Stable frames therefore
reuse the set while still querying live `RuntimeUiSurface` roots and extracted
UI nodes; a changed exposure revision rebuilds the visibility set before the
next acknowledgement.

Use `ReadExposures` when inspecting a running session or building another
consumer:

```sh
curl -s -X POST http://127.0.0.1:4101/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"ReadExposures","params":{"surface":"mission-status"}}'
```

The response contains `revision` and each surface's `state` (`pending`, `ready`,
or `failed`), `error` (a diagnostic on failure, otherwise unit), `visible`, and
typed properties. Consumers wait for `ready` before reading prepared properties,
and can retain their view while the revision is unchanged. Inspect `failed`
rather than repeatedly waiting for an invalid policy.

## Placement and workbench coexistence

Runtime surfaces draw on `WorkbenchEguiHost` by default. On desktop,
`"overlay": true` draws a visible surface on the shared
`WorkbenchOverlayCamera` above dock panels. The two passes share the main
texture and the workbench uses measured overlay bounds to route pointer input.

The four placement modes are:

| Mode | Use |
|---|---|
| `viewport` | Full-window overlay, useful for HUDs that frame the 3D scene. |
| `panel` | The surface is a dock panel of its own, declared without Rust or egui. See [HTML dock panels](#html-dock-panels). |
| `dock_panel` | Surface aligned to a workbench panel that another owner registers, using its authoritative `PanelRects` rectangle and an optional logical-point `inset`. |
| `window` | Fixed logical-point rectangle anchored at a window corner or center, with an offset and explicit width/height. With `"fit_content": true` the height follows the content. |

A window that sets `"fit_content": true` is as tall as its children need, and
no taller than its authored `height`; a child with `overflow-y: scroll` counts
with all it holds, so the window grows until the limit and scrolls after it.
The height is measured from the laid out children whenever one of them changes
size, so the template needs no fixed height and the owner publishes none. It
cannot be combined with `resizable`, where the user chooses the size.

Rust that needs to know where a surface is reads the resource
`RuntimeUiSurfaceRects`: `get(id)` gives the logical rectangle of a surface
that is mounted, visible and placed, and nothing otherwise. It changes only
when a surface or its visibility does, so a command handler or a change-driven
system can read it without a query of its own.

Set `interactive: true` only when the surface contains controls that should own
pointer input. A control becomes an input owner by declaring HUI
`on_press="callback"`; the runtime uses that explicit marker plus Bevy's
computed layout rectangle and registers it with the same scene/chrome press
latch as egui dock cards. An explicit pickable card also reserves its
rectangle. A non-modal viewport root leaves the rest of the viewport open
to scene clicks and camera drags.

The manifest owns the outer rectangle; CSS owns the internal layout. HUI
replaces a template root's `Node` while building, so placement is applied after
HUI and Flair have finished their authoritative style work. The runtime pins
the root's minimum and maximum size to the resolved rectangle and clips child
overflow at that boundary; authored profiles must fit their contents within
the registered size. The correction is change-detected for the initial build,
an actual resize, or a style rebuild — not a per-frame placement loop. During
startup, a zero-sized target is ignored until the primary window has valid
dimensions; this prevents top-center surfaces from appearing at a temporary
negative position.

The root of a collection's row template takes no `tag:` values of its row. Put
the element that has them in a plain `<node>`, as `assets/ui/menu_bar_tab.html`
does.

### HTML dock panels

New workbench panels are HTML by default. Write an egui `Panel` only when the
panel needs something this runtime does not provide yet, and state that reason
in the module documentation of the panel. Current reasons are a live
3D image or a tree. When a panel
moves to HTML, delete its egui implementation in the same change.

```json
{
  "id": "field-notes",
  "title": "Field notes",
  "namespace": "field-notes",
  "template": "ui/notes.html",
  "stylesheet": "ui/notes.css",
  "interactive": true,
  "placement": { "mode": "panel", "slot": "right", "group": "analysis" }
}
```

| Placement field | Meaning |
|---|---|
| `slot` | Home slot: `left`, `center`, `right`, `right_bottom`, `bottom`, or `hidden`. The first five are the names perspective policies use. |
| `group` | View-menu group: `builder`, `analysis`, `editor`, `lunica`, `other` (default), or `hidden`. |
| `perspective` | Optional perspective that shows the panel in its home slot without a policy placing it, and that opens when the panel is focused by id. |
| `closable` | Whether the tab can be closed; `true` by default. |
| `inset` | Optional logical-point margin inside the tab body. |

The surface `id` is the panel id and `title`, which is required, is the tab
title. Everything else is the same surface: bindings, collections, tables,
charts, actions and exposures work as they do in a window. Perspective policies
see the panel in `facts.panels` and place it by id beside compiled panels, and
saved layouts, the View menu and `FocusPanel` treat it like any other tab. A
panel can also be named by another surface's `dock_panel` placement.

The dock tab decides when the panel shows, so `overlay`, `setting`, `gate`,
`visible_in_perspective`, `dismiss_action`, `built_in_hud`, dragging and
resizing are rejected. A panel cannot float in a perspective; use a `window`
surface for that. An id owned by a compiled panel is rejected with the
`runtime-ui-manifest-invalid` fault. Paint the root with
`background-color: var(--dock-background)`, the fill behind every other tab;
without a background the scene shows through the tab. The body covers the whole
tab, so the root also sets its own padding.

`lunco-workbench-core::AuthoredPanels` carries the declarations from this
runtime to the dock and the state of each body back. While the HTML is not on
screen the dock paints the body itself: empty while the surface is prepared,
“Waiting for data” until something presents its namespace, and the diagnostic
reason when it cannot be drawn. Perspective composition and session restoration
wait until the active Twin's declarations are docked. An edited manifest
replaces a panel in place and keeps the user's tabs and splits; `TwinClosed`
retires the panels of that Twin.

`scenes/tests/workbench_html_panel` and
`scenes/tests/workbench_html_panel_invalid` are the acceptance scenes.

#### Moving an egui panel to HTML

Joint State, Command Deck, Console, Diagnostics, Change history, Modelica
Workspace, Welcome, Component Library, Spawn, Tools, Cinematic
and Programs are the reference. Their files are `assets/ui/{joint_state,command_deck,console,diagnostics,journal,modelica_workspace,welcome,component_palette,spawn,tools,cinematic,programs}.html`
with their stylesheets. `scenes/tests/engine_panels.usda` and
`scenes/tests/editor/scene_tool_panels/scene_tool_panels.usda` test them.

1. **Publish the data.** In the domain crate, replace the `Panel` with one
   system that writes the panel's facts to `EngineExposures`: texts, a `state`
   word for each case the panel distinguishes, and rows for lists. Use the old
   panel id as the namespace and call `retain_across_scenes`. Run it at 20 Hz at
   most, and only while `WorkbenchSnapshot::is_panel_visible`. Format numbers
   here; leave titles, hints and colours to the HTML.
2. **Turn buttons into typed commands.** Reuse the command the button sent, or
   add one in the domain crate that returns an error it can report.
3. **Register the surface** in the file of its feature under
   `assets/ui/surfaces/`, or in a new file named in the `parts` of
   `assets/ui/runtime_surfaces.json`, with the old
   panel id as `id` and `namespace`, `"owner": "application"`, `requires`, and a
   `panel` placement with the old slot, group and perspective. Saved layouts,
   perspective policies and tutorial anchors (`panel.<id>`) then keep working.
   A property takes the published value of its own name; a binding is for a
   `map`, a CSS variable or another name.
4. **Write the HTML and CSS.** Import `engine_panel.css` for the shared parts:
   `panel`, `panel-bar`, `panel-heading`, `panel-note`, `panel-button`,
   `panel-empty` and `panel-table`. Parts that show only sometimes use
   `tag:ui_show`. Buttons use
   `on_press="runtime_ui_authored_action"` with `tag:command` and
   `tag:arg_<field>` when the press is one command, else with `tag:action`.
5. **Route the actions** to the commands in `on_action` of
   `assets/scripting/tools/runtime_ui.rhai`. Return the result of `cmd`, so the
   user is told when the command fails. `scripts/check_ui_actions.sh` finds
   actions in the HTML that nothing handles.
6. **Delete the egui panel**, its registration and its view resource.
7. **Check it** docked, in each perspective that shows it, in every application
   that provides its capability, and by editing the HTML and CSS while the app
   runs. Add its behaviour to an authored scene test, and compare
   `InterfaceTimings` before and after with
   `scenes/tests/interface_cost/runner.usda`. Its `surface <id>` rows give
   the time of each projection of new values into that surface and, as
   `count`, how often its values changed: a count that grows while nothing on
   screen changes is a publisher without a gate. A row `surface <id> (<cause>)`
   is a projection that something else asked for (`visibility`, `placement`,
   `dock layout`, `gates`, `window layouts`, `workspace` or `theme`); such a
   row on every frame is a resource that is marked changed without changing.

The window World has no simulation components. A panel that asks "can this be
controlled" or "is this moving" reads the mirrored role, snapshot or port
replica, never the simulation's own component.

### Units and interface scale

Every length a surface author writes is a **logical point**: CSS `px` in
templates and stylesheets (font sizes, paddings, borders, gaps, radii) and the
manifest's `width`, `height`, `offset`, `inset`, `resize_min_size`,
`width_px` and `max_height_px`. One point is

```text
physical pixels per point = window scale factor × interface scale
```

The window scale factor is the operating system's (Bevy's
`Window::scale_factor`). The interface scale is the operator's single
preference, `workbench_appearance.interface_scale` in `settings.json`
(default `1.0`, which follows the system; range 0.5–3.0). Change it in
**Settings ▸ Appearance ▸ Interface scale**, with egui's Ctrl + / Ctrl −, or
with the `SetInterfaceScale { scale }` API command; all three edit and persist
the same value. There is no HUD-only scale. The interface scale is the user's
accessibility preference, not an authoring tool: a surface never fits itself to
a window with a scale factor, zoom or design size. The viewport decides the
layout through relative units and `@media` breakpoints; see the
[runtime UI skill](../../skills/runtime-ui/SKILL.md#stylesheet-capabilities-bevy_flair-09).

`lunco-workbench` owns the setting and publishes it as
`lunco_workbench_core::presentation::InterfaceScale`. The workbench applies it
as the primary egui context's zoom factor; `lunco-ui` applies
it as Bevy's `UiScale`, which Bevy folds into
`ComputedUiRenderTargetInfo::scale_factor` and `ComputedNode`. The egui chrome
and the retained HUD therefore measure in the same points, and:

- placement resolves against the live target in points
  (`physical size / (window scale × UiScale)`), so an authored window is
  shrunk and clamped to the real window at any scale;
- `runtime_ui_input_rect` returns points, which is the primary egui context's
  space used by the scene pick gate, dropdown anchors and keyboard focus;
- pointer drag deltas arrive in window points and are divided by `UiScale`
  once, so a dragged card follows the pointer;
- the scene-label overlay is an unzoomed egui context; label occlusion
  converts HUD rectangles with `runtime_ui_rect_in_window_points`;
- `InspectRuntimeHuds` reports each rendered surface's `rect` in points,
  its `scale` (physical pixels per point) and `physical_rect`, which is the
  `CaptureScreenshot` `region` for that surface; the payload's `ui_scale` is
  the live `UiScale`.

Placement is recomputed every frame from the live target, so moving the window
to a monitor with another scale factor, or changing the interface scale,
re-lays out every surface without a reload. Offscreen recording hosts have no
workbench and keep the system scale.

Use the workbench for the editor shell, docking tree, large inspectors, and controls that need semantics not provided by this small
runtime layer. Use runtime HTML/CSS for authored application or Twin
presentation that should change without recompiling Rust.

## Reloading without relaunching

On a native desktop session, the Bevy asset watcher reloads runtime UI assets:

| Edit | What reloads | Relaunch? |
|---|---|---|
| `assets/ui/*.html` | HUI rebuilds the affected retained surface tree. | No |
| `assets/ui/*.css` or an imported stylesheet | Flair reparses and reapplies the affected stylesheet. | No |
| `assets/ui/runtime_surfaces.json` or one of its parts | The manifest bridge replaces the registered surface roots and re-registers actions. | No |
| `assets/ui/runtime_fonts.css` | The stylesheet is reapplied; verify the font asset is available. | No, normally |
| Rust exposure producer or action observer | Requires a rebuild of the production binary and a controlled session replacement. | Yes |
| `ReloadShader` | Queues reload for active WESL assets only; bare engine paths resolve the canonical `lunco://` identity, explicit sources stay exact, and an empty path covers every loaded WESL asset. A missing active target fails visibly. | No, but unrelated |
| `RunScenario` | Hot-reloads Rhai policy only; it is not an HTML/CSS reload. | No, but unrelated |

Keep one production `luncosim` process while editing assets. For a rebuilt
binary, send the API `Exit`, verify the old process and port are gone, then
launch the new `target/debug/luncosim` with an explicit `--api PORT`. The
headless/server composition does not link the runtime UI or its file watcher.
On web, the normal static asset bundling/cache workflow applies; native file
watching is the fast authoring loop.

HUI's upstream limitation is relevant when templates are nested: reloading a
component template can temporarily break a higher-level template. Reload the
top-level surface template again if that occurs. Avoid recursive imports, keep
one root per template component, and do not manually write Bevy styling
components from Rust under a runtime surface; HUI/Flair will overwrite them.

## Performance rules

The runtime layer is designed to be cheap, but CSS does not make a large UI
free:

1. Keep templates small and retained. Prefer a few surfaces with stable ids to
   thousands of per-value nodes.
2. Publish only values a surface can read. Use `Changed<T>`, resource change
   ticks, revisions, and dirty flags before resolving a view model.
3. Let the exposure cadence coalesce continuous telemetry. Do not publish a
   string every render frame unless the presentation genuinely needs it.
4. Let identical values remain identical. The registry revision gate is the
   retained UI's invalidation boundary; do not introduce JSON hashing or a
   per-frame HTML rebuild.
5. Mount optional surfaces lazily through visibility and gates. A hidden
   surface has no HUI presentation tree; when exposure returns, the runtime
   creates a fresh root from the manifest so template-owned build state cannot
   survive a hidden transition. The bridge also destroys any retained root
   whose exposure or presentation gates turn off even if its lifecycle marker
   says it is currently unmounted; deferred HUI rebuilds must not leave a stale
   overlay visible after the authoritative exposure is false.
6. Prefer CSS custom properties and text replacement over rebuilding the
   hierarchy. Use transitions sparingly and measure large animations.
7. Profile the complete frame: runtime UI, egui, physics, terrain, and the
   renderer share the same budget. A fast HTML tree cannot compensate for a
   GPU-bound scene.

## CSS and font limitations

This is a minimum native UI language, not full CSS. Current Flair limitations
include:

- no browser DOM, JavaScript, networking, or browser layout engine;
- no full CSS standards guarantee; unsupported properties are reported or have
  no effect rather than being polyfilled;
- one stylesheet per styled subtree; use `@import` for shared rules;
- no global stylesheet, and `!important` is detected but ignored;
- custom-property fallback values are not supported: `var(--name, 8px)` is a
  parse error;
- `calc()`, `min()`, `max()` and `clamp()` may mix length units in box
  lengths (`calc(100% - 20px)`, `min(40%, 40rem)`); layout resolves them
  against the same basis as a percentage. `round()`, `sqrt()`, `pow()`,
  `log()` and `exp()` need one unit, and a term in a unit that is not a length
  (`ch`) fails the stylesheet, reported as a `stylesheet-invalid` surface
  diagnostic. A calculated
  length switches at the end of a transition instead of interpolating, and
  `font-size` takes no mixed units;
- `em` sizes boxes relative to the element's `font-size`, but `font-size`
  itself takes `px`, `rem` and viewport units, not `em` or `%`;
- limited font support: one explicit `@font-face`, with no browser-like local
  or fallback font chain;
- web features such as `text-decoration` are not available just because they
  exist in browser CSS;
- no browser form submission, select or slider controls, or DOM event
  propagation beyond the authored HUI callbacks and the small text/number form
  contract. Keyboard focus and accessibility nodes for press controls are
  described in [Keyboard and assistive control access](#keyboard-and-assistive-control-access);
  they are not a claim of screen-reader conformance. The optional
  `bevy_hui_widgets` crate is not this contract; its primitive widgets need an
  explicit LunCo owner and acceptance tests before they can replace egui
  editors or dialogs.

Use the bundled font through `@import "ui/runtime_fonts.css"`. It has letters and
punctuation. Characters it lacks, such as the icons in perspective titles, come
from DejaVu Sans, which `lunco-ui` gives every text as the fallback font. A
character that neither has shows as a box; bundle a font for it rather than
assuming one that the host has installed.

## Surface diagnostics

`lunco-ui` owns `RuntimeUiDiagnostics`: one entry per
surface, kind and subject, naming the surface, the authored file and the
reason. The kinds are a template or stylesheet that fails to load (a CSS error
fails the stylesheet load, so the surface never half-applies a style), a failed
projection policy, a Twin surface whose namespace nothing publishes (in a scene
its `expected_in_scenes` covers) once the
scene has mounted and settled, a binding or chart series whose source is
missing, a data source publication rejected for breaking its limits, a select
or choice that stores into a form the Twin has not published, and a
bound value or chart series that is dropped because it is
not a scalar, has no `map` entry or is in another unit than its chart. A new entry is raised once in Recent Events
under the `runtime-ui` source; a known entry only takes its current reason, so a
changing value does not raise it again. There is no on-screen notice. The
current set is projected into `RuntimeDiagnostics` under the `runtime-ui`
producer, which `GetDiagnostics { scope: "runtime" }` reads, and is republished
after scene teardown. An entry is withdrawn when its cause is gone. None of
them holds or faults the simulation. The editor scene test
`scenes/tests/runtime_ui_diagnostics/runner.usda`
(`assets/scenarios/tests/runtime_ui_diagnostics.rhai`) checks each kind and a
failed scene projection policy. It then repairs the Twin's files through
`SaveSourceText` and Twin file watching and requires every entry to clear.
Finally it writes the broken files back and requires them to be raised again.

Before a run, `ValidateTwin` and `RunLint { scope: "twin" }` apply the
`lint.runtime_ui` manifest rules to the Twin's manifests: a named file that is
missing, a template that does not parse, a binding to a property its template
does not declare, and a `{name}` the template uses without declaring it (see
"Runtime UI manifest rules" in `lint-substrate.md`).

## Debugging checklist

- Start with the surface diagnostics: `GetDiagnostics { scope: "runtime" }` or
  `ReadRecentEvents { source: "runtime-ui" }`.

- Surface absent: check the namespace, `visible`, perspective, gate, and a
  valid placement rectangle.
- Blank value: check that the target `<property>` is declared and that the
  binding source name matches exactly. Mapped values are exact strings.
- Button does nothing: check the same callback spelling in HTML and manifest,
  then confirm a host observer handles the semantic action.
- Boxes for characters: inspect `runtime_fonts.css`, and whether DejaVu Sans has
  the character and is installed.
- Surface jumps on startup or resize: keep placement in the manifest and
  preserve the change-detected post-style placement boundary; do not add a
  per-frame compensation system.
- Style keeps reverting: remove Rust writes to `Node`, `BackgroundColor`,
  `TextColor`, or HUI style components beneath the surface and let Flair own
  presentation.
- Need to inspect the engine side: query `ReadExposures` and compare its
  revision before looking at rendering code.
- A frame got slower: `ResetInterfaceTimings`, wait, then `InterfaceTimings`
  and read the `surface <id>` rows to see which surface took new values, how
  often and for how long, and the `surface <id> (<cause>)` rows for projections
  that no new value asked for.

## Script-driven HUD cards

`lunco-workbench-guided-ui::hud` owns Rhai hint/objective/action cards separately
from coach tours and spotlights. The host's `GuidedHudVisibility` supplies the
default perspective restriction. LunCoSim chooses View (`sandbox_view`). Authored
Rhai chooses exceptions with `hud_perspectives(ids)`; `[]` means all perspectives.
Unknown perspective ids reject before changing state. One rule covers all card
content and pointer input. Hiding a card preserves state; visible cards stack
by stable owner identity and measured height.

Implicit cards belong to the executing script's stable identity. Unscripted
API/REPL calls use a distinct command-context card; there is no fabricated
script identity for that context. Explicit `hud`
names identify scene-owned cards shared by several producers; Twin identity
fences both kinds. `hint(hud, text)`, `objectives_hud(hud, records)`, and
`guided_hud_actions(hud, tool, hook, actions)` address the same named card.
Single-producer scripts use the overloads without `hud`. Named scene cards are
appropriate when a scenario and a callback tool update the same presentation.
There is no tutorial classification, current-writer selection, or asset-name
policy in the engine.

`guided_hud_signals(hud, list)` shows up to six recorded signals on the card,
each a `chart` or a `gauge`:

```rhai
guided_hud_signals("descent", [
    #{ kind: "chart", prim: "/World/Lander", signal: "position.y", label: "Height",
       window_s: 30.0, threshold: 5.0, threshold_label: "Landing" },
    #{ kind: "gauge", prim: "/World/Lander", signal: "position.y", label: "Height left",
       min: 0.0, max: 80.0 },
]);
```

The list replaces the previous one; a signal that stays keeps its line. An
invalid entry refuses the whole list: a gauge needs `min` and `max`, and a
threshold must be inside them. The script gives only the binding. The card asks
`ChartFeeds` for the history, as an HTML chart does, and takes the unit from the
signal. `ChartFeeds` keeps the requests of each consumer apart. A signal that
nothing records shows the reason on the card and raises a
`guided-hud-signal-missing` finding. `InspectGuidedHud` reports what each signal
shows. For several series on one chart, zoom or markers, use a `<chart>` in a
Twin surface. The gate is `scenes/tests/guided_hud_signals/runner.usda`.

Action sets are validated and stored with a required `ToolHookBinding`
lease on the card's own entity. Replacing or clearing actions despawns the
previous lease. A click is dispatched only while its lease is live and carries
the lease value in `RunRhaiToolHook.binding`, alongside typed action data.
The shared tool queue checks the immutable endpoint, registered tool scope,
active Twin, and scene generation before admitting and executing work.
All queued tool calls pin their admitted scene transaction, including menu
callbacks. A callback queued before a reset cannot execute against the next
instance of the same scene or Twin.

The action row's egui identity includes its binding entity. Button identity is
stable within that immutable action set, including its authored order.
Replacing the action set therefore retires pointer/keyboard interaction identity
as well as queued execution; a release cannot activate a replacement endpoint.

Script component removal immediately retires its implicit card, even while the
script driver is paused or preparing. The language-neutral script lifecycle
also emits `ScriptInstanceRetired` after stop
or executable invalidation. The HUD owner clears that script's implicit card
and despawns its bindings. `SceneTransitionStarted` clears all cards and leases;
`TwinClosed` clears that Twin's cards and leases. During script teardown,
idempotent content/action clears may update an existing card; they never create
a card. New content, scope changes, and callback bindings reject, so stop hooks
cannot recreate retired presentation.
`ClearGuidedOverlay` clears the caller's implicit card plus coach presentation;
other cards retain their state. `InspectGuidedHud` exposes the same per-card
visibility/input decision used by rendering for runtime verification.

Perspective policy stays in authored Rhai. Rust owns identity, membership checks,
validated callback transport, and teardown. The production windowed gate is
`assets/scripting/tests/test_guided_hud.rhai`; generic lifecycle and queued-lease
seams have Rust tests. A headless acknowledgement does not verify presentation.

Semantic HUI actions, dropdowns, Escape dismissal, and native menu actions carry
`RuntimeUiActionScope`, captured at input emission. The host validates the
explicitly captured Twin and scene before interpreting even a built-in action.
The tool queue then pins that same admitted scene for deferred execution. This
fences both event delivery and callback execution; stale input never acquires
the replacement Twin's identity from handler timing.

Script-opened scene context menus retain this same scope while open, validate it
before painting or dispatch, and clear on scene transition or owning Twin close.
Each popup owns a fresh ECS root and child `ToolHookBinding` leases. Its root
scopes egui widget identity, so replacing a popup also retires any held gesture.
Dismissal arms after the opening pointer transaction ends and uses egui's
layer-aware outside-click contract.
Replacement and dismissal despawn all unselected endpoints. Selection
dispatches the lease value with `ToolHookBindingRetention::Invocation` and the
popup then retires. HUD rows use `Surface` retention and keep their binding
until their owner replaces or clears it.
Scene transitions retire scene-targeted queued calls, including while the
interpreter is preparing. Owner-scoped application/Twin UI work remains live;
Twin closure and source/provider retirement revoke their own calls. Stop hooks
cannot open menus.

Installed workbench menus use provider-owned ECS roots and child endpoints
with `InteractionLifetime::Owner`. Each installation scopes its widget tree to
that fresh root identity and the current input Twin. Menus remain available
while scene preparation is pending. Replacement atomically publishes a validated
tree and despawns the outgoing root; `TwinClosed` retires that Twin's contribution.
Selecting an item creates a child `Invocation` lease pinned to its exact provider
and target Twin. Provider replacement revokes the child before or after command
admission. A scene context menu instead pins the current live scene lifecycle.
No menu callback dispatches by name alone.

Deferred Rhai work retains its caller's typed origin, actor, authority and
client-local restrictions. Its phase and clock are independent of which queue
executes it; a nested `RunRhai` or tool call from `on_stop` remains a stop call
and cannot publish new presentation. `target_twin_id` remains separate from
the execution route through commands, hooks and deferred queues. Scene-bound
Twin snippets retain the caller's lifecycle generation and retire on scene
transition; owner-bound Twin UI snippets retain only their Twin lifetime. Idempotent cleanup
stays available while that owning scene remains current.

Run `scripts/api/test_guided_ui_callbacks.py --port PORT` against the production
binary for held-press popup replacement, fresh selection, outside dismissal,
scene teardown, installed menu replacement/reuse, deferred stop hooks and Twin
replacement, plus document pointer-subscription registration and cleanup.
The wrapper drives window input; the
isolated Twin's `hud_binding_probe.rhai` library supplies the runtime verdicts.
The wrapper creates temporary application Rhai/JSON sources for native menu
replacement and removes them after the owned session exits. The maintained USD
fixture supplies the lifecycle clock for the stop-hook checks.
Injected input acknowledgements mean queued input, not completed callbacks.
The driver waits for a rendered input frame, then completes an authored no-op
hook on the same FIFO interaction queue before running its verdict. A REPL
query alone does not establish that the preceding UI callback has executed.

The API dispatcher scopes each deferred request's correlation around its typed
handler and uses registered command type identity to select deferral. Admission
failures answer immediately; admitted work completes through its owner. This
keeps concurrent requests distinct and prevents a rejected callback from leaving
its transport waiting.

Subject surface facts include `coordinates` from `SurfacePoseQuery`: IAU/WGCCRE
body-fixed latitude (north positive), longitude (east positive), and height above
the body's mean sphere, all f64. Compact and detailed vessel HUDs share the
coordinate-formatting policy, including degrees, hemispheres and height datum.
The detailed HUD binds its frame label and numeric height from that policy;
it does not replace an unavailable coordinate with a native world-Y value.
It must not label these coordinates
`MOON_ME` or `MOON_PA`: those require an explicit frame transform. In a scene
without a site anchor the coordinate mode is explicitly world metres; an
unresolvable or ambiguous site frame publishes coordinates as unavailable.

### Mission card layout and camera windows

Named guided HUD cards use `SetGuidedHudLayout` for an authored title, bounded width
and text scale; layout and content are scene owned and inspectable through
`InspectGuidedHud`. The cards are HTML rows of the surface `guided_hud` (floating,
stacked at the top left of the scene) or of the panel `tutorial_guidance` (docked);
their buttons run `ActOnGuidedHudCard { card, act, action }` with the card's `key`
from `InspectGuidedHud`. Group
selection and persisted Twin preferences remain authored Rhai policy. See
`assets/scenarios/tests/guided_hud_layout.rhai` for production admission and
negative cases. Independent camera image windows are owned by
[`lunco-capture`](render-decoupling.md#live-camera-observations), with exact
camera selection and per-view render targets. An admitted HUI surface may bind
the same native GPU image using `<node tag:camera_feed="1">`. This suppresses
the duplicate floating camera window while that authored image is visible. The
floating window is itself such a surface: a copy of `camera_view` for each view,
whose image node carries the same tag.
The app binds the existing image handle; there is no image-file round trip,
additional renderer, camera pose writer or alternate hit-test system.

A descendant `<node tag:camera_feed="1" tag:camera_marker="/World/Site">`
projects one exact live prim path through that feed. HTML/CSS owns the marker's
appearance; its parent owns image dimensions. Projection tests the frustum,
not terrain occlusion. Missing, ambiguous or out-of-frame targets are pending,
never substituted with a guessed position. These tags use HUI's snake_case
attribute keys. They are an app adapter contract, not an HTML standard.

`RuntimeUiImagePending` invalidates a previously ready surface until its source
and marker can render. Visible missing sources publish a structured
`camera-feed-runtime-ui` diagnostic. The recorder's existing visual admission
waits for this surface readiness. `GetOfflineRecordingStatus` exposes
`visual_preparation_ready` and `visual_pending_reasons`; the independent
`ui_presentation_ready` flag describes the loading overlay acknowledgement.
`SetCameraFeed.minimum_scene_items` defaults to zero for intentional empty/sky
observations. Callers requiring scene content explicitly request a positive
minimum; the render-world receipt counts queued items only after their
pipelines are ready and the render schedule has submitted the view. Planetary
geometry additionally requires its native complete resident draw cover.

The shared asset-consent surface uses `assets.provision` for source/preparation
status and semantic actions. Its source link routes through the generic
`OpenWebUrl` command: the workbench validates an absolute HTTP(S) URL without
embedded credentials and delegates browser opening to its existing egui adapter.
Other schemes fail as terminal command results. File and logical asset previews
use `OpenAssetResource`, which opens the resource window.

Collection definitions may name an authored `scrollbar` track node. The shared
runtime binds Bevy's maintained `Scrollbar`/`ScrollbarThumb` to that collection's
`ScrollPosition`; Bevy `ScrollArea` handles wheel/trackpad units, scale and bounds.
The track belongs to HTML/CSS, while the native thumb uses `lunco-theme` tokens.
Thumbs are children of their track and retire with the surface. No domain-specific
scroll handler or independent scroll state is installed.

## Keyboard and assistive control access

Authored press controls join the shared Bevy TabGroup/TabIndex navigation path.
Enter and Space invoke the same current callback lease as primary pointer
presses, with visibility and disabled-state admission. AccessibilityNode labels
come from descendant authored text or `tag:aria_label`; `tag:aria_description`
adds context to repeated row actions and their View → HUD controls menu labels; the runtime does not
invent a label from a callback identity. Focus has a theme-owned visible outline.
Scene-owned catalog entries retain exact entity generations and retire on scene
teardown. Hidden controls are withdrawn from the View → HUD controls menu. The
menu groups buttons under their HUD's authored title (its id when untitled),
lists disabled buttons as unavailable, and names the Tab/Enter/Space keys.

Pointer, keyboard, View → HUD controls menu and native assistive clicks all dispatch the
same `ActivateControl` admission observer. It checks the current exact entity,
surface ancestry, visibility and disabled state at delivery. Reparenting outside
an interactive surface or removing callbacks retires the menu entry, native node
and tab stop. Authored `tag:ui_tab_index` is preserved when a control is enabled
again; omitted button and input indices use the shared zero-order navigation
group. Every input is a tab stop, because pointer focus only lands on one. A
control reached with the keyboard is scrolled into view.

UI tests address these controls by element id or label: `InspectRuntimeUiNodes`
lists roles, labels, visible text, rectangles and, as `issues`, the layout
faults and the current diagnostics of the surface, and
`PressRuntimeUiNode`/`TypeRuntimeUiNode` deliver real pointer and key input to
one resolved control (see `skills/test-via-api`).

Keyboard routing and the focus outline query the primary egui context directly.
Windowless recordings can run the same surface systems without an egui camera.

The workbench enables egui's maintained AccessKit integration; the GUI host
also enables Bevy's Unix platform adapter (`accesskit_unix`). Its adapter owns
the platform tree while egui is active; Bevy and egui trees are not merged by
that adapter. The View → HUD controls menu therefore exposes the same labelled runtime
controls through the workbench's accessible keyboard surface as well as their
native HUD presentation. The workbench forwards platform action requests to
egui's public RawInput event API while egui owns the tree. The native adapter
accepts actions only while Bevy owns it, preventing cross-tree node-ID collisions.
The existing Camera menu remains a semantic task route.
This is an interaction contract, not a claim of platform screen-reader conformance.

The adapter owns generic label projection, keyboard focus and exact callback
admission. Its inputs are current authored text/tags, surface interactivity,
visibility and disabled state; its output is accessibility nodes and a callable
menu entry. Authors retain action and visibility policy through the existing
surface manifest, exposure policy and typed `RuntimeUiAction` route. The adapter
contains no camera, program or dataset action decisions. Catalog reset wakes
surviving application controls; retired entity generations cannot activate a
replacement control. The callback seam test covers these negative admissions,
and `scripts/api/test_ui_review.py` exercises native editor and input workflows.

On Linux, `scripts/api/test_runtime_accessibility.py --port <free-port>` checks
the real AT-SPI application by its verified PID, opens Controls through an
assistive action, invokes the authored camera callback, and verifies that hidden
controls are withdrawn. It restores the prior desktop accessibility setting and
exits its owned process through the API. Protocol acceptance is narrower than
formal screen-reader or cross-platform conformance.

## Text rendering

HUI text is Bevy UI text, drawn by the LunCoSim forks of `bevy_text` and `bevy_ui_render`
(`[patch.crates-io]` in the workspace `Cargo.toml`). The forks keep it as sharp as egui text:

- antialiased glyphs are rasterized at four horizontal subpixel positions and their quads
  sit on whole pixels, so linear sampling never splits a stem across two pixels;
- unrotated, unscaled text origins are rounded to the pixel grid;
- glyph coverage is corrected for linear-space blending, which otherwise makes dark text
  thin and grey.

Carry these three changes over when upgrading Bevy.
