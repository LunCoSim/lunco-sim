# Shader looks: dynamic parameters and texture layers

> Status: Active · Audience: contributors giving something a custom shader look

How to give something a custom shader look in LunCoSim — what a parameter is, what a
texture layer is, when to spend a **channel** instead of a **slot**, and how to get
higher quality in some places than others.

Companion to [`render-decoupling.md`](render-decoupling.md), which explains *why*
appearance is stated as data instead of as a material.

---

## The two halves

| | what it is | where it lives | how many |
|---|---|---|---|
| **Parameter** | a scalar/vector uniform the shader reads | one opaque 512-byte uniform block | up to 128 `f32` scalars or 32 `vec4`s, subject to layout alignment |
| **Texture layer** | a raster the shader samples | a bind-group entry | **15 named roles** |

Parameters are cheap and open-ended. **Texture and sampler bindings are the scarce resources.** Most
"I need another layer" instincts should be spent on a *channel*, not a slot — see
[Spend a channel before a slot](#spend-a-channel-before-a-slot).

---

## Parameters are an open set — Rust hardcodes none of them

A shader declares its own parameters in its `struct Material` block, with ranges,
defaults and widget hints in `//!@` annotations. Rust reflects that into a
`ParamSchema` at load time. **Adding a parameter means editing a `.wesl` file. It
never means editing Rust**, and the Inspector picks it up automatically, because it
derives its sliders from the schema instead of a hand-written list.

```wgsl
// assets/shaders/my_look.wesl
struct Material {
    //!@ range(0.0, 1.0) default(0.35) name("Dust density")
    dust_density: f32,
    //!@ range(0.0, 64.0) default(8.0)
    clump_scale: f32,
    tint: vec4<f32>,
};
@group(2) @binding(0) var<uniform> material: Material;
```

Set them from Rust by **name**:

```rust
use lunco_materials::{ShaderLook, ParamValue, TextureLayer};

let look = ShaderLook::new("shaders/my_look.wesl")
    .with("dust_density", ParamValue::F32(0.35))
    .with("clump_scale",  ParamValue::F32(8.0))
    .with("tint",         ParamValue::Color(Vec4::new(0.6, 0.6, 0.62, 1.0)));

commands.spawn((Mesh3d(mesh), look, Transform::from_translation(p)));
```

That is the whole API. You never touch `Assets<StandardMaterial>`, and the crate you
write this in does not link `bevy_pbr`. `lunco-render-bevy` binds it.

For a runtime-authored look, read static values through `values()` and change them
with `set_value`; the setter updates the cached port-shape identity only when a
parameter name is added. USD-driven values use `ShaderLook::live()`, a shared
`PortMap<Option<ParamValue>>` with slots seeded for connected names. Compiled wires
resolve those slots once and update them directly; empty slots remain stable until
the first sample, and live samples do not rehash authored names.

The shader-port declaration owner borrows the same `ShaderLook` while resolving
its input slot. Live ownership, type, bounds and metadata are still validated by
the shared port registry on every transaction. These fixed-step consumers live
in `lunco-usd-sim-shader` and `lunco-materials`; both use optimization level three
in the regular development profile, with development checks retained. No shader
wire is skipped or moved to a different clock.

Parameter spelling is owned by `lunco_materials::naming::to_snake_case`, shared
by USD material projection, live authoring and the render binder. It returns
`Cow<str>`: canonical names borrow their input, while changed camel/Pascal-case
spellings allocate one normalized string. Consumers borrow during lookup and
call `into_owned` only when storing a name. Runtime ports use exact keys from
`ShaderLook`, published by `ListPorts`. Geometry connections and commands must
use those WESL keys so wiring, holds and admission retain one input identity.
Named declaration, metadata, resolution and reads use that same exact name.
Named and resolved scalar reads share the live-slot reader and widen integer samples
directly to `f64`; only writes to explicitly typed, driven `F32` parameters
narrow at the validated GPU boundary. A driven name without a typed value is
not a writable scalar declaration.
Admission checks the authored type. The exclusive commit replaces the live
sample even when that previous override has a different type; a sample does
not redefine the authored input contract.
Scene-property named declarations use their existing slot resolver and check
native component ownership without sampling field values. Full port inspection
still enumerates the owner's complete light/transform schema. Value reads and
write-time metadata/bounds validation keep their own existing boundaries.

### Authoring a parameter in USD

When a `ShaderLook` is backed by an authored USD material, a parameter edit
belongs to the bound `UsdShade.Shader` prim's `inputs:<name>` attribute. The
editor and `SetObjectProperty` share the bound-Shader resolver: it follows the
composed `material:binding` network, uses the existing composed `typeName`
without collapsing USD roles or array shape, validates the USDA literal, and
authors a typed `UsdOp`. A missing input uses the canonical scalar/vector type
of the reflected `ParamValue`. Geometry `primvars:` are reserved for standard
`UsdGeom` primvars such as `primvars:displayColor`; they are not a generic
shader-parameter namespace.

An interactive edit changes the live look only. It is checked against the
parameters the shader declares, so it is refused while the source is still
loading, and an entity with a shader reads every appearance name, `base_color`
included, as a shader parameter. The gate `live_appearance` checks these edits
in a window.

The uniform block is deliberately **opaque**: the same 512 bytes are reinterpreted by
each shader through its own `struct Material`. That is what makes the parameter set a
property of the *asset*, not of the engine. A name that is not in the schema is
dropped at pack time with a warning — it is never silently mis-packed into a
neighbouring field.

### Driving a parameter from the simulation

A value that follows the simulation is a connection on the **geometry**, and the
`Shader` prim declares the same parameter with its resting value:

```usda
def Shader "Surface"
{
    uniform token info:implementationSource = "sourceAsset"
    uniform asset info:wesl:sourceAsset = @lunco://shaders/strut_glow.wesl@
    float inputs:load_frac = 0
}

def Cube "Strut" (prepend apiSchemas = ["MaterialBindingAPI"])
{
    rel material:binding = </Looks/StrutMat>
    float inputs:load_frac.connect = </Lander/Leg.outputs:load>
}
```

- A material is shared by all the geometry that binds it, but a driven value
  belongs to one prim. The driven prim therefore gets a private material, and
  nothing reads a simulation connection on the `Shader` prim itself.
- The `Shader` prim must declare the parameter. `inputs:` is also the spelling
  of every simulation port, so a name that only the WESL file has is not a
  shader drive.
- The input on the geometry has the WESL name (`load_frac`, not `loadFrac`), and
  the parameter is an `f32`.

`luncosim --validate` and `ValidateAsset` report what breaks these rules:
`shader-prim-wire-unread` names the geometry to put the connection on, and
`shader-parameter-wire-undeclared` names the declaration that is missing. The
gate `shader_wire_lint` covers both.

### Linked vertex stages share the material ABI

`ShaderLook::vertex_shader` is an optional second stage of the same material, not a
second parameter block. Both stages read `@binding(0)` from the one 512-byte block;
the fragment stage's reflected schema is the layout that gets packed. A linked vertex
shader must therefore declare the same `Material` fields, order, and WESL types as its
fragment shader. The terrain pair (`terrain_layered.wesl` + `terrain_geomorph.wesl`)
uses one canonical fragment and a vertex-only geomorph stage; the cross-shader
contract test guards the required ABI at that stage boundary.

For USD-authored terrain, the Shader prim owns the selection:

```usda
uniform token info:implementationSource = "sourceAsset"
uniform asset info:wesl:sourceAsset = @lunco://shaders/terrain_layered.wesl@
uniform asset info:wesl:vertexAsset = @lunco://shaders/terrain_geomorph.wesl@
```

The second property is omitted when the default mesh vertex stage is sufficient.
Rust consumes the projected `ShaderLook`; it must not hardcode which terrain
fragment or vertex asset a scene uses. `info:implementationSource =
"sourceAsset"` is the standard UsdShade selector. The `info:wesl:sourceAsset`
spelling follows UsdShade's standard source-type convention; `vertexAsset` is a
LunCo renderer extension because UsdShade has no second stage selector. A
portable material can instead keep both entry points in one source asset and
use that same asset for both projected stages.

Shader source assets use `.wesl` and USD `info:wesl:*` properties. Imports
are native WESL module paths derived from asset identity, with relative imports
for neighbouring modules and Bevy's published package paths for engine modules.
Conditional source uses `@if` attributes; pipeline integers use `constants::NAME`.
Bevy's shader loader loads dependencies through the registered asset sources;
`lunco-assets-core` owns source identity and source-scoped path resolution.
There is no manifest-wide shader-module load or separate import registry.
Live source edits use Bevy’s asynchronous dependency preparation through the
same registered readers. The authoring owner publishes only the latest queued
edit for each asset, checks the captured Twin mount before publication, and
retires pending Twin work on `TwinClosed`. Explicit reload, replacement and deletion cancel a pending
source edit. Persisted shader creation uses the native asset loader.

The shared WESL frontend parses material structs and stage declarations without
`bevy_render` or a GPU. The live `ValidateAsset` query checks source syntax and
material facts. `luncosim --validate` also compiles every shader that the scene
names in `info:wesl:sourceAsset` or `info:wesl:vertexAsset`, without a window or
a GPU: `lunco-render-bevy`'s `shader_compile` links it with Bevy's own modules
and the definitions of a lit mesh, and checks the result with `naga`. A build
without the `ui` feature has no renderer and checks syntax only. Another
pipeline variant can still fail when it is drawn.

At run time Bevy's shader cache owns linking and pipeline specialization. When a
pipeline fails, `failed_pipelines` compiles its shader again through
`shader_compile` to find the source line, and reports the material once as
`shader-render` / `render-shader-stage` with file, line and reason, in the log,
`RuntimeDiagnostics` and Recent Events. An offline
recording ends with that error.

Stage selection is a positive contract, not a blacklist. A source asset used as
`sourceAsset` must declare a callable `@fragment` entry point. On `outputs:volume` it must declare the function `light_along` and
no `@fragment`; the renderer makes the fragment, and `--validate` compiles that fragment with the shader's
text. A shader that reads the scene's depth, or declares `light_along`, is refused on `outputs:surface`.
An optional `vertexAsset` must declare a callable `@vertex` entry point. One WESL module may
declare both stages and is valid for either role. The render binder validates
the requested stage after the asset is loaded. If
the contract is invalid, the owning material is rejected and a structured
`RuntimeDiagnostics` error is published. A rejected mesh is drawn in unlit
magenta, so that the fault shows in the picture too, until its shader is valid;
Rust does not guess another shader or source. An
authored Rhai policy may observe that diagnostic and explicitly author a
replacement or stop the scenario, so recovery remains visible and easy to
override rather than hidden in the renderer.

Shader-source preparation is asset-scoped in `lunco-render-bevy`. Its shared
`ShaderSourceCache` retains stage validation (including rejection), an optional
shared `ParamSchema`, and interface/default facts per shader asset. Binding,
replacement readiness, source-interface publication, and schema assignment use
that same cache. A tile changing its look only resolves the material and checks
loaded dependencies plus reflected-layout identity; it does not parse WESL.
The cache invalidates on Added, Modified, Removed, or Unused shader events,
after Bevy publishes asset events in PostUpdate and before the next owner Update.
LoadedWithDependencies does not change source facts. This is a render mechanism,
not a terrain or Twin policy hook: authored looks choose stages and parameters;
Rust validates the selected source and enforces render readiness.

Authored grayscale orthophotos are not intrinsic albedo: their broad brightness
field contains acquisition illumination and would be lit a second time by the
runtime. The native `lunco-assets-processing` processor therefore has a distinct
`kind = "albedo"` pipeline. It computes the low-frequency illumination field
from valid samples, removes that field, anchors the remaining local variation
at an authored neutral regolith value, and sRGB-encodes the resulting linear
material colour for the 8-bit PNG contract. The texture-role loader decodes
that image back to linear samples, and both terrain paths use the material
directly at `weight_albedo`; there is no shader-side orthophoto transfer or
second lighting compensation.

`kind = "map"` remains the generic percentile-stretched analysis/display
pipeline. It must not be bound directly as `inputs:albedo_map`. A calibrated
reflectance raster may use the `texture` pipeline instead, but its colour-space
contract must be declared by the authored asset. When `weight_albedo` is fully
authored, that raster owns terrain colour variation; the repeatable regolith
detail only modulates it around its mean, while normal, roughness, ambient
occlusion, and lunar photometry remain independent. Heavy
decode/filter math stays in the offline Rust asset pipeline; Rhai assembly
policy chooses the produced asset and authors the standard USD inputs.

The packed surface map's G channel is ambient occlusion. Both terrain paths
resolve it through `lunco::shaders::terrain_surface::terrain_surface_occlusion` and pass the
result to Bevy's `PbrInput.diffuse_occlusion` (the shared
`lunco::shaders::pbr_lit::lit_n_occluded` helper is used by the streamed path). AO is
therefore applied to indirect diffuse light only; it is not an albedo term and
must not be multiplied into the authored colour raster or direct sunlight.

