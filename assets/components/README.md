# Components

Components are reusable parts, not scenes or complete vehicles. Group them by
what they are so the spawn palette and text search expose a stable category:

- `avionics/`, `comms/`, `gnc/`, `payload/`, `power/`, `thermal/`
- `mobility/` for wheels, motors, gearboxes, and suspension
- `cameras/` and `lights/` for reusable presentation hardware
- `collision/` for hidden collider shapes that a part references beside its drawn shape
- `environment/` for non-spawnable environment source/adaptor prims
- `mechanisms/` for parts that a motor moves: hoist, sliding door, telescopic mast, folding ramp
- `mounting/` for plug/socket examples and mounting hardware
- `interfaces/` for explicit port-contract boundaries, such as the
  double/single precision adapters
- `terrain/` for reusable terrain fixtures and soils (`terrain/soils/lunar_regolith.usda`, referenced by `LunCoTerrainAPI` grounds)

A part owns its intrinsic model, ports, geometry, and mount frames. It does not
name a battery, host vehicle, or mission. The parent USD assembly owns those
connections.

For a new reusable parametric part, the live Editor can use
`assembly_builder::component_bundle_facts` and `component_bundle_plan` to
author its standard geometry, collision/material bindings, mass, dimensions,
frames, and actuator endpoints through one reviewed Rhai plan. Articulation
and socket attachment remain explicit assembly contracts.

The generic builder uses existing USD owners wherever possible: `UsdGeom` for
shape and transforms, `UsdPhysics` for rigid-body mass/collision facts,
`UsdShade` for material bindings, `kind` for assembly identity, and
`inputs:`/`outputs:` for authored parameters and ports. Units, actuator limits,
and deployment state are caller-side or owned by Modelica/joint contracts; do
not add unregistered `lunco:` properties to duplicate them. Validate a
hand-authored or generated component with
`assembly_audit::standard_component_report(doc, manifest)` before committing
it.

For repeated instances, use
`assembly_builder::referenced_instance_pattern_plan` with explicit ordered
placements; use `referenced_instance_mirror_plan` for a local-axis reflected
translation. Both reuse the generic reference planner and preserve standard
USD identities and transforms.

For a human or AI editing an existing component, use
`assembly_builder::editable_property_catalog` to expose its standard USD
properties, exact types, units, composed values, edit scope, and source path.
Use `editable_property_patch_plan` for a generation-checked dry change set,
then review and commit its `.ops` through `assembly_edit`. Structural or
derived fields remain read-only, and unregistered `lunco:` properties are not
invented as a second component schema.

When several owned facts must change together, use the generic
`component_editor` Rhai library. Its `update_context`/`selected_update_context`
functions combine the exact authoring checkpoint with the property catalog;
`update_plan` delegates to the existing topology-preserving bundle update
planner. Supply the explicit bundle recipe from the owning Twin/model package,
review the returned `.ops`, and commit one proposal. The library does not
infer component recipes or add a core component registry.

Before adding a component, search by domain API, connector, and Modelica class:

```sh
rg -n "LunCo[A-Za-z]+API|connectors:|info:sourceAsset" assets/components
```

The reusable headlight is intentionally split into two facets: `lights/headlight.usda`
owns the standard USD lamp, casing, and lens, while
`lights/headlight_controller.usda` owns the Modelica enable/photometry/load
interface. A vehicle mounts the pair and wires the controller's
`outputs:light_intensity` to the lamp's `inputs:light_intensity` LunCo light port;
the runtime maps that port to standard USD `inputs:intensity`. Rhai writes the
vehicle command input and Modelica owns the electrical math.

Communications uses the same separation. `comms/antenna.usda` owns the passive
steerable dish and its directional link phase centre; `comms/radio.usda` adds an
optional Modelica link budget. `comms/wifi_radio.usda` is a separate
chassis-mounted device with its own generic geometry endpoint and `WifiLinks`
projection. Do not put `LunCoWifiAPI` on the dish feed: a Wi-Fi radio is not the
high-gain antenna.

`cameras/visual_review_camera.usda` is the shared observer for deterministic
tutorial captures. Visual fixtures reference it and author only their
subject-specific pose; numeric scenes keep their own lean camera contract.

## Vehicle detail parts

Use these as child references under the indicated host. Their geometry follows
the host. The existing body, joint, collision shape and ports stay on the
assembly. Each part brings its own local bindings to the
[vehicle finishes](../materials/README.md). Dimensions below are in metres.

| Part | Reference root | Placement |
|---|---|---|
| [Landing foot](mobility/footpad_crown.usda) | `/FootpadCrown` | Centre on the top face of a radius 0.455 pad, +Y up. |
| [Strut fittings](mobility/strut_collars.usda) | `/StrutCollars` | Centre on the fixed radius 0.22, length 3.2 housing with the moving rod exiting along −Y. |
| [Running gear](mobility/running_gear.usda) | `/FourWheel`, `/SixWheel`, `/Spindle` | Compose a layout on the vehicle root. Use the spindle separately for a rigid axle. See [rover wiring](../vessels/rovers/README.md#choosing-a-running-gear-layout). |
| [Assembled wheel](mobility/rover_wheel.usda) | `/Left`, `/Right`, `/CompactLeft`, `/CompactRight` | Choose the outboard side and drum size. Supply the suspension at the same wheel path. |
| [Sprint wheel](mobility/sprint_wheel.usda) | `/SprintWheel` | Mount as the sole visible render root on a 0.4 m wheel. Rotate the left instance 180° about Y. |
| [Box chassis](mobility/chassis/box_chassis.usda) | `/Chassis` | Set the structural envelope and mass on the cube. Its grille and service panels follow its scale. |
| [Deck array](power/rover_array.usda) | `/RoverArray`, `/SkidArray` | Place 0.05 above the hull top. Size the 0.02 thick frame for the deck or use the skid rack with its fixed frame and mast collars. |
| [Stereo camera](cameras/inspection_head.usda) | `/InspectionHead`, `/DeckMast` | Mount the housing on a yoke or place the short tower by its foot. The optical axis faces −Z. |
| [Wheel hub](mobility/hub_cover.usda) | `/HubCover` | Put the origin on the outer face, +X outboard. Scale uniformly by wheel radius divided by 0.4. |
| [Chevron tread](mobility/wheel_tread.usda) | `/WheelTread` | Centre on an X-axis wheel. Scale by (width, radius, radius). The bars extend 1.2% above the contact radius. |
| [Chassis trim](mobility/chassis/box_trim.usda) | `/ChassisTrim` | Inherit the unit box's scale. The front grille faces −Z. |
| [Optical windows](cameras/inspection_optics.usda) | `/InspectionOptics` | Centre on the −Z face of a camera enclosure. The two optical centres are 0.09 apart. |
| [Array rails and backsheet](power/array_frame.usda) | `/ArrayFrame` | Inherit a unit backing plate's scale, with active cells above +Y. |

The [assembly examples](../vessels/README.md#assembling-the-gallery-vehicles)
show how to mount these alongside a working [solar panel](power/solar_panel.usda),
[battery](power/battery.usda) and [dish](comms/antenna.usda).
