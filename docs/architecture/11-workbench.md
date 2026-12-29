# 11 — Workbench (UI/UX Architecture)

> Status: Active · Audience: contributors building UI panels & perspectives
>
> How LunCoSim's user interface is organized: the workbench shell,
> perspectives, panels, and viewport. Command-palette and detachable-window
> sections below are explicit future design, not current behavior.
> Establishes the framework on top of which all domain-specific UI
> lives. `lunco-workbench-browser` is a separate reusable feature package for
> Twin and Files navigation; it consumes the core/widget contracts and does
> not link the concrete shell. The shell itself remains browser-agnostic.
> `lunco-workbench-guided-ui` is another optional host-level adapter: it consumes
> the same core/widget contracts for Rhai-driven guided HUDs and coach marks,
> but does not make the base shell depend on tutorial behavior.
> `lunco-workbench-file-dialog` owns native and browser file-dialog backends; the
> shell and domain panels consume its typed request/result events.
>
> A **Perspective** is a task layout. A **Workspace** is the broader editor
> session containing open Twins, documents, recents and personal view state.
>
> `lunco-status-core` owns renderer-independent lifecycle, progress, and status
> data. The workbench status bar is one consumer of that contract, alongside
> busy widgets and headless diagnostics. `lunco-workbench-core` is the stable
> workbench contract crate, including shell-neutral tab/source/scene state;
> `lunco-workbench-widgets` owns shell-independent egui controls,
> `lunco-workbench` is the concrete shell, and
> `lunco-workbench-browser` is the optional navigation feature without a
> shell edge. Together they
> are depended on by ~10 crates
> (luncosim, lunco-luncosim, lunco-luncosim-edit-core,
> lunco-luncosim-edit-gizmo-ui, lunco-luncosim-edit-ui,
> lunco-usd-commands, lunco-modelica-ui,
> lunco-celestial, lunco-avatar, lunco-networking, …).

## Contents

