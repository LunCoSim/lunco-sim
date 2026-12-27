# Open: media under the path tracer

The path tracer draws flames, smoke, dust and haze as forward shaders over the
finished picture. Rays do not see them: a medium has no reflection, casts and
receives no traced shadow, and lights nothing. This page gives the design that
closes the gap, in steps 2 to 5 that each land on `main` alone. Step 1, point,
spot and rectangle lights, is on `main`; `docs/offline-recording.md` states its
contract.

**How to read it.** "Current state" is read from the code. Everything from
"Medium contract" on is a proposal. `S/` is
`crates/bevy_solari/src/` in `github.com/LunCoSim/bevy` at
`0bc23ea003cee6ad1b11c05165e270aefcfe1d02`, the parent of the commit pinned in
the root `Cargo.toml`, which adds step 1. `B/` is `crates/` of the same commit. Other paths are in this
repository. Line numbers belong to those revisions.

## Current state

### A path

`S/pathtracer/pathtracer.wesl`, one 8x8 compute dispatch over the whole view
(`S/pathtracer/node.rs:70-145`), one path per pixel per render submission:

| Part | Where | Behaviour |
|---|---|---|
| Random numbers | 28-31 | the scrambled pixel index mixed with `u32(old_color.a) * 5782582u`, then PCG (`B/bevy_pbr/src/render/utils.wesl:13-34`). The sample number is the alpha of the accumulation texture. No clock or frame number enters |
| Camera ray | 39-56 | sampled over the lens opening, `t_min` 0 |
| Loop | 62 | ends by a miss, by roulette or after 256 events |
| Ray | 63; `S/scene/bindings.wesl:122-128` | one `rayQueryProceed`. All geometry is opaque (`S/scene/blas.rs:255`), so no candidate is ever visited |
| Back of a one-sided surface | 68-76 | the camera ray goes on with `continue`, without roulette. At most 64 backs are passed |
| Emissive surface hit | 87-96 | added with a power-heuristic weight against light sampling |
| Light sampling | 98-113 | `sample_random_light` from `world_position + near_side * ray_offset`; skipped for a perfect mirror (roughness <= 0.001, metallic > 0.9999). The other technique is weighted only if `brdf_rays_can_hit` |
| Surface sampling | 115-124 | new direction and origin; `t_min` = `RAY_T_MIN` |
| Roulette | 126-131 | survival `min(saturate(luminance(throughput)), 0.95)` |
| Miss | 133 | environment map. The environment is not light-sampled |
| Average | 139-144 | exposure, then the running mean in `rgba32float` |

`RAY_T_MIN` is 1 mm, `RAY_T_MAX` 1e9 m, and a surface's start offset is
`max(RAY_T_MIN, 4e-6 * largest coordinate)` (`S/scene/bindings.wesl:106-113,
267-270`).

Bevy creates these shader modules with `ShaderRuntimeChecks::unchecked()`
(`B/bevy_render/src/renderer/render_device.rs:88-101`, used for
`ValidateShader::Disabled`). No loop is bounded for us, so each states its
limit. The kernel log of the
development machine holds `Xid 109 CTX SWITCH TIMEOUT` for `luncosim`.

The average restarts on a camera move (`S/pathtracer/extract.rs`) and on a new
sampling revision (`crates/lunco-render-bevy/src/backend.rs:492-495`), not when
a light or a material changes.

### Lights

`light_sources` is a gap-free array of `{kind, id}`; `arrayLength` is the light
count. The kinds are emissive meshes, directional lights, and the point, spot
and rectangle lights of `local_lights` (`S/scene/binder/lights.rs`,
`S/scene/bindings.wesl`). A scene without lights holds one entry of the kind
"none". `sample_random_light` (`S/scene/sampling.wesl`) picks one light
uniformly, a point on it, and tests visibility with one ray.

- LunCoSim marks a light with `RaytracingLight`
  (`crates/lunco-render-bevy/src/backend.rs`) and refuses by prim path one that
  cannot be traced.
- `sample_random_light` serves only the path tracer. The realtime passes, which
  LunCoSim does not install, share `resolve_light_sample`, pack its result
  (`S/realtime/presample_light_tiles.wesl`) and leave local lights out.

Raster units, which the path tracer matches
(`B/bevy_pbr/src/render/light.rs`, `pbr_lighting.wesl`):