`lunco-materials::LuncoImagePlugin` prepares filterable authored RGBA8
rasters inside the native asynchronous asset pipeline. `ShaderTexture` carries
either an owner-built `Image` or a typed `PreparedShaderImage` request for color,
scalar or normal filtering. Each role has its own native root type and labeled
image identity, so one source file can supply different roles without settings
races. Requests use native asset paths and `ImageLoaderSettings`; decoding stays
in Bevy's native loader. These typed loaders register no extensions and do not
replace ordinary image or glTF loading.

`ShaderTexture::load_raster` admits physical raster paths and returns a typed
error for container labels before issuing an asset request. USD shader admission
reports that error through its texture-source diagnostic. Importer-owned labeled
images bind through `ShaderTexture::Image`; their container loader owns decoding,
child publication and reload. The same native variant accepts complete generated
images.

The loader moves its owned decoded image to the async compute pool, awaits it
without occupying an I/O worker, and builds the complete chain
before publishing the source and its native child image. The render binder waits
for prepared sources and refreshes affected looks on asset events. Intent keeps
the root handle for reload provenance and native dependency lifetime. Reloads
publish complete chains through the same loading boundary; generated terrain
images already contain their chains and use the native-image variant directly.
Prepared child images use native `RenderAssetUsages::RENDER_WORLD`: GPU
extraction moves the texel vector and retains the descriptor/handle in the main
asset store. Shader and terrain-source readers require that metadata, not CPU
texels. Native source reloads supply a new complete vector. No resident-base
snapshot or mip worker is dispatched by the render binder.