- [1. What "workbench" means here](#1-what-workbench-means-here)
- [2. Why we're building this](#2-why-were-building-this)
- [3. The standard layout](#3-the-standard-layout)
- [4. Perspectives](#4-perspectives)
- [5. Panel system](#5-panel-system)
- [6. Context-awareness](#6-context-awareness)
- [7. Quick navigation and document context](#7-quick-navigation-and-document-context)
- [8. Detachable windows](#8-detachable-windows)
- [9. Window & layout persistence](#9-window--layout-persistence)
- [10. Theming and keybinds](#10-theming-and-keybinds)
- [11. Relationship to `lunco-ui` and domain crates](#11-relationship-to-lunco-ui-and-domain-crates)
- [12. Workbench apps and the headless launcher](#12-workbench-apps-and-the-headless-launcher)
- [14. Open questions](#14-open-questions)
- [Cross-domain URI handling](#cross-domain-uri-handling)
- [See also](#see-also)

## 1. What "workbench" means here

The native LunCoSim UI owns the persisted `debug_console` startup section and
the client-local `SetDebugConsoleStartup` command. On Windows its Debug menu
edits the next process launch's preference. The binary selects the Windows GUI
subsystem and invokes console initialization before CLI dispatch and logging;
the platform adapter preserves inherited streams while attaching or allocating
a console. This pre-app process boundary cannot defer to runtime Rhai. See the
[Windows console guide](../apps/luncosim/README.md#windows-debug-console).

Windowed offline capture consumes the workbench's painted loading visibility
through `lunco-capture::presentation::CaptureUiPresentation`. Capture requires
the current clean revision to have completed render submission. The status
bar remains visible during actual loading; the recorder waits rather than
hiding it. The same gate holds images when loading returns during a take.
Offscreen hosts without a captured UI have no workbench acknowledgement.

A **workbench** is the application shell of a LunCoSim app — the chrome around
the 3D world. The `lunco-workbench-core` crate defines the stable panel,
perspective, menu, read-model, scheduling-label, and command-payload
contracts. The `lunco-workbench` crate owns
the concrete `egui_dock`/`bevy_egui` shell that materializes those contracts,
including persistence and viewport integration. Its dock resource and
perspective materialization live in the focused `src/layout.rs` module; menu,
status, and viewport code consume that private shell boundary. The
`lunco-workbench-widgets` crate owns reusable icons, text-editor builders, and
hierarchy-row presentation without depending on the shell. Its shared tree rows
resolve `Theme.typography.tree`. The optional
`lunco-workbench-guided-ui` crate owns guided HUD, authored action buttons,
spotlight, coach-mark, and recovery presentation without depending on the shell.
Action buttons dispatch a stable id to a registered Rhai tool hook through the
windowed app's typed scripting adapter. The optional
`lunco-workbench-file-dialog` crate owns native/wasm file-dialog and browser-download
backends without depending on the shell. The
`lunco-workbench-file-ops` crate owns the shell-level picker/document/workspace
workflow adapters, and `lunco-workbench-text-editor` owns the generic source
editor and its tab lifecycle; both are composed by the shell without being
modules of it. The optional
`lunco-workbench-browser` crate builds the reusable Twin, file and library Twin browser on top of the core/widget contracts. GPU health, adapter capability admission, and
presentation recovery are owned by the independent
`lunco-render-recovery` crate, which the shell composes. The shell provides quick navigation (§7); a detachable-window host remains planned (§8).

Terminology mapping:

| Concept | Our term | Analogs |
|---------|----------|---------|
| App shell (layout engine) | **Workbench** (`lunco-workbench`) | Eclipse Workbench, VS Code workbench, Qt QMainWindow |
| Editor session (open Twins, active tab, recents) | **Workspace** (`lunco-workspace`) | VS Code Workspace, JetBrains Project |
| Task-specific UI configuration (layout preset) | **Perspective** (`lunco-workbench-core` trait) | Eclipse Perspective; Blender "workspaces" (same idea, different word) |
| A dockable UI element | **Panel** | VS Code sidebar view, Blender editor area |
| The 3D world | **Viewport** (structural, not a panel) | CAD 3D view |
| A simulation unit on disk | **Twin** (`lunco-twin`) | A folder with `twin.toml` — recursive |

All defined in [`01-ontology.md`](01-ontology.md) § 4d–§4f.

## 2. Why we're building this

The initial plan used `bevy_workbench` (an `egui_tiles`-based docking crate).
It revealed architectural mismatches for a 3D-canvas engineering app:

- **Viewport is not a tile.** `egui_tiles` treats every tile as equal; our
  3D scene must be structurally persistent, always central, never closable,
  never mergeable with siblings.
- **Workspaces > panel presets.** Users doing fundamentally different tasks
  (Build vs. Simulate vs. Observe) need a one-click UI reshape, not just
  different open panels.
- **Detachable windows are a must.** Engineers work across multiple
  monitors; `bevy_workbench` doesn't support tab-drag-out-to-window.

`lunco-workbench` is built around a **SidePanel + CentralPanel** root layout
(the standard egui pattern for CAD/IDE apps), with `egui_dock` used by the
concrete shell for tabbed dock trees. Domain crates depend on
`lunco-workbench-core` for contracts and `lunco-workbench-widgets` for common
egui controls; they do not need to link the shell merely to implement a panel
or perspective. The shell drains the core panel-registration queue into its
private dock layout.

## 3. The standard layout

```
┌─────────────────────────────────────────────────────────────────────┐
│ File  Edit  View  Settings  Help  Time  ⏸   [title]   [tabs]  – □ × │ ← merged title bar
├───┬─────────────────────────────────────────────────────┬───────────┤
│   │                                                     │           │
│ A │                                                     │           │
│ c │                                                     │ Properties│
│ t │           3D VIEWPORT                               │ (context- │
│ i │        (the world itself —                          │  aware)   │
│ v │         full height,                                │           │
│ i │         docks anchor around it,                     │           │
│ t │         never DIVIDE it)                            │           │
│ y │                                                     │           │
│   ├─────────────────────────────────────────────────────┤           │
│ b │  Console / Plots / Timeline (toggleable, per-workspace content) │
│ a │                                                     │           │
│ r │                                                     │           │
├───┴─────────────────────────────────────────────────────┴───────────┤
│ Moon surface · g=1.62 · t=00:14:32 · balloon-0 selected · FPS 60    │ ← status bar
└─────────────────────────────────────────────────────────────────────┘
```

**Layout regions (from outside in):**

1. **Merged menu/title bar (top)** — the menus, pause/resume, the application
   title, the perspective tabs and the window buttons. It is the HTML surface
   `workbench_menu_bar` (`assets/ui/menu_bar.html`) over a strip of
   `theme.spacing.titlebar_height` that the dock leaves free; see
   [Menus](#31b-menus). It is an application surface, so scenes, loading
   backdrops, notices and HUDs cannot hide it.
2. **Workbench body (below the title bar)** — side browser,
   viewport, properties/inspector, and the toggleable bottom panel are arranged
   around the persistent central viewport.
3. **Twin browser (left dock)** — the active Twin's files by default. A compact
   selector opens Libraries or a specialist view when requested. Resizable and
   closeable through the dock's normal controls.
4. **Panel access** — View groups available panels by task. Quick navigation
   opens files and views without reserving additional viewport space.
5. **Primary work area (center)** — a scene viewport, document editor or
   analysis view chosen by the task. The live 3D viewport has an exclusive
   dock leaf; analysis may instead seed a central graph without a viewport. The workbench contributes only the
   viewport's *visibility* into `lunco_viewport_core::SceneViewport`; it never sets
   camera `is_active` — the single-authority reconciler in `lunco-usd-bevy-camera`
   actuates that (see [`17-view-and-intent.md §6`](17-view-and-intent.md)). A
   perspective with central content hides 3D when it has no viewport panel; a
   full-window presentation perspective may explicitly keep the scene visible
   behind transient side or bottom panels. The 3D renders full-window
   (`lunco_viewport_core::SceneViewport::rect` is `None`) and the chrome is layered on top of it —
   see § 3.1.
   The center is empty when no center panel or document is open. Closing the
   last center tab leaves the scene or canvas area visible without a tab strip;
   panels can be reopened from View in their declared slots.
6. **Properties / Inspector (right)** — context-aware content for the
   current selection and workspace. See § 6.
7. **Bottom panel (toggleable)** — workspace-dependent: Console, Plots,
   Timeline, etc. Collapsible to zero height.
8. **Status bar (bottom strip)** — sim time, speed, selected entity,
   celestial body, FPS, and the latest status event. Warnings and errors
   identify their level and source in the strip. The history popup presents
   retained discrete events in a selectable plain-text log by default, ordered
   newest first; one read-only multiline editor holds the complete text so
   Shift-click and drag selection can span entries. Dragging against the top or
   bottom edge scrolls the log while the selection continues through offscreen
   events. `Copy all` beside the title copies the complete log, including
   diagnostic detail. The
   `Event controls` view retains the level/source/message/action rows inside a
   compact popup sized to roughly half the parent window (clamped to 420–960
   logical px); the popup owns a fixed width while its vertical history viewport
   fills that width, and each message column uses the remaining inner width
   after action controls.
   The popup opens automatically for a new terminal RuntimeFault. Its
   explanation includes the complete owner-issued fault diagnostic in the
   shared history; selecting that row in `Event controls` expands the complete
   message. Compile failures explain why simulation did not start and list
   unmatched Modelica unknowns when Rumoca can identify them. Step failures
   list Modelica values that were not produced by the failed step, their last
   accepted values, and sample and target times. Ordinary
   warnings and non-terminal errors remain in history without opening the
   popup. The selectable log and event controls use separate uniquely
   identified scroll areas. In the controls view, diagnostic rows
   expand or collapse their complete diagnostics when the row is clicked
   and expose that affordance
   through the row cursor and tooltip, while attention rows retain their typed
   action control. The performance HUD shows two labelled readouts: graphics
   (the window's frame rate, frame time and p99) in the body text colour, and
   simulation (the achieved physics step rate `engine-health.physics_fps`, the
   physics step time and Modelica cost) in the accent colour, since the
   simulation runs on its own thread and clock. It measures its complete metric line and
   reserves enough room for it before allocating a sparkline. When space is
   tight, it shortens the metric text and scales it to remain on one row; its
   rolling raw frame-time samples come from the shared
   `EngineHealthSnapshot`, so the graph remains live before a Twin is active.
   The loaded-scene name appears beside recent status events on the left, only
   while a Twin is active; it uses the authored USD display name when present
   and the filename otherwise. The metric line stays at the right edge. Active
   progress entries use the same StatusBus reader
   while they belong on the visible surface. Consecutive identical discrete snapshots
   are coalesced by StatusBus before the renderers read them. Warning and error rows
   copy the unmodified message without depending on the window width; attention rows
   emit the owning typed action. While active progress exists, a compact progress
   notice is anchored above the strip as a non-exclusive UI-tier overlay, so it never
   occupies egui's single open-popup slot and menus stay usable while a scene loads. It shows the status source and a
   wrapped full owner-provided message; scene progress is titled “Scene loading…” or
   “Scene unloading…” during a clear transition and uses that concise label in the
   status strip. A load that waits for its declared data is titled “Scene data” and names
   that data. The renderer does not infer a phase from free-form text. The popup
   spinner marks ongoing work. The elapsed read-out uses monotonic wall time: during initial
   scene preparation it retains the viewport’s transition start across status-source changes;
   other progress uses the active StatusBus entry’s start. The timer ends with initial
   readiness or a fault. Determinate progress remains in the status strip without
   adding a redundant progress track to the card. “Recent status details” and the status
   strip open the recent-history popup, which replaces the notice while it is open. While the main view
   is covered, the popup carries the same progress summary above its list. The list renders discrete events only; it
   never inserts live progress rows. While history is open, the strip hides its entire
   event summary, including discrete-history fallback, so the event list stays stable;
   the empty strip area remains clickable to close the popup.
   The summary and empty history strip use native egui buttons for their click
   ownership; the enclosing layout response supplies the popup anchor.
   Terrain streaming, derived terrain, and post-projection scene-visual progress remain on StatusBus for
   visual-readiness consumers, but drive the loading notice only while a scene
   transition is admitted or active or the main view is covered (`SceneViewport::loading_since`).
   A covered view always has a notice: when no subsystem reports progress, as during a Twin scan,
   the notice and the strip report the scene load itself. This prevents camera-driven terrain streaming from
   reopening the scene-loading notice after the scene has loaded. Completion removes the
   compact notice; an expanded history popup remains open until the user closes it.
   The persisted Terrain setting “Record terrain streaming in Recent Events” is off
   by default. It controls completed streaming messages; live progress and warning
   events remain available regardless of the setting.
   The notice and the history popup never stack.

Modelica file opening, duplication, and library drill-in hold document-scoped
StatusBus entries until document installation completes. Diagram projection
owns its own busy handle only while that requested work runs. Opening a hidden
or text-only document therefore completes without rendering its diagram.

### 3.1 Rendering contract — how chrome and 3D share the window

Window cameras draw the scene, the dock shell, and any active retained overlay
in that order:

| Order | Camera | Role |
|-------|--------|------|
| 0 | scene `Camera3d` (`lunco_render::SceneCamera` intent) | renders the 3D **full-window**; **clears** the target |
| 1 | egui host `Camera2d` (`WorkbenchEguiHost`, holds `PrimaryEguiContext`) | paints chrome into the scene camera's shared main texture |
| 2 | retained overlay `Camera2d` (`WorkbenchOverlayCamera`) | paints visible surfaces declared with `overlay: true` above dock panels |

The workbench host receives chrome hits in window coordinates. The workbench
removes that host's ray from Bevy's pointer ray map during input processing,
before spatial picking starts. Scene and preview cameras keep their own rays.

The host is a separate camera because scene cameras are transient (USD spawns
them, `camera_switch` swaps them) while the egui context must be stable.
All window passes share the main texture. The optional retained overlay
camera activates only while an authored overlay is visible. Measured
pickable overlay regions also reserve the corresponding egui pointer area.

The host is keyed to the scene camera's shared Bevy main texture. In the
scene-backed layout, its `clear_color: None` preserves the scene pixels while
the scene camera's lower-order pass clears and redraws that texture. Because
Bevy includes texture usages, MSAA and HDR format in the texture key, the workbench's
change-driven `sync_egui_host_framebuffer` follows the active scene camera across
quality changes, camera replacement, resize, and Twin teardown. A private
load-preserving UI texture would accumulate panels removed by a perspective
switch and is not a valid composition. Synchronization runs after backend camera
binding and viewport reconciliation, before extraction. A ray-traced scene's
storage-binding usage must reach the UI camera in that same render frame.
An explicit viewport binding change also wakes synchronization, even if both
cameras already exist and neither camera's components changed.

Each MSAA and HDR combination has its own render pipelines, and egui draws
nothing until its own is compiled. While no scene camera is bound, the desktop
application therefore gives the workbench cameras the format that the Graphics
settings give a scene camera (`lunco-luncosim-ui/src/interface_format.rs`), so
the first camera of a load does not blank the interface. A scene whose own
look differs from those settings still changes the format.

When no window `Camera3d` is active at all (a central-content perspective, the
Modelica workbench, or the short handoff while a selected camera is being
activated), the scene-overlay camera, the lowest workbench camera on the
window, clears to the active theme's backdrop color before the label, retained
UI and chrome render passes. A higher camera cannot own that clear, because
Bevy's automatic MSAA writeback would carry the previous frame forward. It checks the selected camera's actual `Camera::is_active`
state, not only the selection binding, so direct perspective switches show an
intentional loading surface until the scene camera is ready. A perspective that
uses the full window as its viewport declares that contract through
`Perspective::scene_visible_when_docked`; opening a transient panel in that
mode therefore does not deactivate the scene or replace it with the backdrop.

Domain-owned diagram overlays remain leaf-local. A direct painter uses the
owning leaf's clip rectangle, and a separate egui `Area` constrains itself to
that same measured leaf rectangle. This keeps generated diagram content below
the workbench's menu, status, inspector, and window-control boundaries without
inventing per-window screen offsets. Non-interactive overlays do not become
input owners; modal behavior belongs to the shared modal host.

Connections shows **Scenario access** of the active scene as dashed links:
color-distinguished declared reads toward each controller and writes toward its
targets, with separate directional lanes. The snapshot borrows committed plans
from `SimulationBarrierParticipants`; it rebuilds on plan revision, structural
source generation or exact scene-source lease changes. Grouping rebinds the
cached endpoints, retaining exact scenario and target paths even when both are
inside one collapsed group. Internal group accesses are inspectable but do not
paint a self-loop. Document previews do not inherit live-scene authorizations.
Displayed accesses aggregate by node/group pair and direction, with multiplicity
labels; exact endpoint identities remain individually inspectable. The overlay
never creates authored USD wires or changes static connection counts. `InspectConnectionDiagram` exposes its enabled state, plan revision,
exact links, displayed group/node keys and unresolved runtime identities.
Only declared access is shown: applying forces or issuing commands is not
inferred from these grants.


Script-driven hint/objective/action cards are owned by
`lunco-workbench-guided-ui`. `GuidedHudVisibility` restricts the complete card;
LunCoSim defaults it to `sandbox_view`. Rhai declares a card-specific allowlist
through `hud_perspectives(ids)`; an empty list allows every perspective. A script
has its own implicit card; an explicit `hud` name lets several producers share
one scene-owned card within a Twin. Cards never inherit another script's scope.
Hidden cards create neither paint nor input areas. Visible cards stack by stable
owner identity using their measured height. Coach, spotlight, and recovery
surfaces retain their own layout-anchor contracts.

Action sets carry explicit `ToolHookBinding` leases. The card dispatches a
click only while its lease is live, and the shared scripting queue validates
the dispatched lease at admission and execution. Replacement and teardown
despawn leases, so a click cannot bind to a new same-name card or Twin.
See [runtime-authored UI](runtime-authored-ui.md#script-driven-hud-cards).

Application surfaces stack, top to bottom: menus, popups (egui `Foreground`),
UI windows/dialogs/notices (`lunco_theme::UI_ORDER`), the general HUD, then the
specific HUD (`lunco_theme::HudTier`, egui `Background` above docked panels,
ordered once per pass by `lunco_theme::stack_hud_layers`). Authored runtime HUI
paints before egui and stays below every egui tier. Tutorial presentation uses
`lunco_workbench_guided_ui::GUIDED_OVERLAY_ORDER` (`UI_ORDER`) for its ring,
coach/recovery card, and completion prompt; its lesson HUD is a specific-HUD
readout. Its painter/input scrims use the shared
`GUIDED_SCRIM_ORDER` (`egui::Order::Background`). The title bar and its
menus are an application surface above egui, so opening a menu has deterministic
visual and input precedence over both tutorial layers. The tutorial content region
starts below the landmark `menu.bar`, which the title bar measures; no duplicate
title-bar offset or layer-order heuristic is allowed. The tutorial draw systems are chained within that layer,
so HUD, spotlight, coach, and recovery surfaces do not depend on scheduler
interleaving.

### 3.1a Interface pass scheduling

The workbench owns the primary egui context's pass
(`EguiContextSettings::run_manually`); bevy_egui never begins it. In `PostUpdate`,
inside `EguiPostUpdateSet::EndPass` and before bevy_egui's context loop,
`WorkbenchUiPassSet` decides whether the pass runs, then runs
`EguiPrimaryContextPass` exactly as bevy_egui would. The decision sees the whole
frame: pending input (events, files, focus, window size and scale), egui's own
repaint deadline (`ViewportOutput::repaint_delay` of the previous pass, plus any
request made between passes), `UiRepaint::request()` from code outside the pass,
pending window screenshots and an active offline recording, and the
live-content interval of the `interface_refresh` setting.

A frame without a pass leaves the accumulated input in `EguiInput`, removes the
output buffer so bevy_egui's output processing keeps platform state, and
re-presents the previous pass's paint jobs: render extraction moves
`EguiRenderOutput` every frame, so the scheduler retains a copy. Texture deltas
belong to the pass that produced them and are never replayed. Pass-time geometry
(`ScenePickGate`, `PanelRects`, `HelpAnchors`) already keeps its last pass.

Annotations that follow the 3D scene (USD billboards, rover name tags) move
whenever the camera or their subject moves, so they do not live in the chrome
pass. They draw in `SceneOverlayContextPass` into a second egui context
(`SceneOverlayEguiContext`) that bevy_egui runs every frame. It reads no input
and never captures the pointer. The window composites in this order:
scene camera (0), scene-overlay labels (`SCENE_OVERLAY_CAMERA_ORDER`), workbench
chrome and its Bevy UI (`EGUI_HOST_CAMERA_ORDER`), retained overlays above the
dock (`RETAINED_OVERLAY_CAMERA_ORDER`). Both egui cameras share the scene's main
texture through the same framebuffer synchronization. Theme publication and
fallback fonts are context state applied in `ThemeApplySet` (`PostUpdate`, before
any pass) to every egui context, so the two contexts always agree.
The workbench's chrome capture hit uses the egui host order. Over an offscreen
USD preview it sits instead just above `SCENE_OVERLAY_CAMERA_ORDER`: it still
masks the live scene behind the panel, while each preview camera (order equal
to its render layer, starting at 1) keeps its gizmo hits above it.

Interface code follows egui's contract: content that changes without input asks
for it — `ctx.request_repaint()` while it animates (a fading toast),
`ctx.request_repaint_after(dt)` for its own cadence, and `UiRepaint::request()`
from a non-UI system that changes what the chrome shows.
Everything else read from the world refreshes at the live-content rate, so no
value is staler than that interval. `Settings > Interface` selects **Adaptive**
(default, 30 Hz live values) or **Every frame**, and shows the measured pass rate.

Frame pacing (`frame_pacing` setting, `Settings > Interface > Frame rate`)
paces the focused window to a target rate. By default there is none, and the
window renders as fast as it can. With a target, the `FramePace`
schedule runs after `Last` and waits until the frame's slot with a
high-resolution sleep and a short final spin; a frame that overruns starts the
next slot from its own end, so pacing never produces catch-up bursts. Pacing
evens out frames that finish early and keeps sustained load below the
processor's power limit; it cannot shorten a frame whose work exceeds the
slot. While a scene load covers the main view, the window draws only its
interface at about 15 FPS, whatever the target, so the loading notice moves and
the processor is left to the load. Continuous pacing demand (offline recording,
`--no-throttle`) and `SimulationExecutionMode::MaxSpeed` run unpaced, and
unfocused windows keep the host's reactive update modes.

### 3.1b Menus

A menu entry is data. A crate that adds entries registers a function
`Fn(&mut MenuRows, &MenuCtx)` in `WorkbenchMenuRegistry`; it reads the World and
describes the rows as they are now, and each row carries what it runs:

```rust
menus.register_custom_menu("Camera", |menu, ctx| {
    menu.item("orbit", "Orbit", |ctx| ctx.trigger(Orbit {}))
        .shortcut("Ctrl+O")
        .enabled(ctx.resource::<Target>().is_some(), "Nothing is selected");
    menu.menu("views", "Views", |menu| { /* a list */ });
});
```

- **A key is a path**: `camera.orbit`, from the ids of the menu and its rows. Keys
  do not follow labels. A row takes `.check(on)`, `.radio(on)`, `.hint(text)` and
  `.stay_open()`; one that is not enabled always says why.
- **`shell_menus`** (`crates/lunco-workbench/src`) has the shell's own rows and
  asks the registry for the others, also those of Rhai. **`menu_bar`** publishes the
  bar, describes a menu when it opens and again while it is open, and runs choices.
  Nothing is described while every menu is closed.
- **`InspectMenus {menu}`** lists the menus or the rows of one, with the reason why a
  row is disabled. **`ChooseMenuEntry {entry}`** runs a row without opening a menu.
  It refuses an unknown key with the ones there are, and a disabled row with its
  reason.
- **Landmarks**: each button and each shown row is the landmark `menu.<key>`, a tab
  is `menu.perspective.<id>`, and the bar is `menu.bar`.
- **A narrow window** keeps File and View, and puts the others under **More** and the
  tabs in one list. The bar measures itself; keys stay the same.

The editor scene test `network_menu_profile` drives the bar with the pointer and the
keyboard.

### 3.2 Contract-only integrations

`WorkbenchRenderSet` and `ApplicationOverlayRenderSet` are scheduling labels,
not implementations of the dock shell, so they live in
`lunco-workbench-core`. Tab navigation, source-view commands, scene display
resources, and pending tab-close state follow the same boundary. The concrete
shell owns their observers, while networking, browsers, and other adapters may
transport or trigger the typed data without linking `egui_dock`.

### 3.3 Render-time resource ownership

`WorkbenchLayout` is a private resource in the concrete shell and the owner of
the dock tree. `render_workbench` scopes only that resource out of the `World`
for the duration of the egui pass so callbacks can borrow their owner state and
the rest of the world. `WorkbenchMenuRegistry` is persistent shell state: its
callback handles are cloned into a frame snapshot while the authoritative
registry stays installed, so layout resets cannot erase or hide contributed
menus. `World::resource_scope` restores the layout during normal return and
unwinding. Panel renderers and observers must therefore emit typed navigation
requests (`ActivatePerspective`, `OpenTab`, `FocusPanel`, and related
commands); they must not read or mutate `WorkbenchLayout` from a render-time
callback. The shell publishes the current layout as the
`lunco_workbench_core::WorkbenchSnapshot` resource after deferred layout and
tab requests are applied. Domain systems that need layout facts read that
snapshot, never the dock resource. The workbench drains deferred layout
requests before deferred tab requests so a request that changes both the
perspective and the active tab is applied in authored order.

The exclusive render system keeps its egui-context query and menu-registry
reader in scheduler-owned `SystemState`. The query state is initialized with the
scheduled system and reused across UI passes; the menu snapshot is cloned only
when Bevy reports that the registry resource changed. Its unique top-level menu
labels are projected with that snapshot and borrowed for responsive-width
measurement. A pass builds its perspective-tab rows once and reuses them for
both width measurement and painting; neither path recollects labels into a
temporary vector.
Scripted contributions sharing a custom menu are grouped and provider-sorted
only when that popup opens, not while the closed top-level row is repainted.
The shell exposes that row loop as the `workbench_custom_menus_render` Tracy
zone for Builder attribution.

Typed trigger intents from `PanelCtx` and `MenuCtx`, plus shell menu actions,
are held in the `lunco_workbench_core::DeferredWorldTriggers` render queue and
applied after the scoped layout is back in the `World`. This includes Rhai menu
actions and event chains they start, so observers never receive a transiently
missing `WorkbenchLayout`; the menu registry remains available throughout the
pass.

UI projection plugins that read shell-owned workbench resources install
`WorkbenchPlugin` when it is not already present. An authored Rhai policy can
return generic workbench-menu trees; the application adapter publishes them as
`ScriptUiRequest::WorkbenchMenus`, and the shell renders each provider's
replaceable contribution. Asset-scope events can replace a contribution while
the application is running, and repeated labels share one top-level menu. The
same request can contribute replaceable Settings submenus, and menu trees can
include generic divider rows. Same-label menu contributions use Rhai-authored
order and boundary dividers; the host applies that order without knowing the
contributing policy. Menu trees retain typed tool action descriptions.
The host resolves the current
tool registration while rendering an open menu and enables an action only when
that exact endpoint is available. Empty-viewport actions use the same live
readiness check, and quick-open destinations are resolved from current provider
state when queried. Asset policies may publish their menu before a tool source
finishes loading; its action stays disabled until registration completes. On
selection, the host pins the invocation to its provider and Twin owner. The
Scenarios menu policy supplies the admitted scene chooser, while the application
asset-lifecycle policy projects authored tutorial catalogs into the same menu
and launches selected entries through the generic `RunScenarioAsset` command.
If an asset policy fails or returns malformed menu data, its provider is
cleared and the shared runtime notification reports the scope and cause.
`WorkbenchSnapshot`
supplies normal shell geometry; lesson lifecycle and scene composition remain
outside the workbench.

`InspectScriptedMenus` reads the installed provider/Twin identities, menu and
Settings labels, divider rows, effective enabled states, live action
availability, and typed tool action arguments. The application menu host retains immutable action trees shared by
its renderer and this reader; it keeps no second catalog. Twin providers use
their stable workspace identity, not their display name. Replacing a provider
or closing its Twin retires that tree and any queued invocations together.
Inspection does not invoke callbacks or bypass their source-scope validation.
Twin-owned menu trees and quick-open entries are visible only while their exact
Twin is active; application-owned entries remain available across workspace
switches. Changing the active Twin refreshes the menu-width projection and the
navigation result set from the same committed owner identity.
The `tutorials::application_path` reader selects one enabled application lesson
from those actions, allowing a reopened report to resume the current catalog
path. Curriculum selection and continuation remain Rhai policy.

The generic `ViewportPlaceholder` carries the domain's current empty-state
message plus policy-authored guidance and typed actions. Each action provides a
short visible description alongside its button. The shell renders those actions
in a scrollable viewport list and defers their `PanelCtx` intents until the
layout render scope ends; applications own the action labels, descriptions,
visibility and command targets. Rhai policy contributions use the same provider
and Twin lifetime validation as menu actions. Their buttons stay disabled until
the current Rhai tool endpoint is available, then resolve and validate it again
at selection.

When no Twin is active, the empty-state card offers the authored
**Open Example Mission "Crater Cup"** action and **Open Twin**. Tutorials remain
available from the Scenarios menu and the Tutorials quick-navigation category.

The application-required `application.scenarios.menu` Rhai policy owns the
complete Scenarios tree: library and Twin groups, test-scene visibility,
current-scene selection, restart, section dividers, downloaded Twin entries, and their typed
actions. Restart stays first and is disabled while no scene is loaded. A Twin
group offers **Load Default Scene**, its regular scenes, then a separate
**Test Scenes** submenu. With a Twin active and no live scene, the welcome card
lists its default scene and every other regular scene; it never includes test
scenes or application-only welcome actions. The policy also supplies
empty-viewport guidance/actions and the matching quick-open scene destinations;
the card is shown only while no live scene is mounted. The UI adapter supplies
admitted inventory, committed scene, workspace, and saved-preference facts when
those inputs change; it does not construct a native Scenarios menu. The menu host
provides generic radio/checkbox rendering and routes selected actions through
the Rhai tool registry. The persisted test-content preference controls Library
tests; the Rhai-authored checkbox is under Settings → Sim Core. Twin tests stay
under each Twin's **Test Scenes** submenu. A Rhai checkbox changes that
preference through the existing typed settings command.

Tutorial catalogs use the same replaceable menu provider and live under
Scenarios → Tutorials → track → lesson. Rhai also publishes their existing
lesson actions as Tutorials quick-navigation entries. The no-Twin welcome card
offers the authored **Open Example Mission "Crater Cup"** action and **Open
Twin**; tutorial entries stay in Scenarios and quick navigation. Twin catalogs
may provide a featured action while their Twin is active.
The shared `tutorials` Rhai tool owns tour cursors and continuation. Domain
exercises retain their own authoritative state checks. See [classroom
onboarding](../tutorials/06-classroom-onboarding.md) for the report/save
lifecycle and production acceptance.

`lunco-luncosim-services` owns asset-aware Twin opening. It supplies manifest
resolution through `SchemeRegistry` to `lunco-workspace::open::enqueue_twin_scan`.
Native and asset requests share workspace preparation, supersession and
commit. The template manifest and Rhai guide choose the scene and exercises.
Workspace reports failures through `TWIN_OPEN_FAILED`. `ReadActiveTwinContract` exposes
`twin_id` and `manifest_present`, so authored save checks can validate the
document's exact owner without reading manifest bytes or guessing from the
file index.

`SaveAsTwin { folder }` dispatches domain Save-As writes before creating the
manifest and starting the workspace scan, so the admitted index includes the
saved scene. It requires a folder; the window's `ShowSaveAsTwinPicker` asks the
user for one, pins the session it was asked for, and sends `SaveAsTwin` with
the chosen folder while that session is still current.
An empty `ReplicatedScene` resource represents a local session; only a populated
replica requires a live replication owner. Authored completion checks match the
saved document's exact path against the active Twin index as well as its owner.

Panel landmarks use the registered panel id as their canonical anchor:
`panel.<id>`. The workbench publishes the exact painted dock rect.
The `panel.center` anchor measures the work area between the menu and status
bars in every perspective, including scene-only View. Dock slot anchors
(`panel.side_browser`, `panel.right_inspector`, and `panel.bottom`) measure
their laid-out groups. A tutorial that names a panel uses the exact panel key.

The shell reuses its title-bar anchor buffer across UI passes. Stable menu,
window, toolbar, slot, and model-view keys are borrowed static strings, and
registered panel landmarks use `PanelId` directly. Refreshing these anchors does
not allocate a new key string for each visible control or panel.

## 4. Perspectives

A perspective presents an engineering task over the same Twin, document,
simulation and signal owners. Application defaults are assembled by
`assets/scripting/policy/workbench_perspectives.rhai` through
`workbench.perspectives.defaults`. The shell validates the returned semantic
plans; `lunco-workbench-layout` materializes them through the same dock owner.

| Perspective | Task | Initial presentation |
|---|---|---|
| View (`sandbox_view`) | Observe and operate a mission | Full-window live scene |
| Analyze (`analysis`) | Inspect and compare simulation signals | Live scene center; Graphs below the scene; Telemetry above Entities left; Ports right |
| Build (`rover_build`) | Compose the live scene | Entities above Twin sources; scene center; Inspector/Environment above Spawn |
| Editor (`editor`) | Edit an explicitly opened document | Twin browser/Prims tabs left; empty center until a document or tool is opened; Inspector/Requirements tabs above change History right |
| Lunica (`modelica_analyze`) | Engineer continuous models | Twin browser above Components left; model workspace or open model views center; selected-component Inspector right; Graphs opens on demand in a resizable bottom dock; Welcome remains available from View |

Lunica's Components filters and grouped sections derive their library roots and
immediate packages from the admitted Modelica class index. Every indexed root
uses the same search, filter and insertion path. Curated Welcome learning paths
appear only when all of their authored classes exist in that index. When none
match, Welcome continues to expose indexed library examples and bundled
LunCoSim demos.

When no Modelica view is open, the workspace start surface centers its paired
primary actions. They use the same size and responsive layout as Welcome,
stacking when a narrow panel cannot fit them side by side.

Optional panel contributions still use `Panel::visible_in_perspective`, for
example requirement details in Editor. HTML panels declared in a runtime UI manifest
([HTML dock panels](runtime-authored-ui.md#html-dock-panels)) enter the same
registry through `AuthoredPanels`, so policies place them by id and composition
waits for the active Twin's declarations. Terrain is a specialist preset available under View → Perspectives, without
a pinned title-bar tab. Compact windows collapse pinned tasks into one picker.

Use the title-bar tabs or **View → Perspectives** to select a task. **View →
Build / Analyze / Editor / Lunica / General** contains optional panels. The
canonical Graphs menu action activates Lunica. In a Modelica view, the
**Graphs** toolbar button opens the same canonical plot in a resizable bottom
dock without changing the active perspective or replacing the central model
workspace. Analyze continues to open Graphs with Telemetry and Ports for signal
inspection and comparison.
**Help → Perspective help** reads the current registry, including Twin-defined
tasks. View → Perspectives and the compact title-bar picker share one renderer:
pinned tasks, then specialist presets, each with the first sentence of its
description as a hint and an info button that opens its help. The
`OpenPerspectiveHelp` command, bound to `workbench.help` (F1 by default),
opens help for the active task, or for the one named in `perspective`. Help is a
dialog of the shared queue. Every application perspective registers a
`PerspectiveHelp` control reference at the owner of its panels;
`InspectWorkbench` reports `help` per perspective and `help_open`, and
`scripts/api/test_perspective_help.py` runs the authored coverage gate. A Twin
task without a reference shows its description only.
**View → Reset Layout** reapplies the current definition.
Selecting the active task is idempotent. Reopening an authored initial instance
uses its declared slot and preserves other tools. The adapter recreates a
missing region with `egui_dock` splits beside its surviving semantic peers.
An explicitly opened bottom tool creates a bottom split when no bottom leaf
exists, independently of keyboard focus;
the docking library owns the tree, tab movement and split interaction.

### Dynamic assembly and Twin policies

`InspectWorkbench` exposes the actual registered singleton panels, instance
kinds and canonical instance identities, plus admitted perspective definitions,
active identity, docked panels, preparation state and errors. Use these facts
instead of inventing panel names or plot instance numbers. Its
`docked_instance_tabs` collection carries each open instance's registered
`kind`, exact `instance` id and native `title`. A script can create a named
plot, resolve that actual tab, and compose it without assuming allocation order.
`OpenTab` and
`CloseTab` accept `{ kind: String, instance: u64 }` through the same reflected
command bus used by Rhai. The shell resolves the exact registered instance kind;
unknown kinds reject with a terminal diagnostic. Requests received while the
layout is scoped out remain pending until the Update drain applies or rejects
them. The shell initializes the shared command-result resources independently
of the host dispatcher's installation order. `OpenTabPreserveFocus` remains the
internal typed presentation intent.

`workbench.perspectives.defaults(facts)` returns application task definitions;
`workbench.perspectives.twin(facts)` returns additional Twin tasks. Install the
latter through the existing indexed `scope = "twin"` policy manifest. Its
local ids are registered as `twin/<id>` and may be selected by the manifest's
`default_perspective`. The workbench invokes the Twin hook through
`TwinHookRegistry`, the registry of the App that loads Twin policies; a
presentation World holds the simulation's handle. Personal saved selection takes precedence over that
authored default; an explicit host launch selection takes precedence over both.
An explicit task navigation issued during startup takes precedence over late
restoration and preserves its current dock.
See [the Twin perspective tutorial](../tutorials/05-twin-perspectives.md).

Facts include registered panel ids/titles, `instance_kinds`, `instance_panels`
with optional `canonical_instance`, active `twin_id`, `document_id`, admitted
`scene_generation`, `scene_mounted` and `capability_revision`. A committed Clear
has a lifecycle generation without a mounted payload; use `scene_mounted` to
choose scene-dependent presentation. Definitions contain:

- Required `id`, `title`, `description`, and `interaction` (`editor` or
  `simulation`). Local ids use ASCII letters, digits, `_` and `-`. Start `title`
  with a one-glyph icon from the UI font and a space (`⚙ Systems`), hidden
  tasks included.
- Optional `left`, `left_bottom`, `center`, `right`, `right_bottom`, and
  `bottom` arrays of exact singleton panel ids.
- Optional `instances`: `{ kind, instance, slot }` records, with slots `left`,
  `center`, `right`, `right_bottom`, or `bottom`. The domain owns the instance
  identity; the shell does not allocate a document or visualization for it.
- Optional `floating`: borderless scene overlays over the same registered
  renderers. Each record selects either `panel` or `kind` + `instance`, a
  `corner` (`top_left`, `top_right`, `bottom_left`, `bottom_right`), and integer
  `width`, `height`, `inset` in logical pixels (defaults 720, 360, 24). Width is
  bounded to 128–8192, height to 96–8192, inset to 0–512; the host clamps the
  rectangle to the available viewport on resize. A panel cannot also be docked.
  The same panel context, measured rectangles, pointer gate and visible-tab
  snapshot apply. Explicit instance close retires its floating host from live
  and cached layouts. Twin retirement removes the host with its perspective.
  These deliberate overlays survive clean offline capture; shell chrome does
  not. They have no title, tab strip, close button or resize handle. Use another
  perspective or Reset Layout to recover operator access.
- Optional `visible` (true), `restore` (true), `scene_visible` (false),
  and integer `revision` (0). A perspective with `restore: false` does not admit
  saved docks into either the active layout or the perspective cache.

The owner rejects unknown capabilities, repeated identities, invalid types and
unsupported slots before applying that scope's plan. A rejected Twin plan
publishes a diagnostic and admits no custom definitions; application tasks
remain available. The limit is 32 definitions per scope and 32 panels or
initial instances per definition/slot, and 16 floating hosts per definition.

Evaluation uses bounded background work over immutable facts when capabilities,
policy registration, active document, Twin, admitted scene generation or mounted payload change.
It never runs during paint or on every telemetry sample. The worker captures
exact hook implementations and the complete revision; publication rejects
outgoing work. At most one worker runs; changes coalesce until that invocation
finishes, and a retired lease cannot publish. The context is Visualization/Preparation, with no simulation
clock and an Application or exact Twin route. No JSON crosses this boundary.

Admitted definitions update without moving a user's visited layout or stealing
focus. Initial activation and explicit reset use the current plan. Saved docks
wait for `PerspectiveAdmission` before restoration. Personal arrangements stay
in the existing per-Twin workspace store; authored plans stay in Rhai. All
facts and materialized definitions admitted for a Twin, their cached docks and
pending workers retire on `TwinClosed`; the application plan is then recomposed
for the current context. Stable runtime names use shared owned strings and do not leak
into a process-wide string interner.

A Twin may bind/rebind its extension hook through the existing typed
`bind_policy` API. Changing an installed hook invalidates the composition
revision. Authored policy manifest loading and retirement remain owned by the
shared scripting lifecycle. Script policies choose presentation; Rust owns
validation, activation constraints, docking and retirement.

### Registered but hidden perspectives

Diagram presentation uses the theme-owned `DiagramPresentationSettings` section
(`diagram_presentation`, default `show_controls = true`). Settings → Appearance
and reflected Rhai `set_setting("DiagramPresentationSettings.show_controls", false)`
share that owner. Modelica hosts hide their unified toolbar and connection-view
legend controls; connection-canvas hosts hide their toolbar, guidance and detail
panels. The shared Canvas skips overlays marked as controls, including navigation
buttons. Informative overlays, diagnostics, model geometry, wires and live values
remain. Restoring controls does not reload or edit the model.

Registration controls whether a perspective can be activated by the typed API
or a guided tutorial. `Perspective::show_in_switcher()` controls only whether
it appears in the default title-bar switcher. Luncosim keeps `terrain_sculpt`
available under View → Perspectives without pinning it to the title bar; the
Assembly Editor is an ordinary user-facing perspective and appears in the
switcher. This does not remove or duplicate either authoring mode.

The layout's viewport visibility is also an explicit perspective contract.
Perspectives with a central editor surface keep the scene hidden unless their
slot intent includes `ViewportPanel` or their authored definition sets
`scene_visible`. Analyze uses the same central `ViewportPanel` as Build, with
Graphs in the bottom dock. Lunica opens Graphs on demand below the model
workspace. A host without a live viewport keeps Graphs in the center. A
full-window presentation perspective such as luncosim's View also sets
`Perspective::scene_visible_when_docked()` so focused tutorial or user panels
can be painted over the live scene without turning the scene camera off.

### Guided presentation ownership

A guided lesson may author a required perspective on its catalog track.
While that tutorial is active, the concrete workbench shell temporarily owns that
presentation: every perspective entry point is constrained to the required
registered perspective. This includes the title-bar switcher, the typed
`ActivatePerspective` command, and internal callers because they all converge
on `activate_perspective`.

This is a runtime presentation constraint, not persisted workspace state. The
tutorial launcher clears it on completion, skip, scene teardown, or failure,
so ordinary user perspective switching resumes immediately afterward. The
purpose is to keep view-local `HelpAnchors` visible; a learner must not be
turned into a failed tutorial merely by selecting a full-screen perspective.
The tutorial execution core remains headless-safe: its optional UI projection
uses one launch-boundary bridge to validate the authored perspective and issue
the typed shell reset, rather than making the lesson lifecycle read the
concrete dock resource.

## 5. Panel system

Panels live inside side docks or bottom docks. Each panel implements a
small trait:

```rust
// The Panel trait — lunco-workbench-core/src/panel.rs
pub trait Panel: Send + Sync + 'static {
    fn id(&self) -> PanelId;                 // newtype over &'static str
    fn title(&self) -> String;
    fn default_slot(&self) -> PanelSlot;     // Left / RightInspector / RightInspectorBottom / Bottom / Center / …
    fn preferred_perspective(&self) -> Option<PerspectiveId> { None } // optional owner workflow
    fn visible_in_perspective(&self, id: PerspectiveId) -> Option<PanelSlot> { None }
    // Render reads through the capability-narrowed `PanelCtx` (no raw `&mut World`);
    // mutations emit typed events/resources and are applied after paint.
    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx);
    // Optional: closable(), transparent_background(), dynamic_title().
}
```

A panel with nothing to show renders the shared
`lunco_workbench_widgets::empty_state`: a painted icon, a title naming the
state, one line of guidance, and up to three actions that dispatch typed
commands (for example `OpenTwin` with an empty path, which opens the folder
picker). An empty panel is a state, not an error, and never appears beside a
loading spinner. An HTML panel draws the same state with the `panel-empty`
classes of `engine_panel.css`. Start
surfaces use the same `action_row` buttons. Every
control that can be disabled chains `on_disabled_hover_text` with its reason,
because egui hides `on_hover_text` on disabled widgets;
`scripts/check_disabled_reasons.sh` enforces this.

Use the shared `icon_button` and `icon_text_button` for painted controls.
They expose a named button to assistive technology, draw a focus outline,
and show the same help on keyboard focus and pointer hover.

The center is empty when no center panel or document is open. Closing the last
center tab leaves the scene or canvas area visible without a tab strip. Reopen a
panel from View; its declared slot is restored while open documents remain
available in their own tabs. Closing a singleton from its tab also removes that
panel from the perspective's slot intent after the egui pass, so a later restore
does not reopen it.

The workbench owns panel-surface presentation. Ordinary dock and side-panel
bodies use the theme's translucent `DesignTokens::overlay_backdrop` by default;
`WorkbenchAppearanceSettings` can opt into the opaque mantle surface. Standard
`PanelCtx` content frames do not add a second backdrop, and the complete panel
leaf remains chrome for pointer routing in both modes.

`WorkbenchAppearanceSettings::egui_debug_overlays` is a persisted, default-off
opt-in for egui developer diagnostics. Debug builds expose it under Settings →
Appearance. The shell synchronizes both light and dark styles on every context
after context initialization and before egui begins a pass; widget-ID and
alignment warning outlines must not appear during ordinary panel interaction.

`WorkbenchAppearanceSettings::interface_scale` is the single interface-scale
preference: a multiplier on the operating-system scale factor, default `1.0`
(follow the system), range 0.5–3.0. Settings → Appearance offers presets, egui's
Ctrl + / Ctrl − zoom edits the same value, and `SetInterfaceScale { scale }`
sets it from the API. The shell applies it as the primary egui context's zoom
and publishes `InterfaceScale`, which the retained runtime UI applies as Bevy's
`UiScale`; see
[runtime UI units](runtime-authored-ui.md#units-and-interface-scale).

A panel's default slot derives from its `default_slot()` (and `id` substring conventions — e.g. an `id` containing `"inspector"` auto-docks right):

| Category | Default slot | Examples |
|----------|--------------|----------|
| Navigation | Left side | Twin browser |
| Inspector | Right side | Properties, Modelica Inspector, Component Palette |
| Detail | Lower-right pane | Requirement Details |
| Tool | Bottom | Diagram Editor |
| Output | Bottom | Console, Plots, Telemetry, Diagnostics |

Users can drag panels between slots, tab them together, collapse them,
or detach them (see § 8).

Panel registration and perspective ownership are separate. Before the first
perspective is active, `default_slot()` seeds the initial slot intent. A panel
can also return a slot from `visible_in_perspective()` when another package's
perspective should include it without depending on the panel's package. The
shell applies those contributions when it builds the perspective and when a
matching panel registers late. A perspective returns a
`PerspectiveLayoutPlan` from `layout()` and may seed a canonical multi-instance
tab with `open_instance`. The concrete shell materializes that plan and uses
the instance panel's authoritative `default_slot()`. Because the plan is
evaluated for a first visit, layout revision rebuild, or explicit reset,
switching back to a visited perspective restores its cached user layout and
does not reopen a closed tab. Opening a panel from the View menu or a typed
`FocusPanel` command is an explicit focus request. If the registered panel
declares a registered `preferred_perspective()`, the shell activates that
perspective before opening and focusing the panel; panels without an owner
perspective keep the active perspective. The menu keeps Reset Layout, Find files, Back and Forward directly available,
then groups panel checkboxes into
Build, Analyze, Editor, and Lunica submenus according to `PanelMenuGroup`;
unclassified integrations use Other. The Editor default places Twin browser first, beside Prims
in the same left tab group, preserving the full height for either browser.
Its center starts empty. In a document task, an explicit center-instance open establishes center
intent and creates its leaf beside the surviving browser/inspector regions,
so the requested editor renders immediately. Connections, source editors, and USD previews open
only through an explicit document/tool action or a declared perspective layout.
The complete vehicle schema belongs to Connections: it projects composed USD
dataflow, acausal connectors and physics joints across subsystem boundaries.
The application Rhai perspective policy exposes **Systems** with Connections
using the full workspace, so large diagrams do not compete with editor sidebars.
Generated Modelica documents provide the individual subsystem equation views.
Named `.lunco-view.toml` documents retain scope, complete nested topology and
independent group disclosure without changing USD connections. Their source
identity is the stable asset URI, while asynchronous work remains fenced to the
exact live source lease. Collapsed ports display their original endpoint names;
member labels disambiguate repeated ports. Fit includes routed feedback edges.
The renderer sizes ordinary and summary cards from their endpoint captions.
Summary dimensions are supplied to the layout hook; layout and projection use
the same card dimensions and port anchors.
Collapsed cards cap their height at sixteen port rows and distribute every exact
endpoint along that boundary. Captions appear only when the actual row spacing
permits readable text; the inspector retains all original endpoint identities.
Parallel feedback bindings share geometric lanes by node pair and wire kind;
the graph and inspector retain each original edge and port identity.
SysML Requirements and Requirement Details share the upper-right tab group
with Inspector; details follows the selected requirement. Change History
occupies the lower-right pane.
When a lower-right panel is present, the default split gives it about 62% of
the right column and leaves 38% for the Inspector; the dock divider remains
resizable. The initial cross-layout gives the right column about 24% of the
workspace width, with about 22% for the side browser and 54% for the center.

### 5a. Twin browser and domain views

`lunco-workbench-browser` supplies one HTML tree panel, titled **Twin**,
with stable identity `lunco.workbench.twin_browser`. Files is the default view.
Its root uses the active Twin's manifest name, and file rows say whether they are
open or unsaved. Untitled and loose documents have separate rows; saved Twin
files appear once in their folders.

A single selector chooses Files, LunCo Library, Modelica, Generated Modelica,
open USD documents, Connections, Twin resources or Scene files, and only the
chosen view makes rows. Generated Modelica lists the current scene’s synthesized
read-only network documents from the projection owner, grouped by the composed
path owner. Pressing a model opens its diagram, its menu opens the source, and
its branch holds the exact paths, classes, interfaces and topology; no authored
file or second source cache is created. Closing a generated editor tab leaves the
live network intact; projection retirement closes its editor views through the
document registry lifecycle event. Scene files lists the resolved references of
the open scene, including its Modelica source files, with paths relative to the
active Twin or library root.

A domain adds a view with `BrowserSections::add`: an id, a title, its order, the
menus of its rows, and functions that say whether its data changed, make the rows
and act on one. `TreePanels` folds, searches and draws them
([Trees](runtime-authored-ui.md#trees)). Views open files and classes through
`BrowserActions`, which the domain that owns the document takes, and send ordinary
commands for the rest. The Twin menu of the panel offers Open Twin, Find file and
the recent Twins. View and quick navigation can reopen the panel.

### 5b. Browser search and reveal

`BrowserView` is a transient reflected resource: the view and the revealed row.
`SetBrowserSection` validates the identity and clears the search when choosing a
view; an invalid one is refused without changing the selection. Source reveal
chooses Files or LunCo Library, clears the search, selects the row of the exact
source and opens the folders around it. The selection stays until the user acts on
a row. Closing the active Twin restores Files without a search.

### 5c. Shared hierarchy presentation

The entity hierarchy panel admits topology snapshots only while its dock tab is
visible. Hiding it invalidates in-flight work and releases derived rows; opening
it rebuilds from the current scene, including changes made while hidden.

Entities and Prims are tree panels in HTML: their owners hand rows to
`lunco_ui::TreePanels` (see "Trees" in
[`runtime-authored-ui.md`](runtime-authored-ui.md)). Every new tree is one.

`lunco-workbench-widgets::tree::{branch, leaf}` is the single presentation owner for
hierarchy rows that egui panels draw. It provides the common disclosure
control, themed tree text, full-width row allocation, persistent expansion
identity, and indented child body. `branch` also reports whether expansion changed in the
current frame so virtualized panels can invalidate a cached row index without
re-reading every branch. USD stage browsers, telemetry trees, the Ports entity browser, Modelica package/class trees, Twin folders, and
library paths all use this contract.

Domain crates continue to own their view models, filtering, authoritative
identities, selection, loading, and typed actions. A domain renderer supplies
only the label/body callbacks and stable `egui::Id`; it does not instantiate a
second `CollapsingHeader`/`CollapsingState` tree path. Search may force a branch
open for the current frame, while ordinary expansion remains persistent UI
state. Large trees retain their flattened visible-row index until the source
revision, active filter/scope, or expansion state changes. Their egui widgets
are still painted each frame from borrowed or shared immutable row data; panels
do not clone the complete domain tree to render it. Tree rows borrow selection
state during paint and retain an owned selection snapshot only when the
selection changes. Settings groups and other non-hierarchical detail accordions
remain local to their owning panel.

Ports groups owners by their composed USD path within each stage, with short
component labels and full paths in tooltips and search. Scene browsing uses the
USD owner's mounted-stage predicate; All components also exposes previews and
application owners. Components start folded. Its cached, virtualized
row index keeps expanded descendants in hierarchy order. Search reveals matching
ports without replacing ordinary disclosure state. Numeric values and units
reserve space before indentation and names. Selecting a port opens a resizable
detail pane that prioritizes the live value and existing typed Apply/Release
actions. Source, authority, type, frame and exact identity live in Details.
Large and small magnitudes use compact scientific notation; exact values and
range bounds remain available on hover and editable values retain round-trip
precision. Dimensionless unit markers stay out of numeric browser rows. Only
owners of visible rows and the selected port request bounded live sampling;
scene teardown retires the hierarchy, selection, and drafts together.

Selectable tree rows use `tree::selectable_label`, including when they are
drag sources or reserve trailing value columns. The drag wrapper composes
around the shared label; it does not introduce another button layout.

The menu of a row of the Editor's Prims panel shows the prim, hides it or shows
only its outline, and the row says when it is hidden or an outline. Each item
emits the typed `SetUsdPrimDisplayMode` event
for the focused `UsdPreviewId`; it never authors USD `visibility`. The viewport
projects the nearest path override onto the prim's concrete visual target,
including detached visual children, while the render binder owns the contour
wireframe pass and surface-material restoration.

### Panels as Document Views

Per the Document System design
([`10-document-system.md`](10-document-system.md)), many panels are
`DocumentView<D>` implementations for a specific Document type. The
Modelica Diagram panel views a `ModelicaDocument`, the Scene Tree views a
`UsdDocument`, etc. This lets multiple panels stay in sync automatically:
edit a parameter in the Inspector → the Diagram updates; drag a
component in the Diagram → the Code editor updates.

## 6. Context-awareness

The right-side Inspector panel (and workspace-specific bottom panels) are
**context-aware** — their content changes based on the current selection.

Selecting a balloon entity in Build workspace shows:

- Name, Transform
- RigidBody (Dynamic, Mass)
- AvianSim (connection inputs/outputs)
- ModelicaModel (paused, sim time)
- Modelica parameters (editable DragValues, triggering live recompile)
- Modelica variables (read-only live values)

Selecting the same balloon in Analyze workspace shows the same, plus:

- Library browser scrolled to balloon's `.mo` file
- Diagram and Code panels open on the balloon's model
- Plot panel offers the balloon's variables as checkboxes

Selection flows through a shared `SelectedEntity` resource. All workspaces
read it; the panel system re-renders on change.

## 7. Quick navigation and document context

View → Find files and Ctrl/Cmd+P open quick navigation, the system surface
`navigation` (`ui/navigation.html`). Its field is searched as the user types; the
arrow keys choose a destination, Enter goes there and Escape closes it. Empty search starts with
active-Twin files; typing or explicit scopes finds library sources, scenes and
actions. The Tutorials category reads catalog-backed lesson entries. Tutorials
are available through that category and the Scenarios menu; the empty-viewport
card currently offers the Crater Cup example mission and Open Twin.
Ctrl/Cmd+Shift+P opens panel/perspective actions. Scene results say Load and
identify world replacement; scene menus and search read admitted indexed
inventories. Rhai owns the Scenarios tree and supplies scene and tutorial
destinations to quick navigation from the same policy result.

Editor owners publish exact URI/purpose through `InstancePanel::navigation_source`.
Document tab tooltips expose it, and the tab context menu offers Reveal in Twin.

A right click on a dock tab opens the surface `workbench_tab_menu`. The kind of
the tab gives its own entries (`InstancePanel::tab_menu`,
`choose_tab_menu_item`), and the workbench adds those that every tab has: Reveal
in Twin, Move to its own window and Close. `ChooseTabMenuItem {kind, instance,
item}` runs an entry without the menu and refuses one that the tab does not
offer. Closing asks first when the tab has unsaved changes.
USD preview titles explicitly say Preview. The shell never infers document
identity from a tab instance id. Context stays local to the document tab and the
existing menus. View → Back/Forward and Alt+Left/Right visit bounded document and
perspective history without replaying scene loads. Rejected destinations produce
terminal command results and warnings in Recent Events; search also displays its
provider and activation errors.

`NavigationRegistry` in `lunco-workbench-core` is a provider registry, not an
asset index. Providers read existing domain inventories only on explicit search
or activation requests. Entries have stable owner-qualified identities and
callbacks emitting typed intents. Activation resolves the identity again against
the current inventory. The shell bounds transient history in its owning resource
and virtualizes search rows. Provider loading/failure messages remain visible,
including when other providers return usable partial results. Active Twin closure clears search and history;
queued requests retain the Twin identity captured at admission.

Public commands are `SearchNavigation`, `ActivateNavigationEntry`,
`NavigateHistory`, `RevealNavigationSource`, `SetBrowserSection`, and
`OpenBrowserFile`. `InspectWorkbenchNavigation` exposes context, results,
rejections, and history availability to production acceptance. The authored gate
is `assets/scenarios/tests/workbench_navigation.rhai`, exercised by
`scripts/api/test_workbench_navigation.py --port <free-port>`.

## 8. Detachable windows

**Status: planned, not implemented.** Panels currently remain in the main
workbench dock. There is no placeholder `PanelSlot` or compatibility path that
pretends a panel is detached; registered panels omitted from a preset use
`PanelSlot::Hidden` and open in the side browser through View.

The intended implementation is **egui multi-viewport**. Each detached panel becomes a
deferred viewport; the panel's `render()` runs in that viewport's egui
context rather than the main window's. Detachment is stored in the
layout persistence, so reopening the app restores the detach state.

Multi-monitor workflows this enables:
- Plots on secondary monitor, diagram on primary
- Inspector + console on third monitor
- Workspace switching only affects the main window; detached panels
  stay put regardless of workspace

## 9. Window & layout persistence

LunCoSim follows **VS Code's two-tier split** for what survives a
restart:

- **Global, app-wide prefs** (theme, perf HUD, **default window
  geometry**) → one shared `<OS config dir>/lunco/settings.json` via `lunco-settings`
  (§9b). No new file per feature.
- **Per-Twin UI state** (active perspective, open-document list, dock
  arrangements, per-editor views, camera feeds, graph selections, and window
  geometry) → `<twin>/.lunco/workspace.json`. The Twin-local `.lunco/` directory
  is gitignored and moves with the project. A snapshot is read or written only
  while a Twin is active. With no active Twin, the host uses its startup
  windows and does not load or save a no-folder session.
`Settings → Project → Save and restore View layout` controls View-perspective dock state,
runtime camera and graph windows, and draggable Twin-surface positions. It
defaults on and uses the project's `.lunco/settings.json` value
`ui.restore_view_state`. **Reset saved View layout** restores the authored View
dock and clears the saved camera, graph, and draggable-surface placements.
Typed view snapshots are kept per loaded scene path, so moving between scenes
retains each scene's camera source/resolution and window geometry, plus graph
signal selections and window geometry. Capture waits until scene transitions
finish, so teardown cannot replace the outgoing scene's layout with empty state.
Restore keeps unmatched scene snapshots queued, then waits for the matching
scene and camera sources to be projected; graph sources are retried when signal
descriptors change. Admitted scalar channels can open before their first sample
and display the plot's waiting state. Invalid graph owners are logged and left
closed. The
`lunco-workbench-window` crate restores global `WindowGeometry` settings before
the main `Window` is created. The `lunco-workbench-state` crate owns volatile
per-Twin `WorkspaceState` loading and saving at `.lunco/workspace.json`; the concrete Workbench supplies
the dock adapter and the UI host supplies the typed camera/graph adapter.
Snapshot reads, serialization, and writes run on Bevy's task pool through the
existing `lunco-storage` boundary, so disk work does not block the UI thread.
Shutdown waits for an in-flight workspace write before honoring `AppExit`.
An isolated acceptance run (`LUNCOSIM_ISOLATED_RUN` or
`lunco_twin::request_isolated_run`) starts from a fresh workspace and neither
loads nor saves the Twin's `workspace.json`, so one run's session cannot
reshape the next.
Runtime-authored `window` surfaces that declare `draggable` store only their
validated logical top-left override there; the manifest remains the default
geometry and visibility authority, and stale surface ids are discarded during
manifest reconciliation.

An explicit host launch may provide a one-shot
`lunco-workbench-state::WorkspaceStateRestorePolicy` initial perspective. The
policy is consumed when the first real Twin becomes active, so a scene-oriented
launch can open its View presentation without allowing a stale Design/Lunica
choice to cover it. Later Twin switches and ordinary launches restore the
persisted state for that Twin's root. With no active Twin, previous document
tabs and dock windows are not restored or persisted.

Each perspective dock snapshot saves its central-instance surface intent with
the tree. An omitted intent adopts the current authored plan; an explicit saved
value preserves the user's center even when a policy changes its initial tabs.

Native tab removal maintains subtree indices, focus and surface lifetime during
close and saved-layout filtering. The adapter marks rejected restored tabs in a
typed sidecar, then removes them through that same library operation.

Document-close owners retire their view instances and emit `CloseTab` for each
one. `lunco-workbench-layout::WorkbenchLayout::close_instance` removes that
identity from the live dock and every cached perspective dock. Returning to an
inactive perspective therefore cannot revive a closed document tab. Modelica
view retirement belongs to the `CloseDocument` observer; Twin teardown uses
that same path for generated, scratch, and file-backed documents.
An `InstancePanel` declares `requires_instance_remap` for session-allocated IDs.
The layout owner discards unmatched Source, Modelica and USD view IDs when
restoring any perspective. Document codecs supply the actual saved-to-live
mappings; stable-instance panels retain their IDs without a mapping. Source
views have no persisted document codec and are therefore not restored.

**Reconciliation.** Restore maps stored string ids back to the panels /
perspectives registered in *this* binary (luncosim and lunica ship
different sets) and **drops anything unknown**. `PanelId` uses registered
panel names; `PerspectiveId` owns a shared string so runtime Twin task names
can retire without leaking. The live registry is the identity authority.

**Restore.** Once a Twin is active, the saved workspace snapshot loads
asynchronously. Domain codecs prepare file-backed buffers on the task pool,
then reopen documents through their existing registry and lifecycle path; saved
dock trees are reconciled against the live tabs. For USD, clean file-backed
documents refresh from their current source file, while dirty buffers restore
from the saved snapshot. A clean document whose file no longer exists leaves
the session with a warning, so it cannot hold the application close; one whose
file exists but cannot be read keeps its saved buffer as unsaved. A saved
unsaved buffer that its file already holds, byte for byte, reopens as clean: a
run can end between writing the file and storing the session, and two runs of
one Twin share the stored session. Reconciliation with an already admitted Twin or
replicated USD document preserves its source and runtime owner and applies
only the saved view state. Private buffer restoration rejects collisions with
those documents, including clean buffers; it cannot reassign their owner to
Application.
A file keeps one `UsdDocument` identity and one
projected preview session. Additional saved USD tabs are explicit view
identities over that session, so they share live edits and stage projection
while retaining their own camera and presentation settings. Normal file opens
reuse the existing document by file origin; users add another perspective with
the preview's **Open view** action. A saved USD view tab without a restored
document/view is removed during dock reconciliation instead of reopening as an
empty tab. Older workspace snapshots that saved a USD document but no view
metadata reopen one default view. Current snapshots distinguish a preview the
user explicitly closed from a document whose default preview is still loading;
the former stays closed on restore, while the latter opens through normal
document readiness. No active Twin means there is no workspace-state load or
save.

Twin startup policy remains authored in Rhai: `twin.lifecycle` selects an
explicit scene override or the enabled authored default, along with startup
assets, through the normal typed open commands. Replaying the user's saved editor session is generic per-Twin
workspace persistence, not Twin product policy; it reuses document codecs,
`DocumentRegistry`, `lunco-storage`, and the existing document lifecycle
events. The Twin journal continues to record authored document operations and
lifecycle history. Camera and dock state stay in workspace persistence because
they are user presentation state, not authored edits or undo entries.

### 9a. Recents

Bounded recents lists (10 Twin folders, 20 loose files; most-recent-first,
dedupe-on-push) persist to `recents.json` in `lunco_settings::user_config_dir()`.
`lunco_workspace::RecentsPersistencePlugin` is its one owner: it loads the file
off-thread at startup, merges it behind any entries opened meanwhile, and saves
when the typed list differs from the last saved one. Writes are atomic (temp
file + rename). Only the World that owns the workspace adds it: the single GUI
World, lunica's window, or the simulation World of the split GUI, whose window
shows the mirrored list. Headless API servers do not add it. Persistence follows
`lunco_settings::user_config_persists()`, so ephemeral sessions (scene tests,
test binaries) never read or overwrite the user's list.

### 9a.1 Scenario inventory failure

The application adapter sends inventory readiness and any discovery error to
`application.scenarios.menu`. The required Rhai policy replaces the menu with
an unavailable or loading state while leaving the active workspace untouched.
An installed-policy fault or malformed result raises the normal runtime error
and clears the provider contribution; no Rust-authored chooser is installed as
a fallback. The production authored gate exercises selection, test visibility,
Twin groups, viewport actions, and quick-open destinations from the policy.

### 9b. Settings (`lunco-settings`)

User preferences (HUD visibility, editor word-wrap, palette filters,
…) persist to a single `<OS config dir>/lunco/settings.json` via the
`lunco-settings` crate. Layouts and recents stay separate by design
— layouts are TOML and high-structure, recents are high-churn list
state — but everything else funnels through `settings.json`.

The performance slice and its diagnostics sampler live in the reusable
`lunco-workbench-perf-ui` capability package. `lunco-workbench` consumes that
package to paint the status-bar segment; physics-aware UI packages publish the
optional physics timing field without making the shell own Avian diagnostics.

The shape mirrors VS Code: one document, namespaced keys. Each
domain crate owns a typed slice that implements `SettingsSection`:

```rust
#[derive(Resource, Serialize, Deserialize, Default, Clone, PartialEq)]
struct PerfHudSettings { enabled: Option<bool> }

impl SettingsSection for PerfHudSettings {
    const KEY: &'static str = "perf_hud";
}

// In Plugin::build:
app.register_settings_section::<PerfHudSettings>();
```

After registration the slice is a normal `Resource`. The crate:

- Loads `settings.json` once on startup; deserialises each
  registered section out of its key (or seeds `Default` if absent).
- Persists on change via `Res::is_changed()` — per-section system
  re-serialises into the in-memory document, central
  `Last`-schedule flush writes the file.
- Keeps one document per process. In the split GUI the window writes the
  file and the simulation holds a `Settings::shared` handle. Each World
  stores only the sections it changed, so neither overwrites the other's.
  A World that only receives a section's copy calls
  `follow_settings_section` and never stores it.
- Treats absent or corrupt `settings.json` as "use defaults"; never
  panics. Atomic writes (write + rename) keep partial files from
  corrupting on kill.

UI surfaces the same resource three ways — an owner-registered HUD menu row
(`WorkbenchMenuRegistry::register_hud_menu`), a typed `#[Command]` for
the API/script bus (e.g. `TogglePerfHud`), and direct mutation. All
three converge on the same persisted resource. The optional boolean stores
Auto (none), Show (true), or Hide (false); existing boolean values remain
explicit choices.

LunCoSim's View ▸ HUDs submenu has **Built-in HUDs** and **Twin HUDs**.
Native application owners register their built-in controls; the application
runtime manifest declares built-in retained surfaces independently of their
scene lifecycle. Twin HUDs are discovered from the active composed runtime
manifest, registered guidance cards and authored floating perspective panels.
The catalog does not enumerate Twin-specific names in the shell. Built-in
rows stay discoverable while unavailable; a Twin's rows retire with it.
Every row offers Auto, Show and Hide with a separate availability/visibility
status. Auto resets the owner's preference; native application preferences
persist, while Twin and allocated window overrides are scene-scoped.
The Telemetry graphs controls call `SetGraphHud` over
`lunco-viz`'s registered scene resource. A HUD is one copy of the runtime
surface `graph_hud`, a draggable and resizable window over the scene; its
plots are the same plot sheet that draws plot tabs and signal grid tabs
(`crates/lunco-viz/README.md`). The **Parameters** button opens the options
window (`ShowPlotOptions`), where up to four measured channels are chosen
through the shared grid mutation owner, with the HUD's size, columns and
history. Each quantity keeps its own unit and value scale, on one time axis.
No document or tab opens and no additional history is recorded.
`GraphHuds` owns independent HUD identities, each with its own grid, parameter
selection and visibility; position and size are the surface's entry in
`RuntimeSurfaceLayouts`. `CreateGraphHud`
allocates another instance; `RemoveGraphHud` releases only its grid, plots and
layout. The title's **×** dispatches removal; View → HUDs visibility toggles retain
the instance and selection. Scene teardown
releases every HUD-owned grid and plot, including while hidden. A new HUD is
placed in the measured scene area; HUDs are excluded from offline capture.
View → HUDs → Built-in HUDs includes **+ Add camera view** with the current view count and
eight-view limit, so the first view can be opened without an existing camera
window. The new view then uses its toolbar to select a live camera. A camera view
window is a copy of the HTML surface `camera_view`
(`crates/lunco-luncosim-ui/src/ui/camera_views.rs`): the **Camera** menu lists the
scene cameras by vehicle and runs `ShowCameraInView`, the resolution menu runs
`SetCameraFeedResolution`, **Image** opens the image controls, a property panel
in the surface `camera_image_controls`, and `+` runs `AddCameraView`. Its
position and size are in `RuntimeSurfaceLayouts`, like a graph HUD's. Each camera
and graph window shows in one perspective only: the one it was added in from the
menu or a window's `+`. Windows created with `CreateCameraFeed`, `CreateGraphHud`
or the browser's **Show in HUD** belong to the View perspective until
`SetCameraHudPerspective` or `SetGraphHud { perspective }` names another. The
choice is saved with the window's geometry; in other perspectives its menu row is
unavailable. `WorkbenchSnapshot::shows_scene_window` is the one rule both use, and
`HelpAnchors::scene_area` keeps both kinds inside the scene, so they cover no
docked panel. The editor scene test `scene_window_perspectives` checks this. The same menu lists current guided cards and authored
runtime HUDs.
Each provider reports user permission and current eligibility through
`lunco_workbench_core::HudVisibility`. A checked but unavailable row says
**Unavailable here** rather than implying pixels are currently visible. Camera
and time menus contain domain controls, not duplicate visibility toggles.
Camera-status follows its authored Twin setting in automatic mode. Its runtime
HUD mode overrides that setting for the current scene; **Automatic**
restores it without editing a read-only Twin. Its eligibility follows the
interactive main viewport, including scene-visible Twin perspectives. Native camera windows, their image controls, telemetry graphs and time/surface overlays use that same host visibility fact; their menu availability and render conditions agree. The celestial switcher application setting
is its single user visibility owner. Native camera view rows retain their allocated feed
and geometry when hidden, and the existing close button releases the feed.
The menu edits native persisted settings at their owners and scene-local
preferences for guidance, general authored runtime HUDs and camera windows.
**Show all HUDs / Hide all HUDs** broadcasts one typed event to the owners
of current HUDs; showing overrides the default HUD permission but does not
override perspective, exposure or lifecycle gates.
Essential overlays and modal/dock-panel workflow surfaces remain
lifecycle-controlled. Guidance cards are HTML: the floating cards are the rows
of the surface `guided_hud`, stacked at the top left of the scene, and the
docked ones the rows of the **Guidance** panel (`tutorial_guidance`). Both use
the row templates `assets/ui/guidance_*.html` and one action lease, with
minimize, hide and float/dock buttons that run `ActOnGuidedHudCard`. Opening the first right-side dock in a
scene-only perspective materializes the scene viewport as its own central
leaf and splits the inspector beside it; the guidance panel cannot become
a full-window replacement for the scene. Floating or hiding the final docked
card closes the now-unused singleton through the shell's pending layout
request boundary. Closing the dock leaves the card accessible as
a floating HUD; switching perspectives still respects its authored scope.
Named guidance and HTML surfaces may supply human-readable titles separately
from their stable identities. `scripts/api/test_hud_visibility.py` makes the HUD
choices with `ChooseMenuEntry` and reads the result back.

The Settings menu holds the themes, one entry for each page of the
[Settings panel](runtime-authored-ui.md#property-panels) and the submenus that Rhai
contributes. A native crate adds a page of rows, never a menu. A submenu that Rhai
contributes scrolls when it is longer than the window has room for.

The Updates page says which build runs: a Version, the GitHub Actions build and run
attempt, and the update channel. The run is known only for CI-stamped nightly
versions; a local build says that the GitHub build is unavailable. The page does not
use the source revision as a substitute build number.

**Don't** invent per-feature JSON files for new settings. **Do**
keep the intentional exceptions separate, each for a documented
reason: `recents.json` (different lifetime / churn), the planned
`layouts.toml` (TOML schema, structural), and each Twin's
`.lunco/workspace.json` (volatile, high-churn session state; see §9).

#### 9b.1 Multi-level namespacing

Sections own a top-level `KEY` (e.g. `"perf_hud"`); any nested
structure happens inside the section's typed struct. To group
per-domain settings under a common prefix, use **dotted keys**:

```rust
impl SettingsSection for ModelicaNamingSettings {
    const KEY: &'static str = "modelica.naming";
}
impl SettingsSection for ModelicaCanvasSettings {
    const KEY: &'static str = "modelica.canvas";
}
```

On disk this is still a flat top-level map (`{"modelica.naming": {...},
"modelica.canvas": {...}}`) but the dotted convention groups related
sections in the Settings UI and matches VS Code's `editor.fontSize`
shape. No registry coordination — the dotted key is purely a naming
convention enforced by code review.

Each subsystem registers its own slice in its own `Plugin::build`
(domain crate, panel crate, even an external plugin). Adding a new
setting is one struct + one `register_settings_section` call; no
central allowlist to update.

#### 9b.2 Concrete sections

Domain examples (canonical KEYs to keep things consistent across
crates):

| KEY | Owner crate | Purpose |
|-----|-------------|---------|
| `ui` | `lunco-workbench` | Tab styling (italic for unsaved/Untitled, dirty-dot glyph); shared typography roles live in `lunco-theme` |
| `modelica.naming` | `lunco-modelica-ui` | Class↔file rename behaviour (`Always`/`Ask`/`Never`), default-filename-from-class, tab-title source (class vs filename) |
| `modelica.canvas` | `lunco-modelica-ui` | Diagram defaults (grid snap, default port side, auto-layout) |
| `modelica.canvas.animation` | `lunco-modelica-ui` | Tween/pulse durations, ease curve, per-origin animation policy (Local / Api / Remote — see `20-domain-modelica.md` § 9c) |
| `modelica.canvas.add` | `lunco-modelica-ui` | Auto-focus behaviour on AddComponent (None / Center / FitVisible), batch debounce window |
| `modelica.canvas.collab` | `lunco-modelica-ui` | Remote cursor + selection visibility, user color, follow-user camera (multi-user precursor; deferred) |
| `modelica.editor` | `lunco-modelica-ui` | Source editor word-wrap, tab width, auto-format-on-save |
| `welcome_progress` | `lunco-modelica-ui` | Open-count progress for the Welcome learning paths |
| `perf_hud` | `lunco-workbench` | Performance HUD visibility and live status-bar diagnostics |
| `interface_refresh` | `lunco-workbench` | Interface pass scheduling (`adaptive`/`every_frame`) and the live-content refresh rate |
| `frame_pacing` | `lunco-workbench` | Focused-window frame-rate target (`target_fps`; `null` is uncapped) |
| `input_overlay` | `lunco-input-ui` | Input HUD visibility for recording and observation |
| `download` | `lunco-settings` | Shared download concurrency, attempt budget, exponential backoff, and delay cap |
| `journal` | `lunco-twin-journal` | Retention, blob commit policy (`twin.toml` may override) |
| `input_bindings` | `lunco-input-core` | Resolved keyboard and pointer bindings shared by avatar control, help, input injection, and Rhai tutorials |
| `entity_list` | `lunco-luncosim-edit-ui` | User display preference for system-managed rows; tree membership follows the active scene mount |

#### 9b.3 Per-Twin overrides

User-global `<OS config dir>/lunco/settings.json` remains the baseline for user
preferences. Project-owned configuration lives in the Twin manifest, where
the project can enforce behavior that should travel with the project. The active scene's composed USD asset references determine required downloads.
Missing required artifacts hold simulation; dismissing their preparation window
keeps that hold. Recommended and optional Twin resources remain available in
Settings > Data & libraries and do not block unrelated scenes.

The generic `[settings]` table in `twin.toml` is the per-Twin override
mechanism. It is a namespaced scalar map, so a new project-owned preference
does not require a new Rust field, settings section, or command. The active
Twin is the only reader/writer scope; closing it removes that scope before the
next Twin can become active. Omitted keys preserve the authored surface's
declared default.

The Entities tree follows `SceneMountState::active_root` and the shared
`UsdSceneRoot` ancestry contract. Its membership is independent of nested
BigSpace grids and physics frames; additive mounts and render-only previews are
outside the active scene tree. No Twin setting changes that ownership boundary.

For example, the shipped camera-status surface is on by default:

```toml
[settings]
"ui.camera_status" = true
```

An explicit `false` hides it. Rhai reads the same map with
`get_twin_setting("ui.camera_status")` and writes it through the generic
`set_twin_setting(...)` command; the runtime surface declares its key and
default in `runtime_surfaces.json`. This is project policy, not a user-global
diagnostic preference. User-global settings remain in
`settings.json` in `lunco_settings::user_config_dir()` (`~/.config/lunco` on Linux) for concerns such as perf HUDs, input visualisation,
theme, and window geometry.

A product Twin can also trim the shell with two scalar settings: `"ui.status_bar" = false`
removes the status strip, and `"ui.hide_app_tabs" = true` keeps only the View task of the
application's perspectives in the title bar. The camera status HUD shows only in View.

#### 9b.4 Twin settings view

The **Twin settings** panel is `assets/ui/twin_settings.html`, with one row
template for each kind of setting. `lunco-workbench` publishes the active Twin's
generic `[settings]` map, grouped by namespace, and an application form with the
values. An edit reaches `EditTwinSetting`, which reads the text as the setting's
own type and dispatches the generic `SetTwinSetting`; a refused one is shown in
the panel and the field gets its value back.
`ResetTwinSetting` removes a key so the owning authored surface's declared
default applies.

**Settings → General** holds the global scene-loading default. **Settings →
Project** edits the active project's local override and reports a
shared Twin or CLI override only when present. The Twin settings panel edits
the shared value. Project writes use `<project>/.lunco/settings.json`; Twin
values use `twin.toml`. Changes apply when the Twin is next opened. See
[`13-twin-and-workflow.md`](13-twin-and-workflow.md#default-scene-loading).

When the active Twin has no live scene, the viewport replaces the welcome
actions with the Twin's default scene, indexed scene choices and an Editor
action. These choices use the stable Twin source identity and the same scene
command as other Twin loads. The live `SceneMountState` decides whether this
empty state is visible, so an isolated Editor preview does not hide it.

Closing the Twin empties the panel and its form. The form takes the manifest's
values whenever they change, so setting edits, reload, Twin replacement, and reset
use the same manifest/storage owner. The panel is intentionally limited to
the generic scalar map for other Twin settings. Structured manifest sections
such as `[usd]` and `[journal]` remain owned by their domain/workspace
surfaces, and user-global preferences remain in `settings.json`.

## 10. Theming and input bindings

- Theming via egui's visuals system. Built-in themes: Dark, Light, High
  Contrast. Per-user customization is a typed section in `settings.json`.
- Semantic actions and command shortcuts are owned by `lunco-input-core` as the typed
  `InputBindingsSettings` section in `<OS config dir>/lunco/settings.json`. The
  application reads the authored default document that `assets/documents.toml`
  declares for the `input_bindings` role; it is not compiled into the input
  contract. The same resolved resource feeds the live
  input map, help surfaces, input injection, and Rhai tutorial labels. There is
  no separate `keybinds.toml` registry. The settings default is a valid neutral
  override with no key bindings and the schema-defined `Right` look button. An
  omitted look-button override inherits the authored value when the runtime
  asset loads. Explicit invalid persisted sections are removed with a settings
  warning; invalid runtime values disable the live input maps and are reported
  in the status bar. The UI host remains available in either case.

Settings → Keybindings opens the application-owned `input_settings` perspective.
The panel is `assets/ui/keybindings.html`. Its text lives in the application form
`input_keybindings`, and `EditKeybinding`, `SaveKeybinding`, `UnbindKeybinding`
and `RestoreDefaultKeybinding` act on a binding named `intent:<name>` or
`command:<name>`. A refused save keeps the typed text and shows the reason.
`command_bindings` maps an identity to a physical chord, reflected command,
typed scalar arguments, and an explicit text-focus permission. Menu hints and
Rhai `input_hint(...)` read the effective map. `SetCommandKeyBinding` validates
command names and arguments before persisting through `lunco-settings`;
`SetInputIntentBinding` edits semantic alternatives through the same owner.
The admitted application asset also publishes `ApplicationInputBindings` before
preferences are composed; `lunco-input-core` composes them in each World, and
the split window receives the simulation's admitted snapshots. The window edits
and stores the user's bindings and reports each change to the simulation, whose
`input_binding(...)` and collision events follow it. Keybindings uses that current snapshot for explicit
Restore default actions; it never reconstructs defaults from a compiled keymap.
The `<shortcut>` control captures a key or a chord while suppressing command dispatch;
unbind and conflict previews use the same authoritative settings resolver.
The standard GUI retains the window owner's saved geometry. Explicit fast and
portrait launch options select their requested startup sizes.

Twin composition removes conflicting lower-priority physical bindings from the
transient effective map. Global preferences remain stored and return on Twin
closure. `InputBindingConflicts` identifies each displaced action and winner;
changes publish warning telemetry visible in Recent Events. Reassigning a global
key uses the same resolver. Identical snapshots do not repeat notifications.
Command chords claim their constituent semantic keys while held, preventing a
save/navigation shortcut from simultaneously actuating a vessel. Focus permission
is applied before dispatch and before this claim.

The workbench dispatches shortcuts through the transport-free reflected command
core, retaining command authorization, parameter validation and terminal results.
`InvokeEditorIntent` is the document-owner adapter for editor actions. Rejected
shortcut commands appear in Recent Events and Keybindings. Application and Twin
binding documents use the same contract. The input contract owns parsing,
normalization, collision resolution and projection; Rhai perspective policy owns
only settings-panel placement. Shortcut definitions are authored data, not a
second Rust product keymap.

`lunco-theme::ThemePlugin` applies the shared egui typography roles in
`ThemeApplySet`. The workbench orders its main render set after that boundary
and application overlays after the workbench; direct egui render systems placed
before the workbench must also run after `ThemeApplySet`. The workbench remains
the owner of palette-derived `egui::Visuals`.

The workbench owns the scene/editor keyboard handoff. A press resolved to the
main 3D scene surrenders any retained egui `TextEdit` focus before publishing
`EguiFocus`; this lets a user click a rover and immediately use the shared
semantic controls, while focused fields still capture keys until that explicit
scene press.

Perspective activation also publishes `lunco_interaction_core::SceneInteractionMode`, the
single primary-click ownership contract shared by the editor selection and
avatar possession observers. `sandbox_view` leaves plain clicks available for
possession while Shift/Ctrl clicks remain explicit selection/removal intents;
`rover_build`, `editor`, and `terrain_sculpt` reserve unmodified clicks for
selection/manipulation. Binaries without the workbench retain the core's
simulation default.

## 11. Relationship to `lunco-ui` and domain crates

The capability packages below are siblings composed by the concrete shell; the
vertical layout groups them by responsibility and reuse, not as a strict
dependency chain. In particular, `lunco-workbench-state` and
`lunco-workbench-window` are independent services consumed by the shell.

```
  Apps
   ├── Panel crates (domain-specific UI)
   │    lunco-modelica-ui/src/ui   lunco-luncosim-edit-ui/src/ui   lunco-scripting-ui
   │         │                     │                       │
   │         │                     ├── lunco-luncosim-edit-gizmo-ui
   │         │                     ├── lunco-luncosim-edit-inspector-ui
   │         │                     └── lunco-usd-prim-tree-ui
   │         ▼                     ▼                       ▼
   ├── lunco-status-core  (cross-cutting status/lifecycle contract)
   │     - StatusBus, progress scopes, tracked tasks
   │     - renderer-independent diagnostics and telemetry mirror
   │         │
   │         ├── workbench status bar
   │         ├── lunco-ui busy widgets
   │         └── headless/API diagnostics
   │
   ├── lunco-workbench-core  (stable contracts + panel registration)
   │     - Panel / InstancePanel + PanelCtx
   │     - Perspective + PerspectiveLayoutPlan
   │     - Menu registry + WorkbenchSnapshot
   │         │
   │         ▼
   ├── lunco-render-recovery  (GPU health and presentation gate)
   │     - wgpu error handling and adapter capability admission
   │     - bounded recovery ladder and scene-teardown reset
   │         │
   │         ▼
   ├── lunco-workbench-widgets  (shell-independent egui controls)
   │     - semantic vector icons, text editors, hierarchy rows
   │         │
   │         ▼
   ├── lunco-workbench-guided-ui  (optional authored guided presentation)
   │     - Rhai-driven HUD, spotlights, coach marks, recovery surfaces
   │     - depends on core/widget contracts, not the concrete shell
   │         │
   │         ▼
   ├── lunco-workbench-file-dialog  (optional dialog capability)
   │     - native rfd and wasm file-dialog/download backends
   │     - typed request/result events; no shell dependency
   │         │
   │         ▼
   ├── lunco-workbench-file-ops  (file workflow adapter)
   │     - picker seams and resolved-handle command routing
   │     - document/Twin save and rename coordination
   │         │
   │         ▼
   ├── lunco-ui  (the general UI crate)
   │     - HTML/CSS/Rhai surfaces, dock panels and elements
   │     - placement, styling, input regions, readiness, and semantic actions
   │     - modal queue, log renderer and busy widgets for egui panels
   │     (Diagrams are HTML surfaces with a `<diagram>`)
   │         │
   │         ▼
   ├── lunco-input-core + lunco-input-ui  (shared input contract and presentation)
   │     - persisted keyboard/pointer bindings and semantic InputMap projection
   │     - optional recording/observation overlay; no vessel actuation
   │         │
   │         ▼
   ├── lunco-workbench-text-editor  (generic source editor)
   │     - source tabs and async storage-backed text I/O
   │     - source panel registration and Twin-close lifecycle
   │         │
   │         ▼
   ├── lunco-workbench-window  (OS-window capability)
   │     - typed window commands and merged-titlebar construction
   │     - settings-backed geometry and explicit native placement
   │         │
   │         ▼
   ├── lunco-workbench-state  (per-Twin session state)
   │     - persisted document/session schema and codec registry
   │     - storage-backed state lifecycle and layout-provider contract
   │         │
   │         ▼
   ├── lunco-workbench  (concrete app shell — this document)
   │     - Root layout (SidePanel + CentralPanel)
   │     - egui_dock materialization and persistence
   │     - bevy_egui / viewport / shell panels
   │     - Shell commands and status bar
   │         │
   │         ▼
   ├── lunco-workbench-browser (optional navigation feature)
   │     - Twin browser views and resources
   │     - filesystem/library sections and dataset controls
   │         │
   │         ▼
   └── egui (contract surface) + bevy_egui + egui_dock (shell only)
```

- `lunco-workbench-core` is the app-facing contract layer — panel contexts,
  perspective plans, menu contributions, and published layout facts.
- `lunco-render-recovery` is the concrete presentation-resilience boundary —
  adapter admission, GPU error handling, and the terminal presentation gate.
- `lunco-workbench-widgets` owns shell-independent icons, text-editor builders,
  and hierarchy-row presentation so reusable panels do not depend on docking.
- `lunco-workbench-guided-ui` owns optional authored guided presentation and is
  installed explicitly by application hosts after the shell.
- `lunco-workbench-file-dialog` owns the native/wasm dialog backends and typed
  picker events; `lunco-workbench-file-ops` composes those events with the
  existing document/workspace commands.
- `lunco-input-core` owns the persisted device-to-intent map and
  `lunco-input-ui` owns its optional egui overlay. The shell consumes the
  generic map for its app-level intent surface but does not depend on the
  vessel-control adapter.
- `lunco-luncosim-edit-gizmo-ui` owns the transform-gizmo frontend and pose
  transaction lifecycle; `lunco-luncosim-edit-ui` composes it with selection,
  scene tools, panels, and diagnostic visualization.
- `lunco-workbench-text-editor` owns generic source editing, while
  `lunco-workbench-window` owns OS-window commands and geometry/placement
  persistence. `lunco-workbench-state` owns per-Twin session persistence and
  exposes only the layout-provider contract; `lunco-workbench` remains the
  concrete app framework — layout, viewport composition, and panel host.
- `lunco-workbench-browser` is the optional navigation feature — Twin browser
  selected views, browser state/actions, and the built-in generic sections.
- `lunco-ui` is the general UI crate. It draws the HTML surfaces and dock
  panels, owns their elements, styling and input, and shows the queued
  dialogs. Domain panels own their data: Command Deck
  publishes selected control authority to its HTML panel, Avatar presents local embodiment state,
  and the workbench toolbar consumes the shared time transport.
- `lunco-ui` depends on no domain crate, and a domain crate names neither
  `lunco-ui` nor a UI toolkit, not even behind a feature. It publishes typed data
  and accepts typed commands. A UI crate changes a document only by sending a
  command, because a window holds copies of the simulation's documents. Run
  `scripts/check_ui_boundary.sh` after changing
  dependencies; it also lists the domain crates that still draw with egui.
- `lunco-ui::log` owns the reusable bounded log model and its table rows; domain
  crates publish them and own domain-specific production and navigation. The
  shipped `log_panel.css` draws them.
- `lunco-viz` owns live and multi-series trajectory rendering; domain crates
  provide the series data and keep experiment policy local.
- The `lunco-*-ui` crates contribute **Panel** implementations that use `lunco-ui`
  widgets, `lunco-workbench-widgets`, and `lunco-workbench-core`'s Panel trait.
  They use `lunco-workbench` only for shell-owned commands or other concrete
  presentation integration. Browser consumers use `lunco-workbench-browser`
  for Twin browser state, selected views, and section registration.

Both `lunco-workbench` and `lunco-ui` are LunCoSim-agnostic at their core —
they don't know about balloons, solar panels, or Modelica. Domain knowledge
lives in domain crates.

### Modal and authored-policy boundary

`lunco-ui::modal` remains the egui owner for rich dialogs that need focus,
queued outcomes, text input, or complex form semantics. The missing-dataset
consent surface uses the generic runtime-authored modal contract instead:
`runtime_surfaces.json` declares a viewport `modal`, HUI templates provide
dynamic keyed rows and buttons, and the runtime blocks scene input while the
surface is visible and routes Escape through its authored dismiss action.

Rhai owns the complete consent view model in
`assets/scripting/policy/dataset_provisioning.rhai`: whether the surface is
visible, which rows/actions exist, labels, and the meaning of each semantic
action. The application Rust bridge validates only the closed generic map,
publishes it through `EngineExposures`, and forwards the typed action map to
Rhai. It does not contain dataset-specific widget layout or action-name
parsing.

## 12. Workbench apps and the headless launcher

The two workbench binaries share the shell; the server binary reuses the same
simulation composition without linking the GUI:

```
luncosim       = workbench + Spawn + SceneTree + Inspector +
                        ModelicaInspector + 3D viewport
                        (ground-physics simulator)

luncosim-server = the same simulation composition as `luncosim`, headless
                        and without winit/egui

lunica         = workbench + CodeEditor + Diagram + PackageBrowser +
                        Telemetry + Graphs + LibraryBrowser
                        (Modelica modeling only, no 3D world needed)
```

Same workbench shell for the two windowed apps, with different panel sets and
default perspectives. `lunica` opens in the Lunica perspective; `luncosim`
opens in the View perspective for an explicit scene launch.


## 14. Open questions

- **Detached window survival.** If the user closes a detached window, does
  that detach it from the workspace (so reopening brings the panel back to
  its docked slot) or hide it (so it reopens detached)? VS Code chose
  "reopen docked"; most CAD chose "reopen detached."
- **Panel categories mapping to slots.** The default-slot rules should be
  overridable — a user should be able to put the Scene Tree on the right
  if they want.

These resolve during Phase 2 implementation.

## Cross-domain URI handling

The workbench owns a small URI dispatch layer so every domain crate
can expose navigable links (Documentation cross-references, resource
refs, external anchors) without reinventing the wheel.

- `UriRegistry` (Bevy `Resource`) holds scheme handlers. Each domain
  plugin registers its own on `build()`:
  - `lunco-modelica-ui` → `modelica://SampleLibrary.Controls.Gain` → drill-in.
  - Future USD command domain → `usd://stage.usd@</World/Rover>`.
  - Future `lunco-sysml` → `sysml://package::Element`.
- `UriClicked` event carries `{ uri, resolution }`; domain observers
  match on `resolution.doc_kind` and fire their own commands
  (`OpenClass`, `OpenStage`, …).
- Docs-view renderer intercepts egui's `OutputCommand::OpenUrl`, routes
  known schemes through the registry, strips them so the OS browser
  doesn't try to open them. Unknown schemes (http/https/mailto) pass
  through.

OS-level registration (clicking a `modelica://` link in the browser
launches LunCoSim) is a later task — see task #90.

## See also

- [`10-document-system.md`](10-document-system.md) — panels as DocumentViews
- [`01-ontology.md`](01-ontology.md) § 4d — workbench vocabulary
- [`14-simulation-layers.md`](14-simulation-layers.md) — Twin/Run/Scenario control surface
- [`20-domain-modelica.md`](20-domain-modelica.md) — Modelica-specific panels
- `specs/008-developer-experience` — detail

## Panel visibility, drafts, and export snapshots

All populated slots use the same dock tree and active-tab contract, including
Editor before its first document opens. An empty center remains a valid leaf
and shows the active task's authored guidance. The guidance is drawn only in
the largest tab-less leaf and clipped to it, so a panel docked anywhere is
never painted over; with no tab-less leaf it is not shown. Editor interactions admit new
center document instances without requiring a seeded instance. Scene-only
perspectives keep parked document instances out of presentation. Reset and
restoration validate every declared registered slot, including side-only plans.
Only a rendered main scene viewport receives the global empty-scene card;
document previews own their own empty states.

Behaviour Editor retains drafts by exact entity and script-document lease in a
registered scene resource. Selection changes preserve drafts; script retirement
and scene teardown release them. Run draft waits for command admission and a
fresh compile diagnostic before clearing local changes. A failed request or
compile retains the draft. Apply running source to document is an explicit
USD journal action; File → Save owns disk persistence. Source Viewer uses an
immutable text buffer that supports selection and copying.

`lunco-workbench-core::app_close::AppCloseGuards` admits normal application close
against unapplied editor state before the shared dirty-document flow starts,
and again before its final exit. Application-scoped registrations capture no
Twin data: Behaviour and SysML owners inspect their current exact document/entity
leases and return a typed blocker with an editor-reveal callback. A blocker
surfaces a warning, reveals the draft and cancels close admission. Resolve the
local draft with Run/Revert or Save/Discard, then close again. A temporarily
unavailable registered owner holds close visibly; retired source leases do not
block another Twin. Canonical document changes use `DocumentEntry::has_unsaved_changes` from
Workspace, including untitled sources. Owned model views retain their Save /
Don't save / Cancel prompts. Dirty documents without such a close target hold
Exit with their filename and reveal Twin files for an explicit Save or Close;
no view identity is fabricated. The final boundary rechecks the same ledger
and registered guards after modal/save completion. An application-close request
captures exact document IDs and prompts once per document, even with multiple
views. Save and Don't save retire that document and all its views. The finalizer
waits for retirement in Workspace instead of a frame delay. Cancel, an exact
Save-As picker cancellation/unsupported result, or `DocumentSaveFailed` releases
the pending close and cancels the remaining prompts for that request. Completed
saves remain saved; cancellation never fabricates a successful write.

Twin files marks unsaved documents from the shared workspace ledger, which covers
every registered document domain.


`SaveScenario` retains the original command and transport context through
`ApplyUsdOps`. Its terminal result is the USD owner's acknowledgement or
rejection. Behaviour Editor disables repeat Apply while that result is pending
and reports a failed application without discarding the source.

Shader Create/Import validates the source and explicit target before creating a
file. Creation is exclusive: an existing destination rejects without replacing
its bytes. The successful acknowledgement carries `source_uri`; the Inspector
resolves that stable identity through the asset owner before applying it. It
does not predict a filename or infer success from an older catalog entry.

`lunco-workbench-file-ops::ExportText` admits an application-owned immutable
UTF-8 snapshot. Its acknowledgement is admission, not completed I/O. The shared
asynchronous picker and I/O task own destination selection, writing, and a
terminal Export status or structured runtime error. `ExportLimits` bounds each
preparation and I/O stage (four pending jobs by default); a full queue rejects
explicitly. An admitted snapshot can
finish after its source document closes; it cannot read a replacement Twin's
state. Plot and experiment CSV serialization runs on a worker. Plot export preserves exact native sample
timestamps in seconds, and leaves missing samples empty. It does not interpolate,
forward-fill, or extend a series past its last sample.

Shortcut recording owns an exclusive UI lease. The capture text field owns
keyboard focus and application command chords cannot execute during recording.
Hidden panels release the lease. Normal editing uses human-readable action
labels and recorded chords; parameterized command construction is Advanced.

The workbench adds generic mechanisms, while authored perspective plans retain
slot policy and the application input asset retains keymap defaults. No second
placement policy, compiled default keymap, blocking picker path or resampling
policy is installed. The UI reads terminal command/diagnostic facts at their
existing owners. Native acceptance is in `scripts/api/test_ui_review.py`;
`scripts/api/test_workbench_perspectives.py` runs the authored layout gate.

SysML source navigation matches analysis facts using the stable logical Twin
source identity. The analysis owner resolves the current lease from that identity; UI code does
not receive the temporary mount token.

Its sources open in the shared source editor, at the line of the declaration. That
editor publishes the files with unsaved text as `UnsavedSources`, which holds back
SysML test runs and closing the application.

The live Connections scenario-access overlay uses the typed
`SetConnectionRuntimeInteractions { view_id, enabled }` command from both its
checkbox and API callers. Its producer wakes on the access-plan owner's revision
as well as stage and workbench changes, so admitted or retired plans refresh
without requiring a new scene edit or simulation tick. Static wiring counts
remain independent of the overlay.