| Light | Quantity | Falloff |
|---|---|---|
| Point | `Phi / 4 pi` cd (`light.rs:574`) | `1 / max(d^2, 1e-4)` times `saturate(1 - (d^2/range^2)^2)^2` (`pbr_lighting.wesl:128-137`), `d` to the centre |
| Spot | also `Phi / 4 pi` cd (710-713) | the same, times `saturate(cos * scale + offset)^2` (`light.rs:1347-1349`, `pbr_lighting.wesl:813-818`) |
| Rectangle | `Phi / (w h pi)` cd/m2 (917-931) | one-sided along local -Z; range by centre distance; no shadow |

LunCoSim projects `SphereLight` to a point light, or to a spot light when it has
a cone, and `RectLight` to a rectangle
(`crates/lunco-usd-bevy-light/src/light.rs:633-886`). `DiskLight` and
`CylinderLight` are not projected.

Local lights are read from the main world. Two facts exclude the extracted
raster lights as a source:

- they are skipped without `ViewVisibility`, and Bevy gives point and spot
  lights a bounding sphere of their range
  (`B/bevy_light/src/point_light.rs:196-208`, `spot_light.rs:222-234`), which is
  frustum culled. A mirror would lose a lamp behind the camera;
- `crates/lunco-render-bevy/src/local_light_shadow_relevance.rs:137-182`
  rewrites their shadow flag per camera.

### Volume shaders

All of them march a bounding mesh in local metres and return
`vec4(light * view.exposure, 1 - clear)`. Parameters are a `struct Material`
that `ParamSchema` reflects into one 512-byte block
(`crates/lunco-materials/src/dyn_params.rs`).

| `assets/shaders/` | Extinction, 1/m | Emission | Bound |
|---|---|---|---|
| `smoke.wesl` | `cloud(p)` 116-139, at most `thickness * shrink() * level` | flame light inside the cloud (200) and a ground flame sheet (210-225) | Cylinder |
| `mist.wesl` | `fog(p)` 97-133, at most about `1.4 * fog_per_m` | none | Cylinder |
| `entry_glow.wesl` | 0 | `layer` 119-129 and `wake` 134-154, cd/m2 per metre; a glow of the hull at the opaque hit 234-242 | Sphere |
| `plume.wesl` | 0 | five stations, W/m3 times efficacy / 4 pi (153, 236) | Cylinder, unit size |

Extinction and emission are already physical quantities. Lighting is not
separate from them: Sun, sky and shadow terms are inside the march, and read
`mesh_view_bindings`, which a compute pass does not have. The clouds take the
source term as `color * E / pi`, which is four times isotropic single
scattering, `color * E / 4 pi`.

`composite_path_traced_effects` (`backend.rs:95-113`) draws these passes after
the trace.

## Medium contract

### USD

| Fact | Owner | Reason |
|---|---|---|
| Shape of the bound | `Sphere`, `Cylinder` or `Cube` | gives an exact ray interval; the present assets use them |
| What fills it | `Material.outputs:volume` connected to a WESL `Shader` | the UsdShade volume terminal |
| Parameters | the Shader's `inputs:` | as for any look |
| Grid data, later | `UsdVol` `Volume` with `field:*` to `OpenVDBAsset` | the standard owner of sampled fields |
| "This medium is sampled as a light" | `UsdLux` `VolumeLightAPI` | applies `LightAPI` with `materialGlowTintsLight` |

No new `lunco:` property is needed. `Volume` has no shape of its own, only
`extent` and fields, so it does not fit a function-driven medium. The `vol`
feature of `openusd-schemas` exists and is off (`Cargo.toml:355`).

`outputs:volume` replaces `outputs:surface` with `lunco:surface:additive` on a
medium. `bound_shader` (`crates/lunco-usd-bevy-stage/src/read.rs:704`) follows
the surface terminal; a volume reader goes beside it, in both the live and the
prepared reader. `TerminalKind::Volume` exists in `openusd-schemas`. A material
with both terminals on one bound is a lint error.

### WESL

One pure module per medium supplies both renderers. It imports no view or mesh
binding and declares no global.