Albedo, Mineral and ContinuationAlbedo filter in linear light; Surface and
ContinuationSurface average scalar channels; Normal averages and renormalizes
vectors. Requests select linear/trilinear sampling and the validated terrain
anisotropy profile. Height, ShadowCache and SurfaceAnnotations retain their
dedicated native-image access contracts. Compressed chains, arrays and other
formats retain their native layouts. Invalid RGBA8 pixels fail the asset load.
The shared `rgba8_mip_chain` evaluates the exact sRGB decode transfer once for
each of the 256 encoded byte values, preserving summation order and pixel bytes.

The shared CPU chain follows the GPU texture extent rule: every axis becomes
`max(1, floor(previous / 2))`. It must not use ceil-halving or merely clamp an
oversized level count, because the concatenated byte layout would then disagree
with the GPU subresources. Non-power-of-two authored and derived maps are valid
inputs and must remain renderable.

### Sharing, and how to not destroy it

Identical looks share **one** material and **one** bind group. The binder caches by
`ShaderLook::key()`, which quantises floats to 1e-4 so a rounding error cannot
silently mint a second material.

> **Vary a parameter per-instance and you get a material per instance.** That is a
> draw call and a bind group each. If instances must differ, **bucket** the value
> first — snap it to a small set — the way the terrain LOD path buckets its morph
> band and the rock scatter buckets its radius.

