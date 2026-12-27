---
name: visualize-physics-with-shaders
description: >
  Wire simulated values into visible WESL material parameters in LunCoSim, such
  as load, heat, charge, slip, or temperature visualization. Use for shader
  `Material` inputs, `ShaderLook::live`, USD connections, and values that must
  follow physics. Visual consequences are wired from authoritative outputs, not
  scripted; use compose-multidomain-twin for the physics and build-usd-scene for
  scene authoring.
---

# Visualizing physics values with shaders

**A visual is a consequence of physics, not a performance of it.** A strut turns
red because it is carrying load, on the same tick and by the same number the
solver computed. Nothing samples a clock, nothing tweens, and nothing in rhai
paints anything.

The chain is three links, each owned by the layer that knows the fact:

```
Modelica / avian  ──►  a port  ──►  a USD connection  ──►  a WESL uniform
   computes it        publishes it     wires it            draws it
```

## The mechanism

There is no shader-specific plumbing. Shader parameters are ordinary **port
sinks**: `rewire_usd_connections` turns any `inputs:*.connect` into a
`SimConnection` without caring what the target is, `propagate_connections` writes
it through `PortRegistry`, and `lunco-render-bevy`'s `SHADER_PARAM_BACKEND`
receives it into `ShaderLook::live`, which `rebind_changed_shader_look` drains to
the GPU. Same graph as a thruster force or a battery load.

Connected names are seeded as empty slots in `ShaderLook::live()`. The compiled
wire resolves the slot at a topology boundary and writes by handle thereafter;
the first sample does not change the slot layout. Use `set_value` for authored
parameters and `set_live` for engine-owned updates so topology identity changes
only with the authored parameter shape.

## Recipe

