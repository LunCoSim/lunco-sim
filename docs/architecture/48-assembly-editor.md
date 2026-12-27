# 48 — Assembly editor

> Status: Implemented substrate; production program-attachment gate included · Audience:
> contributors on the Assembly editor and reusable components

The Assembly editor is the authoring surface for assembling and editing a
separate USD document. It projects that document's prims and connections into
the existing canvas, prim-tree, inspector, and isolated USD viewport surfaces.
It does not create a second scene model or a vehicle-specific assembly API.

The repository's normal editing unit is one component, not a whole vehicle
batch. The canonical runbook is
[`interactive-component-authoring`](../../skills/interactive-component-authoring/SKILL.md):
discover the exact document/preview/generation, apply one typed Rhai plan,
wait for projection, query the composed paths and dimensions, inspect the
focused Editor view, run the component's Rhai requirement gate, and only then
continue to the next component. The assembly receives a separate integration
checkpoint. This preserves the short human feedback loop used by established
CAD/CAE workflows while retaining USD's reference and transform semantics.

The workbench exposes this surface through the registered `editor`
perspective. The registered `terrain_sculpt` perspective exposes the existing
terrain tools and keeps sculpting separate from object assembly. Editor is
available in the default title-bar switcher; terrain sculpting remains an
explicit authored mode available through the typed `ActivatePerspective`
command. They are composed from the panels listed below; they do not
introduce a second authoring model.

## Assembly Editor and Builder boundaries

Editor is the focused authoring workspace for one explicit USD document at a
time. Open a rover, lander, or other assembly from the Twin browser, then use
its isolated `UsdPreviewId` and USD prim tree to inspect and edit the authored
parts. The Editor layout does not expose the live Entity list or spawn palette,
so a mounted scene entity cannot be mistaken for the document being authored.

The default left column has full-height Prims and Twin tabs. Inspector and
Requirement Details share the upper-right tab group; Change history occupies
the lower-right group and reads the active document's existing shared journal.
The preview toolbar wraps to the available pane width.

Build is the general live-Twin composition workspace. It owns the scene entity
tree, catalog, placement, and base-level composition of multiple assets. A
compound assembly is one selectable element there because the existing USD
`PhysicsRigidBodyAPI`/`SelectableRoot` projection gives the authored assembly
root ownership of its descendant colliders and selection. The existing
`MobilityRoot` takes precedence for a vehicle. Nested parts remain available by
drilling into the assembly's USD document in Editor; no second group registry,
name convention, or ECS-only grouping state is introduced.

## Ownership and persistence

Editor previews use neutral studio lighting: a key light, opposite fill and
camera-local ambient illumination keep every side readable. The key uses one
shadow cascade fitted to the inspection distance, with detail-scale bias.
Hidden preview tabs stop casting shadows. Graphics preview illuminance scales
the rig; its ambient fill and shadows are presentation state and do not author
USD lights or change the running mission's physical sunlight.
The mission sky is excluded from these inspection cameras, which retain their
neutral clear-color background.

- USD owns prim identity, hierarchy, references, variants, transforms, ports,
  connections, mount frames, and authored parameters.
- `lunco-canvas` is the reusable model of a diagram. Modelica and USD connections
  use different projectors over it.
- `DocumentId` is the identity of an open assembly/USD file. The existing
  `DocumentRegistry<UsdDocument>` owns its source, generation, origin, undo
  stack, and lifecycle; the Assembly editor never creates a parallel registry.
- `DocumentRegistry::fork` creates a new untitled assembly snapshot with a
  fresh `DocumentId`. `UsdDocument::fork` copies the base/runtime authored
  layers and edit history while creating a document-owned composition cache;
  the host copies undo/redo state by value and the registry attaches a new
  recorder to the same Twin journal. Save-As is the first operation that can
  bind the snapshot to a filesystem path.
- `UsdOp` plus `ApplyUsdOp`/`ApplyUsdOps` is the only **authored** write path. It
  supplies journaling, inverse operations, save, undo, and live projection.
  Derived presentation uses owner-managed runtime commands. An explicitly
  composed view-layer opinion uses `ApplyUsdTransientOps`, which projects
  the affected namespace and never creates authored history.
- Reusable editor policy is authored as Rhai tool libraries. Direct
  `name::function(...)` calls remain available to hooks, while dependencies use
  Rhai's normal `import "name" as name` resolver and load from the registered
  tool source on demand. Registration validates the source against the
  production Rhai engine before Twin persistence, so missing dependencies and
  cycles fail visibly without a second dependency graph. Tool inspection and
  registration acknowledgements expose callable status rather than treating a
  function list as proof of readiness.
- The editor operates on an explicitly opened USD document. The existing
  `OpenFile`/`NewDocument`/`SaveAsDocument` commands provide the file lifecycle;
  the Editor preview is opened with `OpenUsdPreview`, which carries an
  explicit `UsdPreviewId`, `DocumentId`, and `LayerId`. `FocusUsdPreview` selects
  the session shown by the dock and `CloseUsdPreview` releases only that session.
  All preview sessions are isolated from the simulation scene.
  The projected preview root carries `UsdPreviewOnly`; possession, physics, and
  operator-exposure systems use that USD-owned marker to keep preview descendants
  render-only, while live entities require `UsdSceneRoot` ownership.
  `NewDocument` starts every USD stage with explicit `upAxis = "Y"` and
  `metersPerUnit = 1.0`; component authors therefore begin in the same
  canonical metre frame used by typed transform operations. Imported
  non-canonical stages remain supported, but their metrics must be visible and
  verified before authoring.
- `lunco-usd-viewport-core` owns the render-independent `UsdPreviewSession` and
  `UsdPreviewView` contracts: document/stage identity, projection readiness,
  presentation mode, orbit pose, navigation scale, and typed commands.
  `lunco-usd-viewport-runtime` owns the render adapter around those contracts,
  including camera/light entities, offscreen images, egui texture registration,
  measurements, pointer-event handling, and projection readiness.
  `lunco-usd-viewport-ui` owns only the workbench panels, translates egui
  gestures into the core typed events, and installs the presentation query
  providers. The runtime does not own API-query registration. A
  `UsdPreviewSession` still owns one
  projected composed stage, scene root, and render layer; a view is only a
  presentation state over that shared session.
  `OpenUsdPreviewView` therefore provides
  split or tabbed 3D inspection without duplicate USD projection work.
  Workspace restore follows the same identity boundary: one snapshot per
  `UsdDocument`/file origin, with each saved view restored as another tab over
  the same preview session. Opening the same file reuses the registered
  document; an additional perspective is created explicitly through **Open
  view**, and all perspectives observe the same live edits. Camera and
  presentation settings are user workspace state, not journaled USD edits.
  Clean file-backed buffers refresh asynchronously from the file; dirty
  buffers restore from their saved source snapshot. A stale view tab whose
  document or view cannot be reopened is dropped when the dock tree is
  reconciled.
  Hidden view tabs have inactive cameras; visible tabs publish their own dock
  geometry and are resized independently. `UsdPreviewRenderBudget` bounds each
  target to 2048 px per axis and 4,194,304 pixels, with an 8,388,608-pixel
  frame-wide cap by default. A view is activated only after its panel publishes
  geometry inside that budget; zero-valued limits are invalid and produce no
  render target rather than an unbounded allocation.
  Preview projection has an explicit readiness boundary. A new or changed
  session remains pending until its preview root and all of its projected USD
  descendants are structurally synced and that subtree's USD projection queue
  and asynchronous mesh phase are empty. `InspectUsdViewport` reports
  `projection_ready`; editor selection, view models, gizmos, and authoring
  commands do not consume a pending projection. Preview presentation owns one
  session-local light: authored scene-wide `DistantLight` and `DomeLight`
  prims stay out of an isolated preview, while local `SphereLight` and
  `RectLight` prims remain assembly content.
  A click on a `.usda`, `.usd`, or `.usdc` file in any open Twin resolves that file at the emitting
  Twin's path, admits it through the existing async `OpenFile` pipeline, then
  opens/focuses the document-scoped preview session and its primary view tab;
  it never becomes `LoadScene`. The browser derives the session identity from
  `DocumentId`, so opening another document cannot retarget the first
  document's dock or leave its source tab editing a different preview.
- `SelectUsdPrim` is the editor's path-selection command. It requires the
  focused `UsdPreviewId` and resolves the path only against that session's
  stage handle and preview-root hierarchy, so identical paths in the live
  scene or another open document cannot cross the editor boundary.
- The Prims tree owns one full-width vertical scroll surface. When a new
  selection arrives, it opens the selected prim's ancestors and centers the
  primary selected row; unchanged selections do not override manual scrolling.
- Preview navigation is owned by `UsdPreviewView`. Primary/left-drag pan,
  secondary/right-drag orbit, middle-drag pan, and wheel zoom update that
  view's camera state
  from per-frame pointer deltas. `SetUsdPreviewProjection`,
  `PanUsdPreviewView`, `ZoomUsdPreviewView`, `FrameUsdPreviewView`, and
  `ResetUsdPreviewView` are the same typed boundary for agents and UI
  controls. Pan converts logical pointer deltas through the active projection
  and measured render-target viewport, so it follows the pointer at both
  normal and close orbit distances. Perspective and orthographic are presentation modes only; no
  authored USD camera or stage transform is rewritten by navigation. `Frame`
  uses the projected Bevy `Aabb` hierarchy, so it does not duplicate USD
  traversal or invent asset-specific camera poses. `InspectUsdViewport`
  reports the active projection, orbit target, distance, and orthographic
  scale so an agent can correlate a screenshot with the exact view state.
- `ExplodeUsdPreview` is the transient inspection boundary for a multi-part
  assembly. It requires the exact preview/document handles, an authored
  `kind = "assembly"` path, and non-empty exact composed part paths below that
  assembly. `Enable` captures each part's original local `Transform`, `Update`
  reuses that baseline with new axis/spacing values, and `Reset` restores it.
  Part paths are sorted lexicographically for stable order; offsets are
  expressed in the assembly's local frame and converted through each part's
  baseline parent frame, so nested parts remain deterministic. The state is
  owned by the `UsdPreviewSession`, shared by all its views, and never enters
  `UsdDocument`, `UsdOp`, the journal, save state, physics, or simulation.
  Missing, ambiguous, stale, non-assembly, non-finite, or unsupported
  projected targets fail before any transform changes. Document reprojection
  restores captured baselines and clears the session state; close, reload,
  and preview replacement discard it with the session. `InspectUsdViewport`
  exposes the active explode identity and `Ack.data` reports the computed
  offsets, so a headful capture can be correlated with the exact operation.
- Each `UsdPreviewView` can present the same session as `Visual` or `Text`.
  `SetUsdPreviewViewMode` is a view-only switch: Visual renders the existing
  projected stage, while Text displays a read-only asynchronous snapshot of
  the authored save layer or runtime-inclusive composed layer selected by
  `SetUsdPreviewTextLayer`. The authored/composed snapshots are keyed by the
  document generation, coalesced while edits are in flight, and discarded on
  stale completion or session close. The switch preserves the document,
  projected stage, camera, selection, edit target, and preview identity; it
  does not create a second document, parser, loader, or USDA writer.
- Native editor view-models are keyed by `UsdPreviewId`. The prim tree,
  connection canvas, parameter/variant/mount views, joint editor, and
  animation editor derive one entry per open session and paint the session
  selected by the focused view. View cameras and render targets are separate
  presentation state, so pan/zoom and image resources cannot leak between
  views or between documents with identical prim paths. The shared ECS
  selection follows the focused session only while it owns a mounted stage.
  An unmounted text, preparing, or failed session cannot clear live selection.
  The editor-owned session selection stores canonical prim paths and restores
  fresh ECS projections when focus changes or a document is reprojected.