This is the single easiest way to accidentally destroy batching, and it is why the
key exists.

---

## Texture layers: fifteen named roles

```rust
pub enum TextureLayer {
    Height,
    Albedo,
    Mineral,
    Surface,
    Normal,
    TerrainRelief,
    ShadowCache,
    ContinuationAlbedo,
    RegionalAlbedo,
    ContinuationSurface,
    SurfaceAnnotations,
    DetailAlbedo,
    DetailNormal,
    DetailSurface,
    Displacement,
}
```

The material keeps one texture binding per role and four renderer-owned filtering samplers.
`TerrainRelief` uses the repeat sampler to address the persistent toroidal atlas.
Its typed RGBA8 mip-region patches go through `lunco-render::data_texture`,
with exact rectangle/level validation and ordered coalescing at extraction.
Only exposed chunks are uploaded; the CPU image shadow retains the same data
for ordinary image preparation. The sampling-window intent is published before
`ShaderLookApplySet`, and the render adapter uploads patches before drawing.


| Binding | Profile | Addressing | Anisotropy |
|---|---|---|---|
| 3 | Raster | Clamp | Rendering quality |
| 18 | Detail | Repeat | Rendering quality |
| 5 | Globe | Repeat U, clamp V | Rendering quality |
| 11 | Shadow cache | Clamp | 1 |

