# Terrain in USD

Author through the USD document tools. Look at an existing terrain scene of the Twin for exact paths.

## Material

Bind the terrain to a standard UsdShade network. Asset paths are relative to the scene.

```usda
def Xform "Terrain" ( prepend apiSchemas = ["LunCoTerrainAPI"] )
{
    string lunco:assetMode = "layered"
    rel material:binding = </Traverse/Looks/TerrainLook>
    # dem, overzoom, rocks … layers as children
}

def Material "TerrainLook"    # under /Traverse/Looks
{
    token outputs:surface.connect = </Traverse/Looks/TerrainLook/Surface.outputs:surface>

    def Shader "Surface"
    {
        uniform token info:implementationSource = "sourceAsset"
        uniform asset info:wesl:sourceAsset = @lunco://shaders/terrain_layered.wesl@
        uniform asset info:wesl:vertexAsset = @lunco://shaders/terrain_geomorph.wesl@  # streamed terrain only
        asset inputs:albedo_map  = @terrain/<site>/materials/textures/albedo.png@
        float inputs:weight_albedo = 1.0
        asset inputs:normal_map  = @terrain/<site>/materials/textures/normal.png@
        float inputs:weight_normal = 0.5
        asset inputs:mineral_map = @terrain/<site>/materials/textures/slope.png@
        float inputs:weight_mineral = 0.0
    }
}
```

- Roles: `albedo`; `normal`; `surface` (R roughness, G AO, B rock density); `mineral`, drawn unlit after
  lighting so that a slope or class drape stays readable in shadow.
- `assembly_builder::lunar_albedo_material_plan(...)` returns the standard edits for a baked albedo and
  normal. Submit them with `assembly_edit::batch` or `propose`.
- `terrain_layered.wesl` is the material for authored DEMs. `terrain_shadow.wesl` is an explicit choice for
  terrain without one, never an automatic replacement. Read
  [layered terrain](../../../docs/architecture/terrain-layered-rendering.md) before you add a shader.
- A missing stage gives a diagnostic and an unbound material. A connected map input is skipped.
- Baked derived maps fill only slots without an authored map. They are optional and never hold the ground.
- For several sites put these inputs in a terrain variant and test the composed variant.

## Layers

- `rocks`: `lunco:layer:density` is per hectare. `lunco:layer:regionM` limits the half-extent; 0 covers all.
- `dem`: `int lunco:layer:colliderDepth = 8` and `int lunco:layer:colliderResolution = 49` set the contact
  lattice, independent of the graphics preset. For terrain width `W` the contact spacing is
  `W / (2^colliderDepth * (colliderResolution - 1))`. Overzoom craters with a radius below two spacings are
  missing from contacts; from six spacings they are complete. Compare downward `Raycast` hits (non-solid,
  sensors excluded) with `TerrainHeight`.
- `dem`: leave `lunco:layer:colliderRing` unset. `false` builds one collider of the whole map at every open, which
  takes about a minute for 2000 x 2000 heights; the log and the loading notice then name the setting and the map's
  size. It is built in a scene without bodies too: a body can be spawned later, and rays need the ground.

## Small craters that a wheel feels

```usda
uniform token lunco:layer = "fine_craters"
float lunco:layer:maxFeature = 12.0     # radii in metres; 0 or unset takes the default
float lunco:layer:minFeature = 0.05
float lunco:layer:density = 0.6         # chance per cell of a size class
float lunco:layer:amplitude = 0.05      # hummocks between them; -1 for none
double2 lunco:layer:clearFrom = (0, 0)  # strip without craters above clearMaxFeature
double2 lunco:layer:clearTo = (40, 0)
float lunco:layer:clearRadius = 3.0
float lunco:layer:clearMaxFeature = 0.4
int64 lunco:layer:seed = 7
```

One function gives picture, mesh and contacts. Contacts hold a crater fully from a radius of six contact
spacings. The log says when drawn craters are missing there and how far to raise `colliderDepth`. Change
`fine_craters.rs` and `fine_craters.wesl` together. The renderer keeps the drawn craters in textures around
the cameras (`crater_page.wesl`) and fills them again after `ReloadShader`. Gate: `scenes/tests/fine_craters.usda`.
