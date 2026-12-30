# Editing, shortcuts, accessibility and catalogs

Read the section that matches the surface you test.

## Keybindings

- **Settings → Keybindings** edits the user's map. A Twin ships its own in the file that `input_bindings` names in the
  `[documents]` table of `twin.toml` (`kind: "lunco.input-bindings.v1"`). An omitted entry inherits; an empty list
  unbinds.
- A Twin chord replaces a conflicting user chord only while the Twin is open. It must never enter the user's settings
  file. All readers use the composed `ActiveInputBindings`.
- Scripts in the simulation see a changed binding a few updates later. Wait for the new label.
- Test Record, Apply, Unbind and Restore default, the conflict preview before Apply, a fresh `OpenTwin`, the actuator
  response and release, and the user's map after the Twin closes. The controls are on surface `input_keybindings`.

## Inspector and USD preview

Test the same material in the live scene and in its preview. A live change updates the picture and leaves the document
generation alone. In the preview, change several inputs and discard them, then apply another draft: it is one undo step
in the selected layer. A draft can be applied only to the preview and revision it came from.

## Behaviour Editor

**Run draft** and **Apply running source to document** are different actions; **File → Save** writes the file.
`InspectBehaviourEditor` shows the document, drafts, source, dirty and pending state and errors. `applying` stays true
until the document owner has finished. Test: edit, select another object and return; a compile error; a refused Apply; a
closed scene.

Source Viewer allows copying and refuses typing.

## Modelica diagram tabs

When two open documents define the same class name, choose the canvas tab by document id. A component that exists in one
revision must show only there. Check the nested instance path and source when you zoom in.

## Panels

A side tab of the editor must show even before a tool or document is open in the center.
`python3 scripts/api/test_workbench_perspectives.py --port PORT` covers this after a change to shell routing. Capture
compact layouts after `ResetWorkspaceLayout`, so that a tool opened by hand is not taken for a default.

## Menus while a scene loads

`python3 scripts/api/test_twin_loading_replacement.py --port PORT` opens File and chooses the second recent Twin while a
load is pending. Read the `TWIN_LOADING_REPLACEMENT` verdict and look at `target/twin-loading-menu.png` and
`target/twin-loading-replaced.png`. Its click positions fit one UI scale; set `--file X Y`, `--recent X Y` and
`--replacement X Y` for another. If the load ends before the click, the gate fails and proves nothing.

## Keyboard and screen reader

Test authored controls with Tab, Enter and Space, also disabled, hidden and retired ones. On Linux,
`python3 scripts/api/test_runtime_accessibility.py --port PORT` checks menu activation and hidden controls through
AT-SPI. It switches the desktop's accessibility bus on for the test and restores it. It needs the system Python's Gio
bindings.

## Telemetry browser

`InspectTelemetryCatalog` reports `initial_scans`, `prepared_channels`, pending work and costs; the optional exact
`signal` returns its descriptors for all owners. Opening the browser must not scan again, a selection must not prepare
descriptors, and rewriting unchanged facts must queue nothing. Run `scripts/api/test_telemetry_catalog.py` with a scene,
an entity id, a real numeric port and a free API port.

## Other drivers

- `scripts/api/test_ui_review_followup.py`: shader failures, file collisions, scenario Apply, clean rapid exits.
- `scripts/api/test_stable_asset_references.py --port PORT`: script and spawn sources after a remount. Public and saved
  references use stable source ids, never private mount addresses.