```wgsl
//!@capability lunco.medium.v1
struct Material { /* reflected inputs */ }

struct MediumSample {          // package module medium.wesl
    extinction: f32,           // 1/m
    asymmetry: f32,            // Henyey-Greenstein g, -0.95..0.95
    albedo: vec3<f32>,         // 0..1
    emission: vec3<f32>,       // cd/m^3, that is cd/m^2 per metre of path
}
fn medium_at(p: vec3<f32>, m: Material) -> MediumSample  // p in local metres
fn medium_majorant(m: Material) -> f32                   // >= extinction everywhere
```

Emission is given whole, not multiplied by extinction, because plume and entry
glow emit with zero extinction. Extinction is one number: coloured media get
their colour from the albedo. Step 5 extends this for air.

- **Raster:** one shared fragment module marches `medium_at`, and owns Sun, sky,
  shadow and depth. The present shaders split into `*_field.wesl` and this
  marcher; `volume_resolution.wesl` stays as it is.
- **Path tracer:** a module `media.wesl` in the fork has the entry points
  `media_at(kind, p, block)` and `media_majorant(kind, block)`, and by default
  knows no kind. LunCoSim replaces its source with a generated `switch` over the
  field modules in use. The generator writes one loader per kind that builds
  `Material` from a storage buffer of 512-byte blocks at the offsets of
  `ParamSchema`. WESL packages already resolve `lunco::shaders::x`
  (`B/bevy_shader/src/shader.rs:243-251`), and `ShaderCache` recompiles
  dependents of a changed module.

A new kind recompiles the path tracer pipeline; a changed parameter only writes
the buffer. The set of kinds is sorted by asset path, so the same scene
generates the same source.

Two effects are not media and need a decision when their shader is split: the
hull glow of `entry_glow.wesl` belongs to the hull's emission, and the ground
flame sheet of `smoke.wesl` becomes a thin emitting layer.

## Sampling

For each ray, intersect every bound analytically in its local space and clip the
interval to `[0, t_surface]`. A camera inside a bound starts at 0; there is no
"current medium" state and no geometry in the acceleration structure.

| Question | Choice |
|---|---|
| Uniform medium | analytic: `t = -ln(1 - u) / sigma`, transmittance `exp(-sigma * length)` |
| Function medium, scattering | delta tracking with `medium_majorant` |
| Function medium, shadow rays | ratio tracking with the same majorant |
| Overlap | one independent track per medium, the nearest collision wins; transmittance is the product. Both are exact |
| Emission along a segment | per medium, `K` stratified points in the interval: `emission(p) * length / K`, counted while the point lies before the collision. `K` = 4 on the camera segment, 1 after |
| Collision | light sampling with the phase function in place of the surface function, then a phase-function direction; throughput times albedo; the same roulette |
| Phase function | Henyey-Greenstein; `g = 0` is isotropic |

`trace_visibility` becomes geometry visibility times medium transmittance. That
alone gives shadows of a medium on surfaces, on itself and on other media, and
shadows of objects in a medium.

**Majorant.** The author states it, because only the author knows the function.
Every probe compares. `extinction > majorant` adds to a counter in a status
buffer that the CPU reads back; a non-zero counter fails the take with the prim
path. A non-finite sample counts the same way.

## Loop bounds and GPU cost

Every loop is a `for` with a constant limit.

| Loop | Limit | Result at the limit |
|---|---|---|
| Path events | 256 | the path ends. The chance to get there is at most 0.95^256 = 2e-6. The light lost is what paths longer than 256 events carry: a fraction of at most `a^256` for albedo `a`, so nothing visible at 0.95, and up to 8 % at 0.99 if no path can leave |
| Backs passed by the camera ray | 64 | the path ends black; counted, fails the take |
| Media on a ray | 16 | none: more than 16 are refused before the trace |
| Tracking steps in one medium and segment | 256 | counted, fails the take |
| Field evaluations in one path | 4096 | the path ends; counted, fails the take |

Admission keeps the tracking limit unreachable in practice: a medium with
`majorant * longest chord > 128` is refused. The number of steps is then Poisson
with mean at most 128, and more than 256 has a chance below 1e-20. The per-path
limit is the one that bounds the dispatch: 256 events times 16 media times 256
steps would be far too long. A counted overrun is an error, not a bias.

The dispatch covers the whole view. Step 2 measures the `pathtracer` time span
at 4K; if one dispatch takes more than 100 ms, split it into tiles, each in its
own submission. The 100 ms is a proposed margin, not a known driver limit.

