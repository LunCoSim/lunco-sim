# Connections diagram

The panel is the HTML surface `assets/ui/connections.html`. Its adapter
`crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/` publishes rows and handles
commands. `connections_action` in `assets/scripting/tools/runtime_ui.rhai` maps
gestures to commands. The design is in the
[assembly editor](../../../docs/architecture/48-assembly-editor.md#connection-authoring-workspace);
model and view ownership is in
[usable USD system models](../../compose-multidomain-twin/references/inspectable-usd-systems.md).

## Source and identity

- The default source is the active `SceneMountState` mount. A document is an
  explicit choice with `SetConnectionSource`. `SetConnectionWorkspace` sets the mode
  (**Topology**, **Interface**, **Bindings**), local wires and live values.
- Read composed USD, including prims with no ECS projection, independently of
  Modelica compilation. Cache facts, consume stage deltas and never traverse while
  painting.
- `nodes[].key` is the placement identity. `nodes[].path` is the exact USD prim for
  authoring and selection. `nodes[].role` marks boundary terminals. Never infer
  ownership from port names, never show a generated group key as a label, and never
  invent a missing interface.
- Rows in Interface and Bindings do not mean that an input computes an output.
- Causal wires have arrows. Acausal connectors are hollow diamonds with their own
  count: zero causal outputs does not mean the model is disconnected.
- The diagram shows authored interfaces before projection. Runtime owners decide
  whether a connection is valid in the simulation. Endpoint failures go to Recent
  Events.
- Live status joins the authored pair to its projected wire. Highlight changes only
  while the fixed clock advances. A preview has no live values.

## Edit wires

- Drag a port, click to connect, or use Connect to in the inspector. All three share
  one endpoint and type check and end in journaled `ApplyUsdOps`.
- The binding form sends `ApplyConnectionBinding` with the current
  `source_generation` from `InspectConnectionDiagram` and exact endpoint keys. An
  edit names its original pair, so it replaces that pair in one undo step and keeps
  other fan-in. A stale generation or a missing original rejects.
- Source Save and Undo belong to the USD document. Layout Undo belongs to the view
  document. Show both dirty states separately.
- `tag:ui_editing="layout"` permits moving nodes in a read-only scene view.
- Two ports of the same prim may form valid feedback.

## Open documents without replacing the scene

Use **Edit connections** or `OpenUsdSourceDocument`. `OpenFile` can switch the Twin
and is not an extra-preview command. A preview keeps the active Twin and the
physics running. Several previews can share one stage; each is ready only when it
has consumed the exact document generation and finished its visuals.

## Layout, groups and dropped sources are policy

| Hook | Decides | Test |
|---|---|---|
| `diagram.layout` | Placement, display label, accent, `icon_program`, `local_bindings_as_rows` | `assets/scripting/tests/test_diagram_layout.rhai` |
| `diagram.group.plan` | A partition into groups | `assets/scripting/tests/test_diagram_groups.rhai` |
| `diagram.open.plan` | What a double-click opens | with the navigation gate |
| `diagram.drop.plan` | Names and routing of a dropped source | `assets/scripting/tests/test_diagram_drop.rhai` |

- Layout runs on workers with revision checks. Rust validates complete, finite
  placements and applies saved ones afterwards.
- Each layout group fact gives `summary_width` and `summary_height`. The policy must
  use them, not estimate card sizes.
- Groups are view projections; USD topology stays complete. Resolve a summary port
  to its original endpoint before you author or inspect. Lighting collections
  (`lightLink`, `shadowLink`, `filterLink`) do not make groups.
- Change groups with `SetConnectionGroup`, `SetConnectionGroupCollapsed`,
  `RemoveConnectionGroup`, `MoveConnectionGroup` and `SetConnectionGrouping`.
  Summary-card keys and absent prims reject as members.
- A dropped USD file becomes a reference. Modelica and Rhai must land on an existing
  prim.

## Views and navigation

- Named views live in `.lunco-view.toml` files (`lunco-doc::diagram_view`). USD owns
  topology only. Saved addresses are stable source URIs, so views reopen after a
  remount. A damaged file gives a warning and automatic layout for the bad entries;
  duplicate owners and stale loads reject.
- `MoveConnectionNodes` moves cards. `FrameConnectionDiagram` focuses or fits;
  Focus never enlarges above natural scale. `NavigateConnectionDiagram` keeps
  history. `OpenConnectionNode` opens a node, or one program with `program_path`.
  `SelectConnectionElement` checks exact cards and ports.
- Positions are provisional while `layout_pending` is true. Wait before you frame a
  node or compute gesture points. A finished automatic layout refits only an
  untouched overview.
- `ActivatePerspective { id: "systems" }` gives the panel the full workspace.

## Drawing cost

- Give a node kind that can appear by the hundred the manifest field `far`; its HTML
  is then built only near the view.
- Keep node templates to boxes and text. A chart, image, control, gradient or shadow
  costs time in every frame.
- Cache edge geometry by scene generation and viewport; keep selection live.

## Verify

`scripts/api/test_connection_workspace.py --port <free-port>` covers wiring, preview
isolation, icons, views and the journal; its verdicts are in
`assets/scripting/tests/test_connection_workspace.rhai`. Focused scenarios in
`assets/scenarios/tests/`:

- `connection_diagram_authoring.rhai`: drops, missing host, unsupported source.
- `connection_diagram_wiring.rhai`: composed sink, undo, missing target.
- `connection_diagram_explore.rhai`: tracing, history, invalid identities.
- `connection_diagram_focus.rhai`: exact centring, fit, missing card.
- `connection_diagram_gestures.rhai`: real dragging in a visible document. Give
  `doc_id`, `source`, `sink`, `source_port`, `sink_port` and a same-direction
  `invalid_port`, and place both cards in view first.
- `usd_source_isolation.rhai`, run by `scripts/api/test_usd_source_isolation.py`.

Check bends while the pointer is held with `InspectRuntimeUiDiagrams` and a
screenshot. Check boundary forwarding (input to input, output to output), rejected
deletion of a terminal, and a reopened view.
