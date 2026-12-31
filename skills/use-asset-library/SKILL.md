---
name: use-asset-library
description: >
  Find, place and reference files of the LunCoSim asset library under `assets/`:
  shared parts, WESL shaders, Modelica models, Rhai scripts, `lunco://` and
  `twin://` addresses, spawn palette entries, Twin datasets, the web manifest.
  Use for "is there already a part for this", "where does this file go", "my
  reference does not resolve", "add a shader", "it is not in the spawn palette",
  or "who uses this asset" before editing a shared one. Not for writing the
  component's USD (author-usd-component) or pre-flight checks (validate-assets).
---

# Use the asset library

A part, vehicle, material, subsystem model or mission script is a file under
`assets/` that the engine finds at run time. If you are about to add a Rust struct
for one rover, habitat or shader, add a file instead.

Look first. The maps are [`assets/README.md`](../../assets/README.md) (where files
go, canonical entry points) and
[`assets/components/README.md`](../../assets/components/README.md) (parts,
reference roots, placement).

| Read | When |
|---|---|
| [Twins, caches and datasets](references/twins-and-datasets.md) | using files of another Twin, declaring a download, Twin cache questions |
| [Asset readers in Rust](references/asset-readers.md) | changing code that reads, lists or addresses assets |
| [56 — asset resolution](../../docs/architecture/56-asset-resolution-and-cache.md) | the full resolution contract |

## Where things live

| Folder | Holds |
|---|---|
| `components/` | reusable parts, by domain |
| `vessels/` | whole vehicles: rovers, landers, satellites, balloons, spacecraft |
| `structures/`, `props/` | surface installations; simple objects |
| `scenes/` | loadable stages, `scenes/tests/` for test scenes |
| `models/` | Modelica (`.mo`) |
| `scenarios/` | Rhai bound to a prim as a program |
| `scripting/` | Rhai modules: `lib/`, `prelude/`, `policy/`, `tools/` |
| `shaders/`, `materials/` | WESL; shared USD materials |
| `starters/<name>/` | complete Twins that `CreateTwin { starter }` copies; each passes its own `luncosim test-twin` |

Requirements (`.sysml`, `.kerml`) live in the Twin that owns them.

USD owns assembly and wiring, Modelica continuous models, Rhai scenario and policy.
Put a generic plan or check in `scripting/tools/`, a Twin-specific one beside the
Twin.

## Shared parts

Check these before you build a mechanism, a plume, dust or a sky. Each folder's README
says what to set and what to connect.

| Need | Part under `components/` |
|---|---|
| Hoist on a gantry, sliding door, telescopic mast, folding ramp | [`mechanisms/`](../../assets/components/mechanisms/README.md) `cargo_hoist`, `sliding_door`, `telescopic_mast`, `folding_ramp` |
| Engine with valves and chamber; bell and exhaust; exhaust without air | [`propulsion/`](../../assets/components/propulsion/README.md) `pressure_fed_engine`, `rocket_engine_visual`, `vacuum_exhaust` |
| Dust without air; dust and steam under a jet; entry glow; tank fog; vent puff; vent on a flying hull | `environment/` `vacuum_dust`, `ground_cloud`, `entry_glow`, `tank_fog`, `vent_puff`, `vent_plume` |
| Sky; local gravity and Sun or target direction | `environment/` `starfield_sky`, `catalogue_sky`; `probe` |
| Convex hull of an ellipsoid; lunar soil values | `collision/ellipsoid_hull`; `terrain/soils/lunar_regolith` |
| Battery, solar panel, radio, dish, camera, headlight | `power/`, `comms/`, `cameras/`, `payload/`, `lights/` |

For a mechanism, command `Motor.command` and wait for `Motor.reached`, not for a
time: a heavier load takes longer. Its weights, frictions and inertias are examples;
set those of your load. Variant `shape = "none"` leaves drawing and contact shapes to
the vehicle.

Two wiring rules:

- **Environment values come from a separate probe prim**
  (`components/environment/probe.usda`). Never declare `gravity_accel` or a target
  direction as a consumer's own output and wire it back. The probe publishes the Sun
  as `sun_direction_x/y/z`; another target is a `LunCoSightLine` child that
  publishes `direction_x/y/z`.
- **Pointing dish:** reference `comms/antenna_tracking.usda` and connect the direction
  to `AntennaTrackerController.inputs:target_mount_x/y/z`. `comms/antenna.usda` is
  passive geometry. The scene chooses the target.

## The `lunco://` scheme

`lunco://<rel>` is `assets/<rel>` of the running installation, then the shared asset
cache. `LUNCO_ASSET_ROOT` overrides the root; an invalid override stops with an error.
`twin://<source-identity>/<rel>` is a file of an open Twin; take that address from
the scene inventory instead of building it.

**A bare relative path resolves against the folder of the file that contains it.**
That is why a shared asset with bare paths breaks as soon as a Twin uses it.

```usda
# library file: works wherever this file is mounted
prepend references = @lunco://components/power/battery.usda@

# file beside this one
uniform asset info:sourceAsset = @./gnc.rhai@

# wrong: leaves the admitted root
prepend references = @../../components/mobility/wheel.usda@
```

- `./` and `../` belong to the contributing layer and must stay inside its root.
- Rhai `import` takes the same addresses, or a path relative to the script. It must
  be a literal; a computed import is refused.
- To use a file of another Twin, declare that Twin with `luncosim twin add FOLDER` and
  reference `twin://<name>/<rel>`. Do not copy the file. See
  [Twins and datasets](references/twins-and-datasets.md).

## Map dependencies before editing USD

A shared asset has users you do not see. Record the scene, instance path, defining
layer and prim, selected variants, protected behavior and the roots you searched.

