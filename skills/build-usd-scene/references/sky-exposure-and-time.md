# Sky, exposure and time

Read this when the picture is dark or washed out, or for stars, haze, dates and animated
objects. Ownership:
[environment domain](../../../docs/architecture/23-domain-environment.md).

## Exposure

Brightness is `illuminance / 2^EV100`. Author both on purpose: the Sun's
`inputs:intensity` and `lunco:env:exposureEv100` on the `LunCoEnvironment` prim. One value
from one scene and the other from another is wrong by several stops.

## Sky

| Need | Use |
|---|---|
| Stars without a download | `lunco://components/environment/starfield_sky.usda` (`LunCoProceduralSkyAPI`). It is a background, not a sphere: no radius, no mesh |
| Real star catalogue | `lunco://components/environment/catalogue_sky.usda`, after you prepare `engine/celestial/stars` in Data & libraries. Look at it across the +Z meridian and with the camera moved |
| Light from a texture | `UsdLuxDomeLight`; this is light, not a backdrop |

**Earth has its sky already.** Give the root `LunCoAnchorAPI` with body 399 and the shared
Sun. Add no sky, haze volume or fill light.

- Hazy day: `LunCoAtmosphereAPI` on the root, `lunco:atmosphere:turbidity`.
- Studio without air: `lunco:atmosphere:enabled = false`.
- Flat test track without an anchor: `LunCoAtmosphereAPI`, `lunco:atmosphere:body = 399`.
  The Sun then stands as authored.

## Time

After the scene has loaded, `scene.time.select` runs once: it takes a valid nonzero
`lunco:time:epochJd` of the root, else the computer's UTC as TDB. Physics, celestial
placement, animation and terrain wait for it. Author the epoch for a repeatable scene.

## Animated objects

Author ordinary USD time samples, `double3 xformOp:translate`. The sample time is seconds
from the epoch × `timeCodesPerSecond` (24 when omitted). Do not write a trajectory
component.

People, animals and bending shapes use `UsdSkel`: a `SkelRoot` with a `Skeleton`, a
`SkelAnimation` and bound meshes. Files exported from Blender or Maya work as they are. For a
walk that repeats apply `LunCoSkelPlaybackAPI` to the `SkelRoot`; to change what a figure does
send `PlaySkelAnimation { target, animation, looping, blend_secs }`. See
[skeletons](../../../docs/architecture/21-domain-usd.md#skeletons).

For parts that appear by phase or year use sampled `visibility`, or a variant. See
[stages of a scene](../../../docs/architecture/21-domain-usd.md#stages-of-a-scene-timed-visibility-or-a-variant).
