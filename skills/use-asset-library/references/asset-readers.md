# Asset readers in Rust

Read this when you change code that reads, lists or addresses assets. The contract is
[56 — asset resolution](../../../docs/architecture/56-asset-resolution-and-cache.md);
this page says which function to call.

| Task | Use |
|---|---|
| Native app entry point | `lunco-assets-runtime::run_asset_app`. It keeps the file watcher receivers alive through teardown; do not add a shutdown delay or disable hot reload |
| Engine root and read roots | `lunco_assets_core::assets_dir_abs()`, `engine_asset_read_roots()`; propagate the error |
| Twin cache path | `lunco_assets_core::twin_cache_dir`; never join `.cache` yourself |
| Address algebra | `lunco-assets-path` |
| Catalog and web manifest | `discovery::scan_library`, extensions in `MANIFEST_EXTS`. An invalid inventory is an error, not an empty catalog |
| Installed source stores | `lunco_assets_core::inventory_files`, `library_read`, `library_open`. Only absence permits another root |
| Modelica packages | `models::package_files`, `models_package_root_path` |
| Picture or resource named by a document | `lunco_assets_core::registered_read`, `lunco_ui::ResourceAddresses`, `lunco_ui::RuntimeUiImages`; links dispatch `OpenAssetResource` |
| CLI input | `resolve_asset_input` |
| Synchronous Twin bytes | `TwinReadScope` captured from `TwinRoots` |
| Dataset state and commands | `lunco_assets_datasets::DatasetRegistry`; retry policy in `DownloadSettings` of `lunco-settings` |

Rules that hold for all of them:

- Schemes are registered in `crates/lunco-assets-runtime/src/asset_sources.rs`. Do not
  add one for a file type.
- Load Twin assets only after `TwinAssetMounted`; the manifest routes are read
  asynchronously.
- Keep native paths in native spelling. Convert with `file_path_to_uri` and
  `file_uri_to_path`; `#`, `%`, spaces and Unicode are literal in file names. Compare
  native identities through `lunco-storage`, never by lower-casing or by operating
  system. Resolve `..` through storage before you make a URI.
- Pass the stage's actual asset path and the current `TwinRoots` to the
  [native admission](../../../docs/architecture/55-scene-addressing-and-roots.md#native-payload-and-source-admission),
  keep its `Result<AssetPath>` through the load, and attach glTF labels separately. Do
  not register an unrestricted `file:` source to make a fixture load.
- Read, list and prepare on a worker, then use snapshots.
- Catalog membership never limits loading a file by its address.

Verify through the production app: a file name with URI characters, a rejected foreign
or closed mount, and replaced content after a reload. For Modelica resources run
`scripts/api/test_asset_resources.py`.
