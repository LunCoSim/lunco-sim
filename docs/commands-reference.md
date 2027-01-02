<!-- AUTO-GENERATED. Do not edit by hand.
     Source of truth: the running app's `DiscoverSchema` (GET /api/commands/schema),
     decorated with the `///` docs on each `#[Command]` struct.
     Regenerate: cargo run -p gen-command-docs -- --schema <schema.json> [--schema <schema.json> ...] -->

# Command Reference

Every externally callable mutation in LunCoSim is a reflected typed command — an event dispatched through one
bus, reachable from the **HTTP API** (`POST /api/commands`, `{"type":"ExecuteCommand","command":"…","params":{…}}`),
**MCP**, and **rhai** (`cmd("CommandName", #{ … })`). This page is generated from the
**runtime schema** the app itself advertises, so every command below is one you can
actually call, with the fields the deserializer actually accepts. See the
[Scripting Guide](scripting-guide.md) §4 for the rhai `cmd()`/`query()` bridge and the
[API doc](architecture/12-api.md) for the HTTP contract.

**487 commands** across **67** crates. All documented.

> **Regenerate:** dump schemas from the running app(s), then
> `cargo run -p gen-command-docs -- --schema <gui.json> [--schema <headless.json> ...]` (see the tool's `--help`).

## Index


**Scene editing & authoring**

- [`lunco-luncosim-edit-core`](#lunco-luncosim-edit-core) (1 command)
- [`lunco-luncosim-edit-ui`](#lunco-luncosim-edit-ui) (40 commands)
- [`lunco-scene-commands`](#lunco-scene-commands) (4 commands)

**USD / scenes**

- [`lunco-usd-commands`](#lunco-usd-commands) (2 commands)

**Modelica modeling & simulation**

- [`lunco-modelica-core`](#lunco-modelica-core) (1 command)
- [`lunco-modelica-ui`](#lunco-modelica-ui) (47 commands)

**Co-simulation**

- [`lunco-cosim`](#lunco-cosim) (1 command)

**Vessels, mobility & control**

- [`lunco-controller`](#lunco-controller) (5 commands)
- [`lunco-hardware`](#lunco-hardware) (7 commands)

**Embodiment & possession**

- [`lunco-avatar`](#lunco-avatar) (1 command)

**Workbench UI & panels**

- [`lunco-ui`](#lunco-ui) (27 commands)
- [`lunco-workbench`](#lunco-workbench) (17 commands)

**Scripting & scenarios**

- [`lunco-scripting`](#lunco-scripting) (2 commands)

**Documents & twins**

- [`lunco-doc-bevy`](#lunco-doc-bevy) (11 commands)

**Time & clock**

- [`lunco-time`](#lunco-time) (9 commands)

**Celestial, environment & comms**

- [`lunco-environment`](#lunco-environment) (1 command)

**Terrain**

- [`lunco-terrain-surface`](#lunco-terrain-surface) (13 commands)

**Obstacle fields**

- [`lunco-obstacle-field`](#lunco-obstacle-field) (2 commands)

**API & schema**

- [`lunco-api`](#lunco-api) (2 commands)

**Core**

- [`lunco-core`](#lunco-core) (1 command)

**Other (source location unknown)**

- [`lunco-assets-datasets`](#lunco-assets-datasets) (4 commands)
- [`lunco-camera-core`](#lunco-camera-core) (12 commands)
- [`lunco-capture`](#lunco-capture) (14 commands)
- [`lunco-celestial-spatial`](#lunco-celestial-spatial) (4 commands)
- [`lunco-control-core`](#lunco-control-core) (2 commands)
- [`lunco-core-runtime`](#lunco-core-runtime) (1 command)
- [`lunco-core-session`](#lunco-core-session) (14 commands)
- [`lunco-cosim-core`](#lunco-cosim-core) (6 commands)
- [`lunco-fmi`](#lunco-fmi) (2 commands)
- [`lunco-input-ui`](#lunco-input-ui) (1 command)
- [`lunco-luncosim-runtime`](#lunco-luncosim-runtime) (3 commands)
- [`lunco-luncosim-services`](#lunco-luncosim-services) (3 commands)
- [`lunco-luncosim-ui`](#lunco-luncosim-ui) (18 commands)
- [`lunco-modelica-api`](#lunco-modelica-api) (30 commands)
- [`lunco-modelica-assets`](#lunco-modelica-assets) (2 commands)
- [`lunco-modelica-runtime`](#lunco-modelica-runtime) (1 command)
- [`lunco-modelica-source-roots`](#lunco-modelica-source-roots) (1 command)
- [`lunco-modelica-ui-core`](#lunco-modelica-ui-core) (3 commands)
- [`lunco-networking-core`](#lunco-networking-core) (1 command)
- [`lunco-networking-sync`](#lunco-networking-sync) (2 commands)
- [`lunco-notifications-core`](#lunco-notifications-core) (1 command)
- [`lunco-render-bevy`](#lunco-render-bevy) (1 command)
- [`lunco-scene-authoring`](#lunco-scene-authoring) (6 commands)
- [`lunco-scene-camera`](#lunco-scene-camera) (2 commands)
- [`lunco-scene-catalog`](#lunco-scene-catalog) (2 commands)
- [`lunco-scene-command-contracts`](#lunco-scene-command-contracts) (11 commands)
- [`lunco-scene-validation`](#lunco-scene-validation) (1 command)
- [`lunco-scripting-rhai-runtime`](#lunco-scripting-rhai-runtime) (12 commands)
- [`lunco-scripting-rhai-world`](#lunco-scripting-rhai-world) (2 commands)
- [`lunco-sysml`](#lunco-sysml) (3 commands)
- [`lunco-sysml-ui`](#lunco-sysml-ui) (4 commands)
- [`lunco-telemetry`](#lunco-telemetry) (1 command)
- [`lunco-usd-bevy-camera`](#lunco-usd-bevy-camera) (6 commands)
- [`lunco-usd-bevy-runtime-core`](#lunco-usd-bevy-runtime-core) (6 commands)
- [`lunco-usd-bevy-skel`](#lunco-usd-bevy-skel) (1 command)
- [`lunco-usd-core`](#lunco-usd-core) (13 commands)
- [`lunco-usd-viewport-core`](#lunco-usd-viewport-core) (18 commands)
- [`lunco-viz`](#lunco-viz) (9 commands)
- [`lunco-workbench-browser`](#lunco-workbench-browser) (2 commands)
- [`lunco-workbench-core`](#lunco-workbench-core) (21 commands)
- [`lunco-workbench-file-ops`](#lunco-workbench-file-ops) (7 commands)
- [`lunco-workbench-guided-ui`](#lunco-workbench-guided-ui) (16 commands)
- [`lunco-workbench-help-ui`](#lunco-workbench-help-ui) (1 command)
- [`lunco-workbench-perf-ui`](#lunco-workbench-perf-ui) (1 command)
- [`lunco-workbench-text-editor`](#lunco-workbench-text-editor) (1 command)
- [`lunco-workbench-window`](#lunco-workbench-window) (4 commands)
- [`lunco-workspace`](#lunco-workspace) (17 commands)

---

## Scene editing & authoring

### `lunco-luncosim-edit-core` <a id="lunco-luncosim-edit-core"></a>

#### `SetSpawnDiagnostics`

 Enable or disable the Spawn Ghost pipeline trace.

- *defined in:* `crates/lunco-luncosim-edit-core/src/spawn.rs`

| Field | Type | Description |
|---|---|---|
| `enabled` | `bool` |   |

### `lunco-luncosim-edit-ui` <a id="lunco-luncosim-edit-ui"></a>

#### `AcquireDiagnosticVisual`

 Acquire one explicit camera or collider diagnostic.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/diagnostic_visuals.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  Stable entity address.  The API bridge accepts the entity's `api_id`. |
| `kind` | `String` |  `camera` or `collider`. |
| `policy` | `String` |  Presentation policy.  The initial implementation accepts `default`. |

#### `AddCameraHere`

 Capture the active viewport camera's pose as a new `def Camera` prim.

 The window resolves the exposed camera's grid-absolute pose and sends it
 with the active USD document to the simulation-owned `AddCameraPrim`, which
 names and authors the prim into the root layer — the authored scene,
 serialized on Save. A captured shot is a durable edit to the twin, unlike the
 gizmo/waypoint interactions that write the ephemeral `runtime` overlay.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/cinematic.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `Option < String >` |  Prim name for the new camera. `None` picks the first free `View_N`. |

#### `ApplyConnectionBinding`

 Add a binding or replace one exact existing binding in one USD undo transaction.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/authoring.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |  Exact view identity returned by InspectConnectionDiagram. |
| `parent_gen` | `u64` |  Source generation returned by InspectConnectionDiagram; stale drafts reject. |
| `from` | `BindingEndpoint` |  First selected endpoint; the USD validator resolves causal direction. |
| `to` | `BindingEndpoint` |  Second selected endpoint. |
| `previous` | `Option < BindingPair >` |  Existing binding to remove atomically before installing the new endpoints. |
| `replace_sources` | `bool` |  Explicitly replace every other source on the new sink. |

#### `ArmScriptTool`

 Arm a script tool: the next clicks on scene objects run its `on_click`.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/terrain_tools.rs`

| Field | Type | Description |
|---|---|---|
| `tool` | `String` |  The tool's name. Empty or `off` disarms. |

#### `ArrangeConnectionDiagram`

 Lay the current system out again by policy; saved positions stay.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/navigation.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |

#### `ChooseSpawnable`

 Choose the object that the next click in the scene places.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/spawn_palette.rs`

| Field | Type | Description |
|---|---|---|
| `entry` | `String` |  Id of the catalog entry. Empty stops placing. |

#### `ClearScenePointerMoveHook`

 End the active scene-pointer movement subscription for one document.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/script_tools.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `u64` |  USD document whose pointer movement should stop reaching a hook. |
| `interaction_id` | `String` |  Identity supplied when the active interaction subscribed. |

#### `ConnectConnectionPorts`

 Connect two ports of the diagram in the edited USD document.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `from` | `String` |  `<node key>.<port name>`; the USD validator resolves the direction. |
| `to` | `String` |   |

#### `ConnectionViewFile`

 Save or load named views asynchronously; damaged optional layouts recover with warnings.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/view_files.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `path` | `String` |   |
| `save` | `bool` |   |
| `scope` | `String` |   |
| `include_descendants` | `bool` |   |

#### `CreateConnectionView`

 Create an independent named scope and layout in the bound diagram view document.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/view_files.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `name` | `String` |   |
| `scope` | `String` |   |

#### `DeleteConnectionElements`

 Remove connections, and prims with what feeds them, from the edited USD document.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `nodes` | `Vec < String >` |  Node keys returned by InspectConnectionDiagram. |
| `wires` | `Vec < String >` |  Connections as `<source key>.<port> > <target key>.<port>`. |

#### `DropConnectionAsset`

 Add a referenced USD asset or source-backed program through the bound USD document.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/drop_assets.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `source` | `String` |   |
| `program` | `Option < ProgramAttachSpec >` |  Optional Models-palette contract; browser source drops have no inferred ports. |
| `target_path` | `Option < String >` |   |
| `x` | `f64` |   |
| `y` | `f64` |   |

#### `FocusInspectorPart`

 Focus the Inspector on one part of the selected object without changing
 the selection. The part must be a descendant of the primary selection.
 Selection itself is `SelectEntities` (`lunco-scene-commands`).

- *defined in:* `crates/lunco-luncosim-edit-ui/src/selection.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API id of the selected root; it must be the primary selection. |
| `part_entity_id` | `u64` |  API id of a descendant to focus, or `0` to focus the whole object. |

#### `FrameConnectionDiagram`

 Frame the complete Connections system, or center a card at its natural scale.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/navigation.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `key` | `Option < String >` |  Exact current view key; omitted fits the complete system. |

#### `MoveConnectionGroup`

 Move all member placements in one reversible view-document transaction.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/groups.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `group_id` | `String` |   |
| `dx` | `f64` |   |
| `dy` | `f64` |   |

#### `MoveConnectionNodes`

 Move cards and groups of the selected named view in one layout undo step.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |  Exact view identity returned by InspectConnectionDiagram. |
| `nodes` | `Vec < MovedConnectionNode >` |  A group takes its members along; they need no entry of their own. |

#### `NavigateConnectionDiagram`

 Navigate to a composed USD scope, or restore the previous view and viewport.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/navigation.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `scope` | `Option < String >` |   |
| `back` | `bool` |   |

#### `OpenConnectionNode`

 Open a diagram card's USD internals or attached source according to authored policy;
 a group's key expands the group, or folds it when it is expanded.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/navigation.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `key` | `String` |  Stable node key returned by InspectConnectionDiagram. |
| `program_path` | `Option < String >` |  Exact attached program prim to open; omitted opens the card's topology or own model. |

#### `ReleaseDiagnosticVisual`

 Release one opaque diagnostic lease.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/diagnostic_visuals.rs`

| Field | Type | Description |
|---|---|---|
| `lease` | `u64` |  Opaque handle returned by `AcquireDiagnosticVisual`. |

#### `RemoveConnectionGroup`

 Remove a manual group, or suppress one policy-generated group in this view.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/groups.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `group_id` | `String` |   |

#### `SelectConnectionElement`

 Select an exact card or authored port; reveal can navigate to a hidden prim's parent.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/navigation.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `key` | `String` |   |
| `port` | `Option < String >` |   |
| `reveal` | `bool` |   |

#### `SelectConnectionElements`

 Select cards, connections or one port of the diagram, and nothing else.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `nodes` | `Vec < String >` |   |
| `wires` | `Vec < String >` |  Connections as `<source key>.<port> > <target key>.<port>`. |
| `port` | `Option < String >` |  `<node key>.<port name>`. |

#### `SelectUsdPrim`

 Select a composed USD prim in one explicit open and focused preview.

 The preview lease is part of the identity. A path is not globally unique:
 the running scene and every open editor document can contain the same
 authored path. Resolving only by path can therefore select an entity from
 the wrong document. The handler first validates the lease and then scopes
 the projection lookup to its stage handle and preview root.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/selection.rs`

| Field | Type | Description |
|---|---|---|
| `preview` | `UsdPreviewId` |  The isolated USD preview that owns the selection. |
| `path` | `String` |  Absolute composed USD prim path within that preview's stage. |
| `extend` | `bool` |   |
| `toggle` | `bool` |   |

#### `SetConnectionGroup`

 Author a manual view group; the document validates disjoint membership.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/groups.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `group_id` | `String` |   |
| `label` | `String` |   |
| `members` | `Vec < String >` |   |

#### `SetConnectionGroupCollapsed`

 Persist disclosure independently for this named view.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/groups.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `group_id` | `String` |   |
| `collapsed` | `bool` |   |

#### `SetConnectionGrouping`

 Enable or disable automatic and manual group presentation for one view.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/groups.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `enabled` | `bool` |   |

#### `SetConnectionRuntimeInteractions`

 Show admitted scenario accesses separately from authored USD connections.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/runtime_interactions.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |  Exact live Connections view identity. |
| `enabled` | `bool` |  Whether declared accesses are shown over the static graph. |

#### `SetConnectionSource`

 Select the live scene or the focused USD document as the Connections source.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/workspace.rs`

| Field | Type | Description |
|---|---|---|
| `active_scene` | `bool` |  True selects the live scene; false selects the focused USD document. |

#### `SetConnectionWorkspace`

 Configure one exact source-leased view.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/workspace.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |  Exact Connections view-document identity returned by InspectConnectionDiagram. |
| `presentation` | `Option < String >` |  Optional presentation: topology, interface or bindings. |
| `show_local_wires` | `Option < bool >` |  Reveal same-prim causal wires in the topology presentation. |
| `live_values` | `Option < bool >` |  Request live port values in a scene view; document previews remain inert. |
| `animate_changes` | `Option < bool >` |  Highlight observed value changes while the simulation advances. |
| `inspector` | `Option < bool >` |  Show the selection, search, views, groups and help beside the topology. |

#### `SetDiagnosticLayers`

 Set a batch of reusable scene diagnostic layers. The layer names are
 generic presentation capabilities; authored Twin policy chooses when to
 request them through Rhai.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/diagnostic_visuals.rs`

| Field | Type | Description |
|---|---|---|
| `enabled` | `bool` |   |
| `layers` | `Vec < String >` |   |

#### `SetScenePointerMoveHook`

 Subscribe one document to a typed Rhai pointer-move hook while an
 interaction is active. Only one interaction owns movement updates per
 document, and the scene-pointer adapter drops passive samples before scene
 or terrain resolution when no subscription matches.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/script_tools.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `u64` |  USD document whose pointer movement should reach the hook. |
| `interaction_id` | `String` |  Caller-owned identity used to prevent stale cleanup from ending a newer interaction. |
| `tool` | `String` |  Registered Rhai tool namespace. |
| `hook` | `String` |  One-argument pointer-move hook name. |
| `context` | `BTreeMap < String, String >` |  Stable context merged with each live pointer sample. |

#### `SetSceneViewObject`

 Set or clear a keyed presentation child of a mounted USD owner. The result
 stays pending until the window has built the prims it names.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/script_tools/view_objects.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `u64` |  Mounted source document. |
| `owner_id` | `u64` |  Stable identity of the presentation object's parent. |
| `key` | `String` |  Stable key within the parent. |
| `shape` | `SceneViewShape` |  Requested presentation geometry, or an explicit Clear. |

#### `SetSceneViewObjectPosition`

 Move a keyed presentation object within its mounted document.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/script_tools.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `u64` |  Mounted USD document. |
| `entity_id` | `u64` |  Stable presentation object identity. |
| `translation` | `[f64 ; 3]` |  Target translation in the active physics frame. |

#### `SetShowTestAssets`

 Set the persisted test-asset visibility preference selected by Rhai policy.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/asset_visibility.rs`

| Field | Type | Description |
|---|---|---|
| `show` | `bool` |  Whether asset consumers include test content in their listings. |

#### `SetTerrainBrush`

 Arm a terrain brush or change its size. Omitted fields stay as they are.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/terrain_tools.rs`

| Field | Type | Description |
|---|---|---|
| `tool` | `Option < String >` |  `sculpt`, `flatten`, `crater`, `rock` or `off`. |
| `radius` | `Option < f64 >` |  Radius in metres, 0.5 to 200. |
| `strength` | `Option < f64 >` |  Height change of one click in metres, 0.05 to 50. |

#### `SetViewportRect`

 Draw or clear a screen-space rectangle over the main 3D view.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/scene_drag.rs`

| Field | Type | Description |
|---|---|---|
| `key` | `String` |  Caller-chosen key; one rectangle per key. |
| `rect` | `Vec < f64 >` |  `[min_x, min_y, max_x, max_y]` in the same logical viewport  coordinates as Rhai `viewport_position(id)` and the drag hook. Empty  clears the rectangle. |

#### `ShowCameraPaths`

 Draw the scene's camera paths while editing, or stop drawing them.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/cinematic.rs`

| Field | Type | Description |
|---|---|---|
| `show` | `bool` |  Whether the paths are drawn. |

#### `UndoConnectionView`

 Undo or redo a view-document edit independently of source-document history.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/ui/connection_canvas/view_files.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `redo` | `bool` |   |

#### `UpdateDiagnosticVisual`

 Replace the target/kind/policy of one lease without creating a second one.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/diagnostic_visuals.rs`

| Field | Type | Description |
|---|---|---|
| `lease` | `u64` |  Opaque handle returned by `AcquireDiagnosticVisual`. |
| `target` | `Option < GlobalEntityId >` |  Optional replacement target. |
| `kind` | `Option < String >` |  Optional replacement kind. |
| `policy` | `Option < String >` |  Optional replacement policy. |

#### `UpdateUsdCurveView`

 Coalesced geometry update for a projected USD curve or keyed scene view.
 Spatial geometry is not projected onto terrain and does not move its anchor.
 No USD layer, document generation or physical geometry is changed.

- *defined in:* `crates/lunco-luncosim-edit-ui/src/script_tools.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `u64` |  Mounted document owning the curve and anchor. |
| `root_entity_id` | `u64` |  Anchor identity. A keyed curve uses its own entity here. |
| `curve_entity_id` | `u64` |  Stable identity of the curve geometry. |
| `points` | `Vec < [f64 ; 3] >` |  Ordered centerline points in the route parent's local USD coordinates. |
| `projection` | `UsdCurveViewProjection` |  Spatial points are curve-local; surface points retain route-parent coordinates. |
| `normals` | `Vec < [f64 ; 3] >` |  Optional per-point ribbon normals. An empty array selects local Y. |
| `width_m` | `f64` |  Full ribbon width in metres. |

### `lunco-scene-commands` <a id="lunco-scene-commands"></a>

#### `DetachJoint`

 Release an admitted physics joint through its solver-safe retirement owner.

- *defined in:* `crates/lunco-scene-commands/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The joint's stable entity identity. |
| `intent` | `lunco_core :: EditIntent` |  Interactive (default) releases the live joint. Persistent edits its owning USD document. |

#### `RotateEntity`

 Set an entity's world ORIENTATION — the rotational twin of [`MoveEntity`].

 Reachable as `cmd("RotateEntity", #{entity_id, rotation: [x, y, z, w]})`, or
 `set_world_rotation(id, q)` from the rhai prelude. The quaternion is the same
 `[x, y, z, w]` form `world_rotation(id)` returns and `qrot` consumes, so a
 script can read an orientation, transform it, and write it back without ever
 converting representation.

 The public quaternion is expressed in [`lunco_spatial::ActivePhysicsFrame`], the
 same semantic frame as `MoveEntity`. Rotation is not frame-invariant: a
 rotating body Grid and a rotated assembly parent both change the local
 quaternion that must be stored on the entity. The observer performs that
 hierarchy conversion once, against the pose physics holds
 (`SimulationPoseQuery`), so the value `world_rotation(id)` returns writes
 back unchanged from any schedule. To turn a mounted part relative to its
 parent, use [`RotateEntityLocal`].

 `lunco_usd_avian_core::PhysicsBridgeSystems::Read` derives the physics pose
 from the external `Transform` write and carries it to jointed descendants.
 A body therefore receives both pose channels from its physics pose, and the
 same pose is published to `Position`/`Rotation` with the write so later
 commands in the frame compose with it. The body is pinned Kinematic for the
 move, as `MoveEntity` does, so the solver treats the new pose as
 authoritative rather than fighting it. When `AngularVelocity` is present,
 the live handler also publishes a bounded one-tick angular pulse so jointed
 bodies receive the rotation; cleanup clears it after the physics step.

- *defined in:* `crates/lunco-scene-commands/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID from `ListEntities`, resolved to the live  Bevy entity by `GlobalEntityIndex`. |
| `rotation` | `[f64 ; 4]` |  Target world orientation as `[x, y, z, w]`. Normalised on arrival — a  quaternion that has been interpolated or sampled is unit only to float  tolerance, and refusing it would make this fail for poses that are  perfectly usable. A degenerate (near-zero) quaternion IS refused: it  names no orientation, and silently substituting identity would spin the  body to an attitude the caller never asked for. |
| `intent` | `lunco_core :: EditIntent` |  Live by default; Persistent explicitly authors the accepted rotation. |

#### `RotateEntityLocal`

 Set an entity's ORIENTATION relative to its parent: a gimbal, a propeller,
 a dish or any other mounted part.

 Reachable as `cmd("RotateEntityLocal", #{entity_id, rotation: [x, y, z, w]})`,
 or `set_local_rotation(id, q)` from the rhai prelude. It reads no pose, so it
 is exact on a moving parent and safe to call every drawn frame. Physics
 bodies are refused: their orientation belongs to [`RotateEntity`].
 Runtime presentation only; authored rotations are USD edits.

- *defined in:* `crates/lunco-scene-commands/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID from `ListEntities`. |
| `rotation` | `[f64 ; 4]` |  Parent-relative orientation as `[x, y, z, w]`, normalised on arrival. |

#### `SelectEntities`

 Change the live scene selection. The one selection command for the API,
 Rhai and tools, in Editor and runtime modes alike; the editor projects its
 highlight and transform gizmo from the resulting [`SelectedEntities`].

- *defined in:* `crates/lunco-scene-commands/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `entity_ids` | `Vec < u64 >` |  API-stable global entity IDs from `ListEntities`. Every id must name a  live entity, or the command is rejected and nothing changes. |
| `intent` | `SelectionIntent` |  `Replace` (default; an empty list clears), `Extend`, `Toggle` or  `Remove`. |
| `gizmo` | `bool` |  Show the editor's transform gizmo on the resulting selection. |

## USD / scenes

### `lunco-usd-commands` <a id="lunco-usd-commands"></a>

#### `AddCameraPrim`

 Author a `def Camera` prim with the given grid-absolute pose under the
 document's default prim, in [`LayerId::root`], as one undo unit.

 The caller supplies the pose; the window's `AddCameraHere` captures it from
 the exposed viewport camera. An omitted name takes the first free `View_N`;
 a name that is already a prim is rejected rather than overwritten.

- *defined in:* `crates/lunco-usd-commands/src/camera_prim.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Target USD document. |
| `name` | `Option < String >` |  Prim name for the new camera. `None` picks the first free `View_N`. |
| `translate` | `[f64 ; 3]` |  Grid-absolute translation in metres. |
| `rotate_xyz_degrees` | `[f64 ; 3]` |  Rotation as USD `xformOp:rotateXYZ` degrees. |

#### `SetDomeLight`

 Author the scene's HDRI environment: a `UsdLuxDomeLight` carrying
 `inputs:texture:file`. Projected by `lunco_usd_bevy_light::dome` into a skybox +
 image-based lighting.

 **This is the only way to change the environment at runtime.** It lowers to
 [`UsdOp`]s and goes through [`apply_ops_as_change_set_result`], so the edit saves,
 journals, undoes as ONE unit, and replicates — exactly like any other USD
 edit. Writing to the `Skybox`/`EnvironmentMapLight` components
 directly would light the local viewport and be invisible to all four of
 those, which is the failure mode this command exists to prevent.

 Idempotent: `AddPrim` is a `define_prim`, so re-issuing hot-replaces the
 dome rather than stacking duplicates. Every field is `Option` — `None`
 leaves the authored value alone, so a lighting tweak need not restate the
 texture.

- *defined in:* `crates/lunco-usd-commands/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `Option < DocumentId >` |  Document to author into. `None` uses the authoritative mounted scene's document. |
| `path` | `Option < String >` |  Prim path of the dome. `None` selects `Sky` below the authoritative  mounted root. Documents outside that scene require an explicit path. |
| `texture` | `Option < String >` |  `inputs:texture:file` — the HDRI, resolved relative to the stage layer  (e.g. `../hdri/lunar_horizon_2k.hdr`). Equirectangular (`.hdr`, `.png`)  or a `.ktx2` cubemap. |
| `intensity` | `Option < f32 >` |  `inputs:intensity` — multiplier on the image (1.0 = as authored). |
| `exposure` | `Option < f32 >` |  `inputs:exposure` — stops, applied as intensity × 2^exposure. |
| `color` | `Option < [f32 ; 3] >` |  `inputs:color` — linear RGB tint multiplied into the image. |
| `rotation` | `Option < [f64 ; 3] >` |  `xformOp:rotateXYZ`, **degrees** — spins the environment. The usual case  is yaw only (`[0, heading, 0]`). |
| `skybox` | `Option < bool >` |  `lunco:dome:skybox` — `false` lights the scene from the HDRI but leaves  the sky black. The lunar case: real bounce light, no visible sky. |

## Modelica modeling & simulation

### `lunco-modelica-core` <a id="lunco-modelica-core"></a>

#### `SetModelInput`

 Admit a live Modelica input at the next fixed simulation tick, or update an
 editor-only model through its canonical input owner.

 This command is owned by the UI-free Modelica core, so the same reflected
 command is available to headless API hosts, the workbench, and Rhai. Its
 live-session acknowledgement includes the target and admission stamp, and
 its live commit uses the co-simulation layered-input owner, including
 controller/program priority. Editor-only models retain their port writer.

- *defined in:* `crates/lunco-modelica-core/src/model_commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document id; zero selects the documented active-document default. |
| `target_gid` | `Option < GlobalEntityId >` |  Stable live Modelica entity identity; selects a runtime participant directly.  When provided, `doc_id` must be zero. |
| `name` | `String` |  Declared Modelica input name. |
| `value` | `f64` |  Finite runtime input value; live-session inputs are admitted unchanged for their next tick. |
| `producer_id` | `Option < u64 >` |  Stable caller identity for API, direct typed, and actorless Rhai inputs.  Twin Rhai calls use their actor identity and omit this field. |

### `lunco-modelica-ui` <a id="lunco-modelica-ui"></a>

#### `AddCanvasPlot`

 Drop a "Scope" plot onto the active canvas.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/diagram.rs`

| Field | Type | Description |
|---|---|---|
| `x` | `f32` |   |
| `y` | `f32` |   |
| `width` | `f32` |   |
| `height` | `f32` |   |
| `signal` | `String` |   |

#### `AddLibraryComponent`

 Insert a library component into the active Modelica model. Successive
 components step across a grid. Refused without a writable model.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/palette.rs`

| Field | Type | Description |
|---|---|---|
| `class` | `String` |  Fully-qualified name of the component's class. |

#### `AddModelicaDiagramNode`

 Add a component of a library class.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `class` | `String` |  Qualified class name. |
| `x` | `f64` |  Its middle; the diagram's Y axis points down. |
| `y` | `f64` |   |

#### `AddModelicaDiagramPlot`

 Put a plot on the diagram. It belongs to the view, not to the source.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `signal` | `String` |  Empty for a plot that is bound later. |
| `x` | `f64` |   |
| `y` | `f64` |   |

#### `AddSignalToPlot`

 Add one signal to an existing plot panel.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/plot.rs`

| Field | Type | Description |
|---|---|---|
| `plot` | `u64` |  `VizId` of the target plot panel. |
| `signal` | `String` |  Signal name to add. |
| `target_gid` | `Option < lunco_core :: GlobalEntityId >` |   |

#### `AutoArrangeDiagram`

 Lay the class's components out on a deterministic grid and persist the
 positions as one undo-able batch of `SetPlacement` ops — Dymola's
 **Edit → Auto Arrange**. The passive open-time fallback stacks components at
 the origin, so this is how an imported model gets a readable diagram.
 The window plans the grid from its canvas and sends the placements to the
 engine.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/nav.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document to arrange; unassigned (`0` over the API) = active. |

#### `BendModelicaDiagramWire`

 Bend a wire at these points.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `wire` | `String` |  `<instance>.<port> > <instance>.<port>`. |
| `points` | `Vec < DiagramWirePoint >` |   |

#### `BindModelicaDiagramPlot`

 Show another signal on a plot, or none.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `key` | `String` |   |
| `signal` | `String` |   |

#### `ClearConsole`

 Remove all messages from the console.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/console.rs`
- *fields:* none — call with `ClearConsole` (no params)

#### `ClearModelicaDiagnostics`

 Remove all entries from the Diagnostics panel.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/diagnostics.rs`
- *fields:* none — call with `ClearModelicaDiagnostics` (no params)

#### `ClearPaletteFilter`

 Show all components in the Component Library panel again.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/palette.rs`
- *fields:* none — call with `ClearPaletteFilter` (no params)

#### `CompileFromView`

 A view's Compile or Run gesture. The window resolves which class the view
 targets — the view's drill pin, the class every tab of the document is
 drilled into, the document's single preferred or only candidate, or the
 user's pick from the class picker — and sends the simulation-owned
 `CompileModel` or `RunActiveModel` with it. Automation should send those
 commands directly with an explicit class.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/compile.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document the view shows. Unassigned means the active document. |
| `class` | `Option < String >` |  The class the requesting view is drilled into, so a view of one class  never compiles the class another tab of the document shows. |
| `run` | `bool` |  Play after compiling, or resume a model that is already current. |

#### `ConfirmClassPicker`

 Answer the class picker that opens when a package has more than one runnable
 model: pin the class and carry on with what the picker was opened for, or close
 it. A class that is not offered is refused and the picker stays open.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/compile.rs`

| Field | Type | Description |
|---|---|---|
| `qualified` | `Option < String >` |  Class to pick. `None` = the class the dialog shows as picked. |
| `cancel` | `bool` |  Close the picker without running, as its Cancel button does. |

#### `ConnectModelicaDiagramPorts`

 Connect two ports with a `connect` equation.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `from` | `String` |  `<instance>.<port>`. |
| `to` | `String` |   |
| `points` | `Vec < DiagramWirePoint >` |  Where the wire bends; it finds its own way without. |

#### `CopyConsole`

 Copy all console messages to the clipboard as text.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/console.rs`
- *fields:* none — call with `CopyConsole` (no params)

#### `CopyModelicaDiagnostics`

 Copy all Diagnostics entries to the clipboard as text.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/diagnostics.rs`
- *fields:* none — call with `CopyModelicaDiagnostics` (no params)

#### `DeleteModelicaDiagramElements`

 Remove components with their connections, texts, plots and wires.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `nodes` | `Vec < String >` |   |
| `wires` | `Vec < String >` |   |

#### `DismissCompileError`

 Forget why a model does not compile. The next compilation reports again.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/model_view/toolbar.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document whose error to dismiss. |

#### `DragLibraryComponent`

 Start dragging a library component to a diagram, which inserts it where the
 pointer is released. Refused without a writable model.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/palette.rs`

| Field | Type | Description |
|---|---|---|
| `class` | `String` |  Fully-qualified name of the component's class. |

#### `DuplicateModelFromReadOnly`

 Duplicate a read-only (library) model into a new editable Untitled
 document. Unassigned `source_doc_id` (`0` over the API) means the active
 document.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/lifecycle.rs`

| Field | Type | Description |
|---|---|---|
| `source_doc_id` | `DocumentId` |   |

#### `EditModelicaDiagramBend`

 Add a bend to a wire at a point, or remove the one that is there.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `wire` | `String` |   |
| `x` | `f64` |   |
| `y` | `f64` |   |
| `remove` | `bool` |   |

#### `EditModelicaSetting`

 Change one Modelica setting from the text of its control. A value outside
 the limits of the setting is refused and changes nothing.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/settings.rs`

| Field | Type | Description |
|---|---|---|
| `setting` | `String` |  `word_wrap`, `auto_indent`, `text_percent`, `partial_classes`,  `max_nodes`, `timeout_secs`, `snap` or `grid_step`. |
| `value` | `String` |  The new value as text: `true`, `12` or `0.5`. |

#### `FastRunActiveModel`

 Fast Run — a view's Run gesture for the run setup it shows. It resolves
 the document, the class (explicit, drilled-in, or the class picker) and
 the setup draft's overrides, inputs and bounds, and sends them as one
 complete `RunExperiment`, which compiles and simulates off-thread and
 stores the result as an Experiment. See
 `docs/architecture/25-experiments.md`.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/compile.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |
| `class` | `Option < String >` |  Target class. When `None`, resolves via drilled-in class or picker. |
| `t_end` | `Option < f64 >` |  Override experiment StopTime (seconds). `None` = use annotation or fallback. |
| `dt` | `Option < f64 >` |  Override output interval / step (seconds, Modelica `Interval`). `None`  = use annotation or fallback. Mutually exclusive with `n_intervals`. |
| `n_intervals` | `Option < u32 >` |  Override output point count as a number of intervals (Modelica  `NumberOfIntervals`): emits `n + 1` evenly-spaced samples. The count  alternative to `dt`; when set it takes precedence and clears `dt`. |
| `tolerance` | `Option < f64 >` |  Override solver tolerance. `None` = use annotation or fallback. |
| `solver` | `Option < String >` |  Pin the solver to a registered id — `ListSolvers` enumerates them and is  the only vocabulary accepted. An unregistered id fails the run rather  than falling back, so a typo cannot silently produce numbers from a  different backend. `None`/`"auto"` lets the resolver pick from where the  run executes. |
| `h0` | `Option < f64 >` |  Override the solver's initial step (seconds). `None` = the backend's  span-based default. A diagnostic for long-horizon runs that fail at a  stiff transient near `t₀`. |

#### `FitCanvas`

 Zoom and pan the canvas so the whole diagram fits the viewport.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/nav.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document to fit; unassigned (`0` over the API) = active. |

#### `FocusComponent`

 Centre the canvas on one named component — how a screenshot or a review
 walkthrough targets a specific part of a large diagram.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/nav.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document to focus in; unassigned (`0` over the API) = active. |
| `name` | `String` |  Component instance name as it appears in the diagram. |
| `padding` | `f32` |  Margin in canvas units to leave around the component. |
| `select` | `bool` |  Also select this instance in the component inspector. |

#### `GetFile`

 Read a file's text and echo it to the log between `-- BEGIN --` /
 `-- END --` markers. A diagnostic for API callers that cannot see the host
 filesystem. The admitted asynchronous read uses the same native/OPFS
 backend and exact runtime lifetime as document sources.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/lifecycle.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Path to read, resolved the same way document sources are. |

#### `GoToModelicaDiagnostic`

 Move the code editor's caret to the place a Diagnostics entry names. An
 entry without a place leaves the caret where it is.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/diagnostics.rs`

| Field | Type | Description |
|---|---|---|
| `entry` | `u64` |  Number of the entry, the part of its row key before the dot. |

#### `InspectActiveDoc`

 Dump the active document's registry state to the log — id, source length,
 parse status, linked entities. A debugging verb for "what does the app
 actually think is open?", taking no parameters because it always targets
 whatever the user is looking at.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/inspect.rs`
- *fields:* none — call with `InspectActiveDoc` (no params)

#### `MoveComponent`

 Move a component instance in the diagram. The window resolves the class
 and the node size from its canvas and sends the placement to the engine.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/diagram.rs`

| Field | Type | Description |
|---|---|---|
| `class` | `String` |   |
| `name` | `String` |   |
| `x` | `f32` |   |
| `y` | `f32` |   |
| `width` | `f32` |   |
| `height` | `f32` |   |

#### `MoveModelicaDiagramNodes`

 Move components, texts and plots of the shown Modelica diagram.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |  The `view_id` of the surface `modelica_diagram`. |
| `nodes` | `Vec < MovedDiagramNode >` |   |

#### `NewPlotPanel`

 Open a new plot panel. With `source` set it duplicates that plot's signal
 bindings and picked series — "open another view of this, then diverge" —
 otherwise it starts from `signals`.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/plot.rs`

| Field | Type | Description |
|---|---|---|
| `title` | `String` |  Panel title. Empty = derived from `source` (`"<title> (copy)"`), or a  default when there is no source. |
| `signals` | `Vec < String >` |  Signal names to plot initially. |
| `target_gid` | `Option < lunco_core :: GlobalEntityId >` |  Explicit live source. Omitted uses only the active/pinned document's  simulator; a batch-only document adds historical picks without inventing  a live binding to an unrelated scene participant. |
| `source` | `u64` |  `VizId` of a plot to clone bindings from. `0` = start empty. |

#### `Open`

 Unified open command — dispatches on the URI scheme.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/lifecycle.rs`

| Field | Type | Description |
|---|---|---|
| `uri` | `String` |   |

#### `OpenFastRunSetup`

 Ask for the setup of the next Fast Run in a dialog, and run it when confirmed.
 The dialog changes the same setup as the Experiments panel; Cancel returns to
 what it was.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/compile.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document to run. Unassigned means the active document. |

#### `OpenInNewView`

 Open the same document in a new tab (split / sibling view).

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/lifecycle.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

#### `OpenModelicaDiagramNode`

 Open the class of a component.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `key` | `String` |   |

#### `PanCanvas`

 Pan the diagram canvas by an offset, leaving zoom alone.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/nav.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document to pan; unassigned (`0` over the API) = active. |
| `x` | `f32` |  Horizontal offset in canvas units. |
| `y` | `f32` |  Vertical offset in canvas units. |

#### `PressWelcomeRow`

 Press a row of the Welcome panel: open or close a section or a learning path,
 or open the model it names. An unknown row is refused.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/welcome.rs`

| Field | Type | Description |
|---|---|---|
| `row` | `String` |  The row's `key`. |

#### `ResizeModelicaDiagramNode`

 Give a component, text or plot another place and size.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `key` | `String` |   |
| `x` | `f64` |   |
| `y` | `f64` |   |
| `width` | `f64` |   |
| `height` | `f64` |   |

#### `ReverseModelicaDiagramWire`

 Swap the ends of a wire.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `wire` | `String` |   |

#### `SelectModelicaDiagramElements`

 Select these elements and nothing else.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `nodes` | `Vec < String >` |   |
| `wires` | `Vec < String >` |   |

#### `SetPlotScrubTime`

 Set the existing historical plot cursor, also consumed by DynamicSelect
 diagrams. This selects recorded samples; it never advances a simulation.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/plot.rs`

| Field | Type | Description |
|---|---|---|
| `plot` | `u64` |  Zero selects the canonical Modelica graph. |
| `time_s` | `Option < f64 >` |  Seconds in the experiment; omitted clears the cursor (latest sample). |

#### `SetPlotSignals`

 Replace one plot's exact signal selection. Unlike the additive telemetry
 action, this also retires earlier live bindings and historical picks, so a
 presentation cannot silently mix quantities from a previous analysis.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/plot.rs`

| Field | Type | Description |
|---|---|---|
| `plot` | `u64` |   |
| `signals` | `Vec < String >` |   |
| `target_gid` | `Option < lunco_core :: GlobalEntityId >` |  Omission uses only the active/pinned document's admitted simulator. |

#### `SetViewMode`

 Switch how a document is rendered — source text, diagram canvas, icon, or
 documentation.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/nav.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document to switch; unassigned (`0` over the API) = active. |
| `mode` | `String` |  One of `"text"`, `"diagram"`, `"icon"`, or `"docs"`. Anything else  leaves the mode unchanged. |
| `tab` | `u64` |  Tab of the document to switch; `0` = the one that is looked at. |

#### `SetZoom`

 Set the diagram canvas zoom factor directly, bypassing scroll-wheel steps —
 for scripted captures that need a repeatable framing.

- *defined in:* `crates/lunco-modelica-ui/src/ui/commands/nav.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document whose canvas to zoom; unassigned (`0` over the API) = active. |
| `zoom` | `f32` |  Zoom factor, `1.0` = 100%. |

#### `ShowActiveModel`

 Show the view of the active Modelica model in the current perspective.

 Each perspective has its own dock, so a model opened in another one is still
 the active document while no view of it is on screen here.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/workspace.rs`
- *fields:* none — call with `ShowActiveModel` (no params)

#### `ShowModelicaDiagramWires`

 Show or hide the wires; the source keeps them.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `shown` | `bool` |   |

#### `StyleModelicaDiagramWire`

 Change how a wire is drawn; what is left out stays as it is.

- *defined in:* `crates/lunco-modelica-ui/src/ui/panels/canvas_diagram/edits.rs`

| Field | Type | Description |
|---|---|---|
| `view_id` | `u64` |   |
| `wire` | `String` |   |
| `color` | `Option < String >` |  `#rrggbb`. |
| `thickness` | `Option < f64 >` |  0.05 to 2; 0.25 is the usual one. |
| `smooth` | `Option < bool >` |   |

## Co-simulation

### `lunco-cosim` <a id="lunco-cosim"></a>

#### `PauseSimulationObject`

 Suspend a complete coupled system. A participant's step in flight ends at its
 own communication point and is that participant's last.
 Membership follows active dynamic joints, physical ownership and all live
 simulation connections. Shared port connections therefore share suspension.
 Supervisors outside that graph remain live to explain or restart the scene.

- *defined in:* `crates/lunco-cosim/src/object_pause.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  Dynamic body from which the coupled-system closure is resolved. |
| `condition` | `String` |  Authored failure, damage or validity condition identity. |
| `detail` | `String` |  Measured values, engineering limits and explanation for Recent Events. |

## Vessels, mobility & control

### `lunco-controller` <a id="lunco-controller"></a>

#### `InjectWindowInput`

 Inject one native-style input event into the local application window.

 This is the generic automation boundary for Rhai, API clients, playback,
 and accessibility tooling. It does not invoke a scene tool or semantic
 command directly. Instead, the next input phase receives the same Bevy
 `WindowEvent` plus typed keyboard/mouse messages that the winit backend
 normally emits, so every existing consumer follows its ordinary path.

 Absolute `PointerMove { x, y }` drives cursor picking and UI. Relative
 `MouseMotion { delta_x, delta_y }` supplies raw mouse input for camera look.
 Hold the configured look button to rotate; cursor positioning alone does
 not rotate the camera. Input coordinates and deltas must be finite.

- *defined in:* `crates/lunco-controller/src/window_input.rs`

| Field | Type | Description |
|---|---|---|
| `event` | `WindowInputEvent` |   |

#### `PresentLocalIntents`

 Replace the set of intents the presenting World holds for the local
 embodiment. Names use the canonical intent vocabulary (`forward`, `brake`,
 …); an empty set releases every presented intent.

- *defined in:* `crates/lunco-controller/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `held` | `Vec < String >` |  Canonical names of the held intents. |

#### `SetControlPath`

 Declare that commands can (or cannot) currently reach `target`.

 The generic verb behind [`lunco_core_session::ControlPathRegistry`]. A mission
 script computes the DOMAIN fact and states the CONSEQUENCE here; an authored
 policy ([`lunco_core_session::AUTHORIZE_HOOK`]) then decides what to refuse.
 Space School does exactly that — `ss3_radio_shadow.rhai` reads real link geometry
 with `can_reach(radio, "earth")` and calls this — which keeps doc 49's split one
 layer up: the kernel computes geometry, the script decides what it means, and
 nothing in Rust ever concludes "no link ⇒ no control" (a store-and-forward
 mission would disagree).

 It lives here rather than in `lunco-core` for a mechanical reason: `#[Command]`
 expands to `lunco_core::…` paths, so a command cannot be declared inside that
 crate. Beside `drive_from_bindings` is the right second choice — this is the path
 it gates.

- *defined in:* `crates/lunco-controller/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The vessel commands cannot reach. |
| `down` | `bool` |  `true` ⇒ commands do not reach `target`. |

#### `SimulateIntent`

 Force an intent held or released, as if a key were pressed — the headless way to
 drive a possessed vessel over the API or from rhai.

 `held = true` is "stuck" (the key is down and stays down); `held = false` is
 "unstuck" (released). This command remains the level-triggered surface for
 driving a held control value. Use [`SimulateIntentEdge`] for an atomic
 momentary press/release or pulse. The named intent is the USD control
 vocabulary (`forward`, `action`, `yaw_left`, …), parsed by
 [`lunco_control_core::parse_user_intent`], so it matches whatever a vessel's
 `Controls` profile binds.

- *defined in:* `crates/lunco-controller/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `intent` | `String` |  Intent name (`forward`, `backward`, `left`, `right`, `yaw_left`, `yaw_right`,  `action`, `release`, …). |
| `held` | `Option < bool >` |  Required: `true` holds the intent; `false` releases it. |
| `target` | `Entity` |  The **entity this intent drives** (normally a vessel or avatar command  surface). An intent is meaningless without its target: two spawns of one  asset are two distinct entities, and a targetless intent is rejected. Over  the API this takes the target's `api_id` — the `GlobalEntityId` reported by  `ListEntities` — and is resolved to the live entity. |
| `producer_id` | `Option < u64 >` |  Stable caller identity for API, direct typed, and actorless Rhai input.  It must be nonzero and remain the same across that producer's session.  Twin Rhai scenarios use their stable actor identity instead. |

#### `SimulateIntentEdge`

 Deliver one atomic target-scoped semantic edge without requiring callers to
 emulate a pulse with ordered `held: true` / `held: false` commands.

 This is the API/Rhai/network entry point. The handler validates the shared
 intent vocabulary and emits [`lunco_control_core::SemanticIntentEdge`]; it does not
 decide which port or mechanism the consuming Twin should actuate.

- *defined in:* `crates/lunco-controller/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The entity whose semantic control surface receives the edge. |
| `intent` | `String` |  Intent name (`action`, `release`, `forward`, …). |
| `edge` | `String` |  `pressed`, `released`, or `pulse`. |
| `producer_id` | `Option < u64 >` |  Stable caller identity for API, direct typed, and actorless Rhai input.  It must be nonzero and remain the same across that producer's session.  Twin Rhai scenarios use their stable actor identity instead. |

### `lunco-hardware` <a id="lunco-hardware"></a>

#### `OpenWebPage`

 Open a page in the user's web browser. The URL must be `https` on a host the
 Twin declares in `twin.toml` `[network] page_hosts`.

- *defined in:* `crates/lunco-hardware/src/external.rs`

| Field | Type | Description |
|---|---|---|
| `url` | `String` |  `https` URL on a declared page host. |

#### `UnwatchJson`

 End the JSON watch named `id`.

- *defined in:* `crates/lunco-hardware/src/external.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |   |

#### `UnwatchModbus`

 End the Modbus watch started for `prefix`; its threads close their ports.

- *defined in:* `crates/lunco-hardware/src/external.rs`

| Field | Type | Description |
|---|---|---|
| `prefix` | `String` |   |

#### `UnwatchSerialLines`

 End the line watch started for `prefix`; its threads close their ports.

- *defined in:* `crates/lunco-hardware/src/external.rs`

| Field | Type | Description |
|---|---|---|
| `prefix` | `String` |   |

#### `WatchJson`

 Fetch a JSON document now and then every `every_s` seconds. The URL must
 be `https` on a host the Twin declares in `twin.toml` `[network] fetch_hosts`.

- *defined in:* `crates/lunco-hardware/src/external.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |  Name carried by the `fetch.json` events of this watch. |
| `url` | `String` |  `https` URL on a declared fetch host. |
| `every_s` | `u64` |   |

#### `WatchModbus`

 Poll the same register block on every serial port whose name starts with
 `prefix`, and send what the ports hold as `modbus.snapshot` events.

 An event holds `prefix`, `time_s` and `ports`. Each port has its name `port`,
 an `error`, the `registers` last read, the UTC `time_s` they were received or
 the read failed, `valid`, which is false after a failure, and `age_s`, the
 seconds from that time to the event.

- *defined in:* `crates/lunco-hardware/src/external.rs`

| Field | Type | Description |
|---|---|---|
| `prefix` | `String` |  Start of the port names to read. On Linux and macOS a `/dev/` path:  `/dev/ttyUSB`, `/dev/ttyACM`, a stable `/dev/serial/by-id/usb-…`  name that survives a replug, or a `/dev/serial/by-path/…` name for an  adapter with no serial number, fixed to the USB socket it is in. On Windows a `COM` name: `COM` for every  port, `COM3` for one. |
| `baud` | `u32` |   |
| `parity` | `String` |  `none`, `even` or `odd`; omitted means `none` (8N1). |
| `address` | `u8` |   |
| `registers` | `String` |  `holding` (function 0x03) or `input` (function 0x04); omitted means  `holding`. |
| `start` | `u16` |   |
| `count` | `u16` |   |
| `period_ms` | `u64` |  Time between reads, 20 to 60000 ms. |

#### `WatchSerialLines`

 Read the text lines that devices print on every serial port whose name
 starts with `prefix`, and send them as `serial.lines` events. Nothing is
 written to the port.

 An event holds `prefix`, `time_s` and `ports`. Each port has its name
 `port`, an `error`, the `connection` its lines come from (a new number each
 time the port is opened), the `count` of lines received on that connection,
 and the `lines` received since the last event. Each line has its `number` in
 that count, the UTC `time_s` it was received, its `text`, and an `error` if
 its text could not be read. Without new lines an event is sent twice a
 second.

- *defined in:* `crates/lunco-hardware/src/external.rs`

| Field | Type | Description |
|---|---|---|
| `prefix` | `String` |  Start of the port names to read, as in [`WatchModbus`]. |
| `baud` | `u32` |   |
| `parity` | `String` |  `none`, `even` or `odd`; omitted means `none` (8N1). |

## Embodiment & possession

### `lunco-avatar` <a id="lunco-avatar"></a>

#### `InspectVessels`

 Diagnostic read-out of every **commandable** vessel's *control authority* state —
 the chain that decides whether the stick actually flies it:
 `GlobalEntityId` (needed for ownership + the model's `piloted` sensor),
 `ControlBinding` (intent→port map from the USD `Controls` scope), alongside
 the `SessionRegistry` owner and live `piloted` manual-input authority. Logs one
 `[inspect]` line per vessel at INFO. API-driven: `{"type":"ExecuteCommand","command":"InspectVessels"}`.

- *defined in:* `crates/lunco-avatar/src/lib.rs`
- *fields:* none — call with `InspectVessels` (no params)

## Workbench UI & panels

### `lunco-ui` <a id="lunco-ui"></a>

#### `ActOnTreeRow`

 Do something to a row of a tree panel, such as Entities, as a click, a key or
 its menu does. A row that is not in the tree, or an act it does not take, is
 refused.

- *defined in:* `crates/lunco-ui/src/tree_panel.rs`

| Field | Type | Description |
|---|---|---|
| `tree` | `String` |  Id of the panel, such as `entity_list`. |
| `row` | `String` |  Key of the row, as published in the panel's `rows`. |
| `act` | `String` |  `press`, `add` (to the selection), `open`, `toggle` (a branch), `menu`,  `rename` or `drag`. |
| `value` | `String` |  The key of the menu item, or the new name. |

#### `AnswerModal`

 Press a button of the open dialog by its label.

- *defined in:* `crates/lunco-ui/src/modal/mod.rs`

| Field | Type | Description |
|---|---|---|
| `button` | `String` |  Label of the button, such as `Save`. |

#### `ClearRuntimeUiValues`

 Remove screen values from a namespace; empty `names` removes all of them.

- *defined in:* `crates/lunco-ui/src/values.rs`

| Field | Type | Description |
|---|---|---|
| `namespace` | `String` |   |
| `names` | `Vec < String >` |   |

#### `CloseModal`

 Close the open dialog as if its Cancel button was pressed.

- *defined in:* `crates/lunco-ui/src/modal/mod.rs`
- *fields:* none — call with `CloseModal` (no params)

#### `EditPropertyRow`

 Change one row of a property panel, such as the Inspector, or press it. The
 row's owner turns the value into its own command, such as a USD edit. A row that
 is not shown, or a value the row cannot hold, is refused.

- *defined in:* `crates/lunco-ui/src/property_panel.rs`

| Field | Type | Description |
|---|---|---|
| `panel` | `String` |  Id of the panel, such as `sandbox_inspector`. |
| `row` | `String` |  Key of the row, as published in the panel's `rows`. |
| `value` | `String` |  The new value as text; empty for a button. |

#### `EditRuntimeUiCode`

 Do what a toolbar button of a `<code>` element stands for. `command` is one of
 `copy`, `cut`, `paste`, `select_all`, `undo`, `redo`, `find`, `find_next` and
 `find_previous`; `id` is the element's.

- *defined in:* `crates/lunco-ui/src/code_input.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |
| `id` | `String` |   |
| `command` | `String` |   |

#### `InspectRuntimeHuds`

 Inspect user permission, current eligibility and actual retained HUD visibility.

- *defined in:* `crates/lunco-ui/src/huds.rs`
- *fields:* none — call with `InspectRuntimeHuds` (no params)

#### `InspectRuntimeUiCharts`

 List the charts of mounted surfaces with what each one shows. `surface`
 limits the list to one surface id; empty lists every chart.

- *defined in:* `crates/lunco-ui/src/chart.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |

#### `InspectRuntimeUiCode`

 Read what the `<code>` elements of a surface show: the text, the caret and
 selection, the lines in view, the marks and the search.

- *defined in:* `crates/lunco-ui/src/code_input.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |

#### `InspectRuntimeUiDiagrams`

 List the diagrams of mounted surfaces with what each one shows: node and
 wire positions in window pixels, the zoom, the selection and the text sizes.
 `surface` limits the list to one surface id; empty lists every diagram.

- *defined in:* `crates/lunco-ui/src/diagram.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |

#### `InspectRuntimeUiForm`

 Read the values of a form of the active Twin or the application, for
 integration tests and diagnostics.

- *defined in:* `crates/lunco-ui/src/forms.rs`

| Field | Type | Description |
|---|---|---|
| `form_id` | `String` |   |

#### `InspectRuntimeUiNodes`

 List runtime UI nodes and layout faults. `surface` limits the list to one
 surface id; empty lists every mounted surface.

- *defined in:* `crates/lunco-ui/src/ui_probe.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |

#### `InspectRuntimeUiTables`

 List the tables of mounted surfaces with what each one shows. `surface`
 limits the list to one surface id; empty lists every table.

- *defined in:* `crates/lunco-ui/src/table.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |

#### `InspectRuntimeUiValues`

 Read the active Twin's screen values on a namespace, typed.

- *defined in:* `crates/lunco-ui/src/values.rs`

| Field | Type | Description |
|---|---|---|
| `namespace` | `String` |   |

#### `OpenSettings`

 Open the settings of one area, such as `graphics`. An unknown page is refused
 with the ids there are.

- *defined in:* `crates/lunco-ui/src/settings_panel.rs`

| Field | Type | Description |
|---|---|---|
| `page` | `String` |  Id of the page; empty for the page shown last. |

#### `PressRuntimeUiNode`

 Press a button, select, checkbox, slider, menu or colour by element `id` or exact
 `label`, with the real pointer at its centre. `surface` narrows the search to
 one surface id.

- *defined in:* `crates/lunco-ui/src/ui_probe.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |
| `id` | `String` |   |
| `label` | `String` |   |

#### `RenameRuntimeUiRow`

 Edit the name of a tree's row in place, as F2 does. A row that is not shown
 or cannot be renamed is refused.

- *defined in:* `crates/lunco-ui/src/table/tree.rs`

| Field | Type | Description |
|---|---|---|
| `tree` | `String` |  Namespace of the surface that shows the tree. |
| `row` | `String` |  The row's `key`. |

#### `RevealRuntimeUiRow`

 Scroll the row `key` of a keyed collection into view. A list with a
 `row_height` builds only the rows near the view, so the controls of another
 row can be inspected and pressed only after this. `surface` names the list's
 surface and `source` its data source.

- *defined in:* `crates/lunco-ui/src/ui_probe.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |
| `source` | `String` |   |
| `key` | `String` |   |

#### `SelectRuntimeUiCode`

 Select from one place of a `<code>` element's text to another, scroll there
 and let the keyboard write there. Lines and columns count characters from 1.

- *defined in:* `crates/lunco-ui/src/code_input.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |
| `id` | `String` |   |
| `line` | `u32` |   |
| `column` | `u32` |   |
| `end_line` | `u32` |   |
| `end_column` | `u32` |   |

#### `SetRuntimeHudVisibility`

 Set whether a dismissible HUD in the current scene may be displayed.

- *defined in:* `crates/lunco-ui/src/huds.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |  Surface id from InspectRuntimeHuds. |
| `visible` | `Option < bool >` |  True or false overrides the authored visibility setting; omission resets to automatic. |

#### `SetRuntimeUiChartSignals`

 Replace the series that were added to a chart with `accepts_signals`. Each
 row has a `prim`, a `signal` and optionally a `label`.

- *defined in:* `crates/lunco-ui/src/chart_control.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |
| `chart` | `String` |   |
| `signals` | `Vec < BTreeMap < String, String > >` |   |

#### `SetRuntimeUiDataSource`

 Publish keyed rows from the presentation policy of the active Twin, or of the
 open scene when it has none. A declared
 data source can feed a native dropdown without creating a hidden HUI list;
 collection sources use the same rows for their authored HUI host. The rows
 replace the published ones, or with `merge` join them: a row whose key is
 already published takes that row's place and the others follow the last row.

- *defined in:* `crates/lunco-ui/src/forms.rs`

| Field | Type | Description |
|---|---|---|
| `namespace` | `String` |   |
| `source` | `String` |   |
| `items` | `Vec < BTreeMap < String, String > >` |   |
| `merge` | `bool` |   |

#### `SetRuntimeUiFormStatus`

 Set the inline status text for a Twin-authored HTML form.

- *defined in:* `crates/lunco-ui/src/forms.rs`

| Field | Type | Description |
|---|---|---|
| `form_id` | `String` |   |
| `status` | `String` |   |

#### `SetRuntimeUiFormValues`

 Set or patch a Twin-authored HTML form's current values. Values are strings
 at the form boundary; Twin policy owns domain parsing and validation.

- *defined in:* `crates/lunco-ui/src/forms.rs`

| Field | Type | Description |
|---|---|---|
| `form_id` | `String` |   |
| `values` | `BTreeMap < String, String >` |   |

#### `SetRuntimeUiValues`

 Set typed screen values on one runtime surface namespace of the active
 Twin, or of the open scene when it has none. Values are patched: names not given keep their value.

- *defined in:* `crates/lunco-ui/src/values.rs`

| Field | Type | Description |
|---|---|---|
| `namespace` | `String` |   |
| `values` | `BTreeMap < String, RuntimeUiValue >` |   |

#### `ToggleRuntimeUiRow`

 Open a closed row of a list or tree, or close an open one.

- *defined in:* `crates/lunco-ui/src/folds.rs`

| Field | Type | Description |
|---|---|---|
| `list` | `String` |  The list's name, usually its panel id. |
| `row` | `String` |  The row's `key`. |

#### `TypeRuntimeUiNode`

 Click a text input by element `id` or exact `label` and type `text` into
 it, one native key press per character. The text is appended.

- *defined in:* `crates/lunco-ui/src/ui_probe.rs`

| Field | Type | Description |
|---|---|---|
| `surface` | `String` |   |
| `id` | `String` |   |
| `label` | `String` |   |
| `text` | `String` |   |

### `lunco-workbench` <a id="lunco-workbench"></a>

#### `AddKeybindingParameter`

 Add an empty parameter to the command shortcut being edited.

- *defined in:* `crates/lunco-workbench/src/keybindings_panel.rs`
- *fields:* none — call with `AddKeybindingParameter` (no params)

#### `ChooseMenuEntry`

 Choose a row of a menu of the title bar, such as `file.save_all`. No menu has
 to be open. `InspectMenus` lists the rows; one that is not offered now is
 refused with the reason.

- *defined in:* `crates/lunco-workbench/src/menu_bar.rs`

| Field | Type | Description |
|---|---|---|
| `entry` | `String` |  The row's `key`. |

#### `ChooseTabMenuItem`

 Run an entry of the context menu of a dock tab. An entry the tab does not
 offer now is refused.

- *defined in:* `crates/lunco-workbench/src/tab_menu.rs`

| Field | Type | Description |
|---|---|---|
| `kind` | `String` |  The kind of the tab, or the id of a panel that has one tab. |
| `instance` | `Option < u64 >` |  The instance of a tab that has siblings of its kind. |
| `item` | `String` |  The entry's `key`. |

#### `ConfigureDiagramPresentation`

 Configure native diagram presentation through the UI settings owner.
 Omitted fields retain their current preference.

- *defined in:* `crates/lunco-workbench/src/theme_command.rs`

| Field | Type | Description |
|---|---|---|
| `show_controls` | `Option < bool >` |   |
| `semantic_zoom` | `Option < bool >` |   |
| `use_authored_colors` | `Option < bool >` |   |
| `show_hover_values` | `Option < bool >` |   |

#### `EditKeybinding`

 Open a binding in the editor of the Keybindings panel.

- *defined in:* `crates/lunco-workbench/src/keybindings_panel.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `String` |  `intent:<name>` or `command:<name>`. |
| `keys` | `String` |  Keys to start with instead of the current ones. Empty keeps the current. |

#### `EditTwinSetting`

 Change one setting of the active Twin from the text of a form field. The
 text is read as the type the setting has; an unusable one is refused and
 changes nothing.

- *defined in:* `crates/lunco-workbench/src/twin_settings.rs`

| Field | Type | Description |
|---|---|---|
| `key` | `String` |  The key in `[settings]` of `twin.toml`. |
| `value` | `String` |  The new value as text: `true`, `12`, `0.5` or any text. |

#### `InspectMenus`

 List the rows of a menu of the title bar as they are now, with the reason why
 a row is disabled.

- *defined in:* `crates/lunco-workbench/src/menu_bar.rs`

| Field | Type | Description |
|---|---|---|
| `menu` | `String` |  A menu, such as `view`, or one of its rows, such as `view.huds`; empty for the menus themselves. |

#### `PostRecentEvent`

 Add an entry to Recent Events under the `script` source, without an
 on-screen notice. `level` is `info` (the default), `warn` or `error`.

- *defined in:* `crates/lunco-workbench/src/recent_events.rs`

| Field | Type | Description |
|---|---|---|
| `text` | `String` |  The message text. |
| `level` | `String` |  `info`, `warn` or `error`; empty means `info`. |

#### `RemoveKeybindingParameter`

 Remove a parameter of the command shortcut being edited.

- *defined in:* `crates/lunco-workbench/src/keybindings_panel.rs`

| Field | Type | Description |
|---|---|---|
| `parameter` | `String` |  The parameter's row key. |

#### `RestoreDefaultKeybinding`

 Give a global binding its shipped keys back.

- *defined in:* `crates/lunco-workbench/src/keybindings_panel.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `String` |  `intent:<name>` or `command:<name>`. |

#### `SaveKeybinding`

 Save what the editor of the Keybindings panel holds.

- *defined in:* `crates/lunco-workbench/src/keybindings_panel.rs`

| Field | Type | Description |
|---|---|---|
| `editor` | `String` |  `intent` for the movement or action being edited, `command` for the  command shortcut. |

#### `SetCommandKeyBinding`

 Set a named application command shortcut, including its typed arguments and
 text-editing eligibility. Empty keys explicitly unbind the shortcut.

- *defined in:* `crates/lunco-workbench/src/keybindings.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |   |
| `keys` | `Vec < KeyCode >` |   |
| `command` | `String` |   |
| `arguments` | `Vec < CommandBindingArgument >` |   |
| `allow_in_text` | `bool` |   |

#### `SetInputIntentBinding`

 Set an application input intent's physical key alternatives. Empty keys
 explicitly unbind the intent; restore defaults through the settings owner.

- *defined in:* `crates/lunco-workbench/src/keybindings.rs`

| Field | Type | Description |
|---|---|---|
| `intent` | `String` |   |
| `keys` | `Vec < KeyCode >` |  Alternatives, each using a single physical key. Use command chords for commands. |

#### `SetInterfaceScale`

 Set the interface scale, a multiplier on the operating-system scale
 factor (`1.0` follows the system). Persists like the Settings ▸
 Appearance control.

- *defined in:* `crates/lunco-workbench/src/interface_scale.rs`

| Field | Type | Description |
|---|---|---|
| `scale` | `f32` |   |

#### `SetKeybindingParameterType`

 Change the type of a parameter being edited, which resets its value.

- *defined in:* `crates/lunco-workbench/src/keybindings_panel.rs`

| Field | Type | Description |
|---|---|---|
| `parameter` | `String` |  The parameter's row key. |
| `kind` | `String` |  `text`, `flag`, `integer`, `unsigned` or `number`. |

#### `SetTheme`

 Select a theme by one of the names the theme policy offers.

- *defined in:* `crates/lunco-workbench/src/theme_command.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |   |
| `persist` | `Option < bool >` |  `false` = apply for this session only, leave `settings.json` alone.  Default `true`. |

#### `UnbindKeybinding`

 Remove the keys of a global binding.

- *defined in:* `crates/lunco-workbench/src/keybindings_panel.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `String` |  `intent:<name>` or `command:<name>`. |

## Scripting & scenarios

### `lunco-scripting` <a id="lunco-scripting"></a>

#### `SetScenarioPaused`

 Pause or resume the scenario attached to `target`.

- *defined in:* `crates/lunco-scripting/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |   |
| `paused` | `bool` |   |

#### `StopScenario`

 Stop and detach the scenario from `target`.

- *defined in:* `crates/lunco-scripting/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |   |

## Documents & twins

### `lunco-doc-bevy` <a id="lunco-doc-bevy"></a>

#### `CloseDocument`

 Request to remove the document from its registry (and any linked
 runtime state — entities, caches).

 Handled per-domain: the owning registry calls its remove-document
 path, which fires [`DocumentClosed`]. Foreign domains ignore the
 trigger. Idempotent — closing a non-existent or already-closed
 document is a no-op.

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  The document to close. |

#### `DiscardDocument`

 Explicitly discard the current document state and restore its file source.

 The owning domain performs the file read asynchronously, then resets the
 document and its undo history through its registry. Untitled documents are
 closed because they have no file source to restore; read-only origins are
 rejected by the owner.

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  The document whose local edits should be discarded. |

#### `ForkDocument`

 Fork an open file-backed document into an independently editable untitled
 document.

 The owning domain copies its typed authored state and history through its
 [`lunco_doc::ForkableDocument`] implementation. The fork has no file
 identity until [`SaveAsDocument`] assigns one, so two open documents cannot
 save over the same path.

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `source_doc_id` | `DocumentId` |  Existing document to snapshot. |
| `name` | `String` |  Untitled name shown until Save-As. |

#### `InvokeEditorIntent`

 Invoke a document intent through the shared configurable command keymap.

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `intent` | `EditorIntent` |   |

#### `NewDocument`

 Create a new untitled document of the given kind.

 `kind` is the registered `DocumentKindId` string (`"modelica"`,
 `"usd"`, `"sysml"`, …). An empty `kind` creates the first kind File → New
 lists. A kind that no loaded domain can create is refused.

 The result carries the new document's `doc_id`.

 Domain crates add observers that gate on `cmd.kind == "<their_id>"` and
 create the document. `lunco-workspace` resolves the empty kind and refuses
 an unknown one.

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `kind` | `String` |  Registered document kind id, or empty for "default". |

#### `OpenFile`

 Open a file at `path` as a document.

 For a USD, Modelica or SysML file the result arrives once the file is read
 and carries the `doc_id` of its document, or the reason it did not open. A
 USD file outside the open Twins is a scene: it replaces the workspace, and
 the result arrives when its document is open. A USD asset address mounts a
 scene and answers as `LoadScene` does; a text file opens as a window tab,
 which has no document id.

 An empty `path` triggers the native Open-File picker of the workbench,
 which re-fires this command with the chosen path.

 Each domain's observer loads the extensions it owns and ignores the rest.

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Filesystem path or registered asset URI, including `bundled://` and `mem://`. Empty triggers  the picker (workbench only). |

#### `RedoDocument`

 Request to redo the last undone history group on the document.

 Counterpart of [`UndoDocument`]. Same per-domain dispatch rules.

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  The document whose most recent undone history group should be re-applied. |

#### `RenameOpenDocument`

 Rename an open document identified by its workspace document id.

 The document layer owns this payload because it addresses a document even
 when that document is an untitled draft. Windowed hosts may observe it and
 route filesystem-backed documents into their workspace rename flow.

- *defined in:* `crates/lunco-doc-bevy/src/rename.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `lunco_doc :: DocumentId` |  The document to rename. |
| `new_name` | `String` |  New filename or class identifier; path separators are not accepted. |

#### `SaveAsDocument`

 Request the owning domain persist the document **to a new location**.

 `path` semantics mirror [`OpenFile`]:

 - **Empty** → the observer fires
   `lunco_workbench_file_dialog::PickHandle`
   with `PickFollowUp::SaveAs(doc)` and returns. The workbench's
   `on_pick_resolved` re-fires this command with the chosen path
   filled in. Cancellation is silent.
 - **Non-empty** → the observer writes directly, rebinds the
   document's [`lunco_doc::DocumentOrigin`] to the new writable `File` variant,
   updates `last_saved_generation`, and fires [`DocumentSaved`].

 The owning Modelica handler records terminal native write or browser download
 admission results. Interactive picker admission returns `picker_requested:
 true` without marking the document saved. Failed writes retain the original
 origin and saved-generation marker and report `modelica-save-failed`.

 This single shape covers UI dialogs, recents, drag-drop, HTTP
 automation, and the Untitled-promotion path (Ctrl+S on a draft
 routes to `SaveAsDocument { doc, path: "" }`).

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  The document to persist. |
| `path` | `String` |  Target path. Empty triggers the picker. |

#### `SaveDocument`

 Request to persist the document's current source to disk.

 Handled per-domain: the owning registry resolves the document's
 canonical path, writes the source, and fires [`DocumentSaved`] on
 success. The owning domain validates write authority and selects its
 storage operation. Modelica documents without a writable native path request
 the Save-As picker; browser documents admit a download.

 Modelica write/download completion has a terminal command result. Picker
 admission returns `picker_requested: true`; the later save owns its write
 result. Failures preserve the document origin and saved-generation marker.

 Dirty state (generation vs. last-saved generation) is a per-document
 concern; the owning domain updates its internal tracker in the
 observer.

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  The document to persist. |

#### `UndoDocument`

 Request to undo the most recent history group on the document, syncing any dependent UI
 state (editor buffer, diagram canvas) to match the reverted source.

 Handled per-domain: the registry that owns `doc` runs its
 `DocumentHost``::undo()`, fires
 [`crate::DocumentChanged`], and performs whatever view-state sync the
 domain requires (e.g. for Modelica, update the text buffer). Domains
 that don't own `doc` ignore the trigger.

- *defined in:* `crates/lunco-doc-bevy/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  The document whose most recent history group should be undone. |

## Time & clock

### `lunco-time` <a id="lunco-time"></a>

#### `AdvanceRecordingClock`

 Advance the held clock by one recorded frame.

- *defined in:* `crates/lunco-time/src/recording_clock.rs`

| Field | Type | Description |
|---|---|---|
| `seconds` | `f64` |  Frame duration in seconds; positive and finite. |

#### `ControlAnimation`

 Drive the [`AnimationPreview`] transport. Each field is optional so one verb
 covers run / pause / scroll(seek) / rate / loop — `{"type":"ExecuteCommand","command":"ControlAnimation",
 "params":{"playing":false}}` pauses, `{"seek_secs":3.0}` scrubs to 3 s,
 `{"rate":2.0}` doubles speed, `{"looping":true}` loops. Headless-safe: it only
 writes the preview domain's [`Playback`], never any UI or render resource.

 Fields are orthogonal, so a **restart** is one trigger:
 `{"playing":true,"seek_secs":0.0}` — seek to the range start and run. Seek to
 [`Playback::start`] rather than a literal `0.0`: [`step_playhead`] clamps to
 `[start, end]`, so on a clip whose range starts late a hardcoded 0 lands
 outside the range and snaps forward on the next step.

- *defined in:* `crates/lunco-time/src/domain.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Option < Entity >` |  Which driven domain to control. `None` = the shared [`AnimationPreview`].   A per-object driven clock (a camera path's, say) is otherwise unreachable:  it owns its own [`Playback`], so the preview transport does not touch it and  the shot cannot be paused, scrubbed or replayed at all. Point this at the  domain entity to drive it with the same one verb. |
| `playing` | `Option < bool >` |  Play (`Some(true)`) / pause (`Some(false)`) the animation; `None` leaves it. |
| `seek_secs` | `Option < f64 >` |  Seek the playhead to this time in **seconds**; `None` leaves it. |
| `rate` | `Option < f64 >` |  Playback rate (1.0 = realtime); `None` leaves it. |
| `looping` | `Option < bool >` |  Wrap at the range end instead of clamping (`None` leaves it). Honoured by  [`step_playhead`], and only meaningful once the range is bounded — an  unbounded `Playback` ignores it, so a looping camera path needs an authored  clip span from its camera-track binding. |

#### `HoldRecordingClock`

 Hold the simulation clock for a recording, or release it. Holding freezes
 virtual time and runs the host at maximum speed; releasing restores both.

- *defined in:* `crates/lunco-time/src/recording_clock.rs`

| Field | Type | Description |
|---|---|---|
| `held` | `bool` |   |

#### `SetCelestialClock`

 Rate-scale or seek the celestial child of [`WorldTime`]. The command cannot
 re-parent it to wall time or another domain.

- *defined in:* `crates/lunco-time/src/domain.rs`

| Field | Type | Description |
|---|---|---|
| `scale` | `Option < f64 >` |  Rate relative to the selected parent, bounded to ±100,000×. |
| `offset` | `Option < f64 >` |  Affine offset in seconds. For celestial time, `epoch_jd` is the clearer seek API. |
| `epoch_jd` | `Option < f64 >` |  Seek the celestial clock to an absolute date (Julian Date, TDB). |

#### `SetMissionEpoch`

 Re-anchor the world clock at an absolute epoch (Julian Date, TDB) —
 `{"type":"ExecuteCommand","command":"SetMissionEpoch","params":{"epoch_jd":2461253.0}}`. Sets both
 the mission origin and the calendar anchor at the CURRENT tick, so the sim
 jumps to that date without a tick discontinuity. Scene-time policy applies
 its selected epoch through [`crate::ApplySceneTimeSelection`].

- *defined in:* `crates/lunco-time/src/domain.rs`

| Field | Type | Description |
|---|---|---|
| `epoch_jd` | `f64` |  Absolute epoch, Julian Date (TDB). |

#### `SetSimulationExecutionMode`

 Select how the host advances the application loop, independently of the
 transport rate controlled by [`SetTimeTransport`]. `Realtime` keeps
 the normal wall-clock cadence; `MaxSpeed` lets headless, recording, and test
 hosts run the fixed lattice without an intentional wall-clock wait.

- *defined in:* `crates/lunco-time/src/domain.rs`

| Field | Type | Description |
|---|---|---|
| `mode` | `lunco_core_runtime :: SimulationExecutionMode` |  Host execution policy. |

#### `SetSimulationRate`

 Change the simulation rate: the number of fixed ticks per simulated
 second. The change applies from the next tick boundary; simulated time stays
 continuous and only later ticks use the new step. A rate outside
 `MIN_SIMULATION_HZ..=MAX_SIMULATION_HZ`, or any change while an owner such as
 networking holds the rate, is rejected. Each scene starts at
 `DEFAULT_SIMULATION_HZ`. Distinct from [`SetTimeTransport`], which scales
 simulated time against the wall clock.

- *defined in:* `crates/lunco-time/src/domain.rs`

| Field | Type | Description |
|---|---|---|
| `hz` | `f64` |  Fixed ticks per simulated second. |

#### `SetTimeTransport`

 Drive the LIVE-WORLD transport (physics/tick clock), distinct from
 [`ControlAnimation`] which drives the keyframe preview. Each field optional so
 one verb covers pause / play / rate — `{"type":"ExecuteCommand","command":"SetTimeTransport",
 "params":{"playing":false}}` PAUSES the whole simulation (tick + physics),
 `{"rate":4.0}` runs it 4× realtime, and the bounded causal ladder ends at
 64×. Rates below 0.1× or above 64× are rejected. CelestialTime has one scaled
 child clock; changing its rate never changes this causal transport.
 This is THE pause command:
 exposed on the API/MCP and wrapped by the rhai prelude verbs
 `pause()`/`play()`/`set_rate()`, so a cutscene or a "reload-then-pause"
 one-liner can freeze the world.

 In a process that follows a session host ([`TransportAuthority`]) the command
 is a request: it is validated here, the session layer carries it to the host,
 and the transport changes when the host reports its decision.

- *defined in:* `crates/lunco-time/src/domain.rs`

| Field | Type | Description |
|---|---|---|
| `playing` | `Option < bool >` |  Play (`Some(true)`) / pause (`Some(false)`); `None` leaves it. |
| `rate` | `Option < f64 >` |  Speed multiplier vs realtime (1.0 = realtime, bounded to 0.1–64.0 for  the causal live transport); `None` leaves it. |

#### `StepSimulation`

 Hold/release automatic simulation advancement or request exact fixed cycles.
 Each requested cycle uses the same physics, Modelica and scenario schedule.
 The command settles once its cycles have completed, with `cycles`,
 `sim_tick` and `fixed_elapsed_s`; the simulation state read afterwards is
 the state at the end of the last cycle.

- *defined in:* `crates/lunco-time/src/stepping.rs`

| Field | Type | Description |
|---|---|---|
| `hold` | `Option < bool >` |  Explicit manual hold. Releasing it also retires unspent step requests. |
| `steps` | `Option < u32 >` |  Positive number of shared fixed cycles to admit while held or paused. |

## Celestial, environment & comms

### `lunco-environment` <a id="lunco-environment"></a>

#### `SetEnvironmentLight`

 Sets scene environment lighting at runtime: the sun's direction and the
 global ambient level.

 Supply the fields to change. The owner validates the complete request before
 applying a live update or committing an explicit persistent edit.

 ```jsonc
 {"type":"ExecuteCommand","command":"SetEnvironmentLight","params":{"sun_pitch":-0.15}}
 ```

 - **`sun_yaw` / `sun_pitch`** — direction of the single `DirectionalLight`
   in radians, using the same `EulerRot::YXZ` (yaw-then-pitch) convention as
   the sandbox settings panel. A small negative `sun_pitch` (e.g. `-0.15`,
   ~8.5° above the horizon) gives long, raking lunar shadows; `-0.8` is a
   high ~46° sun with short shadows.
 - **`ambient_brightness`** — the [`GlobalAmbientLight`] level (the *real*
   scene-wide fill; the per-camera `AmbientLight` component is only an
   override). Lower it (~30–60) for deep, high-contrast lunar shadow cores;
   the airless Moon has near-black shadows.

- *defined in:* `crates/lunco-environment/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `sun_yaw` | `Option < f32 >` |  Sun azimuth in radians (`EulerRot::YXZ` yaw). `None` keeps current. |
| `sun_pitch` | `Option < f32 >` |  Sun elevation in radians (`EulerRot::YXZ` pitch); negative tilts the  light down. `None` keeps current. |
| `illuminance` | `Option < f32 >` |  Sun illuminance in lux. `None` keeps current. |
| `sun_color` | `Option < [f32 ; 3] >` |  Sun color as linear RGB. `None` keeps current. |
| `shadow_maps_enabled` | `Option < bool >` |  Whether the sun casts shadows. `None` keeps current. |
| `shadow_first_cascade_bound` | `Option < f32 >` |  Far bound of the first (sharpest) shadow cascade, metres.  `None` keeps current. |
| `shadow_max_distance` | `Option < f32 >` |  Total shadow-casting range, metres. Smaller ⇒ denser shadow-map  texels ⇒ crisper shadows. `None` keeps current. |
| `ambient_brightness` | `Option < f32 >` |  Global ambient brightness (cd/m²-scaled). `None` keeps current. |
| `exposure_ev100` | `Option < f32 >` |  Camera physical exposure, EV100 (≈15 = sunlight, 9.7 = Blender default).  Moves with `illuminance`: brighter sun ⇒ higher EV. `None` keeps current. |
| `earthshine_color` | `Option < [f32 ; 3] >` |  [`Earthshine`] fill color, linear RGB (cool blue ≈ 0.6,0.75,1.0).  `None` keeps current. |
| `bloom_intensity` | `Option < f32 >` |  Bloom intensity on the scene cameras. `None` keeps current; zero disables  bloom and a non-zero value enables the HDR target required by the effect. |
| `intent` | `lunco_core :: EditIntent` |  Live by default; Persistent explicitly authors supported USD light settings. |

## Terrain

### `lunco-terrain-surface` <a id="lunco-terrain-surface"></a>

#### `BrushTerrain`

 Raise or lower terrain with a radial brush, recorded as a named edit layer
 so it can be removed later. Document-free terrains only — a doc-backed
 terrain's edits are authored to its USD layer instead.

- *defined in:* `crates/lunco-terrain-surface/src/terrain.rs`

| Field | Type | Description |
|---|---|---|
| `x` | `f32` |  Brush centre, world X. |
| `z` | `f32` |  Brush centre, world Z. |
| `radius` | `f32` |   |
| `amplitude` | `f32` |   |
| `id` | `String` |  Optional stable id for the edit (so it can be removed later). Empty = auto. |

#### `ClearTerrainImagery`

 Remove every runtime imagery drape, on terrains and prims, restoring the
 authored material.

- *defined in:* `crates/lunco-terrain-surface/src/imagery.rs`
- *fields:* none — call with `ClearTerrainImagery` (no params)

#### `FlattenTerrain`

 Flatten the terrain toward `target_y` within `radius`, blending back to the
 existing surface at the edge — the "level a landing pad" tool. `(x, z)` are
 terrain-local metres. Reachable as `cmd("FlattenTerrain", #{x, z, radius, target_y})`.

- *defined in:* `crates/lunco-terrain-surface/src/terrain.rs`

| Field | Type | Description |
|---|---|---|
| `x` | `f32` |   |
| `z` | `f32` |   |
| `radius` | `f32` |   |
| `target_y` | `f32` |   |
| `id` | `String` |  Optional stable id for the edit (so it can be removed later). Empty = auto. |

#### `LoadRasterLayer`

 Load one band of a georeferenced raster as the layer `layer`, replacing a
 layer of that name. `source` is an asset URI (`lunco://…`, or a Twin file's
 stable address from `twin_address(...)`); `unit` is the caller's label for
 the values, reported back unchanged.

- *defined in:* `crates/lunco-terrain-surface/src/raster_layers.rs`

| Field | Type | Description |
|---|---|---|
| `layer` | `String` |  Layer name, unique within the scene. |
| `source` | `String` |  Asset URI of the GeoTIFF. |
| `unit` | `String` |  Unit of the band's values, as the dataset declares it. |

#### `PlaceCrater`

 Place ONE hand-authored impact crater: rim radius `radius` m centred at
 terrain-local `(x, z)`, bowl `depth` m (0 = realistic default `0.4·radius`,
 the fresh d/D ≈ 0.2 morphology). Same analytic profile as the procedural
 field, so it lands in mesh + collider + derived maps alike, and it is an
 addressable edit — remove it later via `RemoveTerrainLayer{id}`. Reachable
 as `cmd("PlaceCrater", #{x, z, radius})`.

- *defined in:* `crates/lunco-terrain-surface/src/terrain.rs`

| Field | Type | Description |
|---|---|---|
| `x` | `f32` |   |
| `z` | `f32` |   |
| `radius` | `f32` |   |
| `depth` | `f32` |  Bowl depth in metres; 0/absent = realistic default (0.4·radius). |
| `id` | `String` |  Optional stable id for the edit (so it can be removed later). Empty = auto. |

#### `PlaceRock`

 Place ONE hand-authored boulder at terrain-local `(x, z)`, radius `size` m —
 its own addressable layer (removable via `RemoveTerrainLayer{id}`). Same
 mesh/collider derivation as the procedural rock field, so it looks and
 drives identically. Reachable as `cmd("PlaceRock", #{x, z, size})`.

- *defined in:* `crates/lunco-terrain-surface/src/terrain.rs`

| Field | Type | Description |
|---|---|---|
| `x` | `f32` |   |
| `z` | `f32` |   |
| `size` | `f32` |  Boulder radius in metres; 0/absent = 0.6 m. |
| `seed` | `u64` |  Shape/orientation seed; 0 = derived from position (stable, varied). |
| `id` | `String` |  Optional stable id for the layer (so it can be removed later). Empty = auto. |

#### `RecoverVessel`

 Right one overturned vessel, NOW — the primitive behind the Recover tool and
 the rhai `recover::vessel(id)` verb.

 USER-INVOKED ONLY. Recovery is an explicit command because an overturned
 vessel is observable simulation state and must not be changed implicitly.

 Rotates the whole joint-connected assembly upright about the target's own
 position (shortest arc, so heading is approximately preserved), reseats it
 [`RESCUE_CLEARANCE`] above the composed surface, and zeroes velocities.

 Operates on avian's f64 `Position`/`Rotation` — under the big_space physics
 bridge a Dynamic body's `Transform` is a writeback TARGET (overwritten from
 `Position` next step), so poses must be written through `Position`.

- *defined in:* `crates/lunco-terrain-surface/src/collider_ring.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID from `ListEntities`, resolved to the live  vessel by `GlobalEntityIndex`. |

#### `RemoveTerrainLayer`

 Remove a terrain layer by its [`LayerId`] — undo a specific dig/flatten (or any
 addressable layer). Re-bakes via `Changed<TerrainLayerStack>`. Reachable as
 `cmd("RemoveTerrainLayer", #{id})`.

- *defined in:* `crates/lunco-terrain-surface/src/terrain.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |   |

#### `SetTerrainImagery`

 Drape georeferenced imagery over every DEM terrain whose crop is
 georeferenced, or over the prim `target`. The selection — which acquisition, which bands, which
 classes to mask, the display range — is the caller's policy; this command
 only executes it.

 Sources are asset URIs of GeoTIFF/COG rasters in a CRS `lunco-geotiff`
 reads: `lunco://…` for library assets, or a Twin file's stable address
 (`twin_address("twin:/…")` in Rhai), which must belong to an open Twin. Each must lie on the terrain's body: a WGS84
 source needs a terrain whose DEM declares `WGS84`, and a spherical source
 must share the terrain's sphere. A prim target is on the site anchor's body.

- *defined in:* `crates/lunco-terrain-surface/src/imagery.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Option < Entity >` |  Prim to drape instead of the DEM terrains: a mesh (or a prim with one  generated mesh child) carrying a shader material that declares the  overlay layer, whose texture coordinates are a planar map of its  footprint, in a scene with one site anchor. `None` drapes every DEM  terrain. |
| `product` | `String` |  `"ndvi"` or `"reflectance"`. |
| `red` | `String` |  Red band source (Sentinel-2 B04). |
| `nir` | `String` |  Near-infrared band source (Sentinel-2 B08); required for `"ndvi"`. |
| `classes` | `String` |  Optional scene-classification source (Sentinel-2 SCL), sampled by  nearest neighbour. |
| `mask_classes` | `Vec < u32 >` |  Class values in `classes` that mask a texel (cloud, shadow, no data). |
| `reflectance_scale` | `f64` |  Reflectance = digital number × `reflectance_scale` + `reflectance_offset`,  as the product metadata declares. |
| `reflectance_offset` | `f64` |  See `reflectance_scale`. |
| `range_min` | `f64` |  Product value shown at the low end of the colour ramp. |
| `range_max` | `f64` |  Product value shown at the high end of the colour ramp. |
| `resolution` | `u32` |  Drape texels per side. |
| `opacity` | `f32` |  Drape opacity over the lit terrain, `0..=1`. |
| `label` | `String` |  Caller identity of this selection (an acquisition id), reported back by  the `TerrainImagery` query. |

#### `SetTerrainOverlay`

 Arm / re-tune the terrain analysis overlay at runtime (MCP / scripting / UI).

 **Every field is optional: an OMITTED field keeps its current value.** So
 `{ "enabled": true }` arms the overlay with the existing angles/opacity, and
 `{ "cliff_deg": 25 }` re-tunes the critical angle without touching `enabled`.

 The fields are `Option<T>` rather than zero-sentinels because the sentinel form
 could not represent "omitted" for `enabled` — `#[Command(default)]` gave it
 `false`, so a re-tune like `{"cliff_deg":25}` silently turned the overlay OFF —
 and it made `opacity: 0` unsettable.

- *defined in:* `crates/lunco-terrain-surface/src/overlay.rs`

| Field | Type | Description |
|---|---|---|
| `enabled` | `Option < bool >` |   |
| `safe_deg` | `Option < f32 >` |   |
| `cliff_deg` | `Option < f32 >` |   |
| `opacity` | `Option < f32 >` |   |
| `lod_depth` | `Option < bool >` |  Switch the overlay to the LOD-depth view (still needs `enabled`). |
| `shader` | `Option < String >` |  Replace the diagnostic fragment shader asset. Omitted keeps the current  diagnostic material. |
| `vertex_shader` | `Option < String >` |  Replace the diagnostic vertex shader asset. Omitted keeps the current  diagnostic vertex stage. |

#### `SetTerrainRenderingQuality`

 Edit the persisted terrain rendering-quality fields through the same typed
 command bus used by the Graphics settings menu. Omitted values remain
 unchanged; an invalid candidate is rejected as a whole instead of being
 clamped into an undocumented quality level.

- *defined in:* `crates/lunco-terrain-surface/src/stream_viz.rs`

| Field | Type | Description |
|---|---|---|
| `tile_resolution` | `Option < usize >` |   |
| `cinematic_resolution` | `Option < usize >` |   |
| `pixel_error` | `Option < f64 >` |   |
| `max_depth` | `Option < u8 >` |   |
| `probe_resolution` | `Option < usize >` |   |
| `bakes_per_frame` | `Option < usize >` |   |
| `max_inflight_bakes` | `Option < usize >` |   |
| `tile_budget` | `Option < usize >` |   |
| `cover_edits_per_frame` | `Option < usize >` |   |
| `hysteresis_ratio` | `Option < f64 >` |   |
| `morph_start_ratio` | `Option < f64 >` |   |

#### `SpawnDemTerrain`

 Build a DEM terrain from a site directory at **native resolution**. `uri`
 points at a `lunar_terrain_exporter` output dir; the one file read is
 `materials/textures/heightmap.tif`, a georeferenced GeoTIFF that states its own
 extent and projection.

 `window_m` is the side length (metres) of the centred region realized as one
 full-5 m-resolution tile (mesh + collider). `0` = the whole DEM (heavy — a
 16 km map is ~10 M verts; prefer tiled streaming). Detail is **never**
 decimated.

- *defined in:* `crates/lunco-terrain-surface/src/terrain.rs`

| Field | Type | Description |
|---|---|---|
| `uri` | `String` |   |
| `shader` | `String` |  Fragment shader source for the terrain material. The path is resolved by  the normal asset-source rules; it is not selected by the terrain engine. |
| `vertex_shader` | `Option < String >` |  CDLOD vertex shader source. Required when `lod_viz` is enabled; omitted  for a static mesh that uses the shader's standard Bevy vertex stage. |
| `window_m` | `f32` |   |
| `target_res` | `u32` |  Visual-quality downsample target (samples per side). `0` = native (no  decimation). Re-issue the command with a different value to rebuild the  same site at another quality and compare. |
| `lod_viz` | `bool` |  Stream camera-driven CDLOD tiles using the authored terrain material  instead of one static mesh; collider/physics unchanged. Production visual path. |
| `collider_ring` | `bool` |  Stream a canonical-res collider ring around runtime physical support  footprints instead of one static full-DEM collider (replaces it — physics  rides the streamed tiles). |
| `collider` | `crate :: collider_ring :: TerrainColliderSettings` |  Physics-only collider-ring lattice. Omitted command fields use the  documented terrain-physics defaults and never read graphics quality. |
| `crater_density` | `f32` |  Convenience: add a crater layer at this density (craters per hectare). `0`  (default) = no craters. The USD path instead composes layers as child prims  (see [`crate::terrain_layers`]); this is for the quick command path. |

#### `UnloadRasterLayer`

 Release the layer `layer`.

- *defined in:* `crates/lunco-terrain-surface/src/raster_layers.rs`

| Field | Type | Description |
|---|---|---|
| `layer` | `String` |  Layer name. |

## Obstacle fields

### `lunco-obstacle-field` <a id="lunco-obstacle-field"></a>

#### `EditObstacleField`

 Change one setting of the obstacle field and regenerate it. An unusable value
 is refused and changes nothing. It becomes an `UpdateObstacleFieldSpec` with
 the other settings unchanged.

- *defined in:* `crates/lunco-obstacle-field/src/plugin.rs`

| Field | Type | Description |
|---|---|---|
| `field` | `String` |  Path of the setting, such as `seed`, `pattern` or `craters.size.min`. |
| `value` | `String` |  The new value as text: `true`, `12`, `0.5` or a pattern's name. |

#### `UpdateObstacleFieldSpec`

 Replace the obstacle-field spec and regenerate the field. The whole spec is
 sent, not a delta, so a caller that means to change one knob must send the
 others back unchanged. Journaled as a `DomainKind::ObstacleField` op.

- *defined in:* `crates/lunco-obstacle-field/src/plugin.rs`

| Field | Type | Description |
|---|---|---|
| `spec` | `ObstacleFieldSpec` |  The complete new spec — density, seed, extent, size distribution. |

## API & schema

### `lunco-api` <a id="lunco-api"></a>

#### `Exit`

 Shut down the application.

 `force = true`: exit immediately. The reliable path for automation.

 `force = false`: close the way a user would — route through the interactive
 dirty-document save prompt, which a windowed host installs an observer for
 (`lunco_modelica_ui::ui::commands::util`). **On a host with no window there is
 nobody to answer that prompt**, so this exits directly rather than waiting
 forever for a modal that will never be drawn.

 Shutting down is a session concern, so it lives with the session and exists
 on every binary — a windowless host cannot fall back to closing a window.
 Hosts with extra work to do on the way out (cancel in-flight compiles, prompt
 to save) observe the same command and do their part.

- *defined in:* `crates/lunco-api/src/session.rs`

| Field | Type | Description |
|---|---|---|
| `force` | `bool` |  Skip the interactive save prompt and exit immediately. |

#### `Ping`

 API readiness probe. Answers as soon as the command core is up, on every
 build — windowed, headless, or wasm.

- *defined in:* `crates/lunco-api/src/session.rs`
- *fields:* none — call with `Ping` (no params)

## Core

### `lunco-core` <a id="lunco-core"></a>

#### `SpawnEntity`

 Spawn an independent entity from the catalog at a given world position.

 **Why the type lives in `lunco-core` and the handler does not.** `SpawnEntity`
 is a *wire* command: `lunco-networking` declares its channel
 (`declare_channel::<SpawnEntity>`), which needs nothing but the type. The
 handler (`on_spawn_entity_command`) lives with the catalog it spawns from, in
 `lunco-scene-commands`. Keeping the *definition* here is what lets the networking crate
 drop its dependency on the 13.4k-LOC editor — an edge that used to drag the
 whole editor closure (→ modelica → workspace → doc-bevy) into every networking
 build for exactly two symbols (review A6).

 `reflect_default` semantics: API/rhai callers may omit optional fields — a
 missing `rotation` defaults to `None` (→ identity). Position is always
 expressed in the current semantic physics frame; callers
 never pass a Bevy grid entity or perform BigSpace hierarchy conversion
 themselves.

- *defined in:* `crates/lunco-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `entry_id` | `String` |  The independent catalog entry ID (e.g. "ball_dynamic", "skid_rover"). |
| `position` | `[f64 ; 3]` |  Position in the active physics frame, in metres. Kept as f64 through  command transport and frame conversion; narrowing occurs only at the  final scene-root-local Bevy `Transform` boundary. |
| `rotation` | `Option < [f64 ; 4] >` |  Rotation in the active physics frame as an `(x, y, z, w)` unit  quaternion (optional; omitted → identity). Kept as f64 across the  command boundary for the same reason as `position`; Bevy's f32  [`bevy::prelude::Quat`] is a render/local-transform representation, not a  simulation-frame interchange type. |
| `producer_id` | `Option < u64 >` |  Stable producer identity required for live runtime admission from  API, direct typed, and actorless Rhai callers. Twin Rhai uses its actor  identity and omits this field. |
| `intent` | `EditIntent` |  Interactive admits a runtime instance; Persistent authors a USD reference. |

## Other (source location unknown)

### `lunco-assets-datasets` <a id="lunco-assets-datasets"></a>

#### `CancelDataset`

 User intent to cancel one dataset operation.

- *defined in:* `crates/lunco-assets-datasets/src/registry.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |  Globally unique dataset id. |

#### `ProcessDataset`

 Process one declared dataset's available source without requesting a download.

 The manifest supplies both the source identity and processing configuration;
 this command only selects the declared dataset. The native processor checks
 the content bake key and skips work when the output is already current.

- *defined in:* `crates/lunco-assets-datasets/src/registry.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |  Globally unique dataset id. |
| `force` | `bool` |  Rerun all steps even when the published bake key matches. Defaults to false. |

#### `RequestDataset`

 User intent to start one dataset operation.

- *defined in:* `crates/lunco-assets-datasets/src/registry.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |  Globally unique dataset id. |

#### `RequireAsset`

 Declare a concrete runtime asset dependency without initiating a network request.
 Missing declared data holds simulation and opens the shared preparation window.

- *defined in:* `crates/lunco-assets-datasets/src/registry.rs`

| Field | Type | Description |
|---|---|---|
| `uri` | `String` |  Logical asset URI consumed by the caller, normally twin:// or lunco://. |

### `lunco-camera-core` <a id="lunco-camera-core"></a>

#### `AnimateOrbitCameraDirection`

 Animate an existing celestial orbit camera to a new direction at its current radius.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Option < Entity >` |  The camera rig, when the caller does not use the local presentation rig. |
| `yaw_rad` | `f64` |  Orbit yaw in radians. |
| `pitch_rad` | `f64` |  Orbit pitch in radians. |
| `duration_s` | `f64` |  Duration of the camera movement in seconds. Zero applies the direction immediately. |

#### `FocusTarget`

 Focus a camera rig on a target without taking control of it.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Option < Entity >` |  The camera rig, when the caller does not use the local presentation rig. |
| `target` | `Entity` |  The entity to focus on. |

#### `FollowTarget`

 Follow a target with a chase camera without taking control of it.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Option < Entity >` |  The camera rig, when the caller does not use the local presentation rig. |
| `target` | `Entity` |  The entity to follow. |

#### `MoveAvatarToCamera`

 Move the local avatar to another camera's position and view, then observe it.

 The avatar keeps the destination pose as its interactive free-flight or
 surface view. A control relationship held by the avatar is released.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Option < Entity >` |  Source camera. Omitted selects the active viewport camera. |

#### `PresentSceneCamera`

 The scene camera the window shows, for a simulation World that has none.

 A split window sends it whenever what it shows changes; the simulation
 keeps it as `PresentedSceneCamera`, which
 its scripts' viewport rays and pivot reads use. Positions are metres and
 angles radians in the active physics frame. A pivot view is
 `[x, y, z, yaw, pitch, distance]`.

 The same frame's viewport positions of the entities the simulation asked
 for travel with it and answer
 `ViewportPositionRequests`. They are
 logical pixels of the window, as `Camera::world_to_viewport` gives them.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `shown` | `bool` |  Whether a scene camera is shown; the view fields are ignored otherwise. |
| `eye` | `[f64 ; 3]` |  Eye position. |
| `rotation` | `[f64 ; 4]` |  Camera orientation, quaternion `[x, y, z, w]`. |
| `viewport_size` | `[f32 ; 2]` |  Logical viewport size, pixels. |
| `clip_from_view` | `Vec < f32 >` |  Projection matrix, column major. |
| `pivot_current` | `Option < [f64 ; 6] >` |  The pivot rig's shown view, when the camera is in the pivot mode. |
| `pivot_goal` | `Option < [f64 ; 6] >` |  The pivot rig's goal view, when the camera is in the pivot mode. |
| `pivot_flying` | `bool` |  Whether a timed pivot move runs. |
| `positions_revision` | `u64` |  The simulation's request set the viewport positions answer. |
| `position_ids` | `Vec < u64 >` |  API ids of the requested entities this frame drew in front of the  camera. |
| `positions` | `Vec < f32 >` |  Their viewport positions, `x, y` for each of `position_ids`. |

#### `ReleasePivotCamera`

 Leave the pivot mode for free flight, keeping the current view.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Option < Entity >` |  The camera rig, when the caller does not use the local presentation rig. |

#### `ReturnFromOrbit`

 Return a camera rig from celestial orbit to its saved camera state.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Entity` |  The camera rig returning from orbit view. |

#### `SetCameraFollow`

 Atomically tune a live subject-follow rig without rebinding its subject.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Option < Entity >` |  Local follow camera; omitted selects the current local embodiment. |
| `distance_m` | `Option < f64 >` |  Positive requested boom distance in metres; scene obstruction may shorten it. |
| `height_m` | `Option < f64 >` |  Focus height along surface or orbital up, or world Y in a flat grid. |
| `yaw_rad` | `Option < f64 >` |  Orbit yaw offset in radians. |
| `pitch_rad` | `Option < f64 >` |  View tilt in radians, strictly between -pi/2 and pi/2. |
| `mode` | `Option < String >` |  stabilized (external frame), heading (surface yaw), or body (all axes).  The external frame is the ground's where there is ground, and the local  orbital frame for a spacecraft: yaw 0 looks along its motion, the planet  is below. |
| `damping` | `Option < f64 >` |  Native exponential easing damping, in [0,1). |

#### `SetCameraInput`

 Tune pointer-to-camera response while the application is running.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `look_radians_per_pointer_unit` | `Option < f32 >` |  Camera radians per pointer-motion unit. |
| `orbit_surface_min_scale` | `Option < f64 >` |  Lower bound for orbital rotation at the body's surface, in `[0, 1]`. |
| `orbit_look_altitude_curve_exponent` | `Option < f64 >` |  Positive altitude-curve exponent for orbital rotation response. |
| `orbit_look_full_speed_altitude_m` | `Option < f64 >` |  Positive clearance above the body's reference radius where orbital rotation reaches full speed, in metres. |
| `surface_mode_engage_altitude_m` | `Option < f64 >` |  Non-negative clearance in metres above covered DEM terrain (or the body's reference radius) where surface mode engages;  must be less than `surface_mode_disengage_altitude_m`. |
| `surface_mode_disengage_altitude_m` | `Option < f64 >` |  Clearance in metres above covered DEM terrain (or the body's reference radius) where surface mode disengages; must be  greater than `surface_mode_engage_altitude_m`. |
| `orbit_direction_animation_duration_s` | `Option < f64 >` |  Positive finite default duration for authored orbit-direction animations, in seconds. |
| `orbit_return_transition_duration_s` | `Option < f64 >` |  Positive duration for returning from orbit to the saved local camera view, in seconds. |

#### `SetCameraLookAt`

 Aim a camera from one point at another in the active presentation frame.

 Camera adapters validate the addressed camera and realize the pose in their
 owning spatial frame. Keeping the command contract here lets authored,
 inspection, avatar, and cinematic camera adapters share one reflected API.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Entity` |  Camera entity to pose. |
| `eye` | `Vec3` |  Camera position in the active physics frame, metres. |
| `target` | `Vec3` |  Camera look-at point in the active physics frame, metres. |

#### `SetPivotCamera`

 Put a camera rig in the pivot mode and set the view it looks at.

 The rig keeps its current pose when it enters the mode: an omitted field
 keeps the current value, and a missing pivot is the point the camera now
 looks at, `distance_m` ahead (or the current distance). Positions are metres
 in the active physics frame. A positive duration flies there with easing;
 otherwise the view eases at the rig's response rate.

 A command for the local rig that arrives before the scene's avatar camera
 can be posed (a Twin program starting with its scene) stays pending and runs,
 in order with the other held pivot commands, once the avatar can be posed; a
 scene that closes first fails it.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Option < Entity >` |  The camera rig, when the caller does not use the local presentation rig. |
| `pivot` | `Option < [f64 ; 3] >` |  Point to look at, metres in the active physics frame. |
| `yaw_deg` | `Option < f64 >` |  Heading around the vertical axis, degrees. |
| `pitch_deg` | `Option < f64 >` |  Elevation, degrees; negative looks down. |
| `distance_m` | `Option < f64 >` |  Distance from the camera to the pivot, metres. |
| `duration_s` | `Option < f64 >` |  Flight time, seconds. Omitted or zero eases at the response rate. |

#### `SetPivotCameraLimits`

 Tune the limits and responses of a pivot camera rig.

 Omitted fields keep their value. `clear_bounds` removes the pivot box.

 A command for the local rig that arrives before the scene's avatar camera
 can be posed (a Twin program starting with its scene) stays pending and runs,
 in order with the other held pivot commands, once the avatar can be posed; a
 scene that closes first fails it.

- *defined in:* `crates/lunco-camera-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `camera` | `Option < Entity >` |  The camera rig, when the caller does not use the local presentation rig. |
| `min_distance_m` | `Option < f64 >` |  Closest distance to the pivot, metres. |
| `max_distance_m` | `Option < f64 >` |  Farthest distance from the pivot, metres. |
| `min_pitch_deg` | `Option < f64 >` |  Lowest pitch, degrees. |
| `max_pitch_deg` | `Option < f64 >` |  Highest pitch, degrees. |
| `bounds_min` | `Option < [f64 ; 3] >` |  Lower corner of the box the pivot stays in, active physics frame. |
| `bounds_max` | `Option < [f64 ; 3] >` |  Upper corner of the box the pivot stays in, active physics frame. |
| `clear_bounds` | `bool` |  Remove the pivot box. |
| `response_hz` | `Option < f64 >` |  Rate at which the view follows its goal, per second. |
| `key_pan_speed` | `Option < f64 >` |  Keyboard pan speed, view distances per second. |
| `key_rotate_deg_s` | `Option < f64 >` |  Keyboard rotation speed, degrees per second. |
| `zoom_step` | `Option < f64 >` |  Fraction of the distance one wheel line zooms, in (0, 1). |
| `zoom_to_cursor` | `Option < bool >` |  Whether wheel zoom moves toward the point under the cursor. |
| `ground_clearance_m` | `Option < f64 >` |  Least height of the camera above the terrain under it, metres. |

### `lunco-capture` <a id="lunco-capture"></a>

#### `CaptureCameraFeed`

 Save the exact live camera-window image, including its image effects.
 The completion event `camera.image.saved` or `camera.image.failed` carries
 the source identity and caller request token. It never changes physical loads.

- *defined in:* `crates/lunco-capture/src/screenshot.rs`

| Field | Type | Description |
|---|---|---|
| `feed` | `u64` |   |
| `path` | `String` |   |
| `request` | `String` |   |

#### `CaptureFromCamera`

 **Capture from a specific vessel's mounted camera** — the typed command behind the
 `science::take_photo` instrument.

 Lives HERE rather than in `lunco-avatar` (its domain home) for the same reason
 [`CaptureScreenshot`] does: resolving a `Camera3d` and spawning a `Screenshot` is a
 render-world readback, and `lunco-avatar` is render-free by construction. A binary with
 no renderer therefore does not register this command *and* does not advertise the tool —
 rather than advertising a `take_photo` that captures nothing.

 `default`: `target` must have a reflect default or the executor's constructibility guard
 drops a no-param call — `photo()` in `control.rhai` sends `{}`. The default (`None`) means
 capture the explicitly resolved active scene camera.

- *defined in:* `crates/lunco-capture/src/screenshot.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Option < Entity >` |  Vessel whose unique mounted camera to capture from. `None` → the explicitly resolved  active scene camera. |

#### `CaptureScreenshot`

 **The one screenshot command.**

 Declared HERE, next to the only implementation, so a binary with no render backend does
 not advertise a command it cannot execute — `DiscoverSchema` (and hence the MCP tool list
 and the generated command reference) only sees it when this plugin is added.

 The reflected fields are the executable API contract used by the handler and generated
 command schema.

- *defined in:* `crates/lunco-capture/src/screenshot.rs`

| Field | Type | Description |
|---|---|---|
| `save_to_file` | `bool` |  Write the PNG to `path` instead of returning the bytes to the caller. |
| `path` | `String` |  Destination when `save_to_file`. Empty ⇒ a timestamped name in the cwd. |
| `region` | `Vec < u32 >` |  Optional crop `[x, y, w, h]` in physical pixels, applied before save/encode. Empty ⇒  the full frame. Cropping server-side lets a caller zoom into a panel without an  external image tool. |

#### `CreateCameraFeed`

 Allocate an independent camera window. Select its camera with SetCameraFeed.

- *defined in:* `crates/lunco-capture/src/camera_feed.rs`
- *fields:* none — call with `CreateCameraFeed` (no params)

#### `InspectCameraFeeds`

 Inspect exact identities, resolution modes and target allocations of all views.

- *defined in:* `crates/lunco-capture/src/camera_feed.rs`
- *fields:* none — call with `InspectCameraFeeds` (no params)

#### `InspectCameraImageEffects`

 Inspect the image effects of exactly one feed or native source camera.

- *defined in:* `crates/lunco-capture/src/camera_feed.rs`

| Field | Type | Description |
|---|---|---|
| `feed` | `Option < u64 >` |   |
| `source` | `Option < GlobalEntityId >` |   |

#### `MeasureScreenshot`

 Measure the brightness of the rendered window, or of a region of it, so a
 test can judge what a camera actually shows.

 The frame is read back from the GPU after this command returns. The result
 arrives as the event `viewport.image.measured` with `request`, `width`,
 `height`, `mean_luma`, `mean_rgb` (`[r, g, b]` of the sRGB-encoded
 channels), `max_luma`, `lit_count`, `lit_fraction` and, when any pixel is
 lit, `lit_bbox` (`[x, y, w, h]` within the region). A failed
 measurement publishes `viewport.image.failed` with `request` and `error`.
 Luma is display-referred Rec. 709 of the sRGB-encoded pixels, in `0..=1`.
 One capture of the window runs at a time; a request made while another is
 pending is refused.

- *defined in:* `crates/lunco-capture/src/screenshot.rs`

| Field | Type | Description |
|---|---|---|
| `region` | `Vec < u32 >` |  Optional region `[x, y, w, h]` in physical pixels. Empty measures the  whole frame; a region outside the frame fails the measurement. |
| `threshold` | `f64` |  A pixel is lit when its luma exceeds this; strictly between 0 and 1. |
| `request` | `String` |  Caller token echoed in the result event. |

#### `ProjectCameraFeedSubject`

 Project an exact scene subject into a live feed's image coordinates.
 Frustum inclusion is reported; this does not claim geometric occlusion.

- *defined in:* `crates/lunco-capture/src/camera_feed.rs`

| Field | Type | Description |
|---|---|---|
| `feed` | `u64` |   |
| `subject` | `GlobalEntityId` |   |

#### `RemoveCameraFeed`

 Release one window, its render camera and image.

- *defined in:* `crates/lunco-capture/src/camera_feed.rs`

| Field | Type | Description |
|---|---|---|
| `feed` | `u64` |   |

#### `SetCameraFeed`

 Select an exact camera identity; omit source to stop rendering this view.
 Omitted feed selects the primary view, creating it on first use. Resolution
 is retained unless width or height is supplied, which selects fixed pixels.

- *defined in:* `crates/lunco-capture/src/camera_feed.rs`

| Field | Type | Description |
|---|---|---|
| `feed` | `Option < u64 >` |   |
| `source` | `Option < GlobalEntityId >` |   |
| `label` | `String` |   |
| `width` | `Option < u32 >` |   |
| `height` | `Option < u32 >` |   |
| `minimum_scene_items` | `Option < u32 >` |  Require submitted scene geometry before admitting the image. Zero also  permits intentional sky/empty observations. Omitted retains the view's policy. |

#### `SetCameraFeedResolution`

 Set fixed pixels or follow the view's displayed image area. In match mode
 the UI supplies physical pixel measurements after resizing finishes.

- *defined in:* `crates/lunco-capture/src/camera_feed.rs`

| Field | Type | Description |
|---|---|---|
| `feed` | `u64` |   |
| `match_window` | `bool` |   |
| `width` | `Option < u32 >` |   |
| `height` | `Option < u32 >` |   |

#### `SetCameraImageEffects`

 Replace image-effect settings for exactly one feed or native source camera.
 Physical camera power and acquisition remain independent Modelica controls.

- *defined in:* `crates/lunco-capture/src/camera_feed.rs`

| Field | Type | Description |
|---|---|---|
| `feed` | `Option < u64 >` |   |
| `source` | `Option < GlobalEntityId >` |   |
| `settings` | `CameraImageEffects` |   |

#### `StartOfflineRecording`

 Command to start frame-by-frame recording.

- *defined in:* `crates/lunco-capture/src/screenshot.rs`

| Field | Type | Description |
|---|---|---|
| `output_dir` | `String` |  Target folder. Empty => 'recorded_frames' in the current working dir. |
| `fps` | `u32` |  Video target FPS (default: 60). |

#### `StopOfflineRecording`

 Command to stop frame-by-frame recording.

- *defined in:* `crates/lunco-capture/src/screenshot.rs`
- *fields:* none — call with `StopOfflineRecording` (no params)

### `lunco-celestial-spatial` <a id="lunco-celestial-spatial"></a>

#### `LeaveSurface`

 Leave the current body's surface and return to orbit view.

 Opens a transactional `OrbitCamera` view in the body's explicit star-fixed
 orbit grid. Returning restores the avatar's exact prior surface frame.

- *defined in:* `crates/lunco-celestial-spatial/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The avatar entity leaving the surface. |

#### `SetCelestialCadence`

 Set the celestial angular error budget for this session, in degrees (any
 client or language). It is not persisted; the Settings menu owns the
 saved preference. A scene test uses it to run under the production budget,
 since the scene runner otherwise solves every frame.

- *defined in:* `crates/lunco-celestial-spatial/src/cadence.rs`

| Field | Type | Description |
|---|---|---|
| `tolerance_deg` | `f64` |  Allowed angular error in degrees; finite and greater than zero. |

#### `SetLinkCadence`

 Set the connectivity recompute cadence at runtime (any client / language).

- *defined in:* `crates/lunco-celestial-spatial/src/link.rs`

| Field | Type | Description |
|---|---|---|
| `interval_s` | `f64` |   |

#### `TeleportToSurface`

 Teleport the avatar to a celestial body's surface.

 Places the camera on the body's Grid in surface-relative mode.

- *defined in:* `crates/lunco-celestial-spatial/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The avatar entity to teleport. |
| `body_entity` | `Entity` |  The celestial body whose surface should receive the avatar. |

### `lunco-control-core` <a id="lunco-control-core"></a>

#### `AcquireControl`

 Acquire an authored control endpoint for a control producer.

- *defined in:* `crates/lunco-control-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `Option < Entity >` |  The producer that receives the control relationship. `None` resolves to  the local embodiment on the authoritative application. |
| `target` | `Entity` |  The entity exposing the writable control surface. |
| `bind_camera` | `bool` |  Whether the local presentation rig should follow the acquired target. |

#### `ReleaseControlSource`

 Release the control relationship held by a producer.

- *defined in:* `crates/lunco-control-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `Option < Entity >` |  The producer releasing its control relationship. `None` resolves to the  local embodiment on the application that sent the command. |

### `lunco-core-runtime` <a id="lunco-core-runtime"></a>

#### `SetSubsystemEnabled`

 Enable or disable a runtime subsystem registered by its owning plugin.

 The command is intentionally generic: authored scenarios may use it for a
 progressive-fidelity flow, while the core only validates the registered
 subsystem name and publishes the resulting state.

- *defined in:* `crates/lunco-core-runtime/src/subsystems.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |  Registered subsystem key. |
| `on` | `bool` |  `true` enables, `false` disables. |

### `lunco-core-session` <a id="lunco-core-session"></a>

#### `AskHost`

 Ask the host's programs for something. The session's host raises it as the
 event `host.request`.

- *defined in:* `crates/lunco-core-session/src/shared.rs`

| Field | Type | Description |
|---|---|---|
| `action` | `String` |  What is asked for, for example `navigation.send`. |
| `value` | `TelemetryValue` |   |

#### `ClaimControl`

 Claim a stable control endpoint for the originating session.

 The command only changes session authority. Embodiment camera binding and
 controller-specific composition remain with the higher-level command that
 needs them.

- *defined in:* `crates/lunco-core-session/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  Endpoint whose global identity becomes controlled. |

#### `ClearSessionInputCapture`

 Discard a stopped or failed in-memory session-input capture.

- *defined in:* `crates/lunco-core-session/src/commands.rs`
- *fields:* none — call with `ClearSessionInputCapture` (no params)

#### `DismissConnectLink`

 Forget the server a connect link asks to join, without joining it.

- *defined in:* `crates/lunco-core-session/src/commands.rs`
- *fields:* none — call with `DismissConnectLink` (no params)

#### `FollowUserView`

 Show what another connected user sees, until the user moves, picks another
 camera, takes a vehicle or stops. The Network menu dispatches it.

- *defined in:* `crates/lunco-core-session/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `session` | `Option < u64 >` |  Session of the user to follow, as `NetworkStatus` lists it; `None` stops. |

#### `JoinServer`

 Join a networked session at `address` (`host:port` — a hostname like
 `sandbox.lunco.space:5888` or an `ip:port`). The Network menu, the HTTP API
 and MCP dispatch it; the networking adapter establishes the connection,
 which replaces any current one.

- *defined in:* `crates/lunco-core-session/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `address` | `String` |  `host:port` to dial. |
| `digest` | `String` |  Optional self-signed cert SHA-256 digest to pin (hex; colons/whitespace  tolerated). Empty ⇒ the ambient digest (`LUNCO_CERT_DIGEST` on native,  the URL `#hash` on wasm), else normal certificate validation. A browser  joining a self-signed LAN host by IP must supply this. |

#### `LeaveServer`

 Leave the current session and return to single-player (local sandbox).

- *defined in:* `crates/lunco-core-session/src/commands.rs`
- *fields:* none — call with `LeaveServer` (no params)

#### `PublishSessionValue`

 Host: publish a value to every peer of the session, in place of the one the
 key had. It lasts as long as the scene.

- *defined in:* `crates/lunco-core-session/src/shared.rs`

| Field | Type | Description |
|---|---|---|
| `key` | `String` |   |
| `value` | `TelemetryValue` |   |

#### `RefuseRequest`

 Host: tell the user of another computer that a request they made with
 [`AskHost`] is not met, and why.

- *defined in:* `crates/lunco-core-session/src/shared.rs`

| Field | Type | Description |
|---|---|---|
| `peer` | `u64` |  The `peer` of the request. |
| `action` | `String` |  The `action` of the request. |
| `reason` | `String` |   |

#### `ReleaseControlClaim`

 Release one stable control endpoint owned by the originating session.

- *defined in:* `crates/lunco-core-session/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  Endpoint whose global identity is released. |

#### `SetUserProfile`

 Change the local user's saved profile. The session name follows it.

- *defined in:* `crates/lunco-core-session/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `username` | `String` |  Display name other participants see. |

#### `StartSessionInputCapture`

 Begin a bounded in-memory capture of admitted simulation inputs.

- *defined in:* `crates/lunco-core-session/src/commands.rs`
- *fields:* none — call with `StartSessionInputCapture` (no params)

#### `StopSessionInputCapture`

 Stop the active session-input capture after admitted inputs have committed.

- *defined in:* `crates/lunco-core-session/src/commands.rs`
- *fields:* none — call with `StopSessionInputCapture` (no params)

#### `UpdateProfile`

 Update the display name associated with the active user session.

- *defined in:* `crates/lunco-core-session/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |  New session display name. |

### `lunco-cosim-core` <a id="lunco-cosim-core"></a>

#### `ReleaseControl`

 Release all local input holds for an endpoint and return its inputs to the
 authored wiring. This command does not write a replacement value.

- *defined in:* `crates/lunco-cosim-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The endpoint whose local input holds are released. |
| `seq` | `u32` |  Network input sequence; zero requests assignment at local commit. |
| `tick` | `u64` |  Producer simulation tick; zero uses the local committed tick. |
| `producer_id` | `Option < u64 >` |  Stable producer identity for external API, actorless Rhai, and direct  typed releases admitted to the session's next fixed tick. Twin Rhai uses  its stable actor identity and omits this field. |

#### `ReleasePort`

 Release the named input-port holds and hand that port back to its wiring.

- *defined in:* `crates/lunco-cosim-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The entity whose hold is released. |
| `name` | `String` |  Input-port name. |
| `seq` | `u32` |  Network input sequence; zero requests assignment at local commit. |
| `tick` | `u64` |  Producer simulation tick; zero uses the local committed tick. |
| `producer_id` | `Option < u64 >` |  Stable producer identity for API, actorless Rhai, and direct typed  releases admitted to the session's next fixed tick. Internal releases  omit this field because their cause is owned by another fixed-step or  lifecycle boundary. |

#### `SelectProgramModel`

 Change a Modelica program to another of its authored models while the scene
 runs. The models share their ports and the authored shared state, which
 passes unchanged. The change takes place after the current tick; the scene
 reports `PROGRAM_MODEL_CHANGED`, or `PROGRAM_MODEL_REFUSED` with the reason.

 An accepted command says that the change was requested; whether the model fits
 is known when it takes over. Without `pin` the command is refused while
 another model is pinned, and before the running model has had its minimum
 time.

- *defined in:* `crates/lunco-cosim-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The program prim's entity. |
| `model` | `String` |  Name of the model: that of its child prim, or the program's own. |
| `pin` | `bool` |  Keep this model until `UnpinProgramModel`. For a person's choice. |

#### `SetPorts`

 Write a batch of named input ports on `target`.

 This is the generic control command: a wheeled rover, a Modelica-flown
 lander, or any other endpoint is controlled by writing the input names it
 declares. The receiver applies writes through its authoritative port
 backend. `seq` and `tick` carry prediction bookkeeping for networked input.

- *defined in:* `crates/lunco-cosim-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The entity whose input ports are written. |
| `writes` | `Vec < (String, f64) >` |  `(port_name, value)` writes to apply this tick. |
| `seq` | `u32` |  Client prediction sequence number, when the command came from a client. |
| `tick` | `u64` |  Simulation tick associated with this command. |
| `producer_id` | `Option < u64 >` |  Stable producer identity for API, actorless Rhai, and direct typed  inputs that are admitted to the session's next fixed tick. Twin Rhai  uses its stable actor identity and omits this field. Internal  fixed-step producers also omit it because their source inputs are  captured at their owning boundary. |

#### `SetPortsBatch`

 Apply named input writes to several entities as one validated fixed-tick transaction.
 Available on authoritative simulation hosts, or exclusively local embodiments.
 Shared client and authenticated network batches reject without mutation;
 ordered network controls use single-target SetPorts, ReleasePort and ReleaseControl.

- *defined in:* `crates/lunco-cosim-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `batches` | `Vec < PortInputBatch >` |  Every endpoint participating in the atomic transaction and local authority checks. |
| `producer_id` | `Option < u64 >` |  Stable producer identity for external producers admitted to session inputs. |

#### `UnpinProgramModel`

 Let policy select the model of a program again after a pinned
 `SelectProgramModel`. The running model stays until it does.

- *defined in:* `crates/lunco-cosim-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The program prim's entity. |

### `lunco-fmi` <a id="lunco-fmi"></a>

#### `LoadFmu`

 External FMU admission. Initial values use FMU starts unless explicitly
 overridden. Communication is one physics tick by default, with intentional
 subrates expressed as positive integer tick counts rather than another Hz clock.

- *defined in:* `crates/lunco-fmi/src/runtime.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `String` |   |
| `name` | `String` |   |
| `communication_ticks` | `u32` |   |
| `initial_inputs` | `Values` |   |
| `parameters` | `Values` |   |

#### `SetFmuPaused`

 Pause one native participant's child clock without changing master transport.

- *defined in:* `crates/lunco-fmi/src/runtime.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |   |
| `paused` | `bool` |   |

### `lunco-input-ui` <a id="lunco-input-ui"></a>

#### `ToggleInputOverlay`

 Command to toggle the input overlay visibility.

- *defined in:* `crates/lunco-input-ui/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `enabled` | `bool` |  `true` to show the overlay, `false` to hide it. |

### `lunco-luncosim-runtime` <a id="lunco-luncosim-runtime"></a>

#### `SaveScenario`

 Save a live-edited Rhai scenario's current source back onto the
 `LunCoProgramAPI` prim it came from — the other half of scenario authoring.

 The shared USD lowering selects `info:sourceCode` and clears the old
 `info:id` and `info:sourceAsset` arms. The `string` value is authored RAW,
 so the whole Rhai source round-trips verbatim, journals like any edit, and
 reaches the `.usda` on `SaveDocument`.

 It authors onto the PROGRAM, not onto the vessel running it
 ([`lunco_core::ScenarioProgramPrim`] carries the path): a vessel can run
 several programs, and a source written onto the vessel would sit on a prim
 that runs nothing.

 Only doc-backed Twin scenes have an editable document. A raw-file scene is
 rejected terminally. Completion returns the USD owner's applied document and
 generation, or its authoring error; `SaveDocument` owns disk persistence.

- *defined in:* `crates/lunco-luncosim-runtime/src/save_scenario.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The scripted entity whose live scenario source to persist onto its prim.  Ownership-gated (same as `RunScenario`): saving a scenario is editing it. |

#### `SetRhaiPolicy`

 Author or hot-replace a Rhai policy as a `LunCoPolicy` USD prim.

- *defined in:* `crates/lunco-luncosim-runtime/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |  Prim name under the mounted scene's `Policies` scope. |
| `seam` | `String` |  The hook seam (id). |
| `entry` | `String` |  The Rhai entry function name. |
| `source` | `String` |  The Rhai source defining `entry` and its helpers. |
| `deterministic` | `bool` |  Whether the policy is deterministic. |

#### `StallPresentationWorld`

 Hold the presentation World's updates for a while. The command is owned
 by the window World: the simulation routes it to the presentation World,
 which validates and serves it. Scene tests use it to show that simulation
 ticks do not wait for presentation.

- *defined in:* `crates/lunco-luncosim-runtime/src/presentation_world.rs`

| Field | Type | Description |
|---|---|---|
| `seconds` | `f64` |  Stall length in seconds, greater than zero and at most ten. |

### `lunco-luncosim-services` <a id="lunco-luncosim-services"></a>

#### `ExportSessionInputCapture`

 Request a durable archive for a completed session-input capture.

 `file_stem` is a simple filename stem. The service adds a unique operation
 suffix and `.lcsin`, and writes only under the application session-captures
 directory.

- *defined in:* `crates/lunco-luncosim-services/src/session_input_archive.rs`

| Field | Type | Description |
|---|---|---|
| `file_stem` | `String` |  Filename stem containing only ASCII letters, digits, `_`, or `-`. |

#### `OpenTwinAsset`

 Open the Twin identified by an exact registered manifest asset URI.

- *defined in:* `crates/lunco-luncosim-services/src/twin_asset.rs`

| Field | Type | Description |
|---|---|---|
| `manifest_asset` | `String` |  Registered asset URI of `twin.toml`; no native root is guessed. |

#### `RunWithoutStartScene`

 Run the simulation although this session loads no first scene itself. A web
 page sends it when it opens nothing or gets its scene from a server; until
 then the clock waits for the first scene. It changes nothing once a scene
 has begun to load.

- *defined in:* `crates/lunco-luncosim-services/src/start_scene.rs`
- *fields:* none — call with `RunWithoutStartScene` (no params)

### `lunco-luncosim-ui` <a id="lunco-luncosim-ui"></a>

#### `AddCameraView`

 Open a camera view in the perspective in view. Choose its camera in the
 view, or with SetCameraFeed.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/camera_feed.rs`
- *fields:* none — call with `AddCameraView` (no params)

#### `ApplyBehaviourSource`

 Copy the running source of the selected script into the scene document.
 Saving the document writes it to disk.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/rhai_editor_panel.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `u64` |  Script document to apply; 0 for the selected one. |

#### `ChooseProgram`

 Choose the program that the next click on a USD body attaches.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/programs.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `String` |  Asset path of the program. Empty stops attaching. |

#### `ClearRhaiConsole`

 Remove the scripts and answers that the Rhai Console shows. Scripts that
 have not answered yet stay.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/rhai_repl_panel.rs`
- *fields:* none — call with `ClearRhaiConsole` (no params)

#### `CloseCameraImageSettings`

 Close the image controls.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/camera_feed.rs`
- *fields:* none — call with `CloseCameraImageSettings` (no params)

#### `DismissDatasetProvisioning`

 Dismiss the current dataset provisioning notice for the named presentation
 scope. The provisioning owner retains the underlying work and status.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/dataset_provisioning.rs`

| Field | Type | Description |
|---|---|---|
| `scope` | `String` |   |

#### `DragProgram`

 Drag a program from the Programs panel. The Connections view attaches it to the
 prim it is dropped on.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/programs.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `String` |  Asset path of the program. |

#### `InspectCameraHudWindows`

 Where the camera view windows, the image controls and the open list of the
 main camera selector are on screen.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/camera_feed.rs`
- *fields:* none — call with `InspectCameraHudWindows` (no params)

#### `InspectScriptedMenus`

 Inspect installed script menu and Settings trees, live action availability,
 and typed arguments. Application and Twin contributions retain their exact owner.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/scripted_menus.rs`
- *fields:* none — call with `InspectScriptedMenus` (no params)

#### `ResetInterfaceTimings`

 Start a new measurement for the query `InterfaceTimings`.

- *defined in:* `crates/lunco-luncosim-ui/src/interface_timings.rs`
- *fields:* none — call with `ResetInterfaceTimings` (no params)

#### `RevertBehaviourDraft`

 Discard the draft of the selected script and show its running source.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/rhai_editor_panel.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `u64` |  Script document of the draft; 0 for the selected one. |

#### `RunBehaviourDraft`

 Compile and run the draft of the selected script. The scene document and the
 saved file stay as they are.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/rhai_editor_panel.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `u64` |  Script document of the draft; 0 for the selected one. |

#### `RunRhaiConsole`

 Run the script typed into the Rhai Console.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/rhai_repl_panel.rs`
- *fields:* none — call with `RunRhaiConsole` (no params)

#### `SetCameraHudPerspective`

 Choose the one perspective that shows a camera view's window. A view with no
 choice belongs to the View perspective.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/camera_feed.rs`

| Field | Type | Description |
|---|---|---|
| `feed` | `u64` |   |
| `perspective` | `String` |   |

#### `SetDebugConsoleStartup`

 Persist whether Windows desktop launches open a debug console.
 Takes effect on the next start and remains enabled until switched off.

- *defined in:* `crates/lunco-luncosim-ui/src/debug_console.rs`

| Field | Type | Description |
|---|---|---|
| `enabled` | `bool` |   |

#### `ShowCameraImageSettings`

 Open the image controls of one camera view, or of one scene camera. With
 neither, they follow the selected main camera.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/camera_feed.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `Option < GlobalEntityId >` |   |
| `feed` | `Option < u64 >` |   |

#### `ShowCameraInView`

 Show a scene camera in a camera view. The view is named after the camera.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/camera_views.rs`

| Field | Type | Description |
|---|---|---|
| `feed` | `u64` |   |
| `camera` | `GlobalEntityId` |   |

#### `ToggleDatasetDetails`

 Expand or collapse the current dataset's source details.

- *defined in:* `crates/lunco-luncosim-ui/src/ui/dataset_provisioning.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |   |

### `lunco-modelica-api` <a id="lunco-modelica-api"></a>

#### `AddModelicaComponent`

 Add a sub-component to a class.

- *defined in:* `crates/lunco-modelica-api/src/edit/component.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |
| `class` | `String` |   |
| `type_name` | `String` |   |
| `name` | `String` |   |
| `x` | `f32` |   |
| `y` | `f32` |   |
| `width` | `f32` |   |
| `height` | `f32` |   |
| `animation_ms` | `u32` |  Pulse-glow duration in ms. `0` = no animation (instant). |

#### `AdmitModelicaSourceRoots`

 Admit the source roots `roots` that document `doc`, at document generation
 `generation`, needs before its diagram can be projected.

- *defined in:* `crates/lunco-modelica-api/src/source_roots.rs`

| Field | Type | Description |
|---|---|---|
| `doc` | `DocumentId` |   |
| `generation` | `u64` |   |
| `roots` | `Vec < String >` |   |

#### `ApplyModelicaOps`

 Apply a batch of Modelica document operations in one shot.

 Use this command instead of a stream of single-op commands when several
 edits belong together: they land as one undo group, and the document is
 only re-parsed once at the end. This is the structural authoring surface
 for the Modelica document; it does not attach a simulation program to USD.

- *defined in:* `crates/lunco-modelica-api/src/edit/mod.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Explicit document to edit. |
| `ops` | `Vec < ApiOp >` |  Ops to apply, in order. |
| `parent_generation` | `Option < u64 >` |  Optional optimistic-concurrency cursor from `InspectModelicaDocument`  or `GetDocumentSource`. When present, the whole batch is rejected  before any operation is queued if the document generation changed. |

#### `CancelExperiment`

 Cancel in-flight batch run(s). Signals the runner's cancel flag, which is
 honored at compile boundaries and on every solver step; the run then ends
 `Cancelled`. Target a specific run by `experiment_id`, or set `all`.

- *defined in:* `crates/lunco-modelica-api/src/experiments.rs`

| Field | Type | Description |
|---|---|---|
| `experiment_id` | `Option < String >` |  Cancel one run by id (uuid string). Ignored when `all` is set. |
| `all` | `bool` |  Cancel every in-flight run. |

#### `CloseScratchModelicaDocument`

 Cancel owned experiments and close an untitled API scratch document through
 the shared document lifecycle, including its linked execution entities.
 Completed results remain under the experiment history owner. Saved documents
 continue through the ordinary document close flow.

- *defined in:* `crates/lunco-modelica-api/src/edit/doc.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

#### `CompileModel`

 Compile a document: rumoca front-end → DAE → simulator setup. Idempotent —
 an already-compiled model with the same current source closure and target
 skips the worker dispatch unless `force`. A dispatched compile leaves the
 model paused/ready unless the request carries explicit Run intent;
 failures use `DocumentDiagnostics`.

- *defined in:* `crates/lunco-modelica-api/src/run_control.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  The document to compile. Unassigned (`0` over the API) means the  active document. |
| `class` | `Option < String >` |  Target class. `None` takes the document's single preferred or only  simulation candidate and rejects a document with several. |
| `force` | `bool` |  Force a recompile even if the model is already compiled and current. |
| `resume_after_compile` | `bool` |  Unpause the model as soon as its stepper is installed. Set by  `RunActiveModel` so a first compile also starts playing. |

#### `ConnectComponents`

 Add a `connect(a.p, b.q)` equation to a class.

- *defined in:* `crates/lunco-modelica-api/src/edit/diagram.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |
| `class` | `String` |   |
| `from` | `String` |   |
| `to` | `String` |   |
| `animation_ms` | `u32` |  Edge-flash duration in ms. `0` = no animation. |

#### `CreateNewScratchModel`

 Create a new untitled Modelica model.

 Both fields default to `None` for the plain "New model" entry points
 (File ▸ New, the package browser, the welcome screen). The URL-share
 loader supplies `source` and `name`. The result carries the allocated
 `doc_id`.

- *defined in:* `crates/lunco-modelica-api/src/untitled.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `Option < String >` |  Initial source. `None` → a minimal `model <name> end <name>;` stub. |
| `name` | `Option < String >` |  Display name, made unique among the untitled documents.  `None` → the model name parsed from `source`, else "Untitled". |

#### `CreateScratchModelicaDocument`

 Create an untitled Modelica document without requiring the workbench UI.
 UI hosts may additionally open a tab; headless/script hosts use the same
 document registry and lifecycle path for generated or scratch models.

- *defined in:* `crates/lunco-modelica-api/src/edit/doc.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `String` |   |
| `name` | `String` |   |

#### `DeleteExperiment`

 Remove experiment record(s) from the registry. Terminal runs only —
 in-flight runs (via id / `all`) are skipped; cancel them first. Scope by
 `experiment_id`, `doc` (every run for that doc's twin), or `all`.

- *defined in:* `crates/lunco-modelica-api/src/experiments.rs`

| Field | Type | Description |
|---|---|---|
| `experiment_id` | `Option < String >` |   |
| `doc_id` | `Option < DocumentId >` |   |
| `all` | `bool` |   |

#### `DisconnectComponents`

 Delete the `connect(from, to)` equation joining two component ports. The
 inverse of `ConnectComponents`; a connection that isn't there is a logged
 no-op.

- *defined in:* `crates/lunco-modelica-api/src/edit/diagram.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document to edit; unassigned (`0` over the API) = active. |
| `class` | `String` |  Class within the document that owns the connection. |
| `from` | `String` |  Source port, `"<component>.<port>"`. |
| `to` | `String` |  Target port, `"<component>.<port>"`. |

#### `FormatDocument`

 Run rumoca-tool-fmt on a document. Unassigned `doc_id` means the active
 document.

- *defined in:* `crates/lunco-modelica-api/src/document.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

#### `LoadModelicaDocument`

 Load a Modelica document under the reserved identity `doc`.

 A file whose canonical path is already resident reuses that document:
 a clean one reloads from disk, a dirty one keeps its edits.

- *defined in:* `crates/lunco-modelica-api/src/load.rs`

| Field | Type | Description |
|---|---|---|
| `doc` | `DocumentId` |   |
| `source` | `ModelicaLoadSource` |   |

#### `PauseActiveModel`

 Freeze live stepping without tearing down worker state.

- *defined in:* `crates/lunco-modelica-api/src/run_control.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

#### `Redo`

 Redo the most recently undone edit. Unassigned `doc_id` means the active
 document.

- *defined in:* `crates/lunco-modelica-api/src/document.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

#### `RemoveModelicaComponent`

 Remove a component instance from a class.

 Removes ONLY the declaration. Any `connect(...)` equation still naming the
 component is left behind and will fail to compile, so issue the matching
 `DisconnectComponents` calls FIRST — that is the order the canvas uses
 (orphan-edge removals precede the node removal, so rumoca can still resolve
 the connect spans). Batch both through `ApplyModelicaOps` to keep them in
 one undo group.

- *defined in:* `crates/lunco-modelica-api/src/edit/component.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document to edit; unassigned (`0` over the API) = active. |
| `class` | `String` |  Class within the document that declares the component. |
| `name` | `String` |  Component instance name to remove. |

#### `RenameExperiment`

 Rename an experiment run in the `ExperimentRegistry`. Mirrors
 `DeleteExperiment`'s id-as-string addressing so the same value the UI
 holds (and API callers pass) resolves the run.

- *defined in:* `crates/lunco-modelica-api/src/experiments.rs`

| Field | Type | Description |
|---|---|---|
| `experiment_id` | `String` |  Target run id (the `ExperimentId`'s inner value as a string). |
| `name` | `String` |  New display name. |

#### `RenameModelicaClass`

 Rename a top-level class within an open Modelica document.

- *defined in:* `crates/lunco-modelica-api/src/edit/class.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |
| `old_name` | `String` |   |
| `new_name` | `String` |   |

#### `ResetActiveModel`

 Rebuild the stepper from the cached DAE at `t=0` without recompiling.

- *defined in:* `crates/lunco-modelica-api/src/run_control.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

#### `RestartActiveModel`

 Reset the installed instance to `t=0` and resume after its exact checked
 initialization completes. A later Pause or Resume supersedes this run intent.

- *defined in:* `crates/lunco-modelica-api/src/run_control.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

#### `RestoreModelicaDocument`

 Recreate a document from a saved buffer under the reserved identity
 `doc`, admitted under `owner`. `dirty` records unsaved edits.

- *defined in:* `crates/lunco-modelica-api/src/load.rs`

| Field | Type | Description |
|---|---|---|
| `doc` | `DocumentId` |   |
| `source` | `String` |   |
| `origin` | `RestoredOrigin` |   |
| `owner` | `RestoredOwner` |   |
| `dirty` | `bool` |   |

#### `ResumeActiveModel`

 Thaw a paused live model.

- *defined in:* `crates/lunco-modelica-api/src/run_control.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

#### `RunActiveModel`

 Start a live realtime simulation: compile-if-stale, then play.

 If the model is already compiled for the requested class and its admitted
 source context is current, it unpauses without recompiling. Otherwise it
 admits [`CompileModel`] with running intent; installation consumes the
 latest ordered intent, including a later Pause or Resume. Invalid document,
 parse or class selection rejects before changing run intent.

- *defined in:* `crates/lunco-modelica-api/src/run_control.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |
| `class` | `Option < String >` |  Target class, forwarded to the compile; resolved as in [`CompileModel`]. |

#### `RunExperiment`

 Define + dispatch a batch experiment with explicit parameter overrides,
 inputs, and bounds. Fast Run sends it with the class and run setup its
 view resolved, and an agent can sweep parameters without touching source.
 API callers receive a deferred acknowledgement containing the exact
 `experiment_id` once the run has been registered. The numerical solve stays
 asynchronous; observe it through `RunStatus` and read it with
 `GetExperimentResult`.

- *defined in:* `crates/lunco-modelica-api/src/experiments.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Target document. Unassigned → the active document. |
| `class` | `Option < String >` |  Target class. `None` → the document's only simulation candidate. |
| `overrides` | `Vec < crate :: edit :: ApiModification >` |  Parameter overrides `[{name, value}]` (e.g. `{name:"Isp", value:"300"}`). |
| `inputs` | `Vec < crate :: edit :: ApiModification >` |  Runtime input overrides `[{name, value}]`. |
| `t_start` | `Option < f64 >` |   |
| `t_end` | `Option < f64 >` |   |
| `dt` | `Option < f64 >` |  Output step in seconds (Modelica `Interval`). Mutually exclusive with  `n_intervals`. |
| `n_intervals` | `Option < u32 >` |  Output point count as a number of intervals (Modelica  `NumberOfIntervals`); takes precedence over `dt` when set. |
| `tolerance` | `Option < f64 >` |   |
| `solver` | `Option < String >` |  Pin the solver to a registered id — `ListSolvers` enumerates them and is  the only vocabulary accepted. An unregistered id fails the run rather  than falling back, so a typo cannot silently produce numbers from a  different backend. `None`/`"auto"` lets the resolver pick from where the  run executes. |
| `h0` | `Option < f64 >` |  Override the solver's initial step (seconds). `None` = the backend's  span-based default. A diagnostic for long-horizon runs that fail at a  stiff transient near `t₀`. |
| `label` | `Option < String >` |  Optional run name (shown in ListRuns). Defaults to auto "Run N". |

#### `RunModelicaSolve`

 Start an asynchronous Rumoca run for one explicitly selected, current
 Modelica document snapshot. Results are read through `RunStatus` and
 `GetExperimentResult` using the returned experiment id.

- *defined in:* `crates/lunco-modelica-api/src/run.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |
| `class` | `String` |   |
| `source_generation` | `u64` |   |
| `inputs` | `BTreeMap < String, f64 >` |  Constant finite Real input bindings for this experiment snapshot. |
| `parameters` | `BTreeMap < String, f64 >` |  Parameter modifications of the solved instance, by top-level scalar  parameter name: the same effect as `extends <class>(name = value, ...)`.  Structural (`Evaluate = true`) parameters are applied at translation.  Every name must be a parameter of the class and every value valid for  its declared type (a whole number for an Integer, 0 or 1 for a  Boolean); anything else fails the run. A name cannot be both an input  and a parameter. |
| `t_start` | `f64` |   |
| `t_end` | `f64` |   |
| `dt` | `f64` |   |
| `tolerance` | `Option < f64 >` |   |
| `label` | `String` |   |

#### `SaveActiveDocument`

 Save the document. Unassigned `doc_id` (`0` over the API) means the active
 document.

- *defined in:* `crates/lunco-modelica-api/src/document.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

#### `SaveActiveDocumentAs`

 Save the document to `path`. Unassigned `doc_id` means the active document.

- *defined in:* `crates/lunco-modelica-api/src/document.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |
| `path` | `String` |   |

#### `SaveScratchModelicaDocument`

 Persist an API-owned scratch document as a Modelica file inside the active
 Twin. This keeps document persistence available to native HTML/Rhai tools
 in headless hosts that do not install the Modelica editor UI plugin.

- *defined in:* `crates/lunco-modelica-api/src/edit/doc.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |
| `path` | `String` |   |

#### `SetDocumentSource`

 Replace an open document's entire source text.

- *defined in:* `crates/lunco-modelica-api/src/edit/doc.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |
| `source` | `String` |   |

#### `Undo`

 Undo the most recent edit. Unassigned `doc_id` means the active document.

- *defined in:* `crates/lunco-modelica-api/src/document.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |   |

### `lunco-modelica-assets` <a id="lunco-modelica-assets"></a>

#### `RebuildModelicaLibraryIndex`

 Prepare the configured source root again after its load or its editor index
 failed.

- *defined in:* `crates/lunco-modelica-assets/src/native_library.rs`
- *fields:* none — call with `RebuildModelicaLibraryIndex` (no params)

#### `SetModelicaLibraryFolder`

 Use a source library of the user from the next start on. The path is that of
 its folder; an empty one returns to the downloaded library.

- *defined in:* `crates/lunco-modelica-assets/src/native_library.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  The absolute path of a folder that exists, or nothing. |

### `lunco-modelica-runtime` <a id="lunco-modelica-runtime"></a>

#### `SetModelicaParameter`

 Edit one mutable scalar parameter in the selected participant's source and
 install the checked replacement session. The headless Modelica core owns
 validation, authored mutation and terminal completion in every host.

- *defined in:* `crates/lunco-modelica-runtime/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `entity` | `Entity` |  Existing participant selected by its stable API identity over transports. |
| `key` | `String` |  Exact scalar parameter declared by the selected source class. |
| `value` | `f64` |  Finite value admitted by the parameter's checked bounds. |

### `lunco-modelica-source-roots` <a id="lunco-modelica-source-roots"></a>

#### `LoadTwinModelicaSourceRoot`

 Load one Twin-selected Modelica directory through the shared worker root
 pipeline. Rhai owns which manifest/index paths to request; this command owns
 only path admission and registration of the generic disk source.

- *defined in:* `crates/lunco-modelica-source-roots/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `twin_id` | `u64` |  Workspace identity of the Twin that declared the source root. |
| `source_index` | `u32` |  Index in the selected Twin's ordered Modelica root list. |
| `path` | `String` |  Twin-relative directory, or an external path that the manifest declares:  an absolute one, or `twin://<dependency>/<directory>` of a used Twin. |

### `lunco-modelica-ui-core` <a id="lunco-modelica-ui-core"></a>

#### `FocusDocumentByName`

 Focus the first open Modelica document whose title contains `pattern`.

 The Modelica UI owns the observer and tab-resolution policy. Keeping only
 the payload here lets other UI packages request focus without depending on
 the complete Modelica workbench.

- *defined in:* `crates/lunco-modelica-ui-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `pattern` | `String` |  Case-insensitive substring of the document title. Empty is a no-op. |

#### `OpenClass`

 Open a Modelica class by its fully-qualified name.

 The Modelica UI owns class lookup, duplication, and tab creation. This
 payload is shared so URI handlers, application boot routing, and panels all
 use one command contract.

- *defined in:* `crates/lunco-modelica-ui-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `qualified` | `String` |  Fully-qualified class path, for example  `Library.Examples.Sample`. |
| `action` | `ClassAction` |  Whether to view or duplicate the class. |

#### `OpenModelicaSource`

 Open a Modelica source asset in the editor at its exact authored class.

- *defined in:* `crates/lunco-modelica-ui-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `String` |  Stable Modelica source asset URI or native file path. |
| `class` | `Option < String >` |  Exact qualified class from this source, if the caller selected one. |

### `lunco-networking-core` <a id="lunco-networking-core"></a>

#### `SetVisualLead`

 Live-tune [`VisualLeadSettings`] (all fields optional → set only what you pass):
 `SetVisualLead {enabled?, yaw_rate?, speed?, lead_secs?}`. Lets you A/B the
 render-lead strength while driving, no rebuild.

- *defined in:* `crates/lunco-networking-core/src/prediction.rs`

| Field | Type | Description |
|---|---|---|
| `enabled` | `Option < bool >` |   |
| `yaw_rate` | `Option < f32 >` |   |
| `speed` | `Option < f32 >` |   |
| `lead_secs` | `Option < f32 >` |   |

### `lunco-networking-sync` <a id="lunco-networking-sync"></a>

#### `MountCachedScenarioTwin`

 Mount one exact cached scenario revision for a Rhai-authored scene action.

- *defined in:* `crates/lunco-networking-sync/src/scenario_sync.rs`

| Field | Type | Description |
|---|---|---|
| `scenario_id` | `String` |  Stable scenario UUID from the cache catalog. |
| `revision` | `String` |  Exact lowercase SHA-256 revision selected by the authored action. |
| `name` | `String` |  Logical name for the mounted Twin root. |
| `scene` | `String` |  Manifest-relative scene path admitted from this cached revision. |

#### `PromoteScenario`

 Command: materialize the currently-loaded downloaded scenario into an
 **editable** on-disk Twin at `folder`, add it to the workspace, and swap the
 running scene to it. The counterpart to the default read-only consume — "keep
 & edit this scenario". Empty `folder` = a GUI should present a folder picker
 first. Native-only in effect: web has no ambient folder filesystem (File
 System Access is a TODO); the wasm path logs and no-ops.

 Local action (not networked) — it promotes *this* peer's local download.

- *defined in:* `crates/lunco-networking-sync/src/scenario_sync.rs`

| Field | Type | Description |
|---|---|---|
| `folder` | `String` |  Target folder that becomes the new Twin's root. |

### `lunco-notifications-core` <a id="lunco-notifications-core"></a>

#### `ShowNotification`

 Show a transient on-screen notification (toast) to the player.

 The application runtime owns the command observer and headless queue lifecycle;
 [`NotificationSurfacePlugin`] shows the active toasts in a window. Fired from
 rhai via `notify(msg)` / `notify_kind(msg, kind)` (see the prelude) so a
 scenario can announce each phase without touching Rust. Each notification
 is also kept in Recent Events under the `notification` source, at the
 level of its kind (`error`, `warn`, otherwise `info`).

- *defined in:* `crates/lunco-notifications-core/src/notifications.rs`

| Field | Type | Description |
|---|---|---|
| `text` | `String` |  The message text. |
| `kind` | `String` |  Visual style: "info" (default), "success", "warn", or "error". |
| `secs` | `f32` |  Seconds to display; `0` uses the default (~4.5s). |

### `lunco-render-bevy` <a id="lunco-render-bevy"></a>

#### `SetPartMerging`

 Switches the merging of still parts for this viewer, as the Graphics settings
 do. The report is in `RenderInventory`.

- *defined in:* `crates/lunco-render-bevy/src/part_merge.rs`

| Field | Type | Description |
|---|---|---|
| `enabled` | `bool` |   |

### `lunco-scene-authoring` <a id="lunco-scene-authoring"></a>

#### `CreateShader`

 Create a new dynamic shader from a built-in template (or supplied WESL),
 persist it into the open Twin (`<twin>/shaders/<name>.wesl`, or
 `assets/shaders/` when no Twin is open), register it in the picker, and
 optionally bind it to a target entity — all live, no restart.
 Existing destination files reject without replacement. Success returns
 `source_uri`, the stable identity of the newly installed source.

 ```json
 {"type":"ExecuteCommand","command":"CreateShader","params":{"name":"my_panel","template":"checker","target":42}}
 {"type":"ExecuteCommand","command":"CreateShader","params":{"name":"custom","source":"<wesl...>"}}
 ```

- *defined in:* `crates/lunco-scene-authoring/src/properties.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |  Display name / file stem, e.g. `"my_panel"` (sanitised to `[a-z0-9_]`). |
| `template` | `String` |  Template id when `source` is empty: `"solid"` (default) or `"checker"`. |
| `source` | `String` |  Full WESL source. Empty → generate from `template`. |
| `target` | `u64` |  API id of an entity to apply the new shader to. `0` = create only. |

#### `DeleteShader`

 Delete a shader: unregister it from the picker [`ShaderCatalog`] and remove
 its `.wesl` from disk (the twin's `shaders/` folder, or `assets/shaders`).
 Entities currently using it keep their in-memory material for the session.

 ```json
 {"type":"ExecuteCommand","command":"DeleteShader","params":{"path":"twin://moonbase/shaders/old.wesl"}}
 ```

- *defined in:* `crates/lunco-scene-authoring/src/properties.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Asset path to remove (`twin://name/shaders/x.wesl` or `shaders/x.wesl`). |

#### `ImportShader`

 Import an existing `.wesl` file from anywhere on disk INTO the open Twin
 (copies it to `<twin>/shaders/<name>.wesl`), registers it in the picker, and
 optionally binds it to a target entity. The file must be a prop-pickable
 dynamic shader: a `Material` struct, and every `//!@engine` field it declares
 must be prop-fillable per the engine-param registry. Existing destination
 files reject without replacement. Success returns the stable `source_uri`.

 ```json
 {"type":"ExecuteCommand","command":"ImportShader","params":{"source_path":"/home/me/cool.wesl","name":"cool","target":42}}
 ```

- *defined in:* `crates/lunco-scene-authoring/src/properties.rs`

| Field | Type | Description |
|---|---|---|
| `source_path` | `String` |  Filesystem path of the `.wesl` to import (absolute or cwd-relative). |
| `name` | `String` |  Optional new stem; empty → keep the source file's own stem. |
| `target` | `u64` |  API id of an entity to apply the imported shader to. `0` = import only. |

#### `ReloadShader`

 Force-reload live WESL assets from disk so edits apply without restarting
 the app. Calls [`AssetServer::reload`], which re-runs the loader and lets
 dependent material pipelines rebuild.

 A supplied bare path such as `"shaders/wheel.wesl"` resolves against the
 active engine-library identity, including its explicit `lunco://` spelling.
 A stable `twin://…` source is resolved to its current private load lease. An empty path
 reloads every currently loaded WESL asset. The command fails visibly when
 the requested source is not active instead of reporting a successful no-op.

- *defined in:* `crates/lunco-scene-authoring/src/properties.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |   |

#### `SetObjectProperty`

 Set a property on a scene object through its component owner. Use
 `Interactive` (default) for live state and `Persistent` to explicitly author a
 document-backed setting.

 ```jsonc
 {"type":"ExecuteCommand","command":"SetObjectProperty",
  "params":{"entity_id":42,"property":"shader","value":"shaders/balloon.wesl"}}
 {"type":"ExecuteCommand","command":"SetObjectProperty",
  "params":{"entity_id":42,"property":"wedge_count","value":"12"}}
 {"type":"ExecuteCommand","command":"SetObjectProperty",
  "params":{"entity_id":42,"property":"cell_a","value":"0.1,0.8,0.2"}}
 ```

 Recognised `property` values:
 - `shader` → author a [`ShaderLook`] for that `.wesl` (asset path); the render
   binder turns it into a material.
 - any parameter named by the shader's `Material` struct (e.g. `albedo`,
   `wedge_count`, `cell_a`) → set that named value on the entity's `ShaderLook`
   (requires `shader` set first, or a USD shader material). The shader's
   reflected schema resolves the type; colours are `r,g,b`. The command is
   refused while the shader source is still loading.
 - `visible` → `true`/`false` through the same namespace visibility owner as `SetSceneView`.
 - Wheel targets accept `brake_torque`, `slip_stiffness`, `bearing_damping`,
   `friction_mu`, `mass`, `moi` and `wheel_radius`.
 - Suspension targets accept `rest_length`, `spring_k` and `damping_c`.
 - The composed Modelica motor prim owns `inputs:stall_torque` and
   `inputs:no_load_speed`.

- *defined in:* `crates/lunco-scene-authoring/src/properties.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID from `ListEntities`, resolved to the live  Bevy entity by `GlobalEntityIndex`. |
| `property` | `String` |  Property name (see struct docs). |
| `value` | `String` |  Value; comma-separated `r,g,b` for colors, a single float for params,  an asset path for `shader`, `true`/`false` for `visible`. |
| `intent` | `EditIntent` |  `Interactive` previews in ECS. `Persistent` commits supported authored  properties to the document. |

#### `SetShaderSource`

 Replace a shader asset's WESL **source in place** from text sent over the
 API, recompiling it live without touching disk or restarting. Overwrites the
 active `Shader` asset(s) at `path` (e.g. `"shaders/wheel.wesl"`), so every
 material using them re-specializes its pipeline next frame. Bare engine
 paths resolve to the canonical `lunco://` identity used by [`ReloadShader`].
 Compile/validation outcome surfaces in the render log (naga errors on a bad
 shader). Pairs with [`ReloadShader`] (disk) — this one is for pushing edits
 directly.

- *defined in:* `crates/lunco-scene-authoring/src/properties.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Stable source URI or engine-library path, e.g. `"shaders/wheel.wesl"`. |
| `source` | `String` |  New WESL source text. |

### `lunco-scene-camera` <a id="lunco-scene-camera"></a>

#### `FocusEntityById`

 Point the active presentation camera at an entity (by API id), from a fixed
 side-on-and-above angle at `distance` metres. Lets API clients (MCP tools,
 automated screenshots) frame a subject — e.g. a wheel — without hand-driving
 the camera. `entity_id` is the API id from `ListEntities` (a `u64`), same as
 the scene's entity-mutation commands.

- *defined in:* `crates/lunco-scene-camera/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID from `ListEntities`, resolved to the live  Bevy entity by `GlobalEntityIndex`. |
| `distance` | `f32` |  Camera distance from the target, metres. `<= 0` → default 6. |

#### `FocusEntityByPath`

 Set the render-free runtime focus to the composed USD prim at `path`.

 This is separate from the editor's `SelectUsdPrim`: a headless
 recorder has no Inspector, gizmo, or picking state to maintain, but
 runtime-authored surfaces still need a stable subject for scoped telemetry.
 The authored USD path remains stable across entity ids and scene reloads.

- *defined in:* `crates/lunco-scene-camera/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Absolute composed USD prim path (for example `/World/Lander`). |

### `lunco-scene-catalog` <a id="lunco-scene-catalog"></a>

#### `RescanShaders`

 Re-read shader file names from the open Twins and engine asset library.

- *defined in:* `crates/lunco-scene-catalog/src/catalog.rs`
- *fields:* none — call with `RescanShaders` (no params)

#### `RescanSpawnCatalog`

 Force a re-scan of project USD files into the spawn catalog.

- *defined in:* `crates/lunco-scene-catalog/src/catalog.rs`
- *fields:* none — call with `RescanSpawnCatalog` (no params)

### `lunco-scene-command-contracts` <a id="lunco-scene-command-contracts"></a>

#### `BeginBodyDrag`

 Begin an interactive pose drag of a live scene entity.

 The simulation captures the entity's authoritative pose and body state,
 holds it kinematic and holds simulation progress until the drag ends.
 Producers send poses with [`UpdateBodyDrag`] and finish with
 [`EndBodyDrag`]; they never write the body directly.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID from `ListEntities`. |

#### `DeleteEntity`

 Remove a scene entity, optionally persisting the edit to its USD document.

 Persistent intent authors a journaled, undoable runtime-layer edit. A
 runtime-only prim is removed; a composed or referenced prim is deactivated
 in the runtime layer so its source layer remains intact. Interactive intent
 removes only the live entity and leaves the document unchanged.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  Entity to remove. |
| `intent` | `EditIntent` |  `Interactive` (default) is live-only; `Persistent` authors the edit. |

#### `EndBodyDrag`

 Finish an interactive pose drag.

 `commit` keeps the last dragged pose through [`TransformEntity`]; otherwise
 the pre-drag pose is restored. Either way the pre-drag body state returns.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID of an entity in an active drag. |
| `commit` | `bool` |  Keep the dragged pose (`true`) or roll back (`false`). |

#### `MoveEntity`

 Move a scene entity to a translation in the active physics frame.

 The runtime resolves the stable API entity id and applies this as an
 authoritative live update or explicit authored edit. Physics bodies use the scene handler's bounded
 kinematic move contract; the translation remains f64 across this boundary.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID from `ListEntities`. |
| `translation` | `[f64 ; 3]` |  Target translation in the active physics frame, in f64 precision. |
| `intent` | `EditIntent` |  Live by default; Persistent explicitly authors the accepted translation. |

#### `ReplaceRuntimeObjects`

 Atomically replace a named group of generated native runtime objects in an
 admitted scene. An empty group retires its existing objects. No USD layer is
 written. Physical groups are prepared between simulation runs.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `Option < u64 >` |  The open document whose mounted scene gets the objects. Without one, the  scene mounted now: a scene that a host sent has no open document. |
| `group` | `String` |   |
| `objects` | `Vec < RuntimeObjectSpec >` |   |

#### `SetColliderEnabled`

 Set the live contact participation of an already admitted native collider.
 This changes runtime physics state only; the authored shape is unchanged.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  Exact collider entity, not a source prim that has no native collider. |
| `enabled` | `bool` |  Whether the collider participates in live contact detection. |

#### `SetRuntimeMarker`

 Create or update a single live marker, or retire it by supplying a null marker.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `owner` | `Entity` |  Mounted USD prim owning this marker's lifetime. |
| `key` | `String` |  Identity within this owner. |
| `marker` | `Option < RuntimeMarkerSpec >` |   |

#### `SetSceneParticipation`

 Apply one live scene transition. All destinations and their owners are
 validated before publishing any pose, physics, radio or presentation changes.

 This is also the way to put a rigid body anywhere. Bodies that leave are
 taken out first, then the poses are written, then bodies that return are let
 in. A body that is out of physics has no distance limit and comes back at
 rest: take it out with `active: false`, and give the pose in the same command
 or in the one that says `active: true`. A body that stays in physics keeps
 the 500 m limit of `MoveEntity`.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `poses` | `Vec < RuntimePose >` |  Complete live poses, in any order. A target below another target is placed on the new pose of that one. A rigid body below a moved rigid body is refused. |
| `bodies` | `Vec < BodyParticipation >` |  Bodies with all their attached contact shapes. Bodies that joints tie together are named together, and their joints follow. |
| `colliders` | `Vec < ParticipationSwitch >` |  Individual admitted shapes outside the requested bodies. |
| `occluders` | `Vec < ParticipationSwitch >` |  Admitted sight-line blockers, independent of contact shapes. |
| `views` | `Vec < SceneViewBatch >` |  Presentation writes to publish with this transition. |

#### `SetSceneView`

 Apply a batch of runtime presentation values to the mounted scene.

 The entire batch is validated before publication. Repeated writes to one
 property on one entity use the last value in the batch.

 It runs in the simulation World, where scripts read the values back; a
 split host's window applies the same writes to the entities it draws.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `batches` | `Vec < SceneViewBatch >` |  Batches for distinct live entities, in submission order. |

#### `TransformEntity`

 Set a scene entity's complete pose in the active physics frame.

 Translation and orientation share one live pose mechanism. Persistent intent
 additionally journals an authored edit; interactive intent never edits USD.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID from `ListEntities`. |
| `translation` | `[f64 ; 3]` |  Target translation in the active physics frame. |
| `rotation` | `[f64 ; 4]` |  Target orientation in the active physics frame, `[x, y, z, w]`. |
| `intent` | `EditIntent` |  Interactive (default) changes only the live pose; Persistent authors the accepted pose. |
| `cut` | `bool` |  The entity jumps to this pose, as at a camera cut: no movement from the old pose is drawn. |

#### `UpdateBodyDrag`

 Move a dragged entity to a pose in the active physics frame.

- *defined in:* `crates/lunco-scene-command-contracts/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `entity_id` | `u64` |  API-stable global entity ID of an entity in an active drag. |
| `translation` | `[f64 ; 3]` |  Target translation in the active physics frame. |
| `rotation` | `[f64 ; 4]` |  Target orientation in the active physics frame, `[x, y, z, w]`. |

### `lunco-scene-validation` <a id="lunco-scene-validation"></a>

#### `RunLint`

 Lint what is loaded now.

 Findings land in [`lunco_lint::LintReport`] (readable via `GetDiagnostics`)
 and are logged — errors at `error!`, warnings at `warn!`.

- *defined in:* `crates/lunco-scene-validation/src/lint_command.rs`

| Field | Type | Description |
|---|---|---|
| `domain` | `String` |  Restrict to one lint domain (`"usd"` or `"physics"`). Empty = every domain this scene  can produce facts for. Named rather than enumerated so a domain added  later needs no change to this verb. |
| `scope` | `String` |  Inspection scope. Empty or `"loaded_stages"` keeps the existing live  stage behavior; `"twin"` inspects the active Twin's resolver namespaces. |
| `policy` | `String` |  Twin namespace severity policy: `"warn"` (default) or `"error"`.  The policy is passed to authored Rhai; facts and collision ownership stay  in the generic Rust inspection path. |
| `doc_id` | `Option < u64 >` |  When present, lint exactly this open Editor document after its projected  stage reaches the document generation. Omitted keeps the loaded-scene  behavior for live simulation callers. |

### `lunco-scripting-rhai-runtime` <a id="lunco-scripting-rhai-runtime"></a>

#### `ActivateTwinTimelineScope`

 Replace the active Twin's addressable timeline scope before loading files.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/timelines.rs`

| Field | Type | Description |
|---|---|---|
| `twin_id` | `u64` |  Workspace identity of the active Twin. |

#### `ApplyScriptOps`

 Apply one grouped source edit to an explicit script document.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Explicit script document id. |
| `ops` | `Vec < ScriptApiOp >` |  Ordered source operations committed as one undo/journal group. |
| `parent_generation` | `Option < u64 >` |  Optional optimistic cursor from `InspectScriptDocument`. |

#### `LoadTwinTimelineFile`

 Load one indexed timeline file selected by the Twin loading policy.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/timelines.rs`

| Field | Type | Description |
|---|---|---|
| `twin_id` | `u64` |  Workspace identity of the active Twin. |
| `timeline_name` | `String` |  Timeline name exposed through `ListTimelines`. |
| `relative_path` | `String` |  Indexed JSON file relative to the Twin root. |

#### `RegisterTimeline`

 Save a named mission **timeline** to the Twin — the storage counterpart of
 `RunTimeline` (which runs an inline one). Validates the typed timeline,
 stores it in the [`crate::timelines::TimelineStore`], and mirrors its
 persistent representation to `<twin>/timelines/<name>.json` (selected on
 mount by the active Twin's Rhai loading policy). Discover with
 `ListTimelines`/`GetTimeline`, run with `RunStoredTimeline`. Idempotent
 (re-registering a name replaces it).

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |   |
| `timeline` | `ScenarioParameters` |  Structured timeline object with required `steps` and optional `name`. |

#### `RegisterToolLibrary`

 Register (or hot-replace) a named rhai **tool library** — a reusable bundle
 of selection / behaviour policy callable from any scenario as
 `name::fn(...)` (see [`lunco_scripting_rhai_world::tool_libs`]). The scenario-authoring counterpart
 to RunScenario: RunScenario attaches a program to ONE entity; this publishes
 shared library code every scenario can call, with no Rust rebuild. Idempotent
 + hot-reload — re-registering a name replaces it and the runtime picks it up
 on the next tick.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |   |
| `source` | `String` |   |

#### `RunRhai`

 Run a rhai snippet against the live world — the scripting escape hatch when
 no typed command covers what you need.

 The result arrives through the bounded FIFO `Repl` cycle: Rhai needs full
 `World` access, which an observer cannot hold, so the handler enqueues the
 snippet and the exclusive `drain_world_scripts` system evaluates at most
 one request per `Update`. `Update` is intentional because kinematic
 celestial warp freezes `FixedUpdate`.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `code` | `String` |  rhai source to evaluate. The scripting prelude is in scope. |

#### `RunRhaiTool`

 Invoke a registered Rhai tool with a typed value.

 This is the structured counterpart to [`RunRhai`]. It is intended for
 engine adapters such as scene click tools: the typed payload is queued for
 the UI interaction pass before fixed simulation, independently of general
 REPL work. It has its own bounded queue capacity and shares the
 per-invocation operation ceiling with [`RunRhai`]. No source snippet or JSON
 literal is used to carry the payload.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `tool` | `String` |  Registered tool namespace, for example `recover` or `waypoint_editor`. |
| `args` | `TelemetryValue` |  Structured argument passed as the single `on_click(context)` argument. |

#### `RunRhaiToolHook`

 Invoke any one-argument hook exposed by a registered Rhai tool.

 This is the generic interaction seam used by authored pointer policies and
 menus. The hook name is validated against the tool registry before it is
 queued for the UI interaction pass before fixed simulation; the payload
 remains a typed [`TelemetryValue`] until the Rhai adapter creates its native
 value.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `binding` | `Option < bridge_core :: ToolHookBinding >` |  Explicit UI callback lease, checked live by its publishing surface  before dispatch. Its endpoint, registration scope and lifetime are  validated at admission and again before queued execution. Omitted for  ordinary tool calls. |
| `tool` | `String` |  Registered tool namespace, for example `waypoint_editor`. |
| `hook` | `String` |  One-argument function in that namespace, without `/1`. |
| `args` | `TelemetryValue` |  Structured argument passed to the hook. |
| `owner_twin_id` | `Option < u64 >` |  Twin owning an interaction flow, when explicitly supplied by its caller.  Twin-scoped tools also pin their registered owner when this is omitted.  A supplied owner must match a Twin-scoped tool's actual registration. |

#### `RunScenario`

 Attach a persistent rhai scenario to an entity — the scenario-loading entry
 point for the API / MCP / UI / ROS2. Registers the source as a
 `ScriptDocument` and attaches a `ScriptedModel { Rhai }` to `target`, so the
 per-entity runtime can build a native `task(me, ctx)` tree and run optional
 lifecycle/event hooks.

 Idempotent + HOT-RELOAD: re-running on an entity that already has a scenario
 reuses its document id and bumps the generation, so `tick_rhai_models`
 recompiles in place (state reset) instead of leaking documents.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |   |
| `source` | `String` |   |
| `params` | `ScenarioParameters` |  Optional typed scenario parameters (e.g.  `{"speed":1.5,"target":"rover_b"}`). Rhai receives them as the  explicit `ctx` argument of lifecycle/program hooks. Omitted → `{}`. |
| `reload_policy` | `ScenarioReloadPolicy` |  Behavior of this scenario when the active scene is replaced. `retain`  keeps a stable orchestration host alive; `restart` runs `on_start` again  after the replacement is ready. |

#### `RunScenarioAsset`

 Attach a file-backed Rhai scenario to a scenario host. The asset is loaded
 through the normal Bevy asset graph, so imports, Twin ownership, wasm, and
 hot reload use the same path as USD-authored scenarios. This is the generic
 launch seam for authored flows; no domain-specific catalog or host is
 required.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Option < Entity >` |  Scenario host. Omitted requests use the active `WorldRoot`. |
| `source_asset` | `String` |  Root-qualified script asset (`lunco://...` or `twin://...`). |
| `params` | `ScenarioParameters` |  Optional typed scenario parameters. Rhai receives them as the explicit  `ctx` argument of lifecycle/program hooks. Omitted → `{}`. |
| `scene_asset` | `String` |  Optional scene asset to request before the scenario starts. The scene  transition remains owned by the USD scene command layer; this field  only composes the generic scenario-launch request with that lifecycle. |
| `reload_policy` | `ScenarioReloadPolicy` |  Lifecycle behavior when the active scene is replaced. |
| `owner_twin_id` | `Option < u64 >` |  Twin identity that owns the running scenario. Application assets can be  launched for a Twin by passing the identity from their Twin-scoped menu  entry; omitted values inherit a Twin route or a `twin://` source. |

#### `RunStoredTimeline`

 Run a stored mission timeline on an entity by name (resolved from the
 [`crate::timelines::TimelineStore`]) — the one-step "fetch + run" for a
 `RegisterTimeline`d / file-authored mission, sparing callers a
 `GetTimeline`→`RunTimeline` round-trip. Same execution path as `RunTimeline`.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |   |
| `name` | `String` |   |

#### `RunTimeline`

 Run a declarative **mission timeline** on an entity — Layer 2 of the
 sequencer. The timeline is a typed parameter map containing a `steps` array
 and optional `name`. The handler attaches a fixed Rhai executor and passes
 the structured timeline through `ctx`; no data is generated into source.
 It attaches via the same path as `RunScenario` — so hot-reload, per-entity
 state, and `TASK_COMPLETE`/`TASK_FAILED` telemetry all come from the native
 task driver.

 Step vocabulary (see prelude `timeline_step`): `{move_to,speed,radius}`,
 `{move_to_entity,speed,radius}`, `{possess}`, `{brake,secs}`,
 `{cmd,params}`, `{emit,value}`, `{wait}`, `{wait_event}`, `{set_ports,ports}`,
 `{wait_ports,or_ports,hold}`, `{release}`. Each step must contain exactly one operation
 field; the operation word is the timeline discriminator. Every step may also
 carry `name`, which is sent as `TIMELINE_STEP` when the step starts, and
 `timeout` in simulated seconds, after which `TIMELINE_TIMEOUT` names the step
 and the timeline ends as failed.

- *defined in:* `crates/lunco-scripting-rhai-runtime/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |   |
| `timeline` | `ScenarioParameters` |  Structured timeline object with required `steps`, optional `name`, and  optional `step_port` (`/Prim/Path.port`), an input that receives the number  of the running named step, counted from 1. |

### `lunco-scripting-rhai-world` <a id="lunco-scripting-rhai-world"></a>

#### `ActivateTwinToolScope`

 Replace the active Twin's tool-library scope before its policy requests
 selected source assets.

- *defined in:* `crates/lunco-scripting-rhai-world/src/tool_libs.rs`

| Field | Type | Description |
|---|---|---|
| `twin_id` | `u64` |  Workspace identity of the active Twin. |

#### `LoadTwinToolLibrary`

 Load and install one indexed tool library selected by Twin Rhai policy.

- *defined in:* `crates/lunco-scripting-rhai-world/src/tool_libs.rs`

| Field | Type | Description |
|---|---|---|
| `twin_id` | `u64` |  Workspace identity of the active Twin. |
| `library_name` | `String` |  Library name assigned by policy. |
| `relative_path` | `String` |  Indexed Rhai source path relative to the Twin root. |

### `lunco-sysml` <a id="lunco-sysml"></a>

#### `ApplySysmlOps`

 Apply a validated SysML source edit group as one journal/undo unit.

- *defined in:* `crates/lunco-sysml/src/api.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Explicit SysML document id. |
| `ops` | `Vec < SysmlApiOp >` |  Ordered source operations; the document host validates the complete  group before committing any of them. |
| `parent_generation` | `Option < u64 >` |  Optional optimistic-concurrency cursor from `InspectSysmlDocument`. |

#### `LoadTwinSysmlSource`

 Request one Twin-relative SysML source selected by the active Rhai loading
 policy. Rust validates the path and performs the asynchronous asset/document
 operation; source-set selection belongs to the Twin policy.

- *defined in:* `crates/lunco-sysml/src/twin_source.rs`

| Field | Type | Description |
|---|---|---|
| `twin_id` | `u64` |  Workspace identity of the Twin that owns the source. |
| `relative_path` | `String` |  Indexed `.sysml` or `.kerml` path relative to the Twin root. |

#### `PrepareTwinSysmlAnalysis`

 Request the semantic snapshot for the source set selected by Twin policy.

- *defined in:* `crates/lunco-sysml/src/analysis.rs`

| Field | Type | Description |
|---|---|---|
| `twin_id` | `u64` |  Workspace identity of the mounted Twin. |
| `relative_paths` | `Vec < String >` |  Complete ordered source selection from the Twin loading policy. |

### `lunco-sysml-ui` <a id="lunco-sysml-ui"></a>

#### `OpenSysmlProblem`

 Open the source of a problem that the SysML Requirements panel lists.

- *defined in:* `crates/lunco-sysml-ui/src/requirements.rs`

| Field | Type | Description |
|---|---|---|
| `problem` | `u64` |  Which one, counted from 0. |

#### `RunSysmlTests`

 Run tests that the active Twin's twin.toml maps to its SysML verifications, one
 after another, each in a scene run without a window. Their verdicts and evidence
 show in the SysML panels.

- *defined in:* `crates/lunco-sysml-ui/src/requirements.rs`

| Field | Type | Description |
|---|---|---|
| `tests` | `String` |  `chosen` for the tests of the requirement in Requirement Details, `failed`  for those that failed in the last run, `all` for every mapped test. |

#### `SelectSysmlRequirement`

 Show a requirement of the active Twin in the Requirement Details panel.

- *defined in:* `crates/lunco-sysml-ui/src/requirements.rs`

| Field | Type | Description |
|---|---|---|
| `requirement` | `String` |  Qualified name of the requirement, such as `Rover::powerBudget`. |

#### `StopSysmlTests`

 Stop the SysML tests that run or wait.

- *defined in:* `crates/lunco-sysml-ui/src/requirements.rs`
- *fields:* none — call with `StopSysmlTests` (no params)

### `lunco-telemetry` <a id="lunco-telemetry"></a>

#### `ControlTelemetry`

 Control the telemetry subsystem at runtime.

 **One verb, all-`Option` fields** — the `ControlAnimation`
 idiom. `None` means "leave unchanged". Five separate `StartTelemetry` /
 `SetTelemetryRate` / `SetRetention` / … commands would be five things to discover,
 document, journal, and keep in sync; this is one.

 `channel: None` addresses the **subsystem** (the master switch). `channel: Some(name)`
 addresses every channel with that name — names are not unique across entities, and
 "turn off `motor_current` everywhere" is the useful operation. To address exactly one
 entity's channel, edit its `Parameter` component directly (the Inspector, a script).

- *defined in:* `crates/lunco-telemetry/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `channel` | `Option < String >` |  Channel name, or `None` for the whole subsystem. |
| `entity` | `Option < Entity >` |  **Create** the channel on this entity if it does not exist.   Without this there was NO way to author a telemetry channel through the API at all —  only from rhai or USD. That left an external client (an agent, OpenMCT, a dashboard)  able to *read* channels but never to *ask for* one, so the only way to watch an  arbitrary port was to poll it from the client. `port` (or `reflect`) names what to  sample; both absent ⇒ this is a retune of an existing channel, not a create. |
| `port` | `Option < String >` |  Source for a created channel: a port name on `entity` (the fast path — this is what  makes any Modelica variable, Avian body value, joint, FSW signal, or USD sensor  watchable without authoring anything in the scene). |
| `reflect` | `Option < String >` |  Source for a created channel: a reflection path (`"Port.value"`). The escape  hatch, for a field no port exposes. |
| `unit` | `Option < String >` |  Engineering unit for a created channel. |
| `enabled` | `Option < bool >` |   |
| `rate_hz` | `Option < f64 >` |   |
| `retention` | `Option < usize >` |   |
| `atol` | `Option < f64 >` |  Absolute tolerance for the subsystem default numeric deadband. Applies  only when `channel` is `None`; a named channel uses `deadband` as its  explicit absolute override. |
| `rtol` | `Option < f64 >` |  Relative tolerance for the subsystem default numeric deadband. Applies  only when `channel` is `None`. |
| `deadband` | `Option < f64 >` |   |

### `lunco-usd-bevy-camera` <a id="lunco-usd-bevy-camera"></a>

#### `CameraPathTransport`

 **Transport verb for an authored camera path** — play, pause, seek, speed and
 loop, addressed by the path prim's USD path (full path or its leaf, like
 [`SetActiveCamera`]). An omitted field stays as it is.

 Exists because path release is otherwise owned entirely by the offline recorder
 (`start_camera_paths_when_recording_starts` in `lunco-luncosim`), and in an
 ordinary interactive session no recorder ever runs — so an authored path would
 sit held at its first frame forever. This is the deliberate, *explicit* answer to
 that: one verb the user (or a script, or the HTTP API) invokes. It is NOT a
 second automatic release. Two things racing to start the same shot on their own
 initiative is exactly the non-determinism the recorder-owned release was
 introduced to kill; adding a fallback here would reintroduce it.

 Typed [`Command`], so it is reachable everywhere with no per-language binding:
 rhai `cmd("CameraPathTransport", #{ path: "/World/Shot01", playing: true })`,
 the HTTP API, and MCP.

 # Per-shot camera paths are now viable

 The campaign is authored as ONE continuous 58 s curve spanning six shots. That
 was forced by the *previous* design, where every gate released simultaneously on
 a single global terrain-ready event — several short per-shot paths would all have
 started at once, so only a curve that was already continuous could survive it.

 That constraint is gone. Release is now per-path and demand-driven: the recorder
 releases on its own start edge, and this command addresses ONE path by prim path.
 A scene can therefore author a separate short `BasisCurves` path per shot and
 drive each independently. Nothing in the campaign does that yet — noted so
 whoever authors shots next knows they are no longer stuck with one long curve.

- *defined in:* `crates/lunco-usd-bevy-camera/src/camera_path.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  The path prim's USD path (e.g. `/World/Shots/Shot01`), or just its leaf  (`Shot01`). Empty means the scene's only path. |
| `playing` | `Option < bool >` |  Play or pause. Playing also starts a path the engine still holds. |
| `seek_secs` | `Option < f64 >` |  Go to this time of the path, in seconds. |
| `rate` | `Option < f64 >` |  Speed, where 1 is real time. |
| `looping` | `Option < bool >` |  Start again at the end. |

#### `ObserveAvatar`

 Explicitly show the local avatar camera.

- *defined in:* `crates/lunco-usd-bevy-camera/src/camera_switch.rs`
- *fields:* none — call with `ObserveAvatar` (no params)

#### `PrepareCamera`

 Name the camera that is shown next, or none with an empty name.

 It draws nothing until it is selected, but the terrain of its view is made
 for it. Place it, wait until `TerrainLodStatus` reports nothing pending for
 the standby, and select it: the cut then starts from a complete picture.

- *defined in:* `crates/lunco-usd-bevy-camera/src/camera_switch.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |  Camera name (full USD prim path or its leaf). |

#### `PresentCameraSelection`

 The window's camera selection, for a simulation World that shows no scene
 camera of its own.

 A split window sends it whenever its [`CameraSelectionStatus`] changes.
 The simulation keeps it as its own status (and stops deriving one from
 its cameras), so the `camera-status` exposure its scripts read names the
 camera the window shows.

- *defined in:* `crates/lunco-usd-bevy-camera/src/camera_switch.rs`

| Field | Type | Description |
|---|---|---|
| `cameras` | `Vec < String >` |  Window-targeting USD cameras, sorted by display name. |
| `camera_groups` | `Vec < (String, String) >` |  `(camera, owner path)` for cameras under a vehicle with controls. |
| `active_name` | `Option < String >` |  Exact path of the active camera. |
| `owner` | `String` |  `None`, `Director`, `User`, `Policy` or `Generated`. |
| `avatar_available` | `bool` |   |
| `director_available` | `bool` |   |
| `last_error` | `Option < String >` |   |

#### `ResumeCameraDirector`

 Return presentation ownership to the authored camera director.

- *defined in:* `crates/lunco-usd-bevy-camera/src/camera_switch.rs`
- *fields:* none — call with `ResumeCameraDirector` (no params)

#### `SetActiveCamera`

 Switch the viewport's active camera to the `SceneCamera` whose `Name` matches.

 Works with no avatar present. `name` matches the full USD prim path *or*
 its leaf, so a cutscene can `set_camera("ChaseCam")` to reach
 `/World/Rover/ChaseCam`, or `set_camera("WideShot")` for a scene camera.

- *defined in:* `crates/lunco-usd-bevy-camera/src/camera_switch.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |  Camera name (full USD prim path or its leaf). |

#### `SetUserCamera`

 Explicit operator selection of a named authored camera.

 Unlike [`SetActiveCamera`], this takes ownership from the authored director
 until [`ResumeCameraDirector`] is requested.

- *defined in:* `crates/lunco-usd-bevy-camera/src/camera_switch.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |  Camera name (full USD prim path or its leaf). |

### `lunco-usd-bevy-runtime-core` <a id="lunco-usd-bevy-runtime-core"></a>

#### `ClearScene`

 Clear the active scene — despawn every USD prim entity + cosim wire
 and free the worker-side Modelica steppers / Python script docs they
 referenced, leaving an empty viewport.

 Fired when a Twin / folder opens with nothing to show — no
 `[usd] default_scene`, or a plain folder with no USD content — so the
 viewport reflects the newly opened folder instead of keeping the
 previously loaded scene. (`LoadScene` does this same clear *before*
 loading its new scene.) Also useful standalone over the API / MCP as
 a "clear the world" verb.

- *defined in:* `crates/lunco-usd-bevy-runtime-core/src/scene.rs`
- *fields:* none — call with `ClearScene` (no params)

#### `LoadScene`

 Reload (or load) a USD scene at runtime via the API.

 `curl … {"type":"ExecuteCommand","command":"LoadScene","params":{"path":"lunco://scenes/luncosim/sandbox_scene.usda"}}`

 - `path`: root-qualified USD address (`lunco://…` or `twin://…`).
 - `root_prim`: optional override for the SDF path of the prim to
   spawn. Empty (default) reads the stage's `defaultPrim` metadata;
   if absent, the scene load fails visibly; a whole-stage `/` mount is not a
   valid scene root.

 Despawns every existing entity carrying `UsdPrimPath` plus every
 `SimConnection` (cosim wires are scene-derived in current code), then
 reloads the asset from disk and spawns a fresh root entity. Existing
 pipelines (`sync_usd_visuals`, `process_usd_cosim_prims`, the
 avian/sim translators) take it from there. The canonical `WorldGrid`
 is used as the parent — i.e. the `BigSpace` host stays put across
 reloads. Invalid world-shell topology is reported rather than repaired
 or resolved by entity order.

 Cleans up worker-side state too: sends `ModelicaCommand::Despawn`
 for every entity carrying a `ModelicaModel` (the Modelica worker
 drops its `steppers` / `cached_models` entries). Scene-owned
 Rhai documents are stopped and closed by the shared `SceneTeardown` owner;
 independent API/editor documents remain open until their explicit close.
 Without these ownership boundaries, repeated reloads accumulate stale
 workers or make an unrelated interactive document disappear.

- *defined in:* `crates/lunco-usd-bevy-runtime-core/src/scene.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Root-qualified USD address (`lunco://…` or stable  `twin://<source-identity>/…`). Internal mount authorities are rejected;  filesystem paths are opened through `OpenFile`. |
| `root_prim` | `String` |  Optional override for the prim to spawn. Empty (default) reads  `defaultPrim` from the stage's metadata header. A missing `defaultPrim`  is a visible scene-load error; the runtime never mounts `/`. |

#### `OpenTwinScene`

 Open one Twin-relative scene, from its authored state or from given start
 values.

 Start values replace authored model parameters, body poses, body
 velocities and other authored attributes, by prim path, before the first
 simulation step. The startup scene also takes the values of the launch
 option `--set` at every opening; a value given here for the same attribute
 comes first. They are not
 edits: the document and its files keep the authored state. `RestartScene`
 starts from the same values again; opening the scene without start values
 returns to the authored state. A value that does not fit the scene ends the
 request with a `SCENE_START_VALUES_REFUSED` runtime error that names it, and
 the running scene stays.

- *defined in:* `crates/lunco-usd-bevy-runtime-core/src/scene_runtime.rs`

| Field | Type | Description |
|---|---|---|
| `twin_id` | `u64` |  Workspace identity of the Twin whose source owns the scene. |
| `relative_path` | `String` |  Indexed path relative to the Twin root. |
| `start_bodies` | `Vec < SceneStartBody >` |  Poses and velocities that rigid bodies start with. |
| `start_parameters` | `Vec < SceneStartParameters >` |  Parameter values that Modelica programs start with. |
| `start_attributes` | `Vec < SceneStartAttribute >` |  Values that authored attributes start with, by prim path and USD name. |

#### `ResetSceneRuntime`

 Reset scene-owned runtime state while keeping the mounted source and Twin open.

- *defined in:* `crates/lunco-usd-bevy-runtime-core/src/scene.rs`
- *fields:* none — call with `ResetSceneRuntime` (no params)

#### `RestartScene`

 Reload the active scene from its authoritative source.

 This operation keeps the active Twin and mount authority. A file-backed Twin
 document is read and parsed before teardown; a rejected source refresh leaves
 the current scene mounted. On success, the stage asset is force-reloaded and
 the same root prim is projected again. Use [`ResetSceneRuntime`] to restart
 scene-owned runtime state from the already mounted stage without reading disk.

- *defined in:* `crates/lunco-usd-bevy-runtime-core/src/scene.rs`

| Field | Type | Description |
|---|---|---|
| `reset_document` | `bool` |  Discard the active file document's authored and runtime layers before  remounting. Callers must obtain explicit user consent first. |

#### `SetEmptyViewportReason`

 Set the explanation displayed while the viewport has no scene.

- *defined in:* `crates/lunco-usd-bevy-runtime-core/src/scene_runtime.rs`

| Field | Type | Description |
|---|---|---|
| `reason` | `String` |  Authored reason to show, or an empty string to clear it. |

### `lunco-usd-bevy-skel` <a id="lunco-usd-bevy-skel"></a>

#### `PlaySkelAnimation`

 Choose the animation of a figure and how it plays, without an edit of the
 scene. What is left out stays as it is, so `{target, rate: 0}` holds the pose
 and `{target, rate: 0, at_secs: 1.5}` shows one moment. With `start_secs` the
 pose depends on the simulation time alone and not on when the command arrives,
 so movements that follow one another join, and every computer shows the same.

- *defined in:* `crates/lunco-usd-bevy-skel/src/play.rs`

| Field | Type | Description |
|---|---|---|
| `target` | `Entity` |  The `SkelRoot`. |
| `animation` | `Option < String >` |  Path of a `SkelAnimation` in the same scene. It starts at its first key. |
| `looping` | `Option < bool >` |  Start again after the last key. A new animation does not, unless asked. |
| `rate` | `Option < f64 >` |  Seconds of animation in one second of simulation; 0 holds the pose. |
| `at_secs` | `Option < f64 >` |  Go to this many seconds after the first key. |
| `start_secs` | `Option < f64 >` |  Simulation time, in seconds, at which the change starts. It may be past or  still to come: until then the figure goes on as before. Left out, it is now. |
| `blend_secs` | `Option < f64 >` |  Seconds of the change from the pose before. Without it the change is instant. |

### `lunco-usd-core` <a id="lunco-usd-core"></a>

#### `ApplyUsdOp`

 Apply one [`UsdOp`] to a document through the typed command bus.

 The `lunco-usd-commands` runtime observes this command and routes it through the
 document registry so undo/redo, change notification, and read-only
 enforcement remain centralized there.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Target document. |
| `parent_gen` | `Option < u64 >` |  Generation the caller edited from. When present, the operation is  rejected if the document advanced before it arrived. |
| `op` | `UsdOp` |  Operation to apply. |

#### `ApplyUsdOps`

 Apply one authored intent consisting of several USD operations.

 The `lunco-usd-commands` runtime journals this list as one undo unit and observes it
 only after the document reaches its complete shape.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Target document. |
| `parent_gen` | `Option < u64 >` |  Generation the caller edited from. When present, the complete compound  edit is rejected if the document advanced before it arrived. |
| `label` | `String` |  Human-readable undo/journal label. |
| `ops` | `Vec < UsdOp >` |  Ordered primitive USD operations comprising the one intent. |

#### `ApplyUsdTransientOps`

 Apply a compound USD edit to the disposable view layer rather than to user-
 authored history. The document and typed operation log still advance, so
 the live canonical stage receives the same ordered delta; the view layer is
 excluded from the runtime sidecar, source save, undo/redo, and journal.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Target document. |
| `parent_gen` | `Option < u64 >` |  Generation the view was derived from. |
| `label` | `String` |  Human-readable diagnostic label. |
| `ops` | `Vec < UsdOp >` |  Ordered view operations. |

#### `AttachComponent`

 Attach one component asset to a host body as one journalled USD change set.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Target document. |
| `spec` | `crate :: attach :: AttachSpec` |  The attachment to perform. |

#### `AttachProgram`

 Attach one source-backed simulation program to an existing USD prim.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Target USD document. |
| `spec` | `crate :: program :: ProgramAttachSpec` |  Complete program attachment intent. |

#### `CommitUsdProposal`

 Merge one accepted proposal through the ordinary grouped USD edit path.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `proposal` | `UsdProposalId` |  Proposal to accept and merge into its explicit document target. |

#### `CreateUsdProposal`

 Prepare a typed USD edit plan for review without mutating the document.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Document that owns the authored target. |
| `scope` | `UsdEditScope` |  Explicit source-asset, assembly, or instance-override scope. |
| `label` | `String` |  Human-readable intent and eventual journal change-set label. |
| `parent_gen` | `u64` |  Generation read by the proposal author. |
| `ops` | `Vec < UsdOp >` |  Complete typed plan, kept out of the document until commit. |

#### `DetachComponent`

 Remove one attached component as one atomic authored intent.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc_id` | `DocumentId` |  Target document. |
| `spec` | `crate :: attach :: DetachSpec` |  Exact component attachment to remove. |

#### `ExportScene`

 Pack one scene of the active Twin, with every file it depends on and with
 relative asset paths, into the zip archive `path` for other USD tools.
 Empty `path` asks the windowed workbench where to save it.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `scene` | `String` |  Twin-relative USD layer. Empty means the Twin's default scene. |
| `path` | `String` |  Destination `.zip` file. |
| `replace` | `bool` |  Overwrite an existing file at `path`. |

#### `OpenUsdSourceDocument`

 Open an addressable USD source as an editable document without loading a scene.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `source` | `String` |  Exact registered asset URI or native file path. |

#### `RestoreUsdDocument`

 Bring back a document of an earlier session from its saved buffer under the
 reserved identity `doc`, admitted under `owner`. `dirty` records unsaved
 edits.

 A file or bundled source that is already open keeps its one document, under
 whatever identity it has. That document takes the saved buffer only when
 the buffer holds unsaved edits and the open document has none. A restore
 whose `owner` is no longer current is refused. [`UsdDocumentRestored`]
 answers every restore with the open document or the reason there is none.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `doc` | `DocumentId` |  Identity reserved by the caller. |
| `source` | `String` |  Saved USDA text. |
| `origin` | `RestoredOrigin` |  Where the document came from. |
| `owner` | `RestoredOwner` |  Lifetime the document is admitted under. |
| `dirty` | `bool` |  Whether the saved text holds unsaved edits. |

#### `ReviewUsdProposal`

 Change review state without applying any USD operation.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `proposal` | `UsdProposalId` |  Proposal allocated by [`CreateUsdProposal`]. |
| `action` | `UsdProposalReviewAction` |  Review decision. |

#### `WriteUsdLayer`

 Write a complete USD text layer to a file, in one step.

 The text is checked first: it must parse, and every layer and prim it
 references must exist. A refused layer is not written, the file keeps its
 earlier content, and the answer gives the reason with its line. The file's
 folders are created. An open document of that file takes the new content,
 and one with unsaved edits refuses the write.

 The answer arrives after the file is written: `path`, `created`, `doc_id`
 when a document has the file open, and `warnings` for problems inside the
 layers this one references. Requests are written one after another, so a
 layer may reference the one written just before it.

- *defined in:* `crates/lunco-usd-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Absolute file path, `file://` URI, or registered asset address such as  `twin://…`, ending in `.usda` or `.usd`. A `lunco://` address must name  a file that exists. |
| `text` | `String` |  The whole layer as USDA text. |

### `lunco-usd-viewport-core` <a id="lunco-usd-viewport-core"></a>

#### `ApplyUsdInspectionPreset`

 Applies a persisted presentation preset.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to update. |
| `name` | `String` |  Preset name. |

#### `CloseUsdPreview`

 Closes one preview session and all its views.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `preview` | `UsdPreviewId` |  Preview session to close. |

#### `CloseUsdPreviewView`

 Closes one presentation view.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to close. |

#### `DeleteUsdInspectionPreset`

 Deletes a persisted presentation preset.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |  Preset name. |

#### `ExplodeUsdPreview`

 Applies a transient explode pose to a USD preview.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `preview` | `UsdPreviewId` |  Preview session to affect. |
| `doc_id` | `DocumentId` |  Backing document identity. |
| `assembly` | `String` |  Exact composed assembly path. |
| `parts` | `Vec < String >` |  Exact composed part paths below the assembly. |
| `action` | `UsdPreviewExplodeAction` |  Transient operation. |
| `axis` | `Option < UsdPreviewExplodeAxis >` |  Required for enable/update. |
| `spacing` | `Option < f32 >` |  Required for enable/update. |

#### `FocusUsdPreview`

 Focuses an existing preview session.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `preview` | `UsdPreviewId` |  Preview session to focus. |

#### `FocusUsdPreviewView`

 Focuses one presentation view.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to focus. |

#### `FrameUsdPreviewSelection`

 Frames one view around an exact composed prim path.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `preview` | `UsdPreviewId` |  Parent preview session. |
| `view` | `UsdPreviewViewId` |  View to frame. |
| `path` | `String` |  Absolute composed USD prim path. |

#### `FrameUsdPreviewView`

 Frames one view around its projected stage.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to frame. |

#### `OpenUsdPreview`

 Opens one document-backed USD preview session.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `preview` | `UsdPreviewId` |  Stable preview identity. |
| `doc_id` | `DocumentId` |  USD document to render. |
| `edit_target` | `LayerId` |  Authored layer used for editor mutations. |

#### `OpenUsdPreviewView`

 Opens another presentation view over an existing session.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `preview` | `UsdPreviewId` |  Parent preview session. |
| `view` | `UsdPreviewViewId` |  Explicit view identity. |

#### `PanUsdPreviewView`

 Pans one view in logical screen points.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to pan. |
| `delta` | `[f32 ; 2]` |  Logical screen delta. |

#### `ResetUsdPreviewView`

 Restores a view's default presentation pose and frames it.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to reset. |

#### `SaveUsdInspectionPreset`

 Saves a view's current presentation pose under a settings name.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to snapshot. |
| `name` | `String` |  Preset name. |

#### `SetUsdPreviewProjection`

 Changes a view-only presentation projection.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to update. |
| `projection` | `UsdPreviewProjection` |  New presentation projection. |

#### `SetUsdPreviewTextLayer`

 Changes the text layer displayed by a view.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to update. |
| `layer` | `UsdPreviewTextLayer` |  New text layer. |

#### `SetUsdPreviewViewMode`

 Changes a view's presentation mode.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to update. |
| `mode` | `UsdPreviewViewMode` |  New presentation mode. |

#### `ZoomUsdPreviewView`

 Zooms one view by a positive multiplicative factor.

- *defined in:* `crates/lunco-usd-viewport-core/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `view` | `UsdPreviewViewId` |  View to zoom. |
| `factor` | `f32` |  Multiplicative factor. |

### `lunco-viz` <a id="lunco-viz"></a>

#### `ConfigureLinePlot`

 Configure a line plot's saved appearance. Omitted fields keep their values;
 an empty label restores the automatic one.

- *defined in:* `crates/lunco-viz/src/kinds/line_plot.rs`

| Field | Type | Description |
|---|---|---|
| `plot` | `u64` |   |
| `x_label` | `Option < String >` |   |
| `y_units` | `Option < Vec < PlotUnit > >` |  Units the plot may present its values in, the default first; an empty  list draws stored units. Replacing the list keeps the selected unit when  it is still offered. |
| `y_unit` | `Option < String >` |  Select one offered unit by symbol; empty selects the default. |
| `y_reference_range` | `Option < Vec < f64 > >` |  Empty clears the reference range; otherwise exactly two increasing,  finite values in the plotted signal's units. Autoscaling can expand it. |
| `line_width` | `Option < f32 >` |   |
| `log_y` | `Option < bool >` |  A logarithmic value axis. |
| `series_color` | `Option < Vec < u8 > >` |  Empty restores automatic colours; otherwise exactly three RGB bytes. |
| `text_size` | `Option < f32 >` |  8–64 logical pixels for plot text only; zero restores the theme. |
| `show_controls` | `Option < bool >` |   |
| `show_hover_values` | `Option < bool >` |   |
| `show_legend` | `Option < bool >` |   |
| `show_latest_value` | `Option < bool >` |   |
| `caption` | `Option < String >` |  Empty clears the explanatory caption. |
| `time_window_s` | `Option < f64 >` |  Positive seconds shows that much time up to the newest sample; zero  shows everything recorded. Omission leaves the setting unchanged. |

#### `ConfigurePlotBinding`

 Edit an existing live signal binding's presentation. Source identity and
 samples stay unchanged; the ordinary binding persists the label and colour.

- *defined in:* `crates/lunco-viz/src/kinds/line_plot.rs`

| Field | Type | Description |
|---|---|---|
| `plot` | `u64` |   |
| `signal` | `String` |   |
| `label` | `Option < String >` |  Empty restores the shared telemetry label. |
| `color` | `Option < Vec < u8 > >` |  Empty restores the theme; otherwise exactly three RGB bytes. |

#### `ConfigureSignalGrid`

 Compose 1–64 active scalar channels as independent native line plots.
 An admitted channel with no samples yet renders its native waiting state.
 Prepare first, inspect the returned plot identities with InspectSignalGrid,
 then use ConfigureLinePlot for each plot's existing appearance settings.

- *defined in:* `crates/lunco-viz/src/ui/signal_grid.rs`

| Field | Type | Description |
|---|---|---|
| `grid` | `u64` |   |
| `title` | `String` |   |
| `columns` | `u32` |   |
| `signals` | `Vec < SignalGridEntry >` |   |
| `sync_time_axes` | `Option < bool >` |  Link the time axes and follow one common history interval. Defaults to  true for a new grid; false leaves independently framed plots. |

#### `CreateGraphHud`

 Add an independent, initially empty telemetry HUD. Returns its instance id.

- *defined in:* `crates/lunco-viz/src/ui/graph_hud.rs`

| Field | Type | Description |
|---|---|---|
| `here` | `bool` |  The HUD belongs to the perspective in view instead of the View one. |

#### `RemoveGraphHud`

 Close one HUD and release only its native grid and plots.

- *defined in:* `crates/lunco-viz/src/ui/graph_hud.rs`

| Field | Type | Description |
|---|---|---|
| `hud` | `u64` |   |

#### `SetGraphHud`

 Choose measured parameters and control their native viewport graphs.
 Omitted fields retain state; an empty signal list clears the selection.

- *defined in:* `crates/lunco-viz/src/ui/graph_hud.rs`

| Field | Type | Description |
|---|---|---|
| `hud` | `Option < u64 >` |  Omission selects the primary HUD, creating it on first use. |
| `visible` | `Option < bool >` |   |
| `signals` | `Option < Vec < SignalGridEntry > >` |   |
| `choices` | `Option < Vec < SignalGridEntry > >` |  Limit the Parameters picker to these channels, such as one selected  object's. An empty list restores the full catalog. |
| `perspective` | `Option < String >` |  The one perspective that shows this HUD's window. A HUD with no choice  belongs to the View perspective. |
| `columns` | `Option < u32 >` |  One or two columns, at most the selected parameter count. |
| `width` | `Option < f32 >` |  Card dimensions in logical pixels, including its frame. |
| `height` | `Option < f32 >` |   |
| `x` | `Option < f32 >` |  Optional paired logical-pixel position inside the application window. |
| `y` | `Option < f32 >` |   |

#### `SetTelemetryBrowserView`

 Select the telemetry browser's signal filter and focused signal.

- *defined in:* `crates/lunco-viz/src/telemetry_browser.rs`

| Field | Type | Description |
|---|---|---|
| `filter` | `String` |   |
| `signal` | `String` |   |
| `target_gid` | `Option < lunco_core :: GlobalEntityId >` |  Pin this view to one live owner independently of editor selection. |
| `show_internal` | `Option < bool >` |  Omission preserves the operator's internal-variable checkbox. |
| `show_preview` | `Option < bool >` |  Omission preserves the operator's inline preview preference. |

#### `SetTelemetryDisplay`

 Change how the Signals panel shows values and how signals are named.
 Omitted fields keep their value. Nothing here changes the samples or units.

- *defined in:* `crates/lunco-viz/src/telemetry_browser.rs`

| Field | Type | Description |
|---|---|---|
| `significant_digits` | `Option < u8 >` |  Significant digits of a value, 1 to 8. |
| `zero_threshold` | `Option < f64 >` |  A value of a smaller magnitude is shown as 0; zero shows every value. |
| `show_generated_names` | `Option < bool >` |  Name channels by the exact paths of their producers, in plots too. |
| `show_archived` | `Option < bool >` |  List channels whose publisher is gone. |
| `show_preview` | `Option < bool >` |  Draw the chosen signal under the list. |

#### `ShowPlotOptions`

 Show the options of one plot or of one graph HUD in their window. With
 neither, the window closes.

- *defined in:* `crates/lunco-viz/src/plot_options.rs`

| Field | Type | Description |
|---|---|---|
| `plot` | `Option < u64 >` |   |
| `hud` | `Option < u64 >` |   |

### `lunco-workbench-browser` <a id="lunco-workbench-browser"></a>

#### `OpenBrowserFile`

 Open a file from the active Twin through the same route as its browser row.

- *defined in:* `crates/lunco-workbench-browser/src/navigation.rs`

| Field | Type | Description |
|---|---|---|
| `relative_path` | `String` |   |

#### `SetBrowserSection`

 Show another view in the Twin panel, without a search. An unknown one is refused.

- *defined in:* `crates/lunco-workbench-browser/src/navigation.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |   |

### `lunco-workbench-core` <a id="lunco-workbench-core"></a>

#### `ActivateNavigationEntry`

 Activate a current navigation entry after resolving its exact identity again.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |   |

#### `ActivatePerspective`

 Activate a registered perspective by its stable identifier.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |  The identifier of the perspective to activate. |

#### `CloseAssetResource`

 Close the resource window.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`
- *fields:* none — call with `CloseAssetResource` (no params)

#### `CloseNavigation`

 Close quick navigation without going anywhere.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`
- *fields:* none — call with `CloseNavigation` (no params)

#### `CloseTab`

 Request the workbench close a multi-instance tab, if open.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `kind` | `String` |  The [`crate::InstancePanel::kind`] to close. |
| `instance` | `u64` |  The tab's instance discriminant, typically a document id. |

#### `CopyAssetAddress`

 Copy the address of the asset that the resource window shows.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`
- *fields:* none — call with `CopyAssetAddress` (no params)

#### `FocusPanel`

 Open and focus a registered singleton panel, activating its preferred perspective when set.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `String` |  The singleton panel's stable id. |

#### `NavigateHistory`

 Move through visited document/perspective locations; never reload a scene.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `forward` | `bool` |   |

#### `OpenAssetResource`

 Show an asset in the resource window, or read it again. The window says why it
 cannot show a missing, invalid or unsupported one.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `uri` | `String` |  Standard resource URI or a registered logical asset address. |

#### `OpenEphemeralSource`

 Open an ephemeral generated document in the read-only source viewer.

- *defined in:* `crates/lunco-workbench-core/src/source.rs`

| Field | Type | Description |
|---|---|---|
| `uri` | `String` |  URI shown as the document identity. |
| `text` | `String` |  Complete generated source text. |

#### `OpenSourceView`

 Open a registered asset as read-only text in the source viewer.

- *defined in:* `crates/lunco-workbench-core/src/source.rs`

| Field | Type | Description |
|---|---|---|
| `asset_path` | `String` |  Stable Twin source URI or engine-library path. |

#### `OpenTab`

 Request the workbench open (or focus) a multi-instance tab.

 The concrete shell validates the registered kind and applies this command to its dock.
 Domain UI crates can therefore open a tab without depending on egui-dock.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `kind` | `String` |  The [`crate::InstancePanel::kind`] to open. |
| `instance` | `u64` |  The tab's instance discriminant, typically a document id. |

#### `OpenTwinSource`

 Open one file belonging to an open Twin in the editable source panel.

- *defined in:* `crates/lunco-workbench-core/src/source.rs`

| Field | Type | Description |
|---|---|---|
| `twin_root` | `String` |  Absolute root of the already-open Twin. |
| `relative_path` | `String` |  File path relative to that root. |
| `pinned` | `bool` |  Keep the file open when another preview is selected. |
| `focus` | `Option < bool >` |  Whether opening the source should focus its tab. |
| `line` | `Option < u32 >` |  The line to go to, counted from 1; none leaves the caret where it is. |

#### `OpenWebUrl`

 Open an absolute HTTP(S) link through the shell's existing browser adapter.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `url` | `String` |  Absolute web address. Other URI schemes are rejected. |

#### `ResetToDefaultPerspective`

 Reset the shell to its required or first registered perspective.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`
- *fields:* none — call with `ResetToDefaultPerspective` (no params)

#### `ResetTwinViewLayout`

 Reset the active Twin's View dock, camera/graph windows, and surface positions.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `twin` | `u64` |  Exact active Twin whose saved View layout is being cleared. |

#### `ResetWorkspaceLayout`

 Reset the concrete workbench layout to the active perspective preset.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`
- *fields:* none — call with `ResetWorkspaceLayout` (no params)

#### `RevealNavigationSource`

 Reveal an exact source in a host's browser without opening or loading it.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `uri` | `String` |   |

#### `SaveSourceText`

 Persist an editable source buffer, optionally refreshing its owning domain.

 The file must be a safe relative path inside an open Twin; otherwise the
 command is rejected. The file is written whether or not a source tab shows
 it; a failed write with no tab is reported in Recent Events.

- *defined in:* `crates/lunco-workbench-core/src/source.rs`

| Field | Type | Description |
|---|---|---|
| `twin_root` | `String` |  Absolute root of the already-open Twin. |
| `relative_path` | `String` |  File path relative to that root. |
| `text` | `String` |  Complete UTF-8 source text. |
| `update` | `bool` |  Re-dispatch the owning document open operation after writing. |

#### `SearchNavigation`

 Open quick navigation. An empty category searches every contributed destination.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `query` | `String` |   |
| `category` | `String` |   |

#### `SetRequiredPerspective`

 Constrain the shell to an authored perspective, or release the constraint.

- *defined in:* `crates/lunco-workbench-core/src/commands.rs`

| Field | Type | Description |
|---|---|---|
| `id` | `Option < String >` |  Raw perspective identifier, or `None` to release the constraint. |

### `lunco-workbench-file-ops` <a id="lunco-workbench-file-ops"></a>

#### `CopyShareLink`

 Produce a shareable link for the active document and copy it to the
 clipboard.

 Like [`OpenFile`], this is a typed shell command whose behaviour is
 domain-specific and lives in the domain crate
 (`lunco-modelica-core` encodes the active model's source into a URL
 fragment). The headless HTTP API exposes the read-only `GetShareLink`
 query separately; it returns the URL in its `data` payload instead of
 touching a clipboard.

- *defined in:* `crates/lunco-workbench-file-ops/src/lib.rs`
- *fields:* none — call with `CopyShareLink` (no params)

#### `ExportText`

 Export an immutable UTF-8 snapshot. An empty path opens a save dialog.

- *defined in:* `crates/lunco-workbench-file-ops/src/export.rs`

| Field | Type | Description |
|---|---|---|
| `suggested_name` | `String` |   |
| `content` | `String` |   |
| `path` | `String` |   |

#### `SaveAll`

 Save documents in the exact admitted active source scope.

 Documents with a writable canonical path are written via their
 owning domain's `SaveDocument`
 observer. Untitled documents in a local active Twin are written under that
 root using their workspace title. Other admitted drafts use their domain's
 Save-As action. Retired and different-scope documents are excluded.

- *defined in:* `crates/lunco-workbench-file-ops/src/lib.rs`
- *fields:* none — call with `SaveAll` (no params)

#### `SaveAsTwin`

 Promote the current session into a Twin at `folder`.

 Writes `twin.toml`, saves documents in the admitted active source scope, and
 declares the first open USD document as the default scene. A window asks
 the user for the folder with [`ShowSaveAsTwinPicker`].

- *defined in:* `crates/lunco-workbench-file-ops/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `folder` | `String` |  Target folder for the new Twin's `twin.toml`. |

#### `ShowOpenFilePicker`

 Request a system "Open File" dialog.

 Dispatches [`ShowOpenFilePicker`] which triggers the picker via
 [`lunco_workbench_file_dialog::request_pick`]. On success, the file dialog resolves to
 [`OpenFile`] with the chosen path.

- *defined in:* `crates/lunco-workbench-file-ops/src/lib.rs`
- *fields:* none — call with `ShowOpenFilePicker` (no params)

#### `ShowOpenFolderPicker`

 Request a system "Open Folder" dialog.

 Dispatches [`ShowOpenFolderPicker`] which triggers the picker via
 [`lunco_workbench_file_dialog::request_pick`]. On success, the file dialog resolves to
 [`OpenFolder`] with the chosen path.

- *defined in:* `crates/lunco-workbench-file-ops/src/lib.rs`
- *fields:* none — call with `ShowOpenFolderPicker` (no params)

#### `ShowSaveAsTwinPicker`

 Ask the user for a folder and promote the current session into a Twin
 there: the chosen folder returns as [`SaveAsTwin`].

- *defined in:* `crates/lunco-workbench-file-ops/src/lib.rs`
- *fields:* none — call with `ShowSaveAsTwinPicker` (no params)

### `lunco-workbench-guided-ui` <a id="lunco-workbench-guided-ui"></a>

#### `ActOnGuidedHudCard`

 Do what a button of a guidance card does.

- *defined in:* `crates/lunco-workbench-guided-ui/src/hud/cards.rs`

| Field | Type | Description |
|---|---|---|
| `card` | `String` |  The card, as `InspectGuidedHud` names it in `key`. |
| `act` | `String` |  `collapse` (or expand again), `dock`, `float`, `hide` or `press`. |
| `action` | `String` |  The id of the authored action button that `press` presses. |

#### `ClearGuidedOverlay`

 Clear the calling script card and active coach presentation. Other HUD
 cards retain their own content, callback bindings, and perspective scope.

- *defined in:* `crates/lunco-workbench-guided-ui/src/lib.rs`
- *fields:* none — call with `ClearGuidedOverlay` (no params)

#### `ClearSpotlight`

 Clear any active spotlight. Rhai: `clear_spotlight()`.

- *defined in:* `crates/lunco-workbench-guided-ui/src/lib.rs`
- *fields:* none — call with `ClearSpotlight` (no params)

#### `ClearTour`

 End the guided tour (hide the coach card + scrim). Rhai: `end_tour()`.

- *defined in:* `crates/lunco-workbench-guided-ui/src/lib.rs`
- *fields:* none — call with `ClearTour` (no params)

#### `GuidedBack`

 Return to the previous guided guided step.

- *defined in:* `crates/lunco-workbench-guided-ui/src/lib.rs`
- *fields:* none — call with `GuidedBack` (no params)

#### `GuidedNext`

 Advance a guided guided step through the shared typed-command bus.
 The command projector supplies the established `cmd:GuidedNext` event
 consumed by authored Rhai tours.

- *defined in:* `crates/lunco-workbench-guided-ui/src/lib.rs`
- *fields:* none — call with `GuidedNext` (no params)

#### `GuidedSkip`

 Stop the current guided guided tour.

- *defined in:* `crates/lunco-workbench-guided-ui/src/lib.rs`
- *fields:* none — call with `GuidedSkip` (no params)

#### `InspectGuidedHud`

 Inspect authored cards and the same visibility/input decision used by rendering.
 Includes the active anchored tour's Twin owner, step and target.

- *defined in:* `crates/lunco-workbench-guided-ui/src/hud.rs`
- *fields:* none — call with `InspectGuidedHud` (no params)

#### `SetGuidedHudActions`

 Replace the HUD's authored action buttons. All buttons dispatch their id to
 one registered one-argument Rhai tool hook; an empty `actions` list clears
 the buttons.

- *defined in:* `crates/lunco-workbench-guided-ui/src/hud.rs`

| Field | Type | Description |
|---|---|---|
| `hud` | `String` |  Scene card id. Omitted/empty uses the calling script's own card. |
| `tool` | `String` |  Registered Rhai tool namespace, e.g. `mission_controls`. |
| `hook` | `String` |  One-argument function in that namespace, without `/1`. |
| `actions` | `Vec < GuidedHudAction >` |  Current button set in display order. |

#### `SetGuidedHudLayout`

 Configure one named scene-owned card. Omitted fields retain their values.

- *defined in:* `crates/lunco-workbench-guided-ui/src/hud.rs`

| Field | Type | Description |
|---|---|---|
| `hud` | `String` |   |
| `title` | `Option < String >` |  Human-readable title shown in the card and HUD menu. |
| `width` | `Option < f32 >` |   |
| `text_scale` | `Option < f32 >` |   |

#### `SetGuidedHudPerspectives`

 Set the whole card's perspective scope. Empty `perspectives` allows all.
 Unknown perspective ids reject without changing the card.

- *defined in:* `crates/lunco-workbench-guided-ui/src/hud.rs`

| Field | Type | Description |
|---|---|---|
| `hud` | `String` |  Scene card id. Omitted/empty uses the calling script's own card. |
| `perspectives` | `Vec < String >` |  Registered workbench perspective ids allowed to display this card. |

#### `SetGuidedHudSignals`

 Show recorded signals on the HUD card as small time charts or gauges, up to
 six. The set replaces the previous one; an empty `signals` list clears it.
 An invalid entry rejects the whole set. A signal that nothing records shows
 the reason on the card and raises a `guided-hud` diagnostic. Rhai:
 `guided_hud_signals(list)`.

- *defined in:* `crates/lunco-workbench-guided-ui/src/hud.rs`

| Field | Type | Description |
|---|---|---|
| `hud` | `String` |  Scene card id. Omitted/empty uses the calling script's own card. |
| `signals` | `Vec < GuidedHudSignal >` |  Signals in display order. |

#### `SetHint`

 Set the persistent one-line hint. Empty `text` clears it. Rhai: `hint(msg)`
 / `clear_hint()`.

- *defined in:* `crates/lunco-workbench-guided-ui/src/hud.rs`

| Field | Type | Description |
|---|---|---|
| `hud` | `String` |  Scene card id. Omitted/empty uses the calling script's own card. |
| `text` | `String` |  Instruction text; empty hides the hint line. |

#### `SetObjectives`

 Set the persistent objectives checklist. `text` is a pre-formatted block
 (one objective per line). Empty clears it. Rhai: `objectives_hud(list)` —
 the prelude formats the list into this block and also auto-publishes it from
 declarative `mission(me, ctx)` state.

- *defined in:* `crates/lunco-workbench-guided-ui/src/hud.rs`

| Field | Type | Description |
|---|---|---|
| `hud` | `String` |  Scene card id. Omitted/empty uses the calling script's own card. |
| `text` | `String` |  Pre-formatted checklist block; empty hides the objectives card. |

#### `SetTourStep`

 Show a guided-tour coach step: spotlight `anchor`, and draw a coach card with
 `title`/`body`, progress dots (`index`/`total`), and Back/Next/Skip controls.
 Rhai: `coach(index, total, anchor, title, body)`. The controls emit
 `cmd:GuidedNext` / `cmd:GuidedBack` / `cmd:GuidedSkip` on the event bus,
 which the tour script advances on (a script can simulate a click with
 `emit("cmd:GuidedNext", 0)`).

- *defined in:* `crates/lunco-workbench-guided-ui/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `index` | `i64` |  0-based step index (progress dots). |
| `total` | `i64` |  Total step count. |
| `anchor` | `String` |  `HelpAnchors` key to spotlight; empty = centred card. |
| `title` | `String` |  Coach-card banner title. |
| `body` | `String` |  Coach-card body text. |

#### `Spotlight`

 Spotlight a workbench widget by its `HelpAnchors` key,
 dimming everything else. Rhai: `spotlight(anchor, caption)`.

- *defined in:* `crates/lunco-workbench-guided-ui/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `anchor` | `String` |  The `HelpAnchors` key of the widget to highlight (e.g. `"twin_browser"`). |
| `text` | `String` |  Optional caption shown in the callout. Empty = no caption text. |

### `lunco-workbench-help-ui` <a id="lunco-workbench-help-ui"></a>

#### `OpenPerspectiveHelp`

 Explain a perspective. Bound to the `workbench.help` shortcut and sent by the
 Help and View menus.

- *defined in:* `crates/lunco-workbench-help-ui/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `perspective` | `String` |  Id of the perspective; empty for the active one. |

### `lunco-workbench-perf-ui` <a id="lunco-workbench-perf-ui"></a>

#### `TogglePerfHud`

 Flip the perf HUD on/off. Persisted via `lunco-settings`.

- *defined in:* `crates/lunco-workbench-perf-ui/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `enabled` | `bool` |  `true` enables the HUD; `false` hides it. |

### `lunco-workbench-text-editor` <a id="lunco-workbench-text-editor"></a>

#### `SaveSourceTab`

 Write the text of a source tab to its file inside the Twin.

- *defined in:* `crates/lunco-workbench-text-editor/src/lib.rs`

| Field | Type | Description |
|---|---|---|
| `tab` | `u64` |  The tab; 0 for the one that is shown. |
| `update` | `bool` |  Load the file again after it is written. |

### `lunco-workbench-window` <a id="lunco-workbench-window"></a>

#### `CloseWindow`

 Close the primary window (sends `AppExit::Success`).

- *defined in:* `crates/lunco-workbench-window/src/window_command.rs`
- *fields:* none — call with `CloseWindow` (no params)

#### `MaximizeWindow`

 Maximize / restore the primary OS window. `maximized = None`
 toggles based on [`WindowMaximized`].

- *defined in:* `crates/lunco-workbench-window/src/window_command.rs`

| Field | Type | Description |
|---|---|---|
| `maximized` | `Option < bool >` |   |

#### `MinimizeWindow`

 Minimize the primary OS window.

- *defined in:* `crates/lunco-workbench-window/src/window_command.rs`
- *fields:* none — call with `MinimizeWindow` (no params)

#### `SetWindowSize`

 Set the primary window's logical size, so a UI test can check a layout at
 several screen sizes. The window manager may still refuse a size that does
 not fit the screen; read the result back with `InspectRuntimeUiNodes`.

- *defined in:* `crates/lunco-workbench-window/src/window_command.rs`

| Field | Type | Description |
|---|---|---|
| `width` | `f32` |  Logical width in points, 320..=7680. |
| `height` | `f32` |  Logical height in points, 240..=4320. |

### `lunco-workspace` <a id="lunco-workspace"></a>

#### `AddFolderToWorkspace`

 Add a folder to the workspace **without** closing the open ones —
 VS Code's "Add Folder to Workspace…". A folder with a `twin.toml` routes to
 [`AddTwin`].

 Empty `path` asks a windowed host for a picker (see the module docs).

- *defined in:* `crates/lunco-workspace/src/open.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Filesystem path of the folder to add. Empty asks for a picker. |

#### `AddTwin`

 Strict variant of [`AddFolderToWorkspace`] — requires a `twin.toml`.

 Empty `path` asks a windowed host for a picker (see the module docs).

- *defined in:* `crates/lunco-workspace/src/open.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Filesystem path of the Twin root (must contain `twin.toml`).  Empty asks for a picker. |

#### `AddTwinUuid`

 Add a UUID to the active Twin's `twin.toml` and open the Twin again, which
 closes every other open folder like [`OpenTwin`].

 The UUID is the Twin's identity for network clients, so a host needs one.
 The Twin is opened again because a mounted source keeps the identity it was
 opened with. Refused when the Twin has a UUID or a document has unsaved
 changes.

- *defined in:* `crates/lunco-workspace/src/open.rs`
- *fields:* none — call with `AddTwinUuid` (no params)

#### `CloseTwin`

 Close the active Twin or folder with its documents and scene. Unsaved changes
 are discarded: the caller asks first.

- *defined in:* `crates/lunco-workspace/src/open.rs`
- *fields:* none — call with `CloseTwin` (no params)

#### `CreateTwin`

 Create a new Twin folder and asynchronously add it to the workspace.
 Empty `path` means "ask the windowed workbench for a folder".
 Manifest creation failures return terminal errors and preserve the active
 Twin. Success admits the new folder to the asynchronous workspace scan.

- *defined in:* `crates/lunco-workspace/src/open.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Target Twin folder. The manifest is created here; missing ancestors are  created by the storage-backed manifest writer. |
| `name` | `String` |  Human-readable name. Empty uses the target folder name. |
| `default_scene` | `String` |  Optional Twin-relative USD stage opened when the Twin is admitted. |
| `starter` | `String` |  Optional starter to copy into the new folder: the name of a folder  under the engine's `assets/starters/`. Its `twin.toml` is kept, with  this Twin's name, a new uuid and the current `[requires]` versions.  Empty writes only a minimal `twin.toml`. |

#### `ExportTwin`

 Pack the active Twin into the zip archive `path`.
 Empty `path` asks the windowed workbench where to save it.

- *defined in:* `crates/lunco-workspace/src/export.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Destination `.zip` file. |
| `replace` | `bool` |  Overwrite an existing file at `path`. |

#### `LoadTwinData`

 Ask for the data document `name`; the answer is a `twin.data` event.

- *defined in:* `crates/lunco-workspace/src/twin_data.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |   |

#### `OpenFolder`

 Open a folder as the workspace root — a Twin if it has a `twin.toml`,
 otherwise a plain folder Twin (a first-class mode, no manifest required).

 VS Code semantics: this **replaces** the current workspace folders. Use
 [`AddFolderToWorkspace`] to keep them.

 Unlike [`OpenTwin`], an empty `path` is an ERROR rather than a picker
 request — a windowed host dispatches `ShowOpenFolderPicker` for that.

- *defined in:* `crates/lunco-workspace/src/open.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Filesystem path of the folder to open. |

#### `OpenTwin`

 Open a Twin folder — strict: the folder must contain a `twin.toml`.

 VS Code semantics: this **replaces** the currently open folders. Use
 [`AddTwin`] to keep them.

 Empty `path` means "ask the user", which only a windowed host can honour —
 see the module docs.

- *defined in:* `crates/lunco-workspace/src/open.rs`

| Field | Type | Description |
|---|---|---|
| `path` | `String` |  Filesystem path of the Twin root (must contain `twin.toml`).  Empty asks a windowed host to show a folder picker. |

#### `RenameTwinEntry`

 Rename a file or folder inside an open Twin.

 The workspace owns this payload because it identifies an entry by its Twin
 root and relative path, independently of any window, dock, or renderer.

- *defined in:* `crates/lunco-workspace/src/rename.rs`

| Field | Type | Description |
|---|---|---|
| `twin_root` | `String` |  Absolute path of the Twin root containing the entry. |
| `relative_path` | `String` |  Path of the entry relative to the Twin root. |
| `new_name` | `String` |  New filename; path separators are not accepted. |

#### `ResetTwinSetting`

 Remove one generic project-owned setting from the active Twin.

- *defined in:* `crates/lunco-workspace/src/open.rs`

| Field | Type | Description |
|---|---|---|
| `key` | `String` |  Namespaced setting key to remove. |

#### `SaveTwinData`

 Replace the Twin's local data document `name` with `json`. Refused when a
 list in it holds `null`, which a script writes for `()`.

- *defined in:* `crates/lunco-workspace/src/twin_data.rs`

| Field | Type | Description |
|---|---|---|
| `name` | `String` |  Letters, digits, `-` and `_`. |
| `json` | `String` |   |

#### `SetProjectPhysicsEscapeGuard`

 Request a local finite-world escape override; `None` restores inheritance.

- *defined in:* `crates/lunco-workspace/src/scene_settings.rs`

| Field | Type | Description |
|---|---|---|
| `twin` | `u64` |  Twin whose project settings are being edited. |
| `value` | `Option < bool >` |  Explicit override or inheritance. |

#### `SetProjectSceneLoading`

 Request a local project override; `None` restores inheritance.

- *defined in:* `crates/lunco-workspace/src/scene_settings.rs`

| Field | Type | Description |
|---|---|---|
| `twin` | `u64` |  Twin whose project settings are being edited. |
| `value` | `Option < bool >` |  Explicit override or inheritance. |

#### `SetProjectTelemetryChannelLimit`

 Request a local project telemetry channel limit; `None` restores inheritance.

- *defined in:* `crates/lunco-workspace/src/scene_settings.rs`

| Field | Type | Description |
|---|---|---|
| `twin` | `u64` |  Twin whose project settings are being edited. |
| `value` | `Option < u64 >` |  Positive channel limit, or inheritance from the system setting. |

#### `SetProjectViewStateRestoration`

 Request a local project override for saving and restoring the View layout.

- *defined in:* `crates/lunco-workspace/src/scene_settings.rs`

| Field | Type | Description |
|---|---|---|
| `twin` | `u64` |  Twin whose project settings are being edited. |
| `value` | `Option < bool >` |  Explicit override or the default-enabled behavior. |

#### `SetTwinSetting`

 Persist one generic project-owned setting on the active Twin.

- *defined in:* `crates/lunco-workspace/src/open.rs`

| Field | Type | Description |
|---|---|---|
| `key` | `String` |  Namespaced setting key, for example `ui.camera_status`. |
| `value` | `TwinSettingInput` |  Scalar value to persist in the Twin manifest. |

---

<!-- 476 commands from the runtime schema; scanned 1375 .rs files for docs (0 parse failure(s) skipped).
     `#[Command]` in source but NOT in the runtime schema — test fixtures, hidden
     (`ApiVisibility::hide`), or never registered; deliberately not documented: Collision, DeferredProbe, HiddenCommand, InternalEvent, LocalProbe, PluginCommand, ReflectedEvent, RoutedProbe, RunPython, ScriptOpenCommand, ScriptOwnedCommand, SettlingProbe, SharedStateCommand, TestDeferred, TestEcho, TestImmediateDeferred, TestLater, TestNestedCommand, TestNumericCommand, TickProbe, ViewCommand, WindowOnlyProbe
-->