With no media the cost is one comparison per ray. The compiled pipeline does
grow with each kind.

## Medium emission as a light

From step 3 every ray that crosses a flame gathers its emission, so a mirror
shows the flame and a floor is lit by it. This is already unbiased, but a small
flame is found rarely and the floor is noisy. Step 4 lowers the noise; it does
not change the mean.

- A medium with emission becomes a light source kind.
- Choose a direction in the cone of the bound's bounding sphere, and integrate
  emission times transmittance along that ray up to the first surface. This has
  no `1/d^2` singularity. A plume with a length over four radii uses up to 8
  spheres along its axis and picks one; the density is the mean of their cones.
- Rays of both techniques can find the emission. Weight them with the power
  heuristic in solid angle: a surface or phase ray that crosses the medium has
  the light density `cone / light count`. Camera rays and perfect mirrors have
  weight 1.
- With the shading point inside the bounding sphere the cone does not exist. The
  light density is 0 and the surface or phase ray has weight 1.

`PlumeLight` in
`assets/components/propulsion/rocket_engine_visual.usda:109-121` stands for the
plume's light in raster. Under the path tracer it counts that light twice from
step 3 on.

## Random numbers and repeatable takes

- The seed stays a function of pixel and sample number only. Tracking draws from
  the same stream. Medium time comes from Modelica phases, as today.
- The order of `light_sources` follows ECS and hash-set order
  (`S/scene/binder/instances.rs`, `LightIndex`). Two runs converge to one
  picture but can have different noise. Step 2 sorts media by prim path. Sorting
  lights as well is owner decision 3.

## Precision

The path tracer works in `f32` render space.

- Intersect a bound with `origin_local = world_to_local * (origin - centre)`,
  subtracting before scaling. The error is then that of the camera-relative
  position, not of the bound's size.
- Do not advance the world position per tracking step. Keep `t` and compute the
  local position from the interval's entry point.
- `world_to_local` is computed on the CPU in `f64` and narrowed once, at the
  buffer write.
- Air needs height above a datum with a planet-sized radius. Use the
  `site_frame_*` inputs (`docs/architecture/50-usd-driven-visuals.md`) and
  `h = up . (p - origin) + horizontal^2 / 2R`; never subtract two radii.

## Failure

Nothing is skipped silently. `RendererStatus.error` names the prim;
`pending_reason` is for work that will finish.

| Condition | Result |
|---|---|
| Volume shader without `lunco.medium.v1`, or on an unsupported bound | error |
| Non-finite input, singular transform, albedo outside 0..1 | error |
| `majorant * chord > 128`, or more than 16 media | error with the number |
| Counter non-zero after a sample | error; the sample is not acknowledged |
| Field module or pipeline still compiling | pending |
| Field module failed to compile | error with file and line from `ShaderLibrary` |
| Grid field before a reader exists | error |
| See-through WESL **surface** that is not a medium | drawn over the picture as today, and documented so |

A traced medium must leave `composite_path_traced_effects`, or it is drawn
twice. `acknowledge_path_sample` (`backend.rs:627-665`) waits for the counter
readback of the last sample of an image.

## Step 2: uniform medium

- **Fork:** `S/scene/binder/media.rs` with `GpuMedium` (world-to-local 3x4,
  shape, extinction, albedo, asymmetry, emission) at binding 20; the marker
  component `RaytracingMedium`; `S/scene/media.wesl` with intervals, analytic
  sampling, transmittance and phase function; the loop of `pathtracer.wesl`; the
  status counter at group 1 binding 4 with readback.
- **LunCoSim:** volume terminal in `crates/lunco-usd-bevy-stage/src/read.rs` and
  `projection_plan.rs`; projection in `crates/lunco-usd-sim-shader/src/lib.rs`;
  volume intent on `ShaderLook`; `assets/shaders/media/uniform.wesl` with inputs
  `extinction`, `albedo`, `asymmetry`, `emission`; the shared raster marcher;
  admission in `backend.rs`; the lint for two terminals; document 50.
- **Test** `path_traced_uniform_medium`: a slab with optical depth 1 before a
  white patch leaves `e^-1` of its luma; two overlapping slabs leave `e^-2`; a
  camera inside sees the same law; a lit cube of fog casts a shadow on the
  floor; a plate casts a shadow into it; raster gives the same transmittance.
