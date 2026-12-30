# Seams with their own rules

Read the section of the seam that you change. The table of all shipped seams is in
[hook-policies.md](../../../docs/architecture/hook-policies.md#seams-and-what-they-decide).

## Twin lifecycle: `twin.lifecycle`

Runs as `Twin/Lifecycle` with the mounted Twin's id as generation and no elapsed clock: startup and reload in
`Start`, asset events in `Event`, teardown in `Stop`.

- It returns ordered `{command, params}` actions. Rhai chooses what to load and in which order; each domain owner
  validates paths and works asynchronously.
- `assets_mounted` brings `scene_override` and `scene_loading`. Open an explicit override exactly once. When
  `load_default` is false, do not open the manifest default.
- A malformed plan queues nothing. A rejected command is reported and later actions continue.
- A workspace without a Twin uses the application policy for explicit scene selection only.

Details: [Twin lifecycle](../../../docs/architecture/hook-policies.md#twin-lifecycle).

## Asset menus: `application.asset.lifecycle`

The asset layer sends loading and changed events after its reads, with `asset_root_uri` and one record per
[declared document](../../../docs/architecture/13-twin-and-workflow.md#declared-documents).

- Select a record by `role`, check its `kind`, parse it with `parse_json(text)` and return a `menus` tree.
- When a scene has loaded, the event carries its `path` and `root_prim`. Return the dataset ids whose text the
  scene needs in `dataset_text_artifacts`. A requested dataset that cannot be read is reported.
- `SceneTransitionStarted` retires pending reads.

## Physics admission: `physics.initialization`

A discrete decision per body or assembly, in `Twin/Lifecycle/Preparation`, without a clock sample. `accept` keeps
the authored pose, `pause` disables the assembly and takes it out of scene readiness, `reject` keeps it held. A
policy never moves a pose. Read the measured `penetration` from the facts when it is present.

## Scene admission: `usd.scene_composition`

Called after structural projection and before the simulation hold is released, only when the layer closure has
unresolved arcs. `reject_scene` tears the partial scene down. The missing-arc warning belongs to the loader; the
admission decision belongs to this policy. Keep both.

## Cameras

- `camera.scene_avatar` decides only whether a scene without an authored avatar gets a transient one, and its
  bindings as `[intent, port, factor]` rows. The rig has no USD prim and is never saved. Camera selection is a
  separate decision.
  Verify with and without an authored avatar:
  [`scene_avatar_presence.rhai`](../../../assets/scenarios/tests/scene_avatar_presence.rhai), run in your own window
  with the exact `doc_id` and `authored_avatar_path` (unit for a transient avatar).
- `camera.follow` runs once per presented frame. An invalid answer holds the camera and reports `camera-follow`.
  Contract: [camera follow policy](../../../docs/architecture/camera-follow-policy.md).

## Perspectives: `workbench.perspectives.twin`

A Twin ships its own layouts with this hook; the application uses `workbench.perspectives.defaults`. Both return
arrays of layout maps. Fields: [perspectives](../../../docs/architecture/11-workbench.md) and the
[tutorial](../../../docs/tutorials/05-twin-perspectives.md).

- Find panel ids and instance kinds with `InspectWorkbench`. Do not guess them.
- Start every title with one icon glyph and a space (`◉ View`, `⚒ Build`), also for a hidden perspective,
  because View → Perspectives lists it. Use a plain symbol from the fallback font `fonts/DejaVuSans.ttf`, not a
  colour emoji; check it with `fc-query`, because a missing glyph shows as a box. Use one that no other
  perspective has.
- Change only the title. The `id` keeps the user's saved layout.
- Verify an accepted plan, a rejected plan, an explicit reset and a Twin replacement in the application.

## Recipe planning: `assets.process.plan`

This is not an installed policy. An `Assets.toml` recipe names a hashed Rhai file and entry; the asset owner calls
it once per preparation on a worker with immutable `plan`, `settings`, input hashes and processor facts. It sees
no World and no clock. Heavy work stays in native operations, WESL, Modelica or an external stage. Test that a
code change invalidates the artifact and that a failure does not replace the old one. Contract:
[Rhai planning hook](../../../docs/architecture/asset-processing.md#rhai-planning-hook).
