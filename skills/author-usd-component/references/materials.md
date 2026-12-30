# Materials

Read this for textures, transparency, unlit surfaces, custom shaders or a
procedural sky.

## UsdPreviewSurface inputs

Read: `diffuseColor`, `emissiveColor`, `metallic`, `roughness`, `normal`,
`occlusion`, `opacity`, `opacityThreshold`, `ior`, `clearcoat`,
`clearcoatRoughness`, `useSpecularWorkflow`, `specularColor`.

**Textures** use `UsdUVTexture` with `inputs:file`, `wrapS`, `wrapT` and
`inputs:sourceColorSpace`.

- UVs always come from the mesh's `primvars:st`. A `UsdPrimvarReader_float2` or
  `inputs:st` has no effect.
- Metallic and roughness must read **one** picture: roughness from `outputs:g`,
  metallic from `outputs:b`. Two pictures or other channels are rejected with an
  error.
- A textured input ignores its constant value.

**Transparency:** `opacity < 1` or a connected `inputs:opacity` blends;
`opacityThreshold > 0` masks.

## Symbols and glow

- A symbol that ignores light, normals and shadows: apply `LunCoSurfaceAPI` to
  the gprim and author `bool lunco:surface:unlit = true`. Do not imitate it with
  emission.
- A thing that really emits light uses `inputs:emissiveColor`; otherwise keep it
  black.
- `lunco:surface:additive` is only for additive glow surfaces.
- A see-through volume around the camera or around other volumes needs
  `token lunco:surface:drawOrder = "behind"`, or it can cover the flames inside
  it. See [see-through surfaces](../../../docs/architecture/50-usd-driven-visuals.md#see-through-surfaces).
- The air of a body comes from `LunCoAtmosphereAPI`; a volume on
  `outputs:volume` stands in it without more.
- Route points already have an asset (`lunco://markers/route_point.usda`); its
  trigger is a separate overlap-only prim. See
  [waypoints](../../../docs/architecture/waypoints-in-usd.md).

## Custom WESL

Bind it on a standard `Material` → `Shader`:

```usda
def Shader "Surface"
{
    uniform token info:implementationSource = "sourceAsset"
    uniform asset info:wesl:sourceAsset = @lunco://shaders/strut_glow.wesl@
    float inputs:load_frac = 0
}
```

- Bind a complete shader with an `@fragment` entry. A library module such as
  `pbr_lit.wesl` is a render error.
- A value that follows the simulation is a connection on the **geometry**, and
  the Shader declares the same input with its resting value. See
  [driving a parameter](../../../docs/architecture/shader-layers-and-params.md#driving-a-parameter-from-the-simulation)
  and [`visualize-physics-with-shaders`](../../visualize-physics-with-shaders/SKILL.md).
- `//!@capability lunco.shadow-receiver.surface.v1` is a promise about every
  directional shadow lookup in the fragment, not a property of a PBR import. Add
  it only when the shader meets the
  [receiver contract](../../../docs/architecture/render-decoupling.md#directional-shadow-receiver-raster-bounds).

## Procedural sky

Use the pattern of `lunco://components/environment/starfield_sky.usda`: an `Xform` with
`MaterialBindingAPI`, its `Material`, and `LunCoProceduralSkyAPI`. It makes no
mesh. A textured environment light is a `UsdLuxDomeLight`, a different thing.