- **Negative:** `extinction * chord` of 200 is refused with the prim path;
  removing the slab restores the patch.
- **Risk:** the first large pipeline. Measure the dispatch time before and after,
  with and without media.
- **Owner:** decision 1.

## Step 3: function-driven media

- **Fork:** `media_at` and `media_majorant` entry points, block buffer at
  binding 21, delta and ratio tracking, emission along segments, the counters.
- **LunCoSim:** the generator beside `ShaderLibrary`
  (`crates/lunco-render-bevy/src/shader_compile.rs`); `smoke_field`,
  `mist_field`, `entry_glow_field` and `plume_field_medium` modules; their
  assets move to `outputs:volume`, through the document tools; traced media
  leave the forward composite. Migrate plume, mist, smoke, entry glow, one commit
  each.
- **Test** `path_traced_flame_mirror`: a mirror ball beside a flame, the camera
  set so that the flame itself is outside the measured region. The ball shows
  it, and is dark when the flame is hidden. Also: a constant field module equals
  step 2 within 2 %; `smoke_and_mist`, `entry_glow` and `plume_depth_occlusion`
  stay green in raster.
- **Negative:** a fixture field whose majorant is half its extinction fails the
  take with the prim path; one that does not compile fails with file and line.
- **Risk:** the generated module is the least proven part. Begin with a fixture
  of two kinds that both declare `struct Material`, and confirm that WESL keeps
  the names apart.
- **Owner:** decisions 1 and 2.

## Step 4: emission as a light

- **Fork:** `LightSourceId::Medium`, a new odd kind, `sample_medium_light`,
  `medium_light_pdf`, and the weights on emission gathered along a segment.
- **LunCoSim:** `VolumeLightAPI` read in `crates/lunco-usd-bevy-light`, passed as
  a flag of `RaytracingMedium`.
- **Test** `path_traced_flame_light`: a floor beside a flame, with and without
  `VolumeLightAPI`, has the same mean luma within 3 % at many samples, and at 32
  samples a larger lit share with it. A plate throws a shadow; a flame lights a
  neighbouring smoke volume.
- **Negative:** `VolumeLightAPI` on a prim without a volume material is an error;
  a flame with zero emission adds no light source.
- **Risk:** a wrong weight brightens the picture and looks plausible. The
  equal-mean check is the guard.
- **Owner:** decision 2.

## Step 5: aerial perspective

- **Medium:** an unbounded kind, "exponential air": scale height, extinction at
  the datum per colour channel, asymmetry, site frame. The optical depth along a
  ray has a closed form for a flat datum; for long rays use the curved height
  formula with tracking. Extinction per channel needs one channel picked per
  sample and the balance weight over the three.
- **Files:** the kind in `S/scene/media.wesl`; its projection from the owner of
  the sky; document 50 and `docs/offline-recording.md`.
- **Test** `path_traced_air`: black boards at 1, 10 and 50 km show inscattered
  light that grows with distance and stays below the horizon sky; a mirror shows
  the same haze.
- **Negative:** the airless Moon scene is unchanged; air without a site frame is
  an error.
- **Risk:** a dome picture or `sky_view.wesl` already holds the scattered light
  of the whole atmosphere. A ray that misses all geometry must not add the air's
  light a second time: it takes the sky only.
- **Owner:** decision 4.

Grids (`OpenVDBAsset`) are a sixth step after these. A field module samples a 3D
texture and the majorant is the grid's largest value. It needs a pure-Rust
reader, found and approved under the dependency rule.

## Decisions for the owner

1. **Brightness of clouds.** The raster source term is four times isotropic
   single scattering. Recommended: physical in the path tracer, and raster
   changed to match with a stated multiple-scattering factor. Smoke and mist
   will look different and need a look approval.
2. **`PlumeLight`.** Recommended: off under the path tracer once its plume is
   traced (step 3), decided by an explicit relation in the asset, not by a guess
   from the name.
3. **Identical noise between runs.** Sort the light array by prim path, at the
   cost of a rebuild when lights change? Recommended: yes, with step 2.
4. **Owner of the air.** Which prim describes the atmosphere for both renderers?
   No schema for it was settled here. Decide before step 5.
