---
name: visualize-physics-with-shaders
description: >
  Make a LunCoSim part show a simulated value: a strut that glows with load, a panel that
  shows temperature, charge or slip, an engine flame driven by thrust, a lamp that follows
  a model. Covers WESL `Material` inputs, USD connections to `inputs:`, `ShaderLook`, driven
  lights and transforms, plumes and volume shaders. Use for "colour this by load", "my
  driven uniform does nothing", "the flame does not follow the engine". For the physics use
  compose-multidomain-twin, for wrong terrain, shadows or light use render-quality.
---

# Show physics values with shaders

A visual is a consequence of physics. The solver computes a number, a port publishes it, a USD
connection carries it, the shader draws it. No script paints or animates.

```
Modelica or Avian  →  port  →  USD connection  →  WESL uniform
```

**One direction only.** A picture-only model or shader reads simulated ports, and nothing simulated
reads it back. Say so in the model's description ("picture only, no force on anything") and in the
Twin's `docs/MODEL.md`.

Read first:
[driving a parameter from the simulation](../../docs/architecture/shader-layers-and-params.md#driving-a-parameter-from-the-simulation).
For flames also [propulsion plume](../../docs/architecture/propulsion-plume.md); for volumes
[what a volume shader is](../../docs/architecture/50-usd-driven-visuals.md#what-a-volume-shader-is).

## Steps

**1. Declare the parameter in the WESL.** The engine reads the `Material` struct and the `//!@`
annotations. A field that is not there does not exist.

```wgsl
//!@ui      base_color  color "Strut colour"
//!@default base_color  0.55,0.57,0.60
//!@ui      load_frac   0 1   "Load fraction (driven)"
//!@default load_frac   0.0
struct Material {
    base_color: vec4<f32>,
    load_frac:  f32,
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let hot = vec3<f32>(1.0, 0.15, 0.05);   // the colour ramp is a look decision
    return vec4<f32>(mix(material.base_color.rgb, hot, material.load_frac), 1.0);
}
```

An opaque surface that the path tracer must draw declares `//!@capability lunco.surface.v1` and gives
`surface_at` (`assets/shaders/surface.wesl`, examples `worn_finish.wesl`, `solar_cells.wesl`); see
[surfaces given as functions](../../docs/architecture/50-usd-driven-visuals.md#surfaces-given-as-functions).

**2. Declare it on the Shader prim too**, with its resting value. Without this line the wire is dead.

```usda
def Shader "Surface" {
    uniform token info:implementationSource = "sourceAsset"
    uniform asset info:wesl:sourceAsset = @lunco://shaders/strut_glow.wesl@
    float inputs:load_frac = 0
}
```

**3. Find the port that already publishes the result.** Bodies, colliders and joints publish their state;
a `PrismaticJoint`'s `force` is the spring's own reaction in newtons. Do not write a model that restates it.

**4. Connect it on the bound geometry, and scale on the wire.**

```usda
def Mesh "LegPX_Strut" (prepend apiSchemas = ["MaterialBindingAPI"])
{
    rel material:binding = </Looks/StrutMat>
    float inputs:load_frac.connect = </DescentLander/LegPX_Spring.outputs:force>
    float lunco:factor:load_frac = 0.00066667   # 1 / 1500 N rated
}
```

The geometry holds the wire because the material is shared: each leg has its own load, and a driven prim gets
a private copy of the material. This is a LunCo convention; other USD tools keep the connection but do not
follow it.

`lunco:factor:` and `lunco:offset:` convert units only. A negative factor means that the joint's axis is
backwards; fix `physics:localRot0`. Do not put the rating in the shader, a script or a model.

**5. Verify.** `luncosim --validate <scene or .wesl>`, then `read_ports` on the prim. If the value moves there
and the colour does not, look at the shader. If the value does not move, look at the wire.

## Drive a light or a transform

The same wire drives scalar inputs of scene properties:

| Prim | Inputs |
|---|---|
| Point or spot light | `light_intensity`, `light_radius`, `light_color_r/g/b` |
| Transform | `translation_x/y/z`, `scale_x/y/z`, and `turn_x/y/z`: radians about the part's own axes, from its authored attitude |

```usda
def SphereLight "PlumeLight" ( prepend apiSchemas = ["LunCoLightAPI"] )
{
    rel lunco:light:standsFor = </…/Flame>
    float inputs:light_intensity.connect = </…/Photometry.outputs:intensity>
    float inputs:light_radius.connect    = </…/Photometry.outputs:radius>
}
```

The window draws these inputs for the same moment as the bodies, between two ticks.

Drive a transform only on a prim that nothing else moves: no rigid body, no joint. A transform computed per
tick in a script is animation and is not allowed here.

## Engine flames

- Modelica computes gas stations and light, the shader integrates emission, USD connects them. The stock model
  is `/DescentLander/PlumePhotometry`.
- `standsFor` names the volume whose light the lamp gives. Without it the path tracer counts the light twice. A
  flame that lights its surroundings gets `VolumeLightAPI` on its Cylinder.
- Thrust and flow for a cluster: set `PlumePhotometry.engine_count` to the number of nozzles, keep the inputs as
  totals, and give each nozzle its own exit radius and area. Do not send the whole cluster's light to every
  nozzle.
- Put the Cylinder's nozzle end at the bell exit, pointing downstream. Keep a non-zero scale while idle; start
  throttle and light at 0. Do not scale the frame of a force actuator.
- A reusable nozzle must not name a vehicle's absolute material path.
- Prove it: at zero thrust `render_throttle`, `visual_length_fraction` and `intensity` are 0, and `radius` stays the
  exit radius. In a burn those three are positive, and reach both volume and light. Then look at the picture. If the
  model does not run, report the wiring as present and the result as unverified.
- Hot metal follows temperature, not throttle: use the shared `blackbody_radiance`
  (`scripts/render/generate_blackbody_radiance.py` generates its coefficients). It still glows after shutdown.

## Volume shaders

- Connect `outputs:volume` and define `light_along(ray) -> VolumeLight` from `lunco://shaders/volume.wesl`, without
  `@fragment`. Return cd/m² and the stopped share of the light behind. End the march at `ray.solid_m`.
- If the medium takes long to work out, declare a grid (`//!@grid x y z` and `grid_point`): the engine fills it once per
  change of the parameters. A formula can come from a Modelica model (`gen_shader_functions`). Both:
  [drawing volumes](../../docs/architecture/50-usd-driven-visuals.md#what-a-volume-shader-is).
- Start the march with `volume_march_start(ray.pixel, full, moment)`, with the moment from a model, never
  `globals.time`.
- Sunlight inside: import `sun_direction.wesl`. The site's up and height: import `site_frame.wesl`. The render
  world's Y is not up on a turning planet.
- Do not add a `sample_index` input: it repeats the integration for every MSAA sample.
- An additive surface shader returns integrated RGB and zero alpha. Dividing by coverage gives a hard bright edge.

## Traps

- **The object vanishes or turns magenta after a shader edit:** the shader does not compile. Run
  `luncosim --validate <file>.wesl`. `patch` and `pass` are reserved words.
- **Lists:** shader inputs are scalars and vectors. For a profile publish a few stations as separate inputs.
- **A vector cannot be driven by one wire.** Drive components, or better, ramp the colour in the shader from one scalar.
- **Names are the exact snake_case WESL names** in connections, `ListPorts` and writes. A scalar drive needs a declared
  `f32` input.
- **A name that nobody declares is refused** and logged as a dangling wire. Check the Shader prim first, then the WESL.
- **`//!@engine` fields** (`sun_vis`, `sun_dir_world`, `albedo`, `weight_rough`, `site_frame_rotation`) are written by the engine
  each frame. A wire to one of them loses silently.
- **`inputs:` is also the spelling of simulation ports.** Do not give a WESL parameter the name of a port on that prim.
- **Constants** such as `seed` belong on the Shader prim. An unconnected scalar on the geometry changes nothing.
- **It glows too early:** something publishes a demand, not a result. A strut reads its spring's reaction, which is zero until
  contact.
- **A sensor is not the part's own state.** Do not colour a strut from an altimeter.
- **Wheels:** use the solver's tire or joint force of that wheel type, not the body's force accumulator. Scale debug arrows and
  limit their length.
- **Vertex displacement** needs `displacement_bound_m` that contains the whole motion, or the mesh is culled.
- Driven rows are read-only in the inspector.
- No ramps against a clock, phase or altitude in place of the physical value.

## Gates

| Changed | Run |
|---|---|
| Wire rules | `shader_wire_lint` |
| Delivery, range rejection, release of a hold | `lander_plume_activity`, also windowed with `scripts/api/run_editor_scene_test.py` |
| Plume field | `scripts/api/test_plume_field_contract.py --output <dir>`, with its red control |
| Volume against foreground, embedded and inside views, MSAA | `scripts/api/test_plume_depth.py` |

Mechanism, for engine changes: `SHADER_PARAM_BACKEND` (`crates/lunco-usd-sim-shader/src/ports.rs`) and
`SCENE_PROPERTY_BACKEND` (`crates/lunco-usd-bevy-scene-ports/src/lib.rs`) receive the values. Use `set_value` for authored and
`set_live` for driven parameters, so that a new sample does not change the port topology.
