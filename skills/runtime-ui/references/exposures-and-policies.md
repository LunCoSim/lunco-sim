# Exposures and projection policies

The contract is in
[Publish capabilities](../../../docs/architecture/runtime-authored-ui.md#4-publish-capabilities).
Add a producer only when no port, exposure or signal already has the value.

## Write a producer

```rust
let mut ui = exposures.writer("mission-status");
ui.visible(has_mission);
ui.property("title", mission_title);
ui.property("state", state_label);
```

- The namespace names a capability that HTML, egui, the API and scripts share. Do not
  build a registry for one widget or a `domain_to_view` layer.
- Schedule it behind `lunco_exposure_core::publication_due()` for live values (at most
  20 Hz), or `lunco_exposure_core::republish_when!(NAMESPACE; ResourceA, ResourceB)`
  for values that come from resources. Do not write your own timer or change check.
- Create `EngineExposures` and caches with `AppSceneExt::init_scene_resource`. A
  surface lives as long as its scene. An application producer calls
  `retain_across_scenes(namespace)`; never do that for a namespace that can hold Twin
  values. A change-gated producer that survives must publish again once its namespace
  is empty after a reset. Remove a namespace with `remove_surface` when its source is
  deleted or renamed.
- Keep invalidation domains apart: motion must not rebuild static topology. Cache
  USD-derived membership by the stage revision; do not rescan prims at publication
  rate.
- Rust that needs a surface's rectangle reads `lunco_ui::RuntimeUiSurfaceRects`.

## Reuse the common publications

| Need | Read |
|---|---|
| Engine and physics health | `engine-health` namespace |
| Command and REPL timing | `application-cadence` namespace |
| Participant state | `PortRegistry`; `participant_status_counts` for summaries, `participants` for details |
| Loading reason | `simulation_progress` fact |
| Why a coupled subject stopped | `pause` fact (`condition`, `detail`), not a model's failure output |
| Coordinates | `coordinates` fact from `SurfacePoseQuery` |
| Selected camera | `get_exposure("camera-status", ...)` |

Do not read `DiagnosticsStore`, an Avian timing query or a private owner from a HUD.
Labels such as "WAITING FOR TERRAIN" belong to Rhai.

Coordinates are IAU/WGCCRE body-fixed latitude, longitude and height above the mean
sphere. Do not label them `MOON_ME` or `MOON_PA`, and do not replace a missing height
with world Y. Without a site anchor the mode is world metres.

## Projection policy

`runtime.ui.surface` is one Rhai entry that returns
`#{visible: bool, properties: map}`. It gets one immutable snapshot and runs on a
worker.

- Do not split visibility and properties into two hooks. Do not pass the whole fact map
  to by-value helpers.
- A new identity starts hidden and `pending`. `failed` shows an owner error without
  partial properties and recovers only when source or identity is replaced.
- Never use UI completion timing in a simulation decision.
- `possessed` needs local control and `always` needs an available subject, also while
  loading. So an unpossessed HUD stays hidden at startup.
- Author surface fields on a prim with `LunCoUiSchemaAPI`. A live edit refreshes the
  exposure and does not restart the scene.

A file-backed `LunCoPolicy` uses `info:sourceAsset`; remove its inline
`info:sourceCode`. Write a policy with `SetRhaiPolicy` or one `ApplyUsdOps`, not with
parallel edits of its fields. Check the installed hook and its result, not only the
saved USD.

## Order of style application

Runtime styles are taken over after HUI Build and exposure projection and before HUI
Style, all in `Update`. Flair's Prepare set runs in `PostUpdate`, so an ordering edge
to it from `Update` does nothing. When you change this, run the unit test
`hui_rebuild_preserves_retained_runtime_styles_only` and look at a template reload, a
stylesheet reload and a scene restart. A surface whose gate turns off must lose its
root even when its mounted marker is stale.

## Verify

```sh
python3 scripts/api/test_runtime_ui_preparation.py --port <free-port> --log target/ui-preparation.log
python3 scripts/api/test_runtime_ui_preparation.py --port <free-port> --windowed --log target/ui-preparation-windowed.log
python3 scripts/api/test_runtime_policy_transaction.py --port <free-port> --log target/ui-policy.log
./scripts/run_scene_tests.sh --no-build --exact lander_controls -j 1   # hidden before possession, visible after
```

For a recording, check the required surface in an encoded trial with live data. The
surface must have consumed an exposure snapshot; it must not wait for equality with a
later global revision.
