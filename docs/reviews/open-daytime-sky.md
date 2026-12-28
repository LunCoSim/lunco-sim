# Open: the sky of a body with air

One sky for both renderers, from the air of the body that the scene lies on. The
contract for authors is
[The sky of a body with air](../architecture/50-usd-driven-visuals.md#the-sky-of-a-body-with-air).
This page holds the decision, its reasons and what stays open.

## Decision

The body has the air, and the site says where on the body the scene lies, so a scene
has its air without an object for it. `lunco-environment` computes the sky on the CPU
from the air's parameters as a table over directions, and the graphics card draws a
cubemap from it, of the kind that a dome with an image has. Everything after the cubemap exists already: background, filtered light,
and the environment of the path tracer's rays.

| Question | Answer |
|---|---|
| Owner of the air's parameters | the body registry: `BodyDescriptor::air`, beside the radius. `lunco:atmosphere:*` on the anchored root states what is different at the site (`SiteAir`) |
| Authored USD | nothing for an ordinary day. UsdLux and UsdGeom have no air model, so the applied API `LunCoAtmosphereAPI` has the coefficients and `enabled` |
| Who has the sky | one entity that `site_sky.rs` keeps while the site has air. No prim stands for it, so it cannot be left out, doubled or given to the wrong body |
| Model | single scattering marched per direction, and the isotropic table for the higher orders: Hillaire 2020 |
| Coefficients | Bruneton and Neyret 2008 and 2017, as Hillaire states them; turbidity after Preetham 1999; wavelength dependence of the aerosol after Ångström 1929 |
| Units | the `DistantLight` gives lux outside the air; the sky gives cd/m² |
| Direct Sun | its colour is multiplied by what the air lets through to each lit point, and by the part of the disc above the horizon there. Night has no Sun |
| Update | the background when the camera's height changes the dip of the horizon by 0.02 degrees or the Sun moves 0.01 degrees in elevation, a quarter of a texel; the light of the sky at five times these steps; both when a parameter changes. The vertical and the Sun's azimuth are a rotation and cost nothing |
| Recording | the steps depend on the present state alone. The status `DOME_SOURCE` is busy until the cameras show the picture of the moment, and the recorder takes no image before |
| Moon | its entry in the registry has no air, so there is no sky, no haze and no message |

## Why not Bevy's atmosphere

It uses the same model. These points rule out its code, not its physics:

- Its tables, its environment picture and the filtering of that picture run in
  every frame and per camera. A dome is filtered once per picture.
- The path tracer does not see its visible sky, which is a raster pass, and the
  environment probe comes from other tables than that pass. The renderers would
  show two skies.
- The probe reads the tables of whichever view was prepared last, so it is not
  defined with several cameras.
- Its view table is documented as less accurate from space.
- Its Earth medium assigns 3.996e-6 per metre to the absorption of the aerosol and
  0.444e-6 to its scattering. Bruneton's 2017 implementation has a scattering of
  3.996e-6 and a single scattering albedo of 0.9, which is the other way round.

Hosek-Wilkie and Preetham fits hold on the ground only, with the Sun above the
horizon. A picture from a dataset holds one date and one place. Nothing was
copied from other code: the papers' equations are implemented in `air.rs`.

## Numbers

From a Python port of the same equations, turbidity 2, Sun of 128 klx. They are
not measurements of the running application.

| Sun | Zenith, cd/m² | Horizon at 90° azimuth, cd/m² | Light of the sky, lx | With the Sun, lx |
|---|---|---|---|---|
| 60° | 4359 | 7902 | 18 400 | 103 700 |
| 30° | 1738 | 5073 | 13 900 | 54 800 |
| 2° | 308 | 372 | 1 920 | 1 980 |
| -6° | 1.2 | 1.8 | 7.1 | 7.1 |
| -12° | 0.0056 | 0.0030 | 0.026 | 0.026 |

Published values for comparison: about 100 klx of total and 10 to 20 klx of
diffuse light under a high Sun, 3.4 lx at -6 degrees and 0.008 lx at -12. Preetham's
fit gives a zenith of 5.9 and 3.5 kcd/m² at 60 and 30 degrees; it is known to be
bright for clear air. The twilight of the model is two to three times too bright.
With 32 steps per ray the luminance is within 2.5 % of 800 steps.

## Limits

- **Shadows in the air of the rasterizer** come from the shadow map of the Sun, so they
  end where it ends (600 m to 3 km, by the quality profile), and a texel of the volume is
  more than a degree wide: a hill or a hangar throws a shadow into the haze, a mast does
  not. The horizon maps of terrain are not read. The path tracer has all shadows
  ([aerial perspective](open-path-traced-media.md#step-5-aerial-perspective-done)).
- A surface that multiplies what is behind it gets no haze in the rasterizer.
- One sky for all cameras of a scene: that of the active camera drawn first.
- What reads the colour of the `DirectionalLight` itself, such as a WESL shader with its
  own lighting, has the Sun as it is at that camera.
- Solar panels and other consumers of `SunState` read the Sun outside the air.
- The stars have the brightness distribution of the real sky but not its
  constellations. They are photometric, so a daylight exposure shows none.
- Heights below the datum show the sky of the datum. Refraction, airglow,
  moonlight and clouds are not part of the model.
- The background is two cubemaps of up to 1024² faces, 48 MB each: the cameras show one
  while the card draws the other. A fast ascent or an orbit makes one after another, and
  the window shows each as it is ready. The light of the sky is filtered from faces of
  256², drawn from the same model. In
  the rasterizer a perfect mirror therefore shows the sky with texels of a third of a
  degree. The rays of the path tracer see the background's own picture.

## Haze of the rasterizer

- **One text.** `crates/bevy_pbr/src/air` of the Bevy fork owns the air on the graphics
  card: the way of a ray and its transmittance (`path.wesl`), and the scattered light
  (`light.wesl`). The path tracer and the rasterizer import both.
- **Volume.** For each camera a compute pass fills 48 x 48 x 64 texels along the view
  (`light_volume.wesl`), 1.2 MB, before the main pass. A texel holds the mean luminance
  of the air over its ray, which is the scattered light divided by the light that is
  taken away. That mean is smooth where the light itself is not. Its layers are even in
  the logarithm of the distance in the air, up to the longest way that a ray can have.
- **Fragment.** `through_air` (`haze.wesl`) computes the transmittance of its own ray
  without steps (`air_way`) and reads the mean from the volume. Up to 50 km and 2 km of
  rise, which is most of what a camera on the ground sees, one exponential of the middle
  height and a series give the depth. Otherwise the height around the densest point of
  the ray is a parabola of the distance, so the integral of an exponential density is a
  scaled complementary error function, and that of the ozone a polynomial. The
  transmittance is within 0.0005 of the exact one from 2 m to 450 km above the ground.
  So the horizon has no bands, and MSAA edges and transparency by layers (OIT) have the
  haze of each fragment. The path tracer dims its rays to the Sun and to lamps with the
  same function.
- **Shadows.** Each layer of a texel looks for the Sun along four rays in the shadow map.
- **Sunlight.** The engine marks the Sun with `DimmedByAir`. The lit functions multiply
  its colour outside the air by one sample of the table of transmittance, for the height
  of the fragment and the Sun's elevation there. The path tracer reads the same table for
  each point that it lights, also inside smoke.
- **Glass.** What a surface with transmission shows is a copy of the picture, which has
  the air up to the camera. `without_air` takes the part before the surface away, and the
  haze of the surface puts it back once.
- **Accuracy**, computed outside the engine against 128 steps, for lit grey surfaces up
  to 2000 km away; the largest error in 95 % of the picture: 0.3 % for a camera at 2 m,
  0.6 % at 10 km, 1.3 % at 50 km, 2 to 3 % at 400 km. In 0.5 % of the picture, along the
  limb seen from 400 km, it can pass 8 %. The table of light that was scattered before
  was a smooth stand-in of the same size.
- **Rejected:** Bevy's `Atmosphere` computes its own tables and sky and draws its haze
  over the depth picture, so see-through surfaces have none; `DistanceFog` has no
  heights; `VolumetricFog` marches a box for each pixel. A volume of light and
  transmittance is too coarse at the horizon and from orbit.

## Open

The time of a picture on the CPU has not been measured. On the GPU, at 1920x1080 with
the whole picture ground, the development build measures:

| | GeForce RTX 5060 Laptop | Radeon 610M (integrated) |
|---|---|---|
| Transmittance alone, camera at 2 m / 3 km / 400 km | 0.04 / 0.09 / 0.07 ms | 0.8 / 2.4 / 2.0 ms |
| Haze and sunlight by height in the main pass, near / far ground | the whole pass is below 0.5 ms | 6.8 / 2.8 ms |
| Volume of scattered light with shadows, near / far ground | 0.10 / 0.05 ms | 1.1 / 0.6 ms |
| Light of a new sky, once for each step | below 1 ms | about 34 ms |

The last row is an estimate: the filtering of a take of one minute, divided by the five
steps that the Sun moves in it. Haze is the mean of three rounds with the air on and off
in turn; single runs of the integrated card differ by 20 %.

The haze costs the integrated card two to three times more inside a lit shader than
alone. The reason is not known; the shader does not use more registers.

## Decisions for the owner

1. **Real stars.** Recommended: keep the synthetic field until a scene needs
   constellations, then bake the bright stars of a public catalogue through the
   asset pipeline.
2. **Star brightness.** Recommended: keep `starGain` 1. A night shot sets its
   exposure; a picture with a lit planet and stars together authors a larger gain
   and is then not photometric.
3. **Sunlight for power models.** Recommended: publish the air's transmittance to
   cosimulation as its own signal, when a twin needs solar power on the Earth.
