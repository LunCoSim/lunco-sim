# Dataset consent surface

`asset-consent` shows the progress of the scene's data and asks for what cannot start by itself. `startup-assets` shows desktop startup
downloads. The pipeline is in
[asset processing](../../../docs/architecture/asset-processing.md#desktop-startup-assets).

## Rules

- The Rhai policy `assets.provision` returns each row: `download_status`,
  `preparation_status`, `detail`, `source_url` and actions. Rust publishes typed worker
  snapshots. Templates never read files. The Data & libraries settings page uses the
  same policy.
- `assets/scripting/policy/startup_assets.rhai` chooses the startup datasets, and `dataset_start.rhai`
  what downloads or prepares without a request.
- Use `DatasetScope::id()` as the selector in `ListDatasets`, row actions and
  `assets::request_required`: `engine` or `twin:<source_identity>`, where a Twin with a
  UUID is `uuid-<simple-uuid>`. Never use a display label.
- Only composed scene dependencies (`required_for_scene`) are mandatory. A dataset the
  `readiness.presentation` policy marks optional opens no prompt.
- Dismissing the prompt keeps the scene held and neither starts nor stops a transfer. Work continues in
  the background and completion stays visible. A manual pause must survive. Another
  scene can still be opened; the held load then ends.
- Show phase, bytes, speed and retry. An unknown length is not zero progress. Verified
  files stay available while they are rebuilt. Keep retry and cancel.
- Admission of a click checks source and owner lifetime, not loading status, so the
  controls work while loading is held.
- Order unfinished work before ready rows, and use compact finished rows.

## Verify

1. `assets/scripting/tests/test_download_policies.rhai` and the editor
   scene `presentation_readiness/runner.usda` (`presentation_readiness.rhai`), including an
   invalid scope and request.
2. `scripts/api/test_scene_asset_requirements.py --exercise-controls`: enter logical
   coordinates from the captured screenshots, then replay them with
   `--clicks clicks.json`. Commands alone do not prove button input.
3. Check missing, downloaded but unprepared, failed and ready views. Check that Rebuild
   runs the stage and Reload scene follows readiness.
4. Cold cache, failure and retry, dismissal during work, and a cached relaunch. Open a
   Twin during a cold start: its required data must come to the front, and the startup
   card must return with current progress.
5. Replace the Twin and check that its scope is retired.
