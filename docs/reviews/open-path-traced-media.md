# Open: media under the path tracer

Rays see lamps, even media (`uniform_medium.wesl`), media given as functions (exhaust, plume, dust, smoke, mist, entry
glow), flames as lights, and the air. The contracts are in
[Media given as functions](../architecture/50-usd-driven-visuals.md#media-given-as-functions) and
[offline recording](../offline-recording.md). This file has what is missing and the reasons a change must respect.

## Missing

- **Grids.** `UsdVol` `Volume` with `OpenVDBAsset` fields is an error today. A field module would sample a 3D texture, with the
  largest grid value as majorant. It needs a pure-Rust reader, approved under the dependency rule. The
  `vol` feature of `openusd-schemas` is off.
- **Light choice by power.** Each light takes an equal share of the samples. What a shader emits is not known on the CPU, so a
  medium is a light only where the scene applies `VolumeLightAPI`. Many flames would need a choice by power.
- **Dispatch time at 4K** is not measured. One compute pass covers the whole view. If it takes more than 100 ms, split it into
  tiles with a submission each. A driver can reset the device after a long dispatch.
- **Hull glow** of `entry_glow.wesl` belongs to the hull, not to a medium. The hull material must emit it. The path tracer does
  not show it.
- **Lamps and flames in air.** The air does not scatter their light. A flame is dimmed as if all of it were at its near side.
- **Rasterizer copy.** A see-through WESL surface that is not a medium is still drawn over the finished picture, so rays do
  not see it.

## Contract reasons

- **Bound.** `Sphere`, `Cylinder` or `Cube` gives an exact ray interval. `Volume` has an extent only, so it does not fit a medium
  given as a function.
- **Terminal.** `outputs:volume` replaces `outputs:surface` on a medium. A material with both is an error. No `lunco:` property
  is needed.
- **Emission is given whole**, not multiplied by extinction: plume and entry glow emit with zero extinction.
- **Majorant.** The author states it, because only the author knows the function. Every sample is compared with it.
- **Brightness of clouds.** The path tracer is physically correct and the rasterizer is matched to it. Light scattered many
  times has no direction, so the raster factor is `1 + multiple_scattering / (4 pi phase)` (`cloud_light.wesl`). Fog is
  thin and smoke is deep, so each has its own value: 0.04 and 1.0.
- **A lamp for a plume.** `rel lunco:light:standsFor` names the plume, and the path tracer leaves the lamp out while the plume
  is traced. No UsdLux property says this.
- **Seed.** It depends on pixel and sample number only. Lights and media are ordered by prim path, so two takes have the same
  noise.

## Loop bounds

The shader modules have no runtime checks, so every loop is a `for` with a constant limit. An unbounded loop can reset
the graphics device.

| Loop | Limit | At the limit |
|---|---|---|
| Path events | 256 | the path ends |
| Backs passed by the camera ray | 64 | counted, fails the take |
| Media on a ray | 32 | more are refused before the trace |
| Tracking steps in one medium and segment | 512 | counted, fails the take |
| Field evaluations in one path | 4096 | counted, fails the take |

A ray with `majorant * length` above 256 in a medium is counted and fails the take. An overrun is an error, not a bias.

## Precision

The path tracer works in `f32` render space.

- Intersect a bound with `world_to_local * (origin - centre)`: subtract before you scale.
- Keep the distance `t` and compute the local position from the entry point. Do not advance a world position.
- Compute `world_to_local` in `f64` and narrow it once, at the buffer write.
- Never subtract two planet radii. Compute the height in the air from the camera's height, the rise and the distance
  across.

## Step 5: aerial perspective (done)

The air is not in the list of media: it has no bound and is thin. Each ray that ends at a surface or in a medium
gets the light that the air scatters into it. A ray that leaves the scene takes the environment map only, which is the
light of the whole air. The model is `bevy_pbr::air`, shared with the
[rasterizer](open-daytime-sky.md#haze-of-the-rasterizer). Surfaces far from the camera get the Sun and the sky of the
camera. Gates: `path_traced_air`, `path_traced_vacuum`, `path_traced_air_disabled`.