- The prim tree and connection canvas only derive their composed-stage views
  while the corresponding workbench panel is visible. The prim tree waits for
  the preview's projection-ready boundary before its first hierarchy build and
  does not rebuild for camera-only viewport changes or scene changes belonging
  to another stage. The connection canvas performs one full read on visible
  admission, then consumes the shared
  `UsdSceneChangeBatch` paths to refresh only changed prim subtrees. Its source
  path index includes non-graph prims, so adding or moving a waypoint does not
  require rescanning the composed graph; endpoint changes also invalidate the
  owners of authored wires, including joints whose endpoint path disappeared.
  During same-document reprojection the previous graph is retained but editing
  is paused; its path batches are accumulated and applied at the ready boundary.
  A canvas layout is committed only if the graph's visible topology or
  presentation facts changed. Stage replacement and first admission retain the
  full projection path.
- Connections defaults to **Active scene**, bound to `SceneMountState.active_root`.
  Initial view admission waits for that mount's projected USD root identity;
  a pending empty path cannot become a saved scope.
  Editor preview focus never replaces the loaded scene's diagram. **Editor
  document** explicitly selects the focused preview; **Edit connections** opens
  the exact root-layer URI through `OpenUsdSourceDocument` for document authoring.
  Its document owner resolves registered schemes on a worker and reuses the
  existing file-read/parser/registry lifecycle without replacing the scene.
  Scene inspection selects entity targets from its mount-scoped index;
  document inspection uses preview-scoped `SelectUsdPrim`. Closing/replacing
  either owner retires its graph and temporary placements.
- Both inputs share one composed-USD projector and incremental stage-change
  path. Full admission traverses USD, including prims without ECS projections;
  scope views default to the scope node and its direct USD children.
  **Include nested models** adds internal prims and connections on demand.
  Clickable breadcrumbs, Back, searchable **Find**, and double-click
  navigate the composed USD ancestry. Declared unconnected ports remain visible. Causal links have
  arrows; acausal links and joints do not. Full property names distinguish
  input/output forwarding, and reciprocal acausal links render once. Missing
  interfaces are not fabricated. USD may reference runtime-provided outputs
  such as position, yaw and piloted state. The composed USD reader recognizes
  their provider schemas and retains exact referenced property identities even
  in inert document previews. Source revisions refresh these references;
  neither view requires duplicate authored attributes or Modelica compilation.
  Runtime validation still owns endpoint availability and types; displaying an
  authored interface reference does not admit it to simulation.
  Missing/unrecognized interfaces publish their exact
  source/target paths to the shared Recent events bus, outside the diagram.
- Layout policy is `assets/scripting/policy/diagram_layout.rhai`, installed by
  the application policy manifest at `diagram.layout`. The Connections owner
  supplies immutable view keys, typed interface roles, program backends,
  dimensions, causal ranks, edge facts and scope; policy returns one finite
  `f64` x/y placement per node, with optional display label and schematic accent
  role. Rust validates exact identities, completeness, rendering range, bounded
  nonempty labels and known theme roles before applying the result. Labels and
  accents affect only the view; source names and program facts remain intact.
  The worker inherits Application/Visualization/Preparation with no simulation
  clock or live-world access. One pending job per view document is revision
  fenced; stale results cannot replace navigation or a new source. Graph/scope
  and policy registry changes request work, never paint or continuous polling.
  The shipped policy places system inputs left and outputs right around causal layers with one graph-wide packing height; indexed neighbor-order sweeps align branches, and disconnected hierarchy prims occupy a shelf below the connected graph. Geometric interval coloring gives overlapping feedback routes independent lanes; disjoint spans reuse lanes.
  Saved placements apply afterward; the diagram element routes the wires. A missing or
  faulty policy warns visibly and retains the standard graph layout; corrupt
  optional view data does not interfere with scene loading. The application installs the policy when this feature owner is linked;
  absent/failed policy registration remains a visible presentation diagnostic.
  `test_diagram_layout.rhai` exercises the installed policy and bad input facts.
- Named diagram definitions are separate `.lunco-view.toml` project documents.
  `lunco-doc::diagram_view` owns their typed source binding, named scopes, and
  per-view expansion and `f64` node positions, with `DocumentHost` undo/redo. The Connections
  adapter owns TOML persistence through `lunco-storage` on bounded workers;
  missing/corrupt files recover valid sections and entries with visible warnings;
  unusable scopes/positions use root inspection and automatic layout. Unsupported
  versions or mismatched source bindings use the loaded USD's automatic diagram.
  Duplicate file ownership and stale load results reject visibly. View files
  can be committed alongside the scene. They never contain ports, connections,
  or copied prim facts, and moving nodes never modifies authored USD. Independent
  views of the same source therefore cannot overwrite one another's layout.
  Logical source URIs are preferred for relocatable project definitions.
- The panel is the HTML surface `ui/connections.html`. The adapter publishes its
  rows and answers its commands; `assets/scripting/tools/runtime_ui.rhai` maps
  the actions of the diagram and its buttons to these commands. The panel stays
  docked until the workbench can float HTML.
- The two-row header keeps source/editing mode and primary actions above USD
  navigation. Named views, files and layout history live under **View** in the
  inspector beside the diagram.
  Editing shows the exact source/edit target and USD dirty state independently
  of the named layout's dirty marker.
  **New view** captures the current scope with independent automatic layout;
  the named-view selector restores its scope and placement. **Save views** saves
  all named definitions to the chosen repository path; **Load views** validates
  and replaces the view document. Layout Undo/Redo is separate from source USD
  Undo/Redo. Ports and edges refresh dynamically from the source revision. Missing
  authored scopes warn and show the loaded source root so inspection remains
  usable; their intended scope stays in the file. Removed-node placements remain in the definition and can resolve again
  if that source identity returns. Pan and zoom remain session presentation state.
  The diagram's `layout` editing enables arrangement in read-only scene inspection.
  `InspectConnectionDiagram` exposes the actual source, named definitions,
  displayed nodes/ports, and their logical screen coordinates for automation.
  Same-prim bindings remain in the full topology and are summarized as local
  rows by the presentation policy. Local wires explicitly reveals their routes. Drilling into a system
  presents its USD `inputs:`, `outputs:` and `connectors:` as separate interface
  terminals alongside child prims. Forwarding and feedback retain every property
  identity; terminal cards do not claim a runtime provider. Each card has a
  stable view key (`/Prim#inputs`, `/Prim#outputs`, `/Prim#connectors` for
  terminals), while its origin stays `/Prim`. Placement and Rhai layout use view
  keys; selection and authoring use USD origins. Terminals cannot delete their
  system. Dragging supports input-to-input and output-to-output forwarding at
  these boundaries, as well as ordinary causal and acausal connections.
  `InspectConnectionDiagram` exposes node `key` and `role` alongside `path`.
  Feedback routes clear the complete endpoint cards and parallel feedback uses
  separate lanes. `connections[]` reports exact origins, keys and properties.
  Cards expose authored program facets through the shared composed-USD program
  resolver, including backend, source and invalid-source diagnostics. Hidden
  program children appear on their nearest displayed ancestor; drilling into
  that ancestor exposes the program prim itself.
- Double-click dispatches `OpenConnectionNode` through `diagram.open.plan`.
  The owner supplies the exact origin, child availability and own attached
  program facts. Installed Rhai chooses USD scope for systems, Modelica schema
  for leaf Modelica programs, or source for Rhai/Python. Rust validates the
  selected source and delegates to existing document owners. Missing policy,
  invalid metadata and missing cards reject visibly. Navigation inherits
  Application/Visualization/Preparation with no simulation clock and runs only
  on a gesture. `test_diagram_drop.rhai` covers production policy decisions;
  `connection_diagram_views.rhai` covers navigation and invalid identities.
  Modelica `OpenFile` resolves registered asset URIs through `SchemeRegistry`
  on its existing worker, then reuses the file document and read-only ownership.
  The contextual Connections inspector opens exact programs with
  `OpenConnectionNode.program_path`, including hidden descendants of a system.
  The owner validates identity against composed program facets; Rhai receives
  explicit node/program intent and selects the source editor. The inspector
  shows USD path/type, ports, connected peers, program sources and Focus/Enter
  system actions beside the graph.
  Selection does not change header height. Backend badges remain visible at
  overview zoom. Details exposes source, counts and composed variants.
  View contains descendant expansion, schema mode, layout history and view files.
  `SelectConnectionElement` validates exact card/port identities and shares
  source-scoped scene/document selection. Selected ports emphasize only their
  incident links; selected nodes emphasize all their incident links, while
  unrelated wires use shared disabled opacity. Cached graph adjacency serves
  endpoint details without USD traversal in paint. Causal arrows and undirected
  acausal/joint labels remain distinct. Find searches prims, ports and program
  sources and reveals exact results, navigating hidden prims through composed
  ancestry. `NavigateConnectionDiagram` validates scope and records view,
  expansion and viewport; Back restores those facts after asynchronous layout.
  Port dragging, click-to-connect and the inspector's Connect to picker share
  the same USD endpoint/type validation. Valid drag targets show rings;
  incompatible targets explain rejection before release. Rejected gestures emit
  no authoring operation. The picker emits existing `ApplyUsdOps` directly;
  topology admission, history and persistence remain document-owned. Distinct
  ports on the same prim may connect when valid, preserving feedback semantics.
  `connection_diagram_gestures.rhai` verifies native port dragging, viewport
  preservation across authoring, undo and rejected directions. Composed edits
  retain the exploration viewport while their asynchronous layout settles.
  `connection_diagram_explore.rhai` verifies port tracing, Back recovery and
  invalid identities through production commands and the diagram query.
  Acausal connectors use hollow diamonds and explicit labels; they never imply
  signal direction. Help explains navigation, authoring gestures and hierarchy
  versus port wiring. Variant facts explain configuration-dependent topology
  without inferring connections.
  Selection offers Focus and source/system actions without changing header height. Focus/Fit
  dispatch `FrameConnectionDiagram`: exact current view keys are validated,
  then the render boundary consumes a typed frame request through the shared
  canvas viewport. Focus uses at most natural card scale; Fit shows the complete
  system. Framing does not change source topology, scope, selection or saved
  placements. Missing cards reject without moving the viewport. The inspection
  query exposes viewport and card dimensions for production verification in
  `connection_diagram_focus.rhai`. Open shares the double-click policy path.
- Library and Twin file rows carry a shared source drag identity. The Models
  palette carries its typed `ProgramAttachSpec`, preserving authored ports and
  `{host}` bindings. In a document diagram, drop USD onto empty space to add
  a reference under the current scope, or onto a prim to add its child. Drop
  Modelica/Rhai onto a prim to attach a program. Native file drops use the same
  command; multiple native files reject visibly rather than discarding entries.
  `DropConnectionAsset` forwards the source batch to `ApplyUsdOps` and
  reports its terminal journal result; placement is written to the named view
  only after source success. Preview composition remains inert until explicit
  scene admission. Browser source drops do not infer ports from program text.