1. **Forward:** follow references, payloads and sublayers from the scene to the
   layer that defines the fact. Check the composed instance for stronger opinions.
2. **Backward:** search from **each file you might change**, shared materials and
   shaders included.

```bash
git grep -nF 'components/mobility/hub_cover.usda' -- '*.usda' '*.rhai' '*.json' '*.toml'
git grep -ohE '@[^@]+@' -- assets/vessels/rovers/skid_rover.usda | sort -u
"$LUNCOSIM_BIN" --validate <changed file> <each consumer>
```

3. Repeat for every file that turns up, until you reach scenes, lessons
   (`assets/tutorials/catalog.json`) and Twins.
4. Follow the selected variants and subtrees only. A scene that references one
   subtree of another does not use the rest.

Example, First Drive: `tutorials/catalog.json` → `tutorials/sandbox/first_drive.usda` →
`vessels/rovers/skid_rover.usda` → `components/mobility/…` → tires, hub covers →
`materials/vehicle_finishes.usda` → `shaders/`. One hub cover edit reaches every rover,
every lesson with a rover, and Twins.

Text search misses binary layers, computed names, spawns by catalog ID and Twins
outside this checkout. Say so in your result. A passing preflight does not replace the
[dependency checks](../validate-assets/SKILL.md#check-usd-dependencies). Then
[choose the edit scope](../author-usd-component/SKILL.md#choose-the-edit-scope).

## Make a part spawnable

Write the file with [`author-usd-component`](../author-usd-component/SKILL.md). Then,
on the stage's `defaultPrim`, apply `LunCoCatalogAPI` and author
`lunco:spawnable = true` (default false). On any other prim the palette does not see
it.

- ID = file stem, name = its title case, description = `doc`, category = the parent
  folder. Do not put a category into the file name.
- New files are found automatically. After an edit send `RescanSpawnCatalog` and read
  the log for unreadable assets.

## Add a shader (`.wesl`)

Put it in `assets/shaders/`; `RescanShaders` reads edits again. In a Twin or in the
editor use the returned `source_uri`, and edit an existing shader through its
document. Bind it on a `Material`, not on the geometry:

```usda
def Material "Hull"
{
    token outputs:surface.connect = </Looks/Hull/Shader.outputs:surface>
    def Shader "Shader"
    {
        uniform token info:implementationSource = "sourceAsset"
        uniform asset info:wesl:sourceAsset = @lunco://shaders/rover_hull.wesl@
        float inputs:wear = 0.2
        token outputs:surface
    }
}
```

The parameters are the fields of `struct Material` at `@group(2) @binding(0)`, at most
512 bytes, of type `f32`, `i32`, `u32` or `vec2`–`vec4`:

```wgsl
struct Material {
    //!@engine display_color
    display_color: vec3<f32>,
    //!@ui 0.0 1.0 "Wear"
    wear: f32,
    //!@default accent_color 0.17,0.17,0.17
    //!@ui color "Accent"
    accent_color: vec3<f32>,
}
```

| Directive | Effect |
|---|---|
| `//!@engine <name>` | the engine fills the field |
| `//!@ui …  "Label"` | editor control: `color`, `int min max`, `min max`, or free |
| `//!@default <name> <v>[,<v>…]` | value when nothing else supplies one |
| `//!@capability …` | what the shader needs; see the shader document below |

- **Input names are the WESL field names, in snake_case.** `inputs:starDensity` for a
  field `star_density` does nothing.
- **Colour:** author `color3f[] primvars:displayColor` on the geometry. The shader reads
  it through `//!@engine display_color`. An authored `inputs:display_color` wins, but
  hides the colour from other USD tools. Use `inputs:` for accents, wear and dust.
- **Engine fields** are one registry, `crates/lunco-materials/src/engine_params.rs`. A
  name that is not in it warns and takes its `//!@default` or zero. A shader that uses
  a terrain or Sun field is not offered for props (`not prop-pickable`), because it
  would render black there.
- **A value from the simulation** is a connection on the geometry, and the `Shader`
  declares the same `f32` input with its resting value. Lints:
  `shader-prim-wire-unread`, `shader-parameter-wire-undeclared`. See
  [shader layers and parameters](../../docs/architecture/shader-layers-and-params.md#driving-a-parameter-from-the-simulation)
  and [`visualize-physics-with-shaders`](../visualize-physics-with-shaders/SKILL.md).

## Add a Modelica program (`.mo`)

Write the model with [`run-modelica`](../run-modelica/SKILL.md). Attach it with
`AttachProgram`, which adds the source and its ports. When a model does nothing, check:

1. `info:sourceAsset` is typed `asset`, never `string`. The extension selects the
   language.
2. The prim declares `inputs:` or `outputs:`. Without them it is source only and is
   never stepped.
3. `lunco:program:realtimeSafe = true` when it drives a force or torque on a
   client-predicted body. The default is false, and the wire is refused.

Then read `CosimStatus` and `GetBrokenConnections`. Electrical, thermal and fluid parts
are solved as one model per connected network; do not attach one program per part.

## Web build

Native builds list the folder. The web build reads `manifest.json`, which
`./scripts/build_web.sh build luncosim` writes with the same scan
(`build_asset_manifest`), and takes part and scene descriptions from `usd_catalog.json`
(`build_usd_catalog`). There is no separate command; rebuild after adding a file.

A binary the package must contain needs a `bundle` target on its `Assets.toml` entry. A
missing or incomplete one fails the build. Planet imagery, external models and source
libraries stay downloads on request.

## Do not

- Reference a shipped asset by a bare relative path.
- Add a second folder scan, extension list, downloader or resolver.
- Assume the web build has a new asset before you rebuilt it.
