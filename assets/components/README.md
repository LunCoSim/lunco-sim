# Components

Components are reusable parts, not scenes or complete vehicles. Group them by
what they are so the spawn palette and text search expose a stable category:

- `avionics/`, `comms/`, `gnc/`, `payload/`, `power/`, `thermal/`
- `mobility/` for wheels, motors, gearboxes, and suspension
- `cameras/` and `lights/` for reusable presentation hardware
- `environment/` for non-spawnable environment source/adaptor prims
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