- Drop-policy review: `lunco-luncosim-edit-ui` owns `diagram.drop.plan`, with
  immutable source, scope, target and composed paths as inputs. Its typed Map
  selects reference/program, parent and a unique identifier. Application policy
  installation binds `diagram_drop.rhai`; it runs on an explicit UI gesture,
  never a frame poll. Missing/invalid policy rejects the command. Rust validates
  the plan and delegates the atomic edit to the USD document owner. Production
  coverage is `test_diagram_drop.rhai` and `connection_diagram_authoring.rhai`.
  `connection_diagram_views.rhai` checks named-view placement, undo/redo,
  view-file save/load and invalid identities through the production API.
  `connection_diagram_wiring.rhai` verifies referenced sink edits, composed
  topology, undo and rejection of missing composed targets.
  `connection_diagram_context.rhai` verifies variant-dependent wiring, causal
  port sides, consumed labels/colors, attached Modelica opening and missing
  program rejection. Every `connection_diagram_<name>.rhai` runs on its editor
  fixture `scenes/tests/editor/connection_diagram_<name>/`, as a task tree of
  `wait_until`/`once`/`check` leaves. The authoring, wiring and gestures
  fixtures also carry a `network.usda` that the test opens as an owned,
  unsaved document and shows with `SetConnectionSource { active_scene: false }`.
- Document Diagram and **Authored schema** permit mouse port connections through
  typed journaled USD operations. Writes retain declared property types and
  existing connection lists; deleting a link removes only that link, including
  reciprocal acausal opinions. Authored schema applies explicit registered
  presentation markers over the same source facts. Neither view requires
  Modelica compilation. Document edits affect its preview; save and scene reload
  explicitly admit those changes to simulation.
- Ownership review: `lunco-doc::diagram_view` owns view definitions and their
  reversible edits; `lunco-usd-document` owns topology and its journal; the Connections producer owns cached presentation facts;
  `lunco-canvas` owns gesture handling. Selection and topology application stay
  at their existing typed owners. These are generic UI projections and gestures,
  with layout choice authored through `diagram.layout`. Pure
  projector and canvas interpreter tests cover hierarchy, mixed connection kinds,
  missing endpoints, large cyclic/chain graphs, and read-only layout gestures;
  the production API session verifies the active-scene/document UX.

- The primary `UsdPreviewView` is also an instance-backed workbench tab. The
  `OpenUsdPreview`, `FocusUsdPreview`, and `FocusUsdPreviewView` boundaries
  foreground that exact tab; replacing or closing a session closes its view
  tabs with the render resources. Additional views continue to share the
  session's projected stage and only add presentation cameras and targets.
- ECS entities and view-models are projections. They must not become a second
  source of component topology or authored values.

### Automatic component-to-assembly refresh

An open component document is the source of truth for its authored geometry,
datums, parameters, and mount interfaces. An assembly document owns only the
reference, instance transform, variant choice, and host wiring. Therefore an
Editor edit is always submitted to the component document selected in the
focused preview; the assembly is never patched with a flattened copy merely to
make the current image change.

After the typed operation is accepted, the normal document projection updates
the component preview. The same projection pass also finds already-loaded
`UsdStageAsset` recipes containing the changed `twin://` layer, replaces that
layer's bytes, rebuilds the existing OpenUSD canonical stage, and refreshes
only that stage's projected entities. This is automatic and bounded to actual
dependents: unrelated assemblies are not touched, no duplicate geometry is
created, and no preview is closed or reopened. The `UsdViewportState` and
session-local `UsdPreviewView` camera/selection are retained, so the user sees
the edit at the same orbit and zoom. Newly opened instances use the updated
recipe as well. A malformed dependent composition is reported as a visible
diagnostic and its previous projection remains in place; it is never silently
replaced by a guessed or flattened fallback.

File-origin previews inside an open Twin are admitted under that Twin's real
authority and relative path before a stage is loaded. This keeps live
dependency matching exact: a component such as
`components/lander/tank.usda` is keyed as
`twin://<assigned-twin>/components/lander/tank.usda` in both its own preview
and every assembly recipe. A synthetic viewport authority is reserved for
files outside registered Twins. `InspectUsdViewport` exposes each preview's
`stage_asset_path` and sorted `recipe_layers`, making the dependency closure
auditable before and after an edit.

The default policy is `propagate`. A Twin may override this local presentation
decision through the generic Rhai hook registry:

```rhai
bind_policy("usd.component_refresh", "decide_refresh", #"
    fn decide_refresh(facts) {
        // facts.changed_layer, facts.dependent_stage,
        // facts.default_action == "propagate", facts.camera_policy == "preserve"
        if facts.changed_layer.contains("experimental") {
            return #{ action: "defer" };
        }
        #{ action: "propagate" }
    }
"#);
```

The hook is called once per dependent stage and must return a map with an
`action` field set to one supported value: `propagate`, `defer`, or `reject`.
`defer` leaves the
dependent stage unchanged for an intentional later refresh; `reject` records a
policy rejection. A hook error, missing `action`, or unknown action is loud and
conservative: that dependent stage is not rebuilt. Unregistering the hook
restores the built-in `propagate` policy. This hook controls local editor
projection only; it does not alter USD ownership, simulation state, physics,
or saved files.

### Dynamic shader parameter edits

The shader picker labels its destination **Live shader** or **USD shader**. Live
assignment changes the selected entity through interactive `SetObjectProperty`.
USD assignment validates the focused preview lease and commits both
`info:implementationSource` and `info:wesl:sourceAsset` on the bound shader
in one undoable transaction. The document stores the public asset URI. The
material projector and renderer own the resulting visual change.

**Live material (PBR)** and **Live shader parameters** change the selected
surface at runtime. In a USD preview the corresponding controls hold a draft.
**Apply to USD** submits the changed values together to the displayed layer
and revision. **Discard** restores the projected values. A failed edit leaves
the projected material intact. PBR inputs and geometry flags share their
schema-aware authoring logic with `SetObjectProperty`.

The live Inspector's Delete shortcut removes the selected live entity.
**Delete from mounted USD** is an explicit document edit. In a USD preview,
**Deactivate prim in USD** authors `active = false` in the displayed layer.

Authored shader parameters belong to the composed USD `UsdShade.Shader`
prim that the selected geometry reaches through `material:binding`. The editor
does not infer a destination from a field name and does not write shader values
as geometry `primvars:`. The shared resolver converts the reflected
`ShaderLook` value into `inputs:<name>`, reads an existing composed
`typeName` exactly (including roles such as `color3f` and array shape such as
`color3f[]`), validates the literal through the USD authoring parser, and
submits the complete edit as one `ApplyUsdOps` change set. New inputs use the
canonical scalar/vector type for their reflected value. This is the same
resolver used by persistent `SetObjectProperty`, so preview and API edits have one
USD destination and one type contract.

When an authored `UsdPreviewSurface` input changes, `UsdSceneChangeBatch`
carries the affected shader prim path to the visual owner after the live stage
has been reconciled. The visual owner re-reads `PbrLook` for geometry bound to
that material, and the renderer rebinds the material in place. The live scene
entities and their unrelated scenario and simulation projections remain active
during the edit.

### Component parameter edits

The Inspector's USD parameter section is a draft surface, not a per-field
writer. On a `kind = "component"` prim it derives scalar controls from the
selected prim's authored/schema UI hints, shows units and authored versus
inherited provenance, and keeps draft values session-local. The user selects an
explicit source-asset, assembly, or instance-override scope and presses
**Prepare component proposal** once. The matching proposal can be committed or
rejected in the section; `CommitUsdProposal` is the journal, undo, and
projection boundary. Save remains explicit. A changed document generation
invalidates the draft/proposal rather than silently overwriting a newer edit.

Missing, non-finite, or out-of-range composed values remain visible with the
owner diagnostic and are not clamped into an apparently valid value. A typed value outside the range is
refused beside its field. The
selected prim path, document, and edit layer come from the focused preview, so
a same-named prim in another document cannot receive the edit.

This is the standard-property half of the shared component contract. AI and
Rhai authoring use `assembly_builder::parameter_plan` or the explicit
`component_editor::update_plan` bundle recipe and submit the resulting typed
operations through the same proposal flow. The native Inspector does not guess
geometry, frames, mass, or bindings from child names; those policy inputs stay
in the owning Twin/model package.

Rhai remains the place for component-specific parameter selection, derivation,
and cross-field rules. It must not duplicate the USD writer or bypass the typed
command boundary. Modelica parameter semantics remain owned by Modelica; an
instance edit targets its existing USD `inputs:` override and does not rewrite
the shared source document.

An authored model-input edit also advances the generic
`lunco_core::ModelStateRevision` on that live instance. This is an invalidation
signal, not a compile request: the USD projection does not know which backend
owns the model or what action it needs. Each backend observes the revision and
chooses its own lifecycle (for example, Modelica recompiles only when its
parsed compile-time parameter changed, while a future Rhai or physics adapter
could rebuild, reset, or accept a live input). The source asset and authored
instance override remain separate.

## Current surfaces

The existing implementation provides the substrate the perspective composes:

| Surface | Responsibility |
|---|---|
| USD prim tree | Browse composed hierarchy and select entity-backed prims |
| Connection canvas | Project typed `inputs:`/`outputs:` and physics joint relationships; write `SetConnection` through `ApplyUsdOp`/`ApplyUsdOps` |
| Inspector | Derive editable fields from the selected prim/components and dispatch typed operations |
| Mount section | Read socket/plug contracts and offer snap or attach actions |
| Behaviour editor | Edit a program's authored source through the scripting command path |
| Component attach | Reference an asset, place it, and author the joint as one typed command |
| Program attach | Discover `.mo`/`.py`/`.rhai` sources and lower source, ports, defaults, and wires through `AttachProgram`; drag onto Connections with `DropConnectionAsset` |

The perspective remains a composition of these surfaces. Editor opens with the
Twin browser as its first left tab, beside the authored prim hierarchy, for choosing
another document. The Twin browser opens
an explicit preview session for the selected document; the USD preview, prim
tree, Connections graph, Inspector, and command handlers consume that same
explicit document binding. The Connections graph and native USD panels are
empty until their focused session has a projected stage; they never infer an
editable stage from entity counts or the live simulation.
Do not add a second graph library, a special rover assembly implementation, or
direct ECS mutation for convenience.

### Snapshot and edit contract

An Assembly editor may start from a reusable USD component or an existing
assembly by forking its current document. The fork is a full authored
base-plus-runtime snapshot with a new identity; equal generations do not imply
shared content. Its derived composition memo is private to the fork and keyed
by the document identity plus both layer revisions. The composed USD stage and
resolver remain owned by the existing USD composition path, so the editor does
not introduce a second scene cache or dependency traversal.

The fork has no file identity until Save-As. Its subsequent operations are
journalled under the new document id, while the existing Twin journal remains
the one cross-document history stream. Per-document undo/redo remains on that
document's `DocumentHost`.
An untitled preview publishes its native layer input through a document-private
transport mount with an absolute directory. Failure to resolve that directory
rejects preview creation; a relative mount cannot enter the asset registry.

### Command and inspection contract

`ForkDocument`, `CloseDocument`, and `DiscardDocument` are the lifecycle
verbs for an Assembly document. Forking returns the new `DocumentId`; closing
removes it from the registry; discarding an untitled document closes it and
discarding a writable file document reads the file through storage off-thread,
then resets the resident document and its undo history. Discard and dependency
preparation share one document lease: generation, all layer revisions, origin
and runtime owner, plus the stage identity and resolver revision that compose
the document. A change of the document rejects both before publication. A change
of only the stage prepares an edit again and does not affect a discard, which
takes only the bytes of the file. Document close, scene teardown and
`DocumentSaved` cancel the pending discard and reject its command receipt.

`ApplyUsdOp` and `ApplyUsdOps` accept an optional `parent_gen`. When supplied,
the registry rejects a stale request before authoring or journaling. Successful
acks identify the document id, target layer, affected paths, new generation,
canonical journal cursor, and change-set id for compound edits; the API response
is sent after the document mutation has committed. Callers that do not have a
causal predecessor pass `null`; they do not use a second edit path.

