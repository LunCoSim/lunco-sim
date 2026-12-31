# Downloads, consent and required data

Contracts: [publication](../../../docs/architecture/asset-processing.md#publication-and-readiness),
[scene requirements](../../../docs/architecture/asset-processing.md#scene-requirements-and-admission).

## How it works

- Opening a Twin reads its manifest. What the scene needs downloads by itself if each file has
  `https` and a `sha256`; so declare the hash. Without it the dialog waits for the user. `auto = true` also
  downloads what no scene needs. Files that are downloaded and not prepared are prepared at the next start.
  Failed or cancelled work waits for the user. The rule is `assets/scripting/policy/dataset_start.rhai`.
- The composed USD decides what a scene needs. Do not add a second list to a manifest.
  `recommended` only orders optional content. `ListDatasets.required_for_scene` shows the result.
- Missing required data holds the simulation while the interface stays usable. Closing the dialog
  releases nothing. When the data arrives the terrain continues by itself, and the user's own pause
  stays.
- A USD layer can be a dataset too, for example binary CAD geometry that is not kept in Git: set
  `dest` to the path that the scene references, with `sha256`. The first opening waits
  for it and shows the progress.
- Code that chooses a URI while it runs calls `assets::require(uri)`. The reply means accepted, not
  ready: use the data after `DATASET_INSTALLED`, through its normal loader.
- Every texture that a startup material binds needs its artifact, also with weight 0.
- Scope names are `engine` or `twin:<identity>`. Closing a Twin cancels its jobs.

## A download or bake fails

1. Copy the message from the panel or the `DATASET_FAILED` event. It names operation and paths.
2. Compare `inputs`, `inputs_ready` and `state` in `ListDatasets`. With `inputs_ready` a retry prepares
   again without a new transfer.
3. Windows: check write and delete access, then Protection History in Windows Security. For a sharing
   or lock error close the program that uses the path, then choose Retry.
4. If the message names a recovery folder, keep it until the old bundle is restored.

## Acceptance drivers

Each needs `LUNCOSIM_BIN`, your own free port and a new output folder. Look at the captures as well.

| Changed | Driver |
|---|---|
| What a scene needs, cancel, checksum error, retry | `scripts/api/test_scene_asset_requirements.py --port <p> --output <dir>` |
| Cache routing and `output_root` | `scripts/api/test_asset_pipeline.py` (`--griffin <Twin>` adds terrain) |
| Dialog with real pointer input | `scripts/api/test_dataset_provisioning.py` with `--summer-zip` and `--griffin-zip` |
| First start of the school Twin | `scripts/api/test_school_asset_preparation.py --twin <root> --output <dir> --port <p>` |

A Linux run does not certify Windows file replacement or a macOS build.
