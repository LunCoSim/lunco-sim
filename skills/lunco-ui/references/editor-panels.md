# Editor, inspection and diagram panels

## USD previews and selection

- `UsdPreviewId` is the key of an editor session. Keep its tree, canvas, Inspector
  data, authored layer and generation apart from other sessions. Views
  (`UsdPreviewViewId`) share the projection but have their own camera.
- Select by path with `SelectUsdPrim` and the focused preview. Never resolve a USD
  path across the live scene and previews: the same path can exist in both.
- The live scene owns selection until the focused preview has a mounted stage. A
  text-only preview leaves live selection active. A mounted preview keeps its
  selected paths through reprojection.
- The preview is an image from an offscreen camera. Its exact image rectangle is the
  only source for target size, picking and gizmo mapping; the panel rectangle also
  contains the toolbar. While a gizmo handle has the drag, the camera must not pan.
- `UsdPreviewRenderBudget` limits visible targets. Hidden cameras stay inactive.
- A private viewport mount retires at `DocumentClosed` or with its last preview.
  Closing a preview must not unregister a shared workspace mount.
- Inspector drafts pin document and preview. A scene reload keeps drafts of surviving
  previews. Queued gestures and menus pin the committed scene generation.
- Creating a stage publishes `UsdDocumentReady`, so an untitled document opens in its
  own preview even with no live scene. It does not mount the Twin's default scene.

## Prims, Entities, Ports and Scene Files

- **Prims**: Visible, Invisible and Contour send `SetUsdPrimDisplayMode`. A new
  primary selection opens its ancestors and scrolls to it; a stable selection leaves
  manual scrolling alone.
- **Entities** follows `SceneMountState::active_root` through the `UsdSceneRoot`
  ancestry helper, across nested grids. Extra mounts and render-only previews are not
  included. Clear the tree when the active Twin closes.
- **Ports** (`port_inspector`) hands over rows of open branches only, so only visible
  values are read, and lists at most 500 ports of a search. `port_details` sets and
  releases the chosen port. Read ports with `PortRegistry::entity_port_infos`.
  Invalidate cached metadata with `PortBackend::topology_key` and
  `PortTopologyRevision`; a scene revision or entity count is not a topology signal.
- **Scene Files** reads the published `SceneFileView`. One bounded worker prepares
  it. Keep valid rows during a refresh, clear them on a scope change, and show
  errors without retrying. Closing the active Twin cancels the task, the queued
  request and the refresh at once. The closure rules are in
  [document identity](../../../docs/architecture/16-document-identity-and-collaboration.md#dependency-closure-separates-asset-traversal-from-usd-interpretation).
- Spawning checks the Twin root the asset was discovered in. Checking only the file
  path loses the Twin's references and hides valid parts.
- Camera names come from
  `lunco-usd-bevy::camera_switch::camera_display_labels` everywhere. The full USD
  path stays the identity.

## Authoring review

`authoring_review` shows evidence only. Keep `selected`, `controlled` and the camera
target as separate rows, and never infer control from selection. Diagnostics show
producer, severity, subject and message. The checkboxes use `DiagnosticVisualStore`
leases. Measurements, tolerances and grouping stay in Rhai.

For a reusable assembly, follow
[`edit-usd-assembly`](../../edit-usd-assembly/SKILL.md). A panel never writes files
directly and never becomes a second owner of a session.

## Behaviour Editor and shaders

- Shader create and import return a stable `source_uri`; use it to apply the shader.
  An existing file rejects without being replaced.
- Behaviour Editor keeps Apply pending until the USD owner completes
  `SaveScenario`. `InspectBehaviourEditor` shows drafts and compile state.

## Modelica diagram

`modelica_diagram` lives in the model tab: look in
`assets/ui/modelica_diagram.{html,css}`, gestures in `modelica_diagram_action`
(`assets/scripting/tools/runtime_ui.rhai`), rows and pictures in
`canvas_diagram/publish.rs`.

- **Wires** hides the wires of the tab, for the pointer too. The model is unchanged.
- For a clean demonstration set `DiagramPresentationSettings.show_controls` to false
  (Appearance page). Do not remove wires or buttons. Restore it afterwards.
- Semantic zoom (`ConfigureDiagramPresentation { semantic_zoom: true }` or the
  Appearance page) replaces an icon by its nested diagram as you scroll in. Nested
  previews are read-only; double-click opens the definition.
- Diagram text has its size in diagram units. Do not set a font size that follows the
  zoom.

## Vehicle trails

Trails are render history, not UI state. The contract is
[motion trails](../../../docs/architecture/50-usd-driven-visuals.md#motion-trails-are-bounded-physics-history).

- Read solved wheel contacts after `WheelRaycastResultsSet`. Do not derive a track
  from root motion, wheel roll, controls or a planned route.
- Missing support ends a stroke. Clear history on a frame change and at
  `SceneTeardown`.
- Use the full physical wheel width. The optional `JointedWheelTire` must not gate
  history.
- `VehicleTrailSettings.max_points_per_wheel` limits history. Terrain subdivides; it
  never shortens a lane. A budget error is terminal.
- Verify with `InspectVehicleTrail` (`annotation_edits` counts consumed updates), the
  editor scene test `vehicle_trail_contact`, and a screenshot of a long curved path
  in the target scene.