New composition dependencies are prepared by `lunco-usd-commands` through the
shared bounded `AsyncWorkAdmission`. `UsdOp::composition_dependencies` supplies
typed arc identities; source and history snapshots use the native USD dependency
visitor. `lunco-usd-compose` and `lunco-assets-core` retain ownership of traversal,
limits, identities and byte reads. Preparation does not split a compound edit:
the original operation sequence validates and commits once through the journal.
Preparation retains native missing-dependency diagnostics. The existing
`usd.scene_composition` policy at the projection owner decides whether an
incomplete referenced closure can enter the scene; the command worker does not
replace that policy with an unconditional rejection.
The same admission serves single, compound, transient and proposal commands and
component and program attachment, detachment and dome lighting. Unmounted file
documents acquire their dependency closure on the same worker, including existing
arcs; command dispatch does not synchronously fetch them. One in-flight edit owns
each document generation. Every compound command reports terminal validation
failure through the shared result path before mutation; a warning is not an ack.

A pending command has not succeeded. Rhai consumers retain its ticket and read
`command_result(id)` before reporting a change or issuing dependent edits. The
route editor preserves the requested point path on its pending result without
claiming that point is committed. Authoritative scene-document preparation holds its typed
`UsdDocumentAuthoring` progress key until commit or terminal rejection; the worker
does not choose simulation steps. Preview and inactive document preparations do
not hold the simulation clock. Before publication the owner checks document
generation, layer revisions, origin, pinned runtime owner, exact stage identity
and resolver revision.
Closing a document cancels its work. Scene teardown cancels work from its live
mounts, including additive imports; independent previews retain their document
lifetime. `TwinClosed` retires work admitted by that exact Twin, including its
unmounted documents. Cancellation rejects pending commands, releases progress
holds and drops callbacks and result slots. Worker results
have only weak publication destinations. Operation identities survive teardown.

`InspectUsdDocument` is the read-only agent/human inspection query. It requires
an explicit `doc_id` and can accept a USD `path`; it reports the document's
authored layers and revisions, native composed prim topology, dependency arcs
from `lunco-usd-compose`, diagnostics, and journal cursor. It opens the current
root/runtime/view layers through the admitted dependency recipe. Prim types,
children, attributes (including schema defaults), reference lists/sites, and
metadata come from that one native stage and use `document_composition` as
the composed source. Native failures reject the query; missing prims report
`exists: false`. Dependency inspection reads parsed authored data through the
native asset visitor; layer statistics report authored `spec_count`. This query
never requests USDA text, so binary layers with inheritance remain inspectable.
It never infers an active document or reads a derived preview
as a substitute for the committed document.

`InspectUsdViewport` is the read-only presentation query for the same
headful session. It reports the focused preview/view pair and every explicit
preview lease with its document, edit target, projected generation, and
independent view ids. Each view reports orbit target, yaw, pitch, distance,
projection and orthographic scale, plus its measured image rectangle in
physical pixels and the primary window scale factor when available; Rhai mouse
tests can derive logical coordinates from the live dock layout. An agent
correlates this typed state with `CaptureScreenshot` and `view_image` before
editing what the user has open; the tab label is never treated as document
identity.

`InspectUsdSelection` is the read-only authoring-context query for one explicit
open preview (or the focused preview when `preview` is omitted). It reports
document/preview/edit-layer identity, selected composed paths, the primary
selection, the Inspector drill target, composed `type_name`/`kind`, parent and
USD assembly paths, and the existing typed command/Rhai operation families.
Multi-selection and no-selection are explicit states; duplicate projected paths
and stale selection entries are reported instead of being resolved by a name or
an arbitrary entity. The window owns this context: a script reads it with
`this.window_query(key, "InspectUsdSelection", #{})` for the focused preview,
or with `#{ preview: id }` for a hidden open preview, which leaves the
user-visible focus alone. A mounted preview retains those canonical
paths while its projection is pending and restores the highlights when the
same lease finishes projecting. A text-only tab leaves live-scene selection
with its scene owner.

For an agent request such as “the selected part is wrong”, that context is the
referent. The agent reads the matching viewport readiness and document
generation, diagnoses from composed facts and the visible frame, then proposes
explicit typed operations. Before commit it rechecks focus, selected paths,
edit target and generation; a changed or ambiguous context requires resolution,
not silent retargeting. The journal owns undo/redo, and save is a separate user
approval. This policy lives in `skills/edit-usd-assembly/SKILL.md`, not a second
selection registry or AI-only mutation API. The authored graphics scenario
`selection_ai_workflow` verifies the command/query correction loop on a
disposable fork, including negative selection and revision cases. Its real
`SELECTION_AI_WORKFLOW` verdict is required; a completed render frame alone is
not acceptance of the workflow or of a user's design.

Typed command results are the operation's evidence boundary:
`cmd(...)` returns `{id, ok, status, data?, error?}`; `status` is
`applied`, `rejected`, `failed`, or `pending`. A caller that receives
`pending` polls `command_result(id)` before deciding whether the edit
finished. `SetConnection` may create the sink attribute in the selected
layer, including an over opinion on a referenced descendant. The sink prim
must exist in the document's loaded composition; every source must resolve to a composed property of the requested
type (or to an exact projected runtime port). Missing prims, malformed source
paths, type mismatches, and unavailable runtime endpoints are terminal errors,
not silently dropped graph edges.

After an explicit `RunLint`, `GetDiagnostics` exposes the same evidence as
actionable findings. A document-scoped report includes producer channels with
the analyzed `generation`, lifecycle `state`, `revision`, and finding count.
The editor should keep the lint action pending until the current
`usd.document-lint` channel is ready, focus the finding's `subject`, and offer
source-path reveal/frame; it must not present an incomplete report as clean.

Transform commands validate referenced children through the document's admitted
dependency recipe. The document recomposes its current authored opinions with
that closure for each operation,
so a rename followed by a child transform in one proposal uses the new path.
Inherited `xformOpOrder` comes from that composition; the edit authors only an
`over` and the changed properties in the selected layer. Dependency data is
never flattened into saved source. `referenced_part_edit` exercises this path,
missing-target rejection, inherited scale, and grouped undo.

Reference-list edits use the same document owner through `UsdOp::SetReferenceArcs`
and `ApplyUsdOp`. Each arc carries an asset identity and optional target prim;
the operation authors the requested OpenUSD `prepend`, `append`, `add`, `delete`,
or `explicit` list-op on the selected layer. Non-explicit forms preserve weaker
opinions, while an empty explicit list is the deliberate clear operation. The
`InspectUsdDocument` prim response reports root/runtime/view authored opinions
and the native composed list with its spec sites in `references.composed`.
Invalid asset identities, non-prim target paths, composed-only targets,
and stale generations fail at the typed command boundary. The operation is
journalled, undoable, and treated as a composition resync so the live projection
rebuilds the affected composition rather than replaying a flattened delta.

Stage and prim metadata use the same typed owner. `UsdOp::SetDefaultPrim` authors
the root layer's `defaultPrim`; runtime/view targets are rejected.
The value may be a root-relative or absolute prim path and must resolve to an
existing non-root prim. `UsdOp::SetPrimKind` authors a USD identifier such as
`component`, `assembly`, or `group` on an existing prim. Passing `None` to
`SetDefaultPrim` clears the root selection; `SetPrimKind` clears only the selected
layer's opinion, so weaker kind metadata remains visible through composition. `InspectUsdDocument` reports root/runtime/view
authored values and native composed values with their source labels. Invalid
paths, invalid kind identifiers, composed-only prims, and stale
generations fail before journaling; each metadata edit triggers the required
composed projection refresh.

`UsdOp::SetPrimOrder` authors the standard USD `primOrder` metadata on a parent
prim. Its ordered child identifiers must be unique valid names that resolve to
direct composed children; unlisted children retain USD's normal composed
ordering. Clearing the opinion reveals weaker ordering. The live projector
updates child traversal without changing child paths or entity identity, so
route editors can insert points without renaming the points used by progress
state.

`UsdOp::SetStageDocumentation`, `UsdOp::SetPrimDocumentation`, and
`UsdOp::SetAttributeDocumentation` author the standard USD `doc` metadata
through the same journalled path. A prim-level documentation edit can create a
local `over` for a prim authored in another document layer; a target that
exists only through a reference or payload is rejected. Clearing an opinion
reveals weaker-layer documentation. These operations update narrative metadata
without replacing authored values.

Documentation operations and `RemovePrim` edit canonical SDF data. Source text
uses the native writer after structural edits; original USDA formatting and
comments remain available only before an edit.

`UsdOp::SetStageMetrics` authors the shared `StageMetrics` and `UpAxis` core
types (`meters_per_unit` and Y/Z axis) as stage-root metadata in the selected
layer. The scale must be finite and positive. Because these values change the
canonical interpretation of every position, the operation is journalled and
causes a whole-stage projection rebuild; it is exposed to Rhai through
`assembly_edit::stage_metrics`. The USD token spelling is created only at this
format boundary, not used as a stored string-valued design parameter.

`UsdOp::SetStageMassUnits` authors the standard `kilogramsPerUnit` metadata;
its optional positive finite value sets or clears the selected layer's opinion.
Its typed inverse preserves the prior opinion, and live changes require a
whole-stage rebuild. Documents can author arbitrary valid USD mass units;
runtime physics admits only the kilogram convention (`1.0`, also the omitted
USD default) and reports unsupported units before instantiating bodies.

Modelica runtime admission respects the same `UsdPreviewOnly` ancestry as the
simulation projector. Domain member discovery, synthesis, and asynchronous
completion use `lunco_usd_bevy_scene::is_preview_only`; presentation collections do
not load runtime member classes or publish generated solver participants.
Structural collection queries and lint remain available independently of this
execution gate. `preview_domain_isolation` compares a live electrical network
with an edited preview, including an invalid preview connection.

The Inspector uses that same lease boundary for numeric transform edits. A
selected entity under the focused preview root is edited as its composed USD
prim's local pose. The controls display metres, Euler XYZ degrees and unitless
scale. The shared pose planner reads the ordered transform stack at the displayed
sample time and encodes the changed channels in one `ApplyUsdOps` transaction
using the preview document, edit target and projected generation. The live-scene
Inspector labels its grid-absolute controls **Live position** and dispatches
one interactive `MoveEntity` for each finished edit. Use **USD transform** in the
Editor preview to change the authored pose.

Live scene persistence resolves `UsdPrimPath.stage_handle` through
`scene_document_for(&backed, stage_id)` and reads authorability from that
composed reader. See [scene ownership](61-scene-lifecycle-and-teardown.md) for
its lease and retirement contract.

The standard transform gizmo uses the same unparented proxy frontend for both
owners. At drag start, a focused preview target is identified by its exact
preview root, stage handle, document, edit target, generation, and `UsdPrimPath`;
the proxy captures the rendered local pose. During the drag, the proxy's render
pose is converted to parent-local space. Release applies the gesture delta to
the authored double-precision pose at the displayed sample time. The shared
pose planner preserves the ordered stack and commits one generation-checked
`ApplyUsdOps` change set. Escape restores the local snapshot, while a changed
preview generation or closed session discards the transaction without restoring
stale state. Preview drags never create `RigidBody`, `KinematicDrive`, or a
physics hold. Live targets are dragged by the simulation: the gizmo sends
`BeginBodyDrag`, `UpdateBodyDrag` on pose change, and `EndBodyDrag` (commit on
release, cancel on Escape) for the target's `GlobalEntityId`. The simulation
makes the body kinematic and holds physics during the drag, then restores the
body, zeroes its velocity and commits through interactive `TransformEntity`;
the gizmo never mutates physics state, and a live entity without an id cannot
be dragged; live scale remains unavailable until a
separate authored physics contract defines its topology and solver consequences.