Height, surface annotations and displacement are read with `textureLoad`.
The render world caches the four samplers by the configured anisotropy.
A change to that setting invalidates prepared material bind groups; image
presence and image sampler descriptors do not select the material samplers.
The `shadow_cache_sampling` graphics fixture checks all four profiles against
known texel values outside the raster footprint, as well as shadow interpolation.

```rust
let moon = ShaderLook::new("shaders/terrain_layered.wesl")
    .with_vertex_shader("shaders/terrain_geomorph.wesl")
    .with_texture(TextureLayer::Albedo,  colour_mosaic)
    .with_texture(TextureLayer::Normal,  dem_normals)
    .with_texture(TextureLayer::Surface, packed_scalars)
    .with("dust_scale", ParamValue::F32(0.004));
```

This constructor is the generic intent API, not terrain material ownership. In
production, the terrain's standard USD `UsdShade` network authors the shader
source and its texture/parameter inputs; the USD projection publishes the same
`ShaderLook` consumed by the render binder. A command may supply an explicit
look for a tool-created terrain, but the streamed terrain path never selects a
shader in Rust.

The shader merges them. A shader that does not declare a binding is unaffected by
that layer being set (`None` binds Bevy's neutral image binding), so **one slot set serves
every shader** — you do not get a new material type per look.

---

## Spend a channel before a slot

**`Surface` is one texture carrying four independent scalar layers**:

| channel | layer |
|---|---|
| R | roughness |
| G | ambient occlusion |
| B | rock density |
| A | hazard |

That is the pattern. **A new *scalar* layer should take a spare channel, not a new
slot.** Four scalars for one binding is a 4× win on the scarce resource, and it costs
one texture fetch instead of four.

Reach for a new slot only when the layer is genuinely not a scalar — a colour, a
normal, something with its own format or filtering rules (`Height` is a slot precisely
because R32Float is non-filterable and cannot be packed with filterable data).

---

## Higher quality in some places than others

**This already works, and it needs no new machinery.**

Terrain is tiled (CDLOD), and **each tile carries its own `ShaderLook`, hence its own
texture handles**. So per-place quality is just: give the near tile a 2048² albedo and
the far tile a 256² one. Same 14 roles, different images, per tile. The `ShaderLook`
key includes the texture `AssetId`s, so the two tiles correctly get two materials —
and tiles at the same quality still share one.

That is the answer for "higher quality near the rover" and for "this landing site has
a real orbital raster, the rest of the Moon does not."

### Renderer-wide quality presets

The renderer-wide `RenderingQualitySettings` section owns budgets that affect all
GPU-backed views: shadow maps and casters, the horizon-shadow cache, camera MSAA
and bloom, the sky cubemap, terrain LOD/caches, and geometric tessellation. Its
highest shipped preset is `RenderingQuality::High`; the CLI can select it for a
process with `--render-quality high`.

This setting is a budget choice, not a shader-identity switch. USD remains the
authority for the scene's `ShaderLook` and authored WESL source. A Summer Space
School scene can therefore keep its authored lunar terrain and starfield shaders
while the high preset supplies the largest renderer budgets around them.

The High preset keeps the interactive terrain CDLOD envelope at the proven
Balanced bound (49-vertex tiles, depth 8, 768-tile cover, and the corresponding
sampling and bake cadence). High increases the surrounding lighting, derived-map,
rock, and tessellation budgets; it does not double terrain cover merely to spend
the frame budget on duplicate terrain geometry.

---

## What a browser page leaves out

WebGL gives one draw sixteen sampled textures, and Bevy's view uses up to six of them. The last
column of `material_textures!` in `shader_material.rs` marks the maps that a page leaves out: `Mineral`,
`ContinuationAlbedo`, `ContinuationSurface`, `RegionalAlbedo` and `TerrainRelief`. A shader declares such a binding, and the code that reads
it, under `@if(!WEBGL2)`; Bevy defines `WEBGL2` in a page. A page also draws with one sample for each
pixel and without the area light table. WebGL cannot copy the depth of the scene either, so
a page has no depth prepass: the near side of a volume draws it and the depth test hides a covered one. `scripts/api/test_network_browser_client.py` opens a real page
and fails on a shader that WebGL refuses.

---

## When the current texture roles are not enough

In order of cost. Do not skip ahead.

1. **Channel-pack.** See above. Almost always the right answer for a scalar.

2. **Add a role only after checking the full stage budget.** Account for sampled
   textures and samplers in `ShaderMaterial` plus Bevy's view and mesh bind groups.
   A new role needs a `TextureLayer`, a material texture binding, and shader
   declarations where it is used. It must reuse one of the existing sampling
   classes unless the renderer layout is deliberately redesigned.

3. **`texture_2d_array`.** One binding, N layers, and `sampler2DArray` is core in
   GLES3 so it is WebGL2-safe. This is the right move for **many layers of the same
   kind** (a stack of mineral classes, a set of overlay masks): it converts the budget
   from *per-layer* into *per-kind*. Constraint: every layer must share format and
   resolution.

4. **Virtual texturing / clipmap.** A fixed-size physical texture cache plus an
   indirection table, streaming tiles at the resolution the view actually needs. This
   is what planetary renderers do and it is the principled answer to "arbitrary
   quality anywhere." It is also a serious piece of work with its own streaming,
   eviction and mip-seam problems. Do not reach for it until 1–3 are exhausted.

---

## Do NOT bake overlays into a texture

It is tempting to "just generate one texture with all the overlays merged in." **This
codebase has already decided against it, on purpose.**

`pack_surface_rgba8` writes `A = 255` and its doc says the hazard is *deliberately a
view, not baked data*. The reason is live re-tuning: `SetTerrainOverlay { cliff_deg }`
must change a **uniform**, not trigger a re-bake of every resident tile. Bake the
overlay and a slider drag becomes a multi-second stall.

The rule that falls out:

> **Bake the DATA. Derive the VIEW.**
>
> Normals, heights, DEM-derived slope: bake — they are expensive and they do not
> change when a user drags a slider.
> Hazard colours, traversability bands, science-zone tints: derive in the shader from
> a data layer, gated by uniforms.

The review's `D2` finding is the same lesson from the other direction: the overlay was
shading from the *LOD mesh normal*, so a 35° cliff read as safe on a coarse tile and
re-coloured as you approached. The fix was to derive it from the baked **normal map**
— the data layer — not to bake the **hazard** — the view.
