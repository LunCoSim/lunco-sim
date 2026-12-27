# Open: media under the path tracer

The path tracer draws flames, smoke and dust as forward shaders over the
finished picture. Rays do not see them: such a medium has no reflection, casts and
receives no traced shadow, and lights nothing. This page gives the design that
closes the gap, in steps that each land on `main` alone. Done are step 1, point,
spot and rectangle lights; step 2, even media (`uniform_medium.wesl`); the
mechanism of step 3, media given as functions; and step 5, the air between the camera
and what is far away. `docs/offline-recording.md` and
[Media given as functions](../architecture/50-usd-driven-visuals.md#media-given-as-functions)
state their contract. Engine flames use it; smoke, mist and entry glow do not yet.

**How to read it.** "Current state" is read from the code. Everything from
"Medium contract" on is a proposal, unless it says that it is done. `S/` is
`crates/bevy_solari/src/` in `github.com/LunCoSim/bevy` at
`0bc23ea003cee6ad1b11c05165e270aefcfe1d02`, the commit before steps 1 to 3. `B/` is `crates/` of the same commit. Other paths are in this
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
| `smoke.wesl` | `cloud` in `smoke_field.wesl`, at most `thickness * shrink * level` | `sheet_glow`: the flame on the ground | Cylinder |
| `mist.wesl` | `fog` in `mist_field.wesl`, at most `fog_per_m` | none | Cylinder |
| `entry_glow.wesl` | 0 | `layer` 119-129 and `wake` 134-154, cd/m2 per metre; a glow of the hull at the opaque hit 234-242 | Sphere |
| `plume.wesl` | 0 | five stations, W/m3 times efficacy / 4 pi (153, 236) | Cylinder, unit size |

Extinction and emission are already physical quantities. Lighting is not
separate from them: Sun, sky and shadow terms are inside the march, and read
`mesh_view_bindings`, which a compute pass does not have.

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
medium. `UsdRead::bound_terminal` gives the shader and its terminal, live and
prepared. A material with both terminals is an error when the scene loads.

### WESL

Done: the volume shader of a medium exports `medium_at` and `medium_majorant`
(`assets/shaders/medium.wesl`), because the `struct Material` that `ParamSchema` reads is in
that file. What both renderers share is a pure module that it imports, such as
`plume_field.wesl`. Emission is given whole, not multiplied by extinction, because plume and
entry glow emit with zero extinction. Extinction is one number: coloured media get
their colour from the albedo. Step 5 extends this for air.

The fork's `media.wesl` tracks the rays and calls `medium_field(kind, index, position)` and
`medium_majorant(kind, index)` of `media_fields.wesl`. LunCoSim replaces only that second
module, so the tracking is not generated. WESL keeps the declarations of two modules apart,
also when both are named `Material`, and `ShaderCache` recompiles the dependents of a
replaced module.

The hull glow of `entry_glow.wesl` is no medium: it belongs to the hull's emission, and needs a
decision when the shader is split.

## Brightness of clouds

Decided by the owner: the path tracer is physically correct, and the rasterizer is
matched to it. In the path tracer smoke and mist have a true albedo and phase function and
no brightness factor. The rasterizer takes single scattering, `albedo * E * phase`, times one
stated factor for the light that is scattered more than once. The look of smoke and mist may
change with it.

The factor cannot be one number for a droplet cloud. Droplets scatter onward: with an
asymmetry of 0.85, the light scattered once is 0.12 of even scattering to the side and 82
times it straight on. A number that makes the side right makes a cloud before the Sun far too
bright. Light scattered often has no direction, so the factor is
`1 + multiple_scattering / (4 pi phase)` (`cloud_light.wesl`).

**Fog and smoke need different values.** The share of the light that scatters again grows with
the optical depth of the cloud times `1 - asymmetry`. The fog on a tank is thin: about 0.4
across, 0.06 in that sense, before a black hull. A ground cloud is deep. A Monte Carlo estimate of
the two reference clouds, outside the renderers and with a simplified shape, gives about 0.04
for the fog and 1.4 to 2.3 for the smoke. The renderers themselves gave 0.04 and 1.0. So
`cloud_light.wesl` holds a value for each.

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
Every sample is compared with it, and a path that met a larger extinction or a value that
is not finite is counted for its medium. A count fails the take with the prim path.

## Loop bounds and GPU cost

Every loop is a `for` with a constant limit.

| Loop | Limit | Result at the limit |
|---|---|---|
| Path events | 256 | the path ends. The chance to get there is at most 0.95^256 = 2e-6. The light lost is what paths longer than 256 events carry: a fraction of at most `a^256` for albedo `a`, so nothing visible at 0.95, and up to 8 % at 0.99 if no path can leave |
| Backs passed by the camera ray | 64 | the path ends black; counted (`PathtracerStatus`), fails the take |
| Media on a ray | 32 | none: more than 32 are refused before the trace |
| Tracking steps in one medium and segment | 512 | counted, fails the take |
| Steps through the air on a ray | 16 | none: that is all of them |
| Field evaluations in one path | 4096 | the path ends; counted, fails the take |

A ray whose `majorant * length` in a medium is above 256 does not follow it; it is counted,
and fails the take. The check is per ray on the GPU: the majorant is a function in WESL, of
parameters that change while the scene runs. The number of steps is then Poisson with mean
at most 256, and more than 512 has a chance below 1e-44. The per-path limit is the one that
bounds the dispatch: 256 events times 32 media times 512 steps would be far too long. A
counted overrun is an error, not a bias.

The dispatch covers the whole view. The `pathtracer` time span at 4K is still to
be measured; if one dispatch takes more than 100 ms, split it into tiles, each in its
own submission. The 100 ms is a proposed margin, not a known driver limit.

With no media the cost is one comparison per ray. The compiled pipeline does
grow with each kind.

## Medium emission as a light

Every ray that crosses a flame gathers its emission, so a mirror shows the flame and a floor
is lit by it. A small flame is found rarely, and the floor is noisy. A medium with
`VolumeLightAPI` is also sampled as a light. This lowers the noise and does not change the
mean.

- **Direction:** choose a point `p` evenly in the bound, and take the direction to it. Per
  steradian its density is `integral of t^2 dt / V = (t1^3 - t0^3) / (3 V)`, where `t0` to `t1`
  is the part of the ray in the bound and `V` the volume of the bound. It is a closed form for
  each of the three shapes. It holds for a position inside the bound (`t0 = 0`) and for a long
  plume, so no bounding sphere, no row of spheres and no special case are needed.
- **Light along it:** emission times length at one random point of the interval, up to the first
  surface, dimmed by all media on the way. The ray goes through the whole bound, so there is
  no `1/d^2`.
- **No light is counted twice.** Two techniques find the same emission: light samples, with
  the density `q = density / light count`, and scattered rays, with the density `p` of the
  surface or phase function. The weights are `q^2 / (q^2 + p^2)` and `p^2 / (q^2 + p^2)`. Both are
  functions of the same position, medium and direction, and add up to one for every direction,
  so the sum of the two means is the whole integral. Each medium is an integral of its own, with
  its own weight on the same ray.
- **Weight 1 for a scattered ray** where `q` is 0 or no light sample exists: a camera ray, a
  perfect mirror, a medium without `VolumeLightAPI`. The interval for `q` ignores surfaces, in
  both techniques.
- Near the bound `q` goes to zero with `t^2`. The weight goes to zero with it, so one light sample
  never exceeds what a scattered ray could give.

The estimate outside the renderer, for a matte floor and equal samples: an even sphere of 0.5 m
at 2 m gives the closed form `emission * V / d^2` (0.1309 against 0.1309), and the relative
deviation of one sample falls from 4.1 to 0.03. A flame of 4 m by 1 m radius beside the point
falls from 2.6 to 0.23, below the flame from 1.07 to 0.39. Inside a glowing sphere there is
no gain (0.15 and 0.19).

A lamp that gives the light of a plume in the rasterizer names the plume in
`rel lunco:light:standsFor`. The path tracer leaves it out while the plume is traced. No
UsdLux property says this: `light:materialSyncMode` with `VolumeLightAPI` relates the
emission of a prim to the light of that same prim, light linking chooses the surfaces that
a light reaches, and `UsdGeomImageable.proxyPrim` swaps whole prims by purpose.

## Random numbers and repeatable takes

- The seed stays a function of pixel and sample number only. Tracking draws from
  the same stream. Medium time comes from Modelica phases, as today.
- `RaytracingOrder` holds the prim path of a light or medium. Both arrays follow
  it, so two runs have the same noise.

## Precision

The path tracer works in `f32` render space.

- Intersect a bound with `origin_local = world_to_local * (origin - centre)`,
  subtracting before scaling. The error is then that of the camera-relative
  position, not of the bound's size.
- Do not advance the world position per tracking step. Keep `t` and compute the
  local position from the interval's entry point.
- `world_to_local` is computed on the CPU in `f64` and narrowed once, at the
  buffer write.
- The air needs a height above a datum with a planet-sized radius. It is
  `h = eye_height + rise + across^2 / (radius + R + eye_height + rise)` from the camera,
  exact for any distance, and two radii are never subtracted. Its error is that of an
  `f32` distance from the camera: 4 mm at 50 km, 3 cm from an orbit at 400 km, and 32 m
  from the Moon, where the thinnest layer has a scale height of 1200 m. The camera is near
  the origin of the render world, so its own position adds nothing.

## Failure

Nothing is skipped silently. `RendererStatus.error` names the prim;
`pending_reason` is for work that will finish.

| Condition | Result |
|---|---|
| Volume shader without a medium capability, or on an unsupported bound | error |
| Non-finite input, singular transform, albedo outside 0..1 | error |
| more than 32 media | error with the number |
| Counter non-zero after the samples of an image | error; the image is not acknowledged |
| Field module or pipeline still compiling | pending |
| A surface that is not on the graphics card yet | pending with the prim path, in a window as in a take. After 300 frames in which nothing more of the scene arrives, a window warns in the log and draws without it, and a take ends with an error |
| Field module failed to compile | error with file and line from `ShaderLibrary` |
| Grid field before a reader exists | error |
| See-through WESL **surface** that is not a medium | drawn over the picture as today, and documented so |

A traced medium must leave `composite_path_traced_effects`, or it is drawn
twice. `acknowledge_path_sample` (`backend.rs:627-665`) waits for the counter
readback of the last sample of an image.

## Step 3: function-driven media

The mechanism is done. What remains is one commit for each kind of medium:

- **Entry glow:** split the shader into a pure field module and the fragment that marches it,
  declare `lunco.medium.v1`, and move the asset from `outputs:surface` with
  `lunco:surface:additive` to `outputs:volume` with the document tools.
- **Test:** `entry_glow` stays green in raster. Flames (`path_traced_flame_mirror`), fog and smoke
  (`path_traced_mist`, `path_traced_smoke` and their raster Twins) are done;
  the two `MULTIPLE_SCATTERING` values are measured: 0.04 for fog and 1.0 for smoke.

## Step 4: emission as a light

Done. The lamp of the same light, the glowing sphere without the schema and the sphere with it
give a floor of 0.5625, 0.5609 and 0.5625 mean luma. After four frames 61 % of the floor is
lit without light samples and all of it with them.

- **Fork:** `LightSourceId::Medium`, the light kind 9, `sample_medium_light` in `sampling.wesl`,
  `medium_light_pdf` and `gathered_emission_weight` in `media.wesl`,
  `RaytracingMedium::sampled_as_light`. An even medium without emission adds no light source.
- **LunCoSim:** `VolumeLightAPI` on the gprim, read with the volume material
  (`ShaderLook::volume_light`). The light inputs of the schema are not read; the lint says so.
- **Test** `path_traced_flame_light`: a glowing sphere lights the floor like the lamp of
  `emission * V` candela, with and without the schema; a flame, the shadow of a plate and a
  smoke ball have the same mean with and without it; after a few samples nearly all pixels are
  lit with it, and many are black without.
- **Negative:** `volume_light_lint`.
- **Decided for now:** a medium is a light only where the scene says so. Each light takes
  an equal share of the samples, and what a shader function emits is not known on the CPU, so
  every fog and idle thruster would take samples from the Sun. If scenes get many flames, pick a
  light by its power.

## Step 5: aerial perspective (done)

- **Not a medium of the list.** The air has no bound and is thin, so it is not
  tracked. Every ray that ends at a surface or at a collision in a medium gets the
  light that the air scatters into it and is dimmed per colour channel
  (`S/scene/air.wesl`, `go_through_air` in `S/pathtracer/pathtracer.wesl`). The model is
  in `bevy_pbr::air`, which the [rasterizer](open-daytime-sky.md#haze-of-the-rasterizer)
  uses too. Rays to lamps,
  emissive meshes and flames are dimmed too.
- **Once only.** A ray that leaves the scene takes the environment map alone, which is
  the light of the whole air. With media this stays exact on average: a ray that a medium
  ends has the air up to there, and one that passes has the sky.
- **The Sun.** `SunThroughAir` has dimmed the `DirectionalLight` for the camera's height,
  so rays from surfaces to the Sun are dimmed by media only. The light that the air
  scatters starts from the illuminance outside the air and is dimmed for the height
  of each point.
- **Owner:** `lunco_environment::air::Air`, authored by `LunCoAtmosphereAPI` on the
  sky's `DomeLight` ([the sky](open-daytime-sky.md)). The dome publishes the parameters,
  the tables and the Sun of the sky that it shows (`SunlitAir`);
  `crates/lunco-render-bevy/src/planet_air.rs` narrows them to `f32` for the graphics card.
- **Method:** eight steps to each side of the lowest point of a ray, one for rays
  under 2 km. A step has the exact column of an exponential layer. One shadow ray per
  segment goes to the Sun from a step chosen by its light. Light that was scattered
  before comes from the table of the sky, without shadows.
- **Accuracy:** against 2000 steps, computed outside the engine for the Sun at 37
  degrees, the light before a surface up to 50 km away differs by less than 0.2 %, and
  at 200 km by less than 1 %. The sky itself is 0.3 % from it near the horizon. Rays of
  over 1000 km through the limb are up to 3 % off.
- **Cost:** a scene without air pays one comparison per ray.
- **Tests:** `path_traced_air`: black boards at 1, 10 and 50 km get brighter with
  distance and stay below the sky; a mirror shows the same; smoke before a board dims
  the haze behind it; a white lamp 10 km away is reddish.
- **Negative:** `path_traced_vacuum`, the same scene without a sky, and
  `path_traced_air_no_site`, a sky without a site, which `ReadSky` names: black boards
  and a white lamp.
- **Limits:** the light of lamps and flames is not scattered by the air. Flames are dimmed
  as if all of a flame were at its near side. Surfaces far above or below the camera, and
  far away along the ground, get the Sun and the sky of the camera.

Grids (`OpenVDBAsset`) are a sixth step after these. A field module samples a 3D
texture and the majorant is the grid's largest value. It needs a pure-Rust
reader, found and approved under the dependency rule.