The presentation binding is shared with the standard workbench contracts. A
visible focused preview camera is the sole `GizmoCamera`, and the viewport
records the exact egui image rectangle (not its toolbar-bearing panel rect) in
physical pixels. That rectangle is converted once into the gizmo frontend's
logical `viewport_rect`, sizes the render target, and maps preview image clicks
through the same camera. The maintained gizmo picking backend consumes it
before testing handles, keeping rendered and interactive coordinates identical.
Picking and transform evaluation both read Bevy primary mouse `PointerLocation`,
including injected input. The native window cursor is not a separate input source.
The singleton and separate preview-tab renderers both record
`SceneTarget::Offscreen` ownership in `ScenePickGate`; this preserves the
global live-scene egui guard while allowing part selection and handle drags
inside the focused preview surface. On the press frame, the editor reads the
current occlusion-aware `HoverMap` hit for a gizmo proxy; it does not wait for
the gizmo frontend's `Last`-stage focus flag or the previous frame's resolved
offscreen target. That exact hit starts a primary gesture capture. The same
gate suppresses the preview camera's competing pan path through release or
cancellation, even when the cursor leaves the image, so ownership cannot switch
mid-drag. The gizmo picking backend uses the fractional layer above its scene
camera so preview capture cannot mask the handle, while ordinary egui chrome
still masks the scene. No second USD gizmo, cursor transform, or panel-local
input gate is introduced.

`InspectUsdEditSession` is the read-only proposal review query. It requires an
explicit `doc_id` and returns each typed proposal, its explicit scope, generation
and layer-revision preconditions, affected paths, diagnostics, review state,
and external-file staleness. `CreateUsdProposal`, `ReviewUsdProposal`, and
`CommitUsdProposal` are the corresponding typed plan, review, and commit
commands. The browser exposes the same review actions for humans; agents use
the query and commands through the shared Rhai library.

`ResolveUsdTarget` requires `doc_id`, a prim `path`, and an explicit `edit_target`
(`@root@`, `@runtime@`, or `@view@`). It resolves current root/runtime/view
opinions through one native stage over the admitted dependency recipe. The
returned `document_composition` source and OpenUSD prim stack identify the
actual composed opinions, including references, payloads, variants, and local
overs. A missing prim returns a `missing` record, including when its parent is
referenced. Native failures reject the query. `SyncUsdDocument` uses the
document's bounded typed-op ring: a covered generation returns an
ordered delta, while an expired cursor returns the complete base/runtime layer
snapshot needed to resync. A future cursor is rejected. Neither query creates a
second composition cache, resolver, or history log.

Pass `authored_children: true` when a tool needs direct child paths already
authored in the selected layer while the live stage is catching up. The
`authored_children` response comes from that layer's `primChildren` field. It
reports layer-local authoring facts and does not replace composed child reads
through `QueryUsdPrim` or `QueryUsdPrims`.

The target response reports `edit_scope` (`authored_layer`, `local_override`,
`composed_read_only`, or `missing`) instead of claiming that every composed
prim supports every operation. Namespace edits still follow the operation's
typed validation; a composed read is not permission to remove or move a
referenced or variant-contained prim.

### Agent and automation surface

The built-in `assembly_edit` Rhai tool library is the shared agent/editor
policy surface for these APIs. It calls `OpenFile`, `NewDocument`,
`ForkDocument`, the document save/close/discard lifecycle verbs, the six
read-only USD queries (including `InspectUsdViewport` and
`InspectUsdSelection`),
`ApplyUsdOp`/`ApplyUsdOps`, `AttachComponent`, `DetachComponent`,
`AttachProgram`, and the generic document undo/redo commands through
`cmd`/`query`; it adds no
second registry, resolver, cache, parser, operation log, or persistence format.
`open(path)`, `new_document()`, and `fork_document(source, name)` acknowledge
the existing asynchronous document lifecycle, so callers obtain the resulting
`DocumentId` from `ListOpenDocuments` rather than guessing one. The
`save_document`, `save_as_document`, `close_document`, and
`discard_document` helpers route to the same explicit lifecycle verbs used by
the human UI. `describe`, `inspect`, `resolve_target`, and `sync_document`
always receive an explicit document. Every authored helper receives an
explicit `@root@` or `@runtime@` target, and `batch` requires each reflected
`UsdOp` to carry its own target.

Structural helpers `add_prim`, `remove_prim`, `move_prim`, `payload`, and
`active` expose the existing typed USD operations for composition changes,
namespace moves, payload arcs, and non-destructive activation. They do not
expose raw source replacement; a caller must inspect the exact path and pass
the returned generation.

The physics plan helpers `rigid_body_plan` and `revolute_joint_plan` compose
the repeated standard USD facts needed by a moving assembly part. They return
typed operation arrays for `batch` or `propose`; they do not mutate a document
or create a second physics owner. `rigid_body_plan` requires mass, centre of
mass, and diagonal inertia and applies both `PhysicsRigidBodyAPI` and
`PhysicsMassAPI`. `revolute_joint_plan` requires both body paths, both local
anchors, both local quaternions, a cardinal axis, ordered degree limits, and
the explicit collision policy. `fixed_joint_plan` applies the same two-frame
discipline to a standard `PhysicsFixedJoint`. Shape geometry, transforms, and
kinematic state remain caller-authored facts. These builders make a complete
reviewable body/joint plan easy to produce without hiding missing topology;
the existing USD validators and `assembly_audit` reports remain authoritative.

Semantic construction belongs one layer above these low-level planners in the
hot-reloadable `assembly_builder` Rhai tool library. `place_plan` emits the
standard local transform operations; `frame_plan` emits a validated empty
Xform; `cube_plan` and `cylinder_shape_plan` compose explicit standard shapes
and collision APIs; `movable_cube_plan` composes ordinary `UsdGeom`/`UsdPhysics`
shape, collider, body, mass, and placement facts; `existing_rigid_body_plan`
defines one local over for an exact
referenced Xform, then adds its body/mass opinion without copying its geometry;
it rejects a repeat once the complete body contract is already authored;
`hinge_plan` delegates to the framed revolute planner; and
`align_centers_plan`/`align_cube_edges_plan` compute placements only from
explicit queried paths and authored extents. The alignment and retrofit
helpers reject different parents, unsupported local rotations, missing shapes,
non-descendant colliders, invalid axes, and invalid edge signs instead of
guessing. These are dynamic Rhai policy tools, so a domain author can add or
replace a construction policy without rebuilding Rust; they still return the
existing typed plans and cannot bypass review, generation checks, journalling,
or USD composition.

`place_with_clearance_plan` is the placement gate for explicit axis-aligned
Cube envelopes. It requires one moving frame and every blocker frame/shape to
be exact composed paths under the same authored parent, uses the pure
`assembly_audit::aabb_clearance` helper, and rejects overlap or insufficient
minimum gap before proposal. Rotated frames, non-Cube shapes, duplicate
blockers, and malformed paths remain visible authoring errors rather than
being converted into guessed bounds.

For referenced, cylindrical, mesh, or compound parts, use
`place_with_collision_clearance_plan`. It takes exact moving and blocker body
paths and asks `QueryUsdPrim` for `collision_bounds: true`; that request uses the
shared `lunco_usd_bevy_scene::collision::collision_aabb` owner in the canonical stage
frame, so nested rigid parts are included in an assembly envelope. The tool only
applies a candidate translation when all bodies share a translation-only parent
chain, then checks the aggregate AABBs
against the caller's minimum gap. Missing collision geometry, malformed or
unsupported collision data, overlap, duplicate paths, and rotated frames fail
before a proposal is created. This keeps positioning policy hot-reloadable in
Rhai while shape, purpose, ownership, and transform semantics remain singular.

The same envelope contract provides `align_collision_centers_plan` and
`align_collision_edges_plan`. They align aggregate body bounds on an explicit
axis and edge sign, preserve the other authored translation components, and
emit ordinary reviewed `SetTranslate` operations. They reject different
parents, rotated/scaled frame chains, missing or malformed collision geometry,
invalid axes/edges, and ambiguous paths before proposal. This gives general
parts the same deterministic snap behavior as Cube alignment without turning
the Rhai library into a second geometry reader.

Existing mounts have a separate `mount_frame_realignment_plan`. It takes the
explicit host, advertised socket, mounted part, and recorded joint paths,
reads the part's exact plug-frame relationship, and composes the nested rigid
socket/plug frames in Rhai. Its one reviewed plan emits `SetTranslate`,
`SetRotate`, and the two exact joint-anchor `SetAttribute` operations; it never
creates or removes topology. The dynamic reader is deliberately fail-closed:
it accepts canonical `translate`/`rotateXYZ` stacks with unit scale, excludes
the body root's own transform, and rejects missing or ambiguous relationships,
unsupported matrix/inverse operations, malformed values, and body mismatches
before proposal. This keeps the authoring policy hot-reloadable without a Rust
core rebuild while the typed USD owner still validates targets, generation,
journalling, and projection. The existing Inspector snap remains the generic
interactive path; the Rhai plan gives scripts and generated authoring tools
the same explicit existing-mount operation shape.

The proposal helpers are described in the proposal review contract below;
they are the only review path exposed by this library. The optional
`parent_gen` on `add_prim`, `remove_prim`, `move_prim`, `transform`,
`attribute`, `keyframe`, `remove_keyframe`, `relationship`, `connection`,
`schema`, `variant`, `payload`, `active`, and
`batch` is the existing
revision precondition. A supplied cursor makes stale edits fail atomically
before authoring or journaling; `()` is reserved for an operation with no
causal predecessor. `transform` uses one `ApplyUsdOps` change set for its
translation/rotation/scale components. Attach and detach helpers pass the complete typed
specification to the existing mount/socket/joint validators. `assembly_edit::attach_program`
passes the complete `ProgramAttachSpec` contract to the existing
`AttachProgram` lowering. The library is
listed by `ListToolLibraries` and completion, and its source is hot-reloadable
through the standard tool-library loader. It intentionally exposes no direct
USDA writer, runtime-only setter, guessed target, or unowned preview operation.

The dynamic `assembly_builder` library is the semantic construction layer above
these primitives. Its placement/alignment plans operate on exact queried paths;
its new-mount helper selects authored mount relationships and calls the existing
`AttachComponent` owner for frame math and atomic lowering, while its
`mount_frame_realignment_plan` is the narrow, existing-topology Rhai policy for
reusing those explicit frame identities. A vehicle recipe can therefore be
updated as Rhai without adding a Rust command or duplicating the USD writer,
while missing or ambiguous authored relationships still fail before proposal.
A completed body/joint identity is likewise rejected by a construction recipe
until the caller chooses an explicit update plan.

For AI-assisted and human-assisted authoring, start with
`assembly_builder::authoring_context(doc, path, edit_target)`. It returns one
structured record containing the exact prim path and parent, document
generation, resolved edit target, requested composed prim facts, opt-in
topology and collision envelope, mount sockets with exact occupancy, and plug
frame/joint relationships. Its `actions` list is derived only from authored
relationships (`inspect`, `transform`, `plan_component_attachment`, and
`plan_existing_mount_realignment`); it does not invent sockets or identify
parts by leaf names.

