# Open: the sky of a body with air

One sky serves both renderers. It comes from the air of the body that the scene lies on. The contract for authors is
[The sky of a body with air](../architecture/50-usd-driven-visuals.md#the-sky-of-a-body-with-air). This file has the design
reasons, the limits and what is open.

## Decisions for the owner

1. **Real stars.** Recommended: keep the synthetic field until a scene needs constellations. Then bake the bright stars of a
   public catalogue through the asset pipeline.
2. **Star brightness.** Recommended: keep `starGain` 1. A night shot sets its exposure. A picture with a lit planet and stars
   together authors a larger gain and is then not photometric.
3. **Sunlight for power models.** `SunState` gives the Sun outside the air. Recommended: publish the transmittance of the air as
   its own cosimulation signal when a Twin needs solar power on the Earth.

## Not measured or not explained

- The CPU time of one sky picture is not measured.
- On an integrated card the haze costs two to three times more inside a lit shader than alone. The cause is not known.

## Limits

- **Shadows in the raster air** come from the Sun's shadow map and end where it ends (600 m to 3 km by quality). A
  volume texel is wider than a degree: a hill throws a shadow into the haze, a mast does not. Terrain horizon maps are not
  read. The path tracer has all shadows
  ([aerial perspective](open-path-traced-media.md#step-5-aerial-perspective-done)).
- A surface that multiplies what is behind it gets no haze in the rasterizer.
- All cameras of a scene share the sky of the active camera that is drawn first.
- A shader with its own lighting that reads `DirectionalLight` gets the Sun as it is at that camera.
- The stars have the brightness distribution of the real sky, but no constellations. A daylight exposure shows none.
- Below the datum the sky is that of the datum. Refraction, airglow, moonlight and clouds are not in the model.
- Twilight is two to three times too bright against published values.
- The background is two cubemaps of up to 1024² faces, 48 MB each. A raster mirror shows the sky from 256² faces.

## Design

`lunco-environment` computes the sky on the CPU as a table over directions (Hillaire 2020). The graphics card draws a cubemap
from it. The background, the filtered light and the path tracer use that cubemap.

- **Owner of the air:** `BodyDescriptor::air` in the body registry. `lunco:atmosphere:*` on the anchored root states what differs
  at the site (`LunCoAtmosphereAPI`). UsdLux and UsdGeom have no air model.
- **No prim stands for the sky.** One entity of `site_sky.rs` holds it, so it cannot be left out, doubled or given to the wrong
  body. The Moon has no air, so it has no sky, no haze and no message.
- **Units:** the `DistantLight` gives lux outside the air. The sky gives cd/m².
- **Updates depend on the present state only.** The background is drawn again when the dip of the horizon changes by 0.02 degrees or
  the Sun moves 0.01 degrees. The light of the sky uses five times these steps. A recording waits on the `DOME_SOURCE`
  status, so no image has an old sky.

Rejected:

- **Bevy's `Atmosphere`.** It runs its tables in every frame for each camera, the path tracer does not see its sky, its probe is
  not defined with several cameras, and see-through surfaces get no haze. Its Earth medium swaps the scattering and
  absorption of the aerosol against Bruneton 2017.
- **Hosek-Wilkie and Preetham fits.** They hold on the ground only, with the Sun above the horizon.
- **`DistanceFog`** has no heights. **`VolumetricFog`** marches a box for each pixel. A volume that stores transmittance is too coarse at
  the horizon and from orbit.

## Haze of the rasterizer

- `crates/bevy_pbr/src/air` in the Bevy fork owns the air on the graphics card. The path tracer and the rasterizer import the
  same text.
- For each camera, a compute pass fills 48 x 48 x 64 texels with the mean luminance of the air (`light_volume.wesl`). The mean is
  smooth where the light itself is not.
- Each fragment computes the transmittance of its own ray (`haze.wesl`). So the horizon has no bands, and MSAA edges and
  layered transparency get the haze of each fragment.
- The engine marks the Sun with `DimmedByAir`. Lit functions multiply its color by the transmittance at the height of
  the fragment.
- Glass shows a copy of the picture that already has the air. `without_air` removes the part before the surface, and the haze
  of the surface adds it once.
- The error is within 3 % in 95 % of the picture, up to 400 km. Along the limb from orbit it can pass 8 %.
