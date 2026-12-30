# Workbench shell

The general description is in
[`11-workbench.md`](../../../docs/architecture/11-workbench.md). This file holds the
rules that are easy to break.

## Scenarios menu and welcome card

`assets/scripting/policy/application_scenarios_menu.rhai`
(`application.scenarios.menu`) owns the whole tree: groups, dividers, labels, the
current-scene radio, restart, downloaded Twins and test content. Do not add a
native Scenarios menu or a second way to choose a scene. Tutorial catalogues join
the same menu from the asset-lifecycle policy.

- The menu starts with **Restart Scenario**, disabled when no live scene is loaded.
  A Twin submenu has its default scene, its scenes and a **Test Scenes** submenu.
- **Show library test scenes** (Settings menu, Sim Core) sends
  `SetShowTestAssets`. It affects Library tests only; Twin tests stay in the Twin's
  submenu.
- The welcome card shows only while no live scene is mounted. Use
  `SceneMountState`, so an Editor preview cannot hide the empty state. The card
  never lists test scenes.
- The policy runs again when the scene inventory, `CurrentScenePath`, Twins, the
  download registry or `AssetVisibilitySettings` change. `lunco-assets-runtime`
  owns the inventory, not the menu.

`ScriptUiRequest::WorkbenchMenus` draws the trees of all policies. It checks the
provider and Twin lifetime and routes to tool hooks. It does not choose scenes.
Rows stay disabled until the Rhai endpoint is registered. On selection the shell
resolves the endpoint again and pins the call to that provider and Twin. Retire the
call on failure or completion, and the provider on replacement or when its Twin
closes. See
[invocation ownership](../../../docs/architecture/rhai-integration.md#how-to-load--run-a-scenario).

## Status bar and Recent Events

- `StatusBus` and `RuntimeDiagnostics` are the only owners. Render recovery
  warnings and presentation failures go to Recent Events, not to a banner over the
  viewport.
- All levels use the same row: level, source, message, action. Selecting a row
  opens the full message. `StatusBus` merges identical consecutive events.
- The history popup lists discrete events only, never active progress. While it is
  open, hide the event summary in the strip but keep the strip clickable. Do not
  close a history the user opened.
- A native egui button takes the click on the summary; the layout response only
  anchors the popup. Use one scroll area with a stable `id_salt`.
- Clearing or reloading a scene, and closing the active Twin, retire history,
  progress and handles. A late `BusyHandle` drop must not clear newer progress.
- A terminal `RuntimeFault` shows the `system-notice` surface and publishes its
  explanation as an ordinary error in the history.

### Loading notice

- It is a non-exclusive `UI_ORDER` overlay above the strip, never an egui popup: a
  popup would close a menu the user opens while loading.
- Titles are "Scene loading…", "Scene unloading…" for a clear, and "Scene data"
  when the load waits for declared data, which it names.
- The elapsed time starts at the scene transition and survives phase changes. Do
  not read the phase from message text.
- Terrain streaming and refinement open the notice only during a scene transition
  or while the main view is covered. Otherwise camera movement would reopen it. A
  covered view always shows the notice.

### Modelica notices

Preparation notices (queue, cache lookup, lowering, reuse, elapsed time) are not
solver results. They must not release the simulation hold. An opening handle ends
when the document is installed, not when a diagram is drawn: check a hidden and a
text-only document.

## Tabs and center area

- Open and close instance tabs with `OpenTab` and `CloseTab { kind, instance }`.
  Take kinds and ids from `InspectWorkbench`. Unknown kinds reject.
- With no centre tab the scene or canvas area stays visible and has no tab strip.
- A closed panel stays closed when the user returns to the perspective. The View
  menu reopens it in its declared slot.
- Activating the current perspective keeps its dock. Only **Reset Layout** applies
  the plan again.
- `PerspectiveAdmission` holds back workspace restoration while definitions
  prepare.
- The owner that closes a document sends `CloseTab` for each view. The layout owner
  removes it from the live dock and every cached perspective dock. Verify by
  replacing the document while another perspective is active and then returning.
- `scene_mounted` means a payload is mounted. `scene_generation` is a revision and
  may describe a clear.

## Saved sessions

- Hot-exit documents, tabs and windows belong to the active Twin. With no active
  Twin, use the startup layout and skip load and save.
- Codecs restore documents through the simulation command that owns them
  (`RestoreUsdDocument`, `RestoreModelicaDocument`) under an identity they reserve.
  The window's registry is a replica, so the USD codec opens no document in it. It
  opens saved previews when `UsdDocumentRestored` names the document.
- A codec that reports `holds_unrestored` keeps the session from overwriting the
  state file that holds unsaved text.
- An instance panel whose ids are allocated per session declares
  `requires_instance_remap`; unmatched restored tabs are dropped.
- A folder without `twin.toml` is a temporary workspace: no open Twin, no project
  settings, and only USD files of the root folder.

## Navigation

- `NavigationRegistry` is the provider mechanism. Reuse existing inventories,
  identities and commands.
- Ctrl/Cmd+P lists Twin files first; typing or a scope adds libraries, scenes and
  actions. A scene result says Load. Ctrl/Cmd+Shift+P lists panels and
  perspectives. Alt+Left/Right moves through history and never loads a world.
- Closing the active Twin retires search and history. Queued requests must reject a
  stale owner.
- The Twin panel shows one view at a time. `SetBrowserSection` rejects an unknown
  view and keeps the selection. Row keys must differ between views, because open
  branches are remembered by key. Put extra search text in `TreeRow::search`, not in
  the label, and add no search of your own.
- `BrowserActions` open files and classes; the domain that owns the document takes
  them.
- Opening a document explicitly also establishes the centre, even when Editor
  starts empty. Check the drawn editor rectangle, not only the tab identity.
- To show where something is declared, trigger `OpenTwinSource` with `line`. Work
  that reads saved files first checks
  `lunco_workbench_core::source::UnsavedSources` and names the file to save.

## Closing

- An unapplied editor buffer registers a check in
  `lunco-workbench-core::app_close::AppCloseGuards`. Read the owner's current state;
  do not copy the draft into a second registry. A retired scene or Twin must not
  block closing.
- Application close asks once per dirty document. Wait for the document to retire,
  not for a number of frames. A failed save or a cancelled Save As releases that
  document's pending close. Cancel ends the whole request.
- A dirty SysML draft disables Close editor until Save or Discard.

## Input

- `lunco_interaction_core::SceneInteractionMode` decides who owns an unmodified
  click: possession in View, selection and gizmos in editor perspectives. Shift and
  Ctrl clicks are selection everywhere. Do not add a second mode flag.
- In View a click on a vehicle part resolves to the enclosing `ControlBinding` or
  `MobilityRoot` first, so the vehicle is the target.
- Editor actions such as Cancel use `UserIntent` and `InputBindingsSettings`, not a
  raw `KeyCode`. `CancelIntent` does nothing while egui has keyboard focus.
- Free-avatar movement and look belong to `lunco_time::InteractionSchedule`, not to
  `FixedUpdate` or a direct pose write in `Update`. Otherwise pause and rate changes
  split turning from moving.
- `lunco-input-core` owns shortcut precedence. A Twin binding displaces a global
  one in the effective set only, and Recent Events names both.

## Other shell facts

- The console, HUD and time menus share the installed clock. The seek draft belongs
  to `SceneTimeState.transition_id`, and controls stay unavailable until scene time
  is ready.
- Consent for datasets follows [`runtime-ui`](../../runtime-ui/SKILL.md). Closing the
  prompt keeps the scene-data hold, and nothing may suppress it for good.
- Updates shows version, CI build and channel. Derive the build number only from the
  CI version, show "unavailable" for local builds, and never show a source hash as
  the build number.
- `WorkbenchAppearanceSettings::egui_debug_overlays` (Appearance page, debug builds)
  is the only switch for egui diagnostics.
- `runtime.ui.recording` receives only surfaces that their exposure, perspective,
  gate and Twin setting allow. Do not select them by whether they are mounted.