Use `assembly_builder::place_or_attach_plan` for the next dry step. With
`mode: "attach_component"`, it returns an explicit `spec` for the existing
`AttachComponent` owner after checking one compatible empty socket. With
`mode: "realign_existing_mount"`, it returns the existing four-operation
frame realignment plan plus `moved`, `fixed`, and `mutation` metadata. Review
the returned record first; send `.ops` through the normal proposal flow, or
send the reviewed component `.spec` to `assembly_edit::attach_component`.
Neither helper mutates USD, so generated plans and human previews share the
same exact-path contract and generation checkpoint.

### Schema-driven property editing

For a selected prim's editable facts, use
`assembly_builder::editable_property_catalog(doc, path, edit_target, requested)`.
Pass an explicit array of field names for a focused Inspector/agent view, or
`()` to discover supported standard attributes, `kind`, variant selections,
and common USD relationships. Each returned property carries its USD owner,
`type_name`, units, composed value, USDA literal, authored/editable status,
edit scope, and source path. `xformOpOrder` and `extent` remain visible but are
read-only because they describe structure or derived geometry. Unknown or
`lunco:`-specific names are rejected; the catalog does not guess a schema.

Use `assembly_builder::editable_property_patch_plan` to turn a list of
`{ name, value, type_name }` edits into a dry, generation-checked plan. It
reuses the typed transform, attribute, relationship, kind, and variant
operations already owned by `assembly_edit`; it does not mutate USD. The plan
rejects composed read-only targets, wrong USD types, invalid relationship paths,
structural fields, and stale generations, and reports a true `no_op` with no
operations when all requested values already match. Review and commit
`plan.ops` through the normal `assembly_edit::propose`/`review_session`/
`commit_proposal` flow. `InspectUsdDocument` exposes the underlying standard
variant selection metadata at `prim.metadata.variantSelections`, so a human
Inspector and an AI tool can display the same authored/root, runtime, and
composed state.

When the Editor already has one unambiguous prim selected, use
`assembly_builder::selected_authoring_context(selection)` instead of copying a
path from a tab label or display name. `selection` is the
`InspectUsdSelection` answer for the focused preview or an explicit one. The wrapper preserves the selection identity, document,
edit target, generation, and the same composed authoring facts as
`authoring_context`, and rejects no-selection, multi-selection, stale, or
ambiguous state before a plan can be built. Recheck its returned identity and
generation before proposing an edit.

For component-level datum, attachment, and actuator discovery, use
`assembly_builder::functional_frame_catalog(doc, edit_target, root_path)`.
It follows the registered `LunCoMountPlugAPI` relationship
`lunco:mount:frame`, returning the exact authored mount frame and its standard
transform facts. Generic datum and actuator paths remain explicit inputs to the
caller-authored plan and are consumed by standard joint or Modelica contracts;
the tool does not mirror them into unregistered component metadata, scan child
names, or promote geometry into a functional frame. It also returns the root's
explicit socket paths.

To preview placement between two authored frames, use
`assembly_builder::align_frames_plan(doc, edit_target, moving_path,
moving_frame_path, target_path, target_frame_path)`. It returns two ordinary
transform operations that make the source frame coincide with the target
frame. The roots must be distinct siblings and all frame transforms must be
canonical rigid `translate`/`rotateXYZ` stacks with unit scale. The result is
dry; review it and submit `.ops` through the normal proposal flow. Physical
mount creation and existing-joint realignment remain the explicit
`place_or_attach_plan` paths above.

#### Generic component bundles

For a recurring parametric part, `assembly_builder::component_bundle_facts`
normalizes one caller-authored contract and
`component_bundle_plan` lowers it to the existing reviewed USD operations.
The bundle may contain standard Cube/Cylinder/Cone geometry with independent
visual and collision roles, an optional existing material relationship, SI
dimensions, `PhysicsMassAPI` facts, explicit datum/attachment/actuator paths,
actuator endpoints, and optional deployment state. The builder validates names,
dimensions, frame ownership, finite values, and duplicate geometry/frame/
actuator identities before a proposal is created. It authors standard
`UsdGeom`, `UsdPhysics`, `UsdShade`, `kind`, and `inputs:`/`outputs:` opinions;
draft units, limits, and deployment values remain caller-side inputs or belong
to the standard joint/Modelica owner rather than becoming duplicate `lunco:`
properties.

This is a reusable data contract, not a vehicle schema: panels, plates, feet,
rails, struts, and actuator bodies are represented by the same bundle and
remain authored in Rhai/USD. The root receives its standard kind, transform,
and mass facts; each geometry child receives its standard shape, transform,
collision, visibility, and material-binding opinions. The builder does not
infer a rigid body, joint, socket occupancy, or material asset. Add an
explicit `assembly_edit::rigid_body_plan` or joint/mount plan when the part
must participate in articulated physics, and ensure any material relationship
target already exists in the composed stage.

The `component_editor` Rhai tool library is the shared Editor/AI facade for
updating an existing component. `update_context(doc, edit_target, path,
requested)` composes the exact authoring context and schema-driven property
catalog; `selected_update_context(selection, requested)` obtains the same input
from the current unambiguous Editor selection. `update_plan` delegates to the
existing `component_bundle_update_plan` and returns a dry
`component_update_plan` with the typed `.ops`. The caller must provide the
component bundle recipe and optional explicit bindings, then submit the ops
through the ordinary proposal/review/commit journal path. The facade is
recipe-driven: it never derives a recipe from child names and does not create
a component registry, expression language, or second USD writer. The
selected-context operation is advertised only for an authored `Xform`
component; an explicit context still requires an existing `Xform` root. It
preserves existing topology, material bindings, and unowned children while
rejecting drift and true no-op updates.

Referenced construction has one additional sequencing rule. Use
`assembly_builder::referenced_instance_plan` or
`referenced_instance_targeted_plan` to author the identity, reference, and
local pose first; use the targeted form when the source prim is not its
default prim. Once the referenced asset closure is visible in the composed
query, use `select_variants_plan` for variant selections. Variant selection is a
composition-arc change and therefore triggers the existing coarse recompose;
separating it from first-use reference loading keeps the dynamic recipe from
creating a root with an uncomposed subtree. Generic validation still rejects
duplicate identities, missing parents, invalid references, invalid shapes, and
unavailable variant targets before proposal.

For repeated authoring, use
`assembly_builder::referenced_instance_pattern_plan(doc, edit_target, parent,
template, placements)`. The template contains the shared explicit USD type,
asset, optional schemas, attributes, and targeted reference path; every
placement supplies its own USD identifier and local pose. The input order is
preserved in the returned paths and operations, duplicate identities and
missing poses fail before proposal, and the plan composes the existing
single-instance planner. Use
`assembly_builder::referenced_instance_mirror_plan` for one local-axis mirror
placement. It reflects translation across X, Y, or Z and rejects non-zero
source Euler rotation rather than guessing a reflected orientation. Both plans
are dry and must go through the normal proposal/review/commit path.

Mission-specific recipes remain data-driven Rhai in the owning Twin. They
compose the generic builder, supply exact paths and study inputs, and submit
only through the existing proposal/attach/journal owners. The core asset
library stays free of mission names, vehicle-specific builders, and duplicate
USD writers.

### Generic model-authoring workflow

The Editor and AI authoring paths share the Rhai `model_authoring` library.
`model_context(doc, root, edit_target)` is the one read for an exact composed
assembly subtree: it returns the identity tuple and generation together with
paths, references, variants, component/frame/mount facts, bodies, joints,
colliders, ports, and applicable actions. It traverses composed USD through
the existing query and inspection owners; it does not maintain a second scene
graph.

`readiness_report(doc, root, edit_target, policy)` is the single preflight
record for the caller-requested topology, physicality, mount, connection,
control, and runtime checks. Each check has an explicit status and
path-addressed errors; omitted checks are `not_requested`, not implicit
evidence. `port_graph` discovers standard USD `inputs:`/`outputs:`/
`connectors:` endpoints and composed USD connections, while `wiring_plan`
returns a generation-checked typed connection plan after validating endpoint
direction and type.

`scene_recipe` composes the existing reference, placement, camera, and
attribute operations into a dry plan and returns routes/programs as explicit
hand-offs to their existing Rhai owners. `publish_component` validates a
standalone `kind = "component"` root, `defaultPrim`, standard schemas,
references, and caller-supplied provenance, then returns ordinary metadata
ops plus an explicit Save-As command. Provenance is deliberately not a new
LunCo schema: the owning package may keep its manifest beside the USD or use
standard `assetInfo` authoring.

These facades are policy and orchestration, so they remain hot-reloadable
Rhai. Rust provides only the generic opt-in composed query fields for
relationships, connections, and applied API schemas. All mutations still go
through `assembly_edit` proposal/batch/journal boundaries, and all callers
must preserve the explicit document, edit-target, and generation checkpoint.

The companion `assembly_audit` library is the authored diagnostic surface for
assembly contracts. Every stage-reading helper takes the document id first; `()` explicitly
selects the mounted live scene. `QueryUsdPrim { doc_id, path, ... }` resolves the
document through `DocBackedTwinScenes` and rejects closed, unmapped, or stale
document projections. Live queries may pass `source_entity_id` to select an exact mounted hierarchy; queries with neither selector require one mounted live stage. Preview copies and detached cached stages cannot satisfy them. Preview focus
does not select a query's document. An explicit document query uses the
canonical stage owned by its Editor preview lease, even when that standalone
preview has no simulation scene root. Metadata-only requests (`position:false`)
may use the exact current prepared snapshot under the shared stage-read contract. Material, transform and geometry-bound
reads therefore follow the same projected document generation. A cached stage
without a scene root or preview lease is not a live owner. It reads explicit
composed paths and
returns each prim's composed `active` state plus structured reports for
topology/relationship expectations, reciprocal
mount metadata, joint bodies/axes/optional authored frames, rigid-body/joint
coverage, and mass/inertia plus explicit collider coverage. Its
`explode_plan` returns non-mutating local preview deltas for the existing USD
preview/transform boundary; it does not author transforms or create a second
selection or journal. Callers supply the assembly manifest and expected
targets, so missing metadata fails visibly instead of being inferred from
names. `collision_bounds: true` exposes the shared composed whole-assembly
for placement and inspection; a null envelope means visual-only geometry,
whereas malformed collision data is an error. Raycast wheels are not listed as
rigid bodies: only actual movable bodies are checked for joint coverage.
For a selected prim that needs one explainable record, add `topology: true` to
the same `QueryUsdPrim` request. The result is scoped to the nearest composed
`PhysicsRigidBodyAPI` ancestor (or the selected prim when there is none) and
contains one `parts` list with `visual`, `collider`, `collision_enabled`,
`body_owner`, purpose, per-part geometry `bounds`, canonical local/world
transforms, the strongest source-layer stack head, and render/physics
material plus resolved shader paths. `joints` reports standard `*Physics*Joint`
and `Physx*Joint` body targets in that scope. `diagnostics` keeps malformed
collision/material/topology facts visible; a missing bounds value is not
silently replaced with a guessed box. The top-level `projection` and
`binding` objects show composed document/live-stage generation and the same
USD visual/physics projection markers used by the existing `BindingStatus`
surface. The walk is opt-in because it scans the composed prim inventory; it
does not create a second scene graph or selection store.
For a single asset-level physicality decision, `physicality_report` accepts an
explicit manifest whose entries choose `physical` or `visual-only`. Physical
entries delegate to the existing body/joint and collider/mass reports; a
visual-only entry requires a reason and is rejected when the shared composed
collision query returns an envelope. Duplicate paths, unknown roles, missing
prims, and incomplete coverage are visible structured errors. This keeps the
asset policy reloadable in Rhai without adding a second geometry reader or
Rust-side intent registry.
For components created by an external USD tool or edited directly in USDA, use
`assembly_audit::standard_component_report(doc, manifest)` as a read-only
compliance check. The manifest names the exact root and parts and expected
standard `type_name`, shape, `UsdPhysics`, visibility, purpose, and
`UsdShade` material-binding facts. It reports missing or mismatched authored
facts without repairing them, guessing paths, or requiring a duplicate
component schema; run it before regeneration and before committing an external
edit.