**1. Declare the parameter in the WESL.** The engine reflects the `Material`
struct — field names, offsets, and the `//!@` annotations — straight out of the
file. A field that isn't declared here does not exist.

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
    // The RAMP is a look decision and belongs here. The NUMBER being ramped is a
    // physics result and does not.
    let hot = vec3<f32>(1.0, 0.15, 0.05);
    return vec4<f32>(mix(material.base_color.rgb, hot, material.load_frac), 1.0);
}
```

An opaque surface that the path tracer must draw too declares
`//!@capability lunco.surface.v1` and gives its surface as `surface_at`
(`assets/shaders/surface.wesl`); its fragment stage only lights that function. Driven
parameters reach both renderers. `solar_panel.wesl` is the example, and
[Surfaces given as functions](../../docs/architecture/50-usd-driven-visuals.md#surfaces-given-as-functions)
has the limits.

**2. Find the port that already publishes the physical result.** Bodies,
colliders and joints expose their state as ports because they exist — a
`PrismaticJoint`'s `force` is the spring's own reaction, in newtons, computed by
the solver that integrates it. Nothing needs authoring to make it available, and
a model written to restate it would be a second copy of the same fact.

**3. Wire it on the BOUND GEOMETRY, and normalise ON THE WIRE.** The sink's SSP
linear transformation (`lunco:factor:<port>` / `lunco:offset:<port>`) turns the
raw physical quantity into the shader's 0..1 parameter, so the rating is one
number sitting next to the wire that uses it. The shader saturates.

```usda
def Mesh "LegPX_Strut" (prepend apiSchemas = ["MaterialBindingAPI"])
{
    rel material:binding = </Looks/StrutMat>
    float inputs:load_frac.connect = </DescentLander/LegPX_Spring.outputs:force>
    float lunco:factor:load_frac = 0.00066667   # 1 / 1500 N rated
}
```

**A `lunco:factor:` is a UNIT CONVERSION, and nothing else.** It carries the
rating that takes newtons to a 0..1 fraction. Never put a SIGN in it. Which way
a mechanism travels is a fact about the joint, authored once in its
`physics:localRot0`; a sign in the factor states it a second time, and makes the
render wiring silently depend on an orientation it never names. If a wire needs
a negative factor to look right, the joint's axis is backwards — fix it there.

**4. Verify.** `read_ports` on the prim lists every declared parameter with its
live value; the inspector shows driven rows greyed out. If the value moves in
`read_ports` and the colour doesn't, the problem is the shader; if it doesn't
move there, the problem is the wire.

## The same wire drives a LIGHT, and a transform

A shader uniform is not the only render-side sink. `lunco-render-bevy`'s
`SCENE_PROPERTY_BACKEND` (`scene_ports.rs`) exposes the properties a simulation
legitimately drives, as scalar In ports on the prim that carries the component:

| Component | Ports |
|---|---|
| `PointLight` | `light_intensity`, `light_radius`, `light_color_r/g/b` |
| `Transform` | `translation_x/y/z`, `scale_x/y/z` |

```usda
def SphereLight "PlumeLight" (
    prepend apiSchemas = ["LunCoLightAPI"]
)
{
    rel lunco:light:standsFor = </…/Flame>
    float inputs:light_intensity.connect = </…/Photometry.outputs:intensity>
    float inputs:light_radius.connect    = </…/Photometry.outputs:radius>
}
```

The engine plume is the worked example: Modelica supplies conservative gas
stations, an energy-bounded optical estimate and transported distance; USD
connects these to `plume.wesl` and a local light. A Cylinder bounds the expanding
field. The lamp names the volume whose light it gives in `rel lunco:light:standsFor`, or the
path tracer counts that light twice. Apply `VolumeLightAPI` to the Cylinder of a flame that lights
its surroundings: the path tracer then samples it as a light, with less noise. Modelica owns gas math; WESL integrates emission and advected detail;
Rhai authors connections and test stimuli. Read the
[model and limits](../../docs/architecture/propulsion-plume.md) before changing
this contract. The observation horizon is not a physical vacuum plume length,
and optical defaults are not calibrated Griffin data.

Raymarched volumes also need scene occlusion. Declare the generic
`//!@capability lunco.volume-depth.v1` and clip each ray against native opaque
depth. The renderer owns prepass lifetime and proxy pipeline state; shader code
owns integration up to the surface. A cylinder depth test alone does not clip
gas behind a leg inside the bound. Verify foreground/embedded/background
occluders, inside cameras, both projections and MSAA with
`scripts/api/test_plume_depth.py`; inspect actual vehicle views with their
authored bloom restored. This is a render-boundary concern, not Modelica math
or a per-frame Rhai visibility rule.

Write a new volume with the helpers of `volume_resolution.wesl` and declare
`//!@capability lunco.volume-resolution.v1`, so a scene can draw it at half or quarter
resolution. Give `volume_march_start` a moment from a model, never `globals.time`. See
[Volumes at reduced resolution](../../docs/architecture/50-usd-driven-visuals.md).

### Aggregate propulsion with multiple nozzles

When a propulsion model publishes cluster-total thrust and flow but the vehicle
has one visual nozzle per engine, set
`PlumePhotometry.engine_count` to the configured nozzle count. Keep the input
thrust and flow aggregate; supply each nozzle's own exit radius and area. The
photometry model divides the extensive cluster values before deriving the
per-nozzle momentum flux, exit pressure, and light output. Connect the same
per-nozzle results to one volume and one light at each nozzle. Source
the count from the Twin's typed engine-instance configuration and verify the
authored model parameter against it. Do not send the undivided cluster light to
every nozzle or calculate per-engine plume state in Rhai.

Place the Cylinder nozzle end at the measured bell exit plane and orient its
expansion downstream. Preserve an invertible authored scale while idle; shader
inputs keep it dark. Do not scale a physical force-actuator frame. Start its throttle and light intensity at zero;
the simulation's live outputs reveal the flame during a burn.
Keep vehicle-specific material paths in the vehicle composition layer; a reusable
nozzle component must not point at a particular vehicle's absolute material path.

### Prove a plume is driven by the simulation

An authored connection proves only that a route exists. Before reporting a visible,
simulation-driven flame, confirm the continuous model compiles and produces samples,
then compare an idle sample with a powered sample:

- At zero delivered thrust, `render_throttle`, `visual_length_fraction`, and
  `intensity` are zero. `radius` remains the physical exit radius; zero light
  intensity and the shader's zero throttle keep the plume dark.
- During a burn, those three outputs are finite and positive, and the powered
  values reach the volume and light through the composed USD connections.
- Read the composed ports on the photometry model and at least one flame/light
  sink, then inspect the rendered vehicle to confirm the volume responds and the
  light affects nearby terrain. A solver sample proves the values; a rendered
  inspection proves the visual result.

If the model is unbalanced or has no run, report the authored wiring as present
and the dynamic/visual result as unverified. Do not make Rhai animate the flame to
hide a missing solver result. The Griffin status example is in its Twin's
`contracts/implementation_gaps.md`.

**A driven `Transform` is not a licence to animate.** A transform WIRED to a port is
a consequence — some model or joint published the number and the stage shows where
it came from. A transform COMPUTED per tick in a script is animation, and is still
forbidden. Also: drive a transform only on a prim nothing else moves, or the wire
fights the USD projector, a rigid body, or a joint.

## Why the wire goes on the gprim, and what it costs

A `UsdShade` input belongs to the **material**, which is shared by every prim
bound to it. A driven value is the opposite — per-instance; four legs each report
their own load. So the bound geometry is where the meaning lives, and the engine
makes that prim's material private (`ShaderLook::unshared`) so one leg's glow
does not paint its three siblings.

**Be honest that this is a LunCo convention, not portable USD.** Attribute
connections are core Sdf, so this is spec-legal and round-trips — but `inputs:`
is a UsdShade convention, and connectability is gated by
`UsdShadeConnectableAPIBehavior`, which registers Shader/NodeGraph/Material and
never a Gprim. Hydra's `HdMaterialNetwork` never walks this edge; usdchecker's
shading validators never see it; Omniverse and MaterialX (`<geompropvalue>`)
ignore it. The `material:binding` chain is portable, **the drive is not**.

The standard answer to "one material, varying per gprim" is `primvars:` plus a
`UsdPrimvarReader` node — and it would delete `unshared` and the private material
outright. We don't use it yet because the binder resolves a single shader, not a
network, so a reader node would have nothing to evaluate it. That is a deliberate
deferral with a known migration path, not the absence of a standard.

## Gotchas

- **A custom additive shader must return integrated emission.** Bevy's Add
  material shares `BLEND_PREMULTIPLIED_ALPHA` with premultiplied blending.
  For an optically thin plume, return integrated RGB and zero alpha.
  The normalized broad/core profiles partition one radiative estimate through
  `core_fraction`. Keep `seed` stable in authored USD and `steps` as a total ray
  budget. The stock passive model lives at `/DescentLander/PlumePhotometry`.
  Dividing the additive RGB by coverage leaves a bright hard edge as density
  approaches zero. Check both material modes in a windowed burn and shutdown,
  including an oblique view and a small RCS nozzle.

- **DECLARE A DRIVEN PARAMETER ON THE SHADER PRIM, not only in the WESL, and put
  the connection on the geometry.** The rule is in
  [Driving a parameter from the simulation](../../docs/architecture/shader-layers-and-params.md#driving-a-parameter-from-the-simulation).
  `--validate` reports a connection that breaks it. The authoring pass decides what counts as a
  shader drive by intersecting the gprim's connected `inputs:` against the
  parameters the bound **Shader prim** authors — it reads USD, not the reflected
  schema, which does not exist until the `.wesl` asset loads. A parameter that
  appears in `struct Material` but is absent from the Shader prim is therefore not
  in the driven set: the port backend refuses the write and the uniform sits at its
  default forever. Author it with its resting value:

  ```usda
  def Shader "Surface" {
      uniform asset info:wesl:sourceAsset = @lunco://shaders/strut_glow.wesl@
      float inputs:load_frac = 0     # ← declared here, or the wire is dead
  }
  ```

  The Shader prim is the shader's **interface**; the WESL is its implementation.
  Both must name the parameter.
- A vertex-displaced mesh needs an authored `displacement_bound_m` large
  enough to contain its entire displacement range. The render adapter expands
  the original mesh extents when that bound or its source mesh changes. Removing
  displacement restores the mesh extents used for visibility.
- **A name neither declares is refused** — and that is the feature. It surfaces as a
  dangling-wire warning from propagation instead of a silent dead uniform.
  If your wire logs as dangling, run `--validate` on the scene, then check the Shader prim's `inputs:` first, then the
  WESL field list.
- **Runtime names are the exact snake_case WESL keys.** `ListPorts` publishes
  these keys; geometry connections, named reads, writes and resolved connections
  use them without conversion. USD material parameter authoring performs its
  WESL name conversion before publishing `ShaderLook`. Scalar writes
  require a driven input with an explicitly authored `F32` value and must fit
  its GPU storage range. The authored type governs admission; replacing a live
  override of another type must still accept a valid scalar write.
  Run `lander_plume_activity` through the production
  scene runner and repeat its authored gate in the windowed API host when changing this boundary;
  its authored checks cover declared names, slot identity, range rejection and
  next-tick release of the temporary test hold back to its connected source.
  Use the shared `scripts/api/run_editor_scene_test.py` with this scene,
  an explicit `--port`, `--timeout` and `--log` for the windowed production host.
- **Publish the physical quantity, not the driving term.** A strut fed the
  proximity-gated force pressed *onto* the leg reads fully loaded while still in
  the air, and glows red *before* touchdown. The honest number is the spring's
  own reaction, exactly zero until compression starts — and it comes off the
  joint that integrates the spring (`PrismaticJoint`'s `force` port), never from
  a second copy of the spring law. **When a visualization "happens too early",
  suspect something is publishing an input rather than a result.**
- **A wheel diagnostic must use its realization's result.** Raycast wheels may
  expose solved tire and normal forces; jointed wheels may expose the solver's
  joint reaction. The body's integration accumulator is not a per-wheel contact
  force. If a debug arrow is drawn from a raw velocity or force, apply an
  explicit unit scale and cap its render length so a transient cannot become a
  line across the terrain.
- **Normalise on the WIRE, not in the shader, a script, or a model.** The affine
  `lunco:factor:<port>` / `lunco:offset:<port>` on the sink is exactly the SSP
  `LinearTransformation` — a unit conversion, never a sign or an orientation
  fixup — and a rating is one number: re-rating the strut is a
  single edit next to the connection it scales. Writing a `.mo` to hold one
  constant buys a whole solver instance and a second place for the number to
  drift.
- **Don't collide with an `//!@engine` field.** Fields annotated `@engine` are
  filled by Rust every frame (`sun_vis`, `albedo`, `sun_dir_world`,
  `weight_rough`, `site_frame_rotation`). A wire pointed at one of those loses the race every frame,
  silently. Pick a name the engine does not own.
- **Driven parameters are read-only in the inspector.** An active override in
  `ShaderLook::live()` is engine-owned and its control is disabled — editing it
  would be a lie, since the next tick overwrites whatever was typed. Seeing the
  value move is the point; editing it is not.
- **`inputs:` is the spelling for EVERY port, not just shader parameters.** A
  prim commonly carries simulation wires alongside its shader drives. The
  material layer intersects against the shader's declared inputs precisely so
  those simulation wires are not mistaken for shader drives — if you add a
  parameter to the WESL, check you have not just shadowed a sim port name.
- **A vec parameter cannot be driven by one wire.** A connection carries one
  `f64`. Drive components individually (`inputs:tint_r`) or ramp the colour inside
  the shader from a scalar — the latter is almost always what you want, because
  the ramp is a look decision.

## Anti-patterns

- ❌ Painting colour from rhai (`set(me, "PbrLook.emissive.red", …)`) — that is
  animation, not visualization; it re-derives in a script what physics already
  computed, and it drifts the moment the model is re-tuned.
- ❌ Ramping against a clock, a phase, or an altitude threshold instead of a
  physical result. If the shader needs to know the mission timeline, the value
  being drawn is the wrong one.
- ❌ Hardcoding the full-scale constant in the shader — re-rating the part then
  silently lies about every instance.
- ❌ Reading a SENSOR to drive a physical part's visual. A strut's glow follows
  its own reaction force, not an altimeter that sits 3.3 m away; see
  [`compose-multidomain-twin`](../compose-multidomain-twin/SKILL.md).

For hot metal, interpolate physical temperature before calling the shared
`blackbody_radiance` mapping. Regenerate/check its coefficients with
`scripts/render/generate_blackbody_radiance.py`; the physical CIE reference stays
at that owner. Run `scripts/api/test_plume_field_contract.py --output <dir>` for
GPU radiance, radial/support/phase and ray-budget checks with a red control, then
the depth fixture and production wall warm-up/shutdown/cooling gates. Never gate
stored thermal emission on current throttle.

For constant optical parameters, author the bound `Shader.inputs:*` owner.
Unconnected scalar inputs on a Gprim are not material overrides. Connected
Gprim shader ports are for live producers. Check the published runtime material
port against USD when accepting a per-emitter constant such as `seed`.

For a volume that lights itself with sunlight, import `sun_direction.wesl`: the Sun
in render, object and site axes, its illuminance and the shadows of opaque
objects. For the site's up in the object's axes and the height above the body,
import `site_frame.wesl`. Never take the render world's Y for up: at a site on a
turning planet it is not. See
[Sunlight in a volume shader](../../docs/architecture/50-usd-driven-visuals.md#sunlight-in-a-volume-shader).

For a volume on an MSAA camera, avoid a `sample_index` input that duplicates the
whole integration. `plume.wesl` shares its centre ray, reads covered depth exits,
and averages segment visibility. Validate partial opaque coverage and inside
cameras; do not replace the depth texture with a nearest-only resolve. The
wrapped cubic noise lattice avoids evaluating two complete fields per octave.
