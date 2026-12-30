# Twins, caches and datasets

Read this when an asset lives in a Twin, comes from another Twin, or is downloaded.

## Files of another Twin

```sh
luncosim twin add ../griffin                 # local folder
luncosim twin add https://github.com/OWNER/REPO --version 1.2.0
luncosim twin fetch                          # download what twin.lock names
luncosim twin update                         # take newer files
luncosim twin status --json                  # what is used and what is wrong
luncosim twin override NAME FOLDER           # a local folder, on this computer only
luncosim twin pin NAME                       # replace a local folder by its pushed commit
```

The scene then uses `twin://<name>/<rel>`. Never copy the file or write a path that
leaves the Twin. A Twin with dependencies cannot be hosted, `ExportTwin` packs only its
own folder, and the browser build does not read dependencies. Manifest keys and rules:
[Twins use other Twins](../../../docs/architecture/13-twin-and-workflow.md#twins-use-other-twins).

## Addresses

`twin://<source-identity>/<rel>` is what scenes and commands use. A source without a
UUID takes its identity from its display name, so renaming it changes the address. The
mount address inside is private and changes; never store or build it. See
[source URIs](../../../docs/architecture/55-scene-addressing-and-roots.md#3-stable-source-uris-and-internal-mount-leases).

## Datasets

Declare every downloaded or processed artifact in the Twin's `Assets.toml`. The entry
selects one owner:

| Entry | Owner |
|---|---|
| default | Twin cache |
| `shared = true` | shared cache of the user |
| processed, `output_root = "twin"` | the Twin's own folder |

A file missing at its owner is an error there; no other copy is searched. A path that is
not declared is read from the Twin folder only.

Downloads start only on request: Settings ▸ Data & libraries, the Twin Browser, a
command, or, for scripts and agents before a test:

```sh
luncosim datasets list --twin DIR
luncosim datasets fetch --twin DIR
```

See [assets manager](../../../docs/apps/assets-manager/README.md#datasets-of-a-twin).

## Photographic terrain detail

Declare the scan maps in `Assets.toml`. Author `detail_albedo_map`,
`detail_normal_map` and `detail_surface_map` with their metre scale and linear mean
luminance. Detail normals are tangent-space; DEM normals and site rasters keep their own
frames. See
[surface detail](../../../docs/architecture/terrain-layered-rendering.md#physical-scale-surface-detail).