Preview-only visual projection does not attach generic Rhai or builtin programs.
The authored runtime queue checks the full `UsdPreviewOnly` ancestry before it
projects a program from a prim; the domain projectors apply the same fence.
Composing a document containing executable program prims must not start their
behavior in an Editor preview. The `assembly_document_audit` fixture deliberately
previews its own program-bearing document to exercise this boundary alongside
independent same-path query results.

Joint diagnostics recognize the standard USD joint types explicitly. Only
revolute, prismatic and spherical joints have a primary axis; an omitted axis
on those schemas means X. Fixed payload adapters, distance joints and generic
`PhysicsJoint` contracts require no primary axis. A caller asking for one on
an axis-free type receives an error. The production `assembly_joint_audit`
scene covers these contracts and rejects invalid types, axes, body targets,
required missing frames and reversed limits.
`QueryUsdPrim` reads quaternion attributes through the shared `UsdRead::quat_d`
reader and returns `[w, x, y, z]` in authored USD coordinates. It preserves
float, double and half quaternion opinions instead of reporting them absent.
These type and axis semantics follow the
[OpenUSD joint schema](https://openusd.org/release/api/usd_physics_page_front.html).

Selecting a composed USD Physics joint in the Editor exposes its authored
`localPos0`/`localPos1` fields in the Inspector. The focused USD preview draws
each available frame as an amber anchor with red/green/blue XYZ arrows and
connects both anchors, so changing a local position has immediate visible
feedback on the selected bodies. These markers are preview-only: they read the
projected body transforms and never create runtime Avian joints. Position edits
remain canonical typed `ApplyUsdOp` journal operations with generation checks,
undo, and reprojection; invalid non-finite values are rejected in the Inspector.

The companion `assembly_ui` tool library is presentation policy over the same
typed boundary. Its templates describe the registered `editor` perspective,
Twin browser, USD prim tree, USD viewport, Connections canvas, Inspector, and
Environment panel ids, plus the existing animation, mount, review, and
persistence sections/workflows. `open_session` takes an explicit
`UsdPreviewId`/`DocumentId`/edit target, then uses `ActivatePerspective`,
`OpenUsdPreview`, and the typed `FocusUsdPreview` boundary; opening the preview
also exposes and focuses its primary view tab. It does not create a second
layout, document binding, selection store, or editor state. Mount and review
remain Inspector sections, animation remains an Environment section, and
persistence remains the existing lifecycle commands and File menu rather than
a fabricated panel. Agent workflows therefore use the same presentation and
authoring surfaces as a human without introducing another UI runtime.

`assembly_ui::panel_templates(preview, doc, edit_target)` returns nine
descriptors. Each contains the explicit session handles and a capability list;
section descriptors identify their owning panel, while the persistence
descriptor contains no panel id because save, Save-As, discard, and close are
document commands. `open_mount`, `open_review`, and `open_animation` focus the
owning existing panel. `assembly_ui::open_session` returns these descriptors as
`templates` so an agent can choose the next human-visible surface without
guessing panel ownership.

For a lander edit, open the lunar-base Twin, take the USD `DocumentId` from
`ListOpenDocuments`, inspect the composed lander and resolve its legal authored
target, then open one explicit preview:

```rhai
let before = assembly_edit::describe(doc);
let target = assembly_edit::resolve_target(doc, "/Lander", "@root@");
let ui = assembly_ui::open_session(preview, doc, "@root@");
let plan = assembly_edit::propose(
    doc,
    "Assembly",
    "Adjust lander pose",
    inspected_typed_ops,
    before.generation,
);
```

Here `inspected_typed_ops` is the exact `UsdOp` plan built from composed
inspection. Review it in the Inspector, commit it only after the visible
checkpoint, then inspect the affected composed paths using the returned
generation. If the edit is a mount, submit the reflected `AttachSpec` to
`assembly_edit::attach_component` instead; it must contain the inspected
component, socket, plug, joint, frames, and explicit ownership paths. The
preview handle and document handle stay explicit throughout; the example does
not infer a lander from a name or entity count.

For a multi-asset assembly, open each source document independently and use
one preview lease per document. A single document change that moves several
known prims is one typed change set with the generation read immediately
before authoring:

```rhai
let first = assembly_edit::describe(lander_doc);
let payload_before = assembly_edit::describe(payload_doc);
assembly_ui::open_session(lander_preview, lander_doc, "@root@");
assembly_ui::open_session(payload_preview, payload_doc, "@root@");
let ack = assembly_edit::batch(
    lander_doc,
    "Place inspected payload components",
    [
        #{ SetTranslate: #{ edit_target: "@root@", path: lander_path, value: lander_translation } },
        #{ SetTranslate: #{ edit_target: "@root@", path: second_lander_path, value: second_lander_translation } },
    ],
    first.generation,
);
let payload_unchanged = assembly_edit::sync_document(payload_doc, payload_before.generation);
```

The two translated paths are inspected paths owned by `lander_doc`;
`payload_doc` remains an independent preview/document session and is not
silently merged into the lander. For a real mount, use `AttachComponent` with
the reflected explicit spec so USD authors the reference, placement, joint,
frames, and occupancy as one validated operation. If either document changes
between inspection and the edit, the generation precondition rejects the
stale request and the workflow must inspect again.

`keyframe` and `remove_keyframe` expose the existing reversible
`SetTimeSample`/`RemoveTimeSample` primitives to agents. The Editor Inspector
uses those same primitives for a selected prim's current pose, while the
Environment panel's `ControlAnimation` transport plays and scrubs the
result. The document authoring owner adds a missing xform channel to
`xformOpOrder` as part of the first keyframe, so a keyed pose is a valid USD
transform rather than an unattached attribute.

### Proposal review and conflict contract

`CreateUsdProposal` is the safe plan boundary for human and agent tooling. It
requires an explicit `UsdEditScope` (`SourceAsset`, `Assembly`, or
`InstanceOverride`) and the document generation the author inspected. The USD
owner validates every typed operation against a cloned `UsdDocument`, checks
the scope against authored composition arcs, and stores only the typed plan in
the session review resource. No authored layer, preview stage, journal entry,
or undo group changes during proposal creation or review.

`InspectUsdEditSession` exposes the proposal's typed operations, affected paths,
layer revision, origin identity, validation diagnostics, and review state.
`ReviewUsdProposal` mutates only that state: mute, unmute, or reject. Commit is
the explicit merge boundary. `CommitUsdProposal` rechecks the parent
generation, root-layer revision, document origin, external file watermark,
scope, and typed validation, then calls the existing grouped USD operation
path. The accepted plan therefore becomes one ordinary journal change set and
one document undo unit. A mismatch leaves the plan in `Conflict`; there is no
automatic rebase, source overwrite, or second history stream. Closing or
discarding the document clears its pending review plans.

The browser row reflects modified, review, muted, and conflict state from this
document-scoped resource. `SaveDocument`/`SaveAsDocument` remain explicit
persistence commands; proposal commit never writes a file implicitly.

For callers that want a repeatable checkpoint, the built-in Rhai
`editor_workflow` tool composes the existing inspect, projection, document-lint,
and save commands. `after_edit(doc)` is called explicitly after a reviewed
apply/commit and returns a retryable projection result until the document's
current generation is projected and linted. The Twin setting
`usd.editor_autosave` is opt-in: an omitted setting or `false` keeps authored
autosave off and returns `save_required`; only `true` permits `SaveDocument`.
Runtime overlay persistence remains an independent setting and path. The
coordinator owns no document state, watcher, timer, or writer, and never saves
an older generation.

### Interactive headful authoring

The agent-and-human authoring workflow is defined by the
[`edit-usd-assembly` skill](../../skills/edit-usd-assembly/SKILL.md). Assembly
edits start in a windowed production `target/debug/luncosim --api PORT`
session; `--offscreen` and `--no-ui` are not substitutes for this workflow.
The user sees the focused `UsdPreviewViewId` and its parent `UsdPreviewId`
while the agent uses the same typed
commands or the built-in `assembly_edit` Rhai library. After each coherent
change, the agent checks the command acknowledgement and generation, reads the
affected composed prim, captures and inspects a screenshot, and presents the
result for user feedback before another material edit or final save. A missing
display is an explicit workflow blocker, not a reason to bypass the visible
preview.

Interactive authoring does not permit direct USDA writes, ECS mutation, guessed
document/layer/prim identities, or an assembly-specific state path. The existing
document registry, OpenUSD composition, typed `UsdOp` journal, preview session,
mount validators, and explicit `SaveDocument`/`SaveAsDocument` commands remain
the only owners.

The production acceptance fixture is
`assets/scenes/tests/editor/assembly_editor_proposal/assembly_editor_proposal.usda`; its Rhai observer drives
the same proposal/query/commit surface and verifies non-mutating review,
journal undo/redo, and stale-conflict rejection. The existing
`assembly_workflow` fixture remains the catalog attach/save/reload regression.

The generic `physics_acceptance` Rhai tool provides reusable evidence checks for
contact geometry, joint separation, measured motion, settling, and system
readiness. It consumes the existing physics telemetry and diagnostic queries;
fixtures supply their own thresholds and vehicle-specific composition stays in
the Twin.

## Mount and attach contract

A reusable component declares a plug frame. A host applies
`LunCoMountHostAPI` and explicitly lists its socket prims in
`lunco:mount:sockets`; socket paths and attachment-joint paths are relationship
data, not naming conventions. Detection is by the applied LunCo mount schemas,
not by loose attribute names or a required grouping prim.

```usda
def Xform "Base" (
    prepend apiSchemas = ["LunCoMountHostAPI"]
)
{
    rel lunco:mount:sockets = [</Base/Interfaces/wheel_fl>]
    def Xform "Interfaces" {
        def Xform "wheel_fl" (
            prepend apiSchemas = ["LunCoMountSocketAPI"]
        )
        {
            uniform token lunco:mount:socket = "wheel"
            uniform token lunco:mount:joint  = "revolute"
            token lunco:mount:axis = "X"
            double3 xformOp:translate = (1.2, -0.3, 0.9)
            uniform token[] xformOpOrder = ["xformOp:translate"]
        }
    }
}

def Xform "Wheel" (
    prepend apiSchemas = ["LunCoMountPlugAPI"]
)
{
    uniform token lunco:mount:plug = "wheel"
    rel lunco:mount:frame = </Wheel/Interfaces/hub>
}
```

The attach flow is:

1. Read the composed socket or the component asset's `defaultPrim` plug.
2. Resolve the plug-to-socket placement and rotation in the host's local frame.
3. Lower `AttachComponent` to `AddPrim`/reference, transforms, the typed joint,
   and authored joint relationships. The author supplies an explicit joint leaf;
   the lowering records it on the child through
   `lunco:mount:attachmentJoint`.
4. Apply the complete operation set through the USD command's one journal change
   set (`ApplyUsdOps`).

Program attachment follows the same author-once rule. `AttachProgram` validates a
complete `ProgramAttachSpec` and lowers it to one USD change set. An empty port
contract is source-only; it is not silently treated as a running cosim model.
The author must add explicit scalar ports and connections before expecting live
value exchange. The palette, `assembly_edit` tool, HTTP API, and Assembly editor all call
this same command.

`AttachSpec::from_mount` and `resolve_mount_placement` own the frame math;
`attach_component_ops` owns the USD lowering. `AttachSpec` has no independent
joint-anchor input: the lowering always derives `physics:localPos0` from the
single placement and authors `physics:localPos1` at the part origin. Direct and
socket attaches therefore share one author-once rule; the editor must never
copy a transform number into a second joint field.

The same frame contract supports retrofit snap for an already referenced part:
the inspector re-authors its transform and joint anchor without re-referencing
the asset. The command owner validates the host body, socket schema, accepted
kind, joint/axis contract, relationship, asset plug, and occupancy; invalid
frames fail closed in the frame resolver and are reported to the author. Socket
occupancy is authored as `lunco:mount:part` in the same attach change set, and a
stale request is rejected before any child is lowered.

`DetachComponent` is the inverse assembly action. Rhai or the editor submits an
explicit `component_path`, `joint_path`, and, for socket attachments,
`socket_path`. Rust verifies the recorded relationships, layer ownership, and
incoming relationship blockers, then lowers socket clearing plus joint and
component-subtree removal through the same one-change-set boundary. It never
guesses a joint from a component name and never silently deletes external
Modelica/electrical/data links. Undo restores the complete topology.

## Connection authoring workspace

The existing Connections panel has three presentations over one scoped composed
graph. **Topology** shows models and cross-prim wiring. **Interface** browses one
model's independent input, output and acausal lists, with each endpoint's exact
peers and USD type. **Bindings** provides virtualized, searchable rows, including
same-prim mappings and edges inside collapsed groups. The **local bindings**
count opens those mappings directly; it does not infer a computational
dependency between a model's input and output columns. Scope and descendant
disclosure retain their existing hierarchy contract.

Individual cards retain a local-binding count while those mappings are
summarized, so an input without a drawn wire does not appear silently unused.

`SetConnectionSource` selects the live scene or focused USD document through the
same command used by the native source picker. `SetConnectionWorkspace` selects
`topology`, `interface` or `bindings` and controls
local-wire disclosure, live values and observed-change highlights for the exact
view identity. These transient choices and connection-editor drafts live in the
existing source-leased `UsdCanvasSessionState`. Retired sources release them.
The scene resource and preview/document teardown keep identical prim names in
different sources isolated.

Port dragging (`ConnectConnectionPorts`), the Interface **Connect** action and
the Bindings endpoint pickers share the diagram's endpoint/type validation and `connect_op` lowering.
The connection form opens on request, including from a port or binding row,
so it cannot consume the list viewport before an edit starts. Endpoint captions
retain their owner prefix and property suffix, with the full copyable identity
in their hover details. Disconnect uses the existing edge-sink lowering and preserves unrelated source
connections, including reciprocal acausal properties. **Replace existing sources**
is explicit. All mutations dispatch `ApplyUsdOps` with the exact document
generation and edit target. **Save USD**, **Undo USD** and **Redo USD** use the
canonical source document; they remain independent of layout history.
During a card drag, the diagram element refreshes the wires as soon as the
cards move. Cancelling the drag restores the cards and their wires. Wire bends
are generated geometry and the wires remain selectable; `InspectRuntimeUiDiagrams`
reports them. `MoveConnectionNodes` saves the moved cards and groups as one
undoable layout edit.
The Bindings form dispatches typed `ApplyConnectionBinding` with exact endpoint
keys, the inspected `source_generation`, and an optional original binding.
Its draft keeps those identities through layout and disclosure refreshes.
An authored USD revision invalidates the draft before it can be applied.
**Apply edit** removes that exact original and installs the new endpoints in
one USD journal batch. Changing a source on the same sink preserves its other
sources; changing a target clears the old sink. An edit that selects an already
connected source coalesces the existing connection. Missing originals and stale
source generations reject without mutation. The command retains the caller's
context through `ApplyUsdOps`, so completion is the USD owner's terminal result.
Endpoint selection is explicit user intent; shared type/direction validation,
operation lowering and journal application remain Rust mechanisms.
The optional Inspector stays closed until requested, including in narrow docks.
Changing the Interface model synchronizes the shared USD selection.
The live **Edit connections** entry passes its stable source URI to
`OpenUsdSourceDocument`. That owner admits Twin URIs through `load_source_uri`
before its existing file worker runs, retaining the exact mounted lease through
document preparation. Retired or unmounted sources reject instead of resolving
through a different Twin.
**USD properties** opens the existing inspector. **Edit Modelica model** uses
`OpenConnectionNode` and its existing `diagram.open.plan` source/editor policy.
The approved Modelica facet passes its exact asset URI and optional authored
class to `OpenModelicaSource`. The standalone USD co-simulation owner also
uses this selection when admitting and compiling the source. Registered asset
URIs admit their identity through
`load_source_uri`, then resolve through `SchemeRegistry`
on the existing file worker and install through the same file-document
admission as native paths. A Twin URI must still resolve to its captured Twin
lifetime. It does not introduce another parser, source buffer or Modelica editor.

`diagram.layout` also owns per-node presentation decisions. Its immutable
`program_facts` include exact attached program paths and source identities.
The optional `local_bindings_as_rows` boolean requests same-prim causal mappings
as rows, while `icon_program` selects one exact Modelica facet for an authored
icon. Rust validates both result types and the selected facet before applying
the complete layout. The installed Rhai policy summarizes local mappings and
selects an icon only for an unambiguous Modelica facet. Grouping and language
accents stay in their existing Rhai policies. A user can explicitly reveal local
wires without changing topology. The full scene retains these edges; the drawn
and hit-test scene omits summarized wires, so invisible loops cannot intercept
input. Policy installation, Application/Visualization/Preparation worker context,
revision fencing and failure semantics are shared with the existing layout owner.
The production policy test is `assets/scripting/tests/test_diagram_layout.rhai`.

Modelica's existing asynchronous source asset prepares authored class `Icon`
facts from the same parsed source revision as its interface. Connections resolves
source assets through the stage asset owner and selects the exact authored
`subIdentifier`, or the source owner's selected class. Asset events refresh the
source-leased icon cache. `lunco-modelica-icon-ui` turns it into a picture
of the diagram with the active schematic palette; USD port anchors and program
identities remain visible. Rumoca resolves inherited icon graphics within the
loaded source, using the same projection as the Modelica editor. A class without
available graphics keeps its standard card. Its texts are left out; the card's
own title names it.

Live connection inspection joins the authored property pair and its exact stage
owner to `UsdWiredConnection`. It reads `ConnectionBinding`, `PortHolds`,
`CosimDiagnostics` and `PortRegistry` at the resolved runtime endpoints, including
output forwarding and child ports. The bounded 10 Hz producer runs only for a visible live
scene view. Port samples and units are requested only for visible rows, model
ports or selected wires; no USD traversal or backend reads occur in paint.
States distinguish document-only, structural, unprojected, pending, bound, held
and failed links. Missing samples stay unavailable. Values at the source and
target are independent, preserving unit conversion, transforms and fan-in.
Highlights require an observed source-value change while the authoritative fixed
clock advances, a bound edge and no overriding input hold. They stop during
pause/hold and do not encode physical flow, packet traffic or transfer rates.
Document previews never borrow a live scene's samples. The production driver is
`scripts/api/test_connection_workspace.py`; verdicts are authored in
`assets/scripting/tests/test_connection_workspace.rhai`.

## Diagram grouping

Connections groups are view projections over composed USD, owned by
`lunco-luncosim-edit-ui::connection_canvas`. The optional Application policy
`diagram.group.plan` receives immutable component types, attached program source
identities, exact typed ports, topology and standard `Usd.CollectionAPI` membership.
It returns disjoint `{id, label, members}` groups. The installed
`diagram_groups.rhai` prioritizes collections, repeated connected branches, then
identical component families; shared buses and explicit system terminals remain
outside inferred branches. Rust validates the partition and consumes it through
the existing bounded, revision-fenced layout worker. Policy errors are reported
in Recent events; usable manual groups survive and other cards use normal layout.
Closing/replacing a source discards its group projection with the owning session.

Expanded groups have frames and draggable headers. Double-clicking a frame
collapses it; double-clicking a summary expands it. Prim double-click retains
USD system/source navigation. The Groups menu supports manual grouping of selected
prims, disclosure, ungrouping and disabling grouping in the current named view.
Group moves persist every member placement in one undoable view-document edit.
Collapsed summary ports each retain one exact original USD endpoint: authoring,
disconnect and endpoint inspection resolve that identity before generating USD
operations. Internal and self connections remain in the full graph and contribute
to the summary counts. Expand a group to connect an additional member port or drop
an asset onto an exact prim. The diagram query reports the full topology and the
number of rendered edges separately.

Existing `.lunco-view.toml` documents persist independent manual membership,
collapsed/excluded group identities and the grouping switch per named view.
Automatic membership stays derived from topology and Rhai policy. Corrupt group
entries are skipped with warnings while usable placements and other groups are
retained; absent optional group fields mean enabled grouping with no overrides.
No grouping metadata or layout is written into USD. Production policy verification
is `assets/scripting/tests/test_diagram_groups.rhai`;
`assets/scenarios/tests/diagram_groups.rhai` verifies live disclosure, full link
counts, group displacement, missing-member rejection and undo. The persistence adapter's
focused test covers partial corruption and round-trip recovery.

## Measurement and review evidence

Human review does not need a vehicle-specific measurement component or a Rust
CAD layer. The built-in `authoring_measurements` Rhai library evaluates
caller-supplied distance and collision-extent requirements through
`QueryUsdPrim`. Each result retains the exact subjects, document identity,
canonical frame, units, expected value, tolerance, method, and source; the
aggregate report includes every check and exposes only failed or unavailable
checks as findings. A missing subject, missing collision representation, or
unsupported unit is therefore an explicit unavailable result rather than a
passing default.

The Editor's **Authoring Review** panel is the human consumer of the existing
runtime owners. It keeps selection, control authority, and camera target
separate, presents retained runtime diagnostics with one-click subject
selection where a live projection exists, and toggles the existing diagnostic
visual leases for joints, frames, mass, forces, wheel forces, and collision
geometry. It does not infer authored dimensions or create a second diagnostic
store. Candidate diffs, grouped findings, authored provenance, and exact
preview navigation remain Rhai/typed-query policy and use the same
document/path identity tuple.

## Physics invariants

- A movable mounted part needs a rigid body and a joint. A nested visual or
  collider must not silently become an unconnected body.
- `UsdPhysics` owns bodies, joints, frames, limits, and drives. The Assembly editor only
  authors those facts; Avian is the runtime projection.
- A component may be reusable only when its default prim, units, mount contract,
  and physical ownership are explicit.
- A parser pass is not an acceptance test. New attach or mount behavior needs
  composition tests, op-lowering tests, and a production scene run.

## Remaining design work

1. Keep source topology and named view definitions in their respective document
   journals. Record node placement on gesture completion, not every drag frame.
2. Keep per-document `DocumentHost` undo authoritative for `Ctrl+Z`. Reserve
   the twin journal's broader undo manager for a separate future twin-wide or
   cross-author command; never wire both to one undo verb.
3. Reduced-coordinate articulation and large assemblies need their own physics
   contract. Mount frames make an assembly authorable; they do not replace a
   solver model for a coupled articulated system.
4. Validate the complete user path against the production binary: open a Twin,
   attach or snap a component, attach a source-backed program, inspect the
   composed joint and ports, save, reload, and confirm the body remains stable.

See [`clean-architecture-and-usd-standards.md`](clean-architecture-and-usd-standards.md)
for the standard-schema gate and
[`50-usd-driven-visuals.md`](50-usd-driven-visuals.md) for reusable visual
components.
