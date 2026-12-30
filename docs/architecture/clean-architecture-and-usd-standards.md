# 60 — Clean architecture and USD standards

> Status: Active · Audience: contributors building reusable assets, models, projections and tools
>
> Who owns what, and when a custom USD schema is allowed.

## 1. Ownership

| Concern | Owner | Rust's part |
|---|---|---|
| identity, composition, hierarchy, frames, parameters, connections, materials | composed USD stage | project it; keep derived caches |
| bodies, mass, collision, joints, limits, drives | `UsdPhysics`, and PhysX schemas where needed | build Avian entities |
| equations and state: filters, controllers, fuel, hydraulics, networks | Modelica | compile, bind, step, expose ports |
| raw body observations; applying force and torque | Avian | generic observation and actuator ports |
| phases, events, objectives, policy | Rhai, behavior trees | run the policy |
| scheduling, projection, storage, transport | Rust | generic mechanisms, never one vessel's meaning |

**The ECS is a projection of USD, not a second scene.** Writing a derived cache, such as
`SimConnection` or port samples, instead of authoring USD loses save, journal, undo,
replication and repeatable reconstruction.

## 2. Standard-schema gate

Use the standard before you add a `LunCo*API` or `lunco:*` property:

| Concept | Standard |
|---|---|
| units, transforms | `upAxis`, `metersPerUnit`, `UsdGeom.Xformable` |
| names and description | `ui:displayName`, `doc`, `kind`, `assetInfo` |
| geometry, visibility, groups | `UsdGeom`, `purpose`, `visibility`, `UsdCollectionAPI` |
| materials, graphs | `UsdShade` |
| lights | `UsdLux` and its `ShadowAPI` |
| cameras | `UsdGeom.Camera` |
| physics | `UsdPhysics`; PhysX schema only for PhysX concepts |
| wiring | `inputs:`, `outputs:` and native connections |
| node positions in an editor | `UsdUI` node graph attributes |

A custom schema is right for what USD does not define: missions, celestial and geodetic data,
program binding, control sessions, terrain generation, raw sensors. Keep it narrow and never
repeat a standard property.

The source is `crates/lunco-usd-authoring/schema/schema.usda`. `generatedSchema.usda` and
`plugInfo.json` are generated: edit the source, then run

```bash
cargo run -p lunco-usd-authoring --example gen_schema --
```

**Replacing a custom property by a standard one** is one change: author the standard in every
asset, switch every reader, delete the custom property, regenerate, and test that the standard
is read. No aliases and no double reads.

## 3. Reusable component

A reusable component is a USD asset, not a Rust type.

1. One default prim, `kind = "component"`, metadata, typed geometry, explicit units.
2. A body is attached only by a joint with authored frames. Hierarchy is not attachment.
3. Visuals and models live in the asset library. A scene references them and adds placement,
   activation and connections in its own layer.
4. Every tunable physical value is a USD attribute or a Modelica parameter, never hidden in
   Rust or Rhai.
5. Test composition and runtime. A file that parses does not prove that its body, ports, joint
   and model work together.

Runbooks: [author-usd-component](../../skills/author-usd-component/SKILL.md),
[author-usd-physics](../../skills/author-usd-physics/SKILL.md),
[validate-assets](../../skills/validate-assets/SKILL.md).

## 4. The Modelica boundary

- `parameter` values are fixed at compile time. `input` values are signals that USD wires.
  `output` values are published on ports.
- **A USD constant for a Modelica `parameter` goes to the parameters, not to a runtime input.**
  Treating every `inputs:` attribute as a signal gives false missing-port errors.
- A missing required port is an error. Do not make up a zero or keep an old name.
- Frame conversion belongs in a Modelica sensor or navigation model. Rust must not add a
  shortcut such as "force x = world x" for one vehicle.

```
Avian observation → output port → USD connection → Modelica sensor and navigation
  → Modelica guidance and control → USD connection → Avian force, torque, joint or valve
```

Rust publishes a ray hit, distance, normal or velocity. It never calls it an "altimeter".

## 5. Actuators are components

A thruster, main engine, reaction wheel, valve or motor is a USD component with a local frame
and a generic input. Modelica computes the force or flow, USD wires it, Avian applies it at the
authored frame and lever arm. **The visual effect reads the same state**; it has no command path
of its own. A second thruster needs one more USD instance and its wires, and no Rust.

## 6. Generated networks

A generated Modelica network must be:

- derived from the USD parts and connections;
- stable, readable source with standard components, icons and explicit boundary ports;
- compiled and checked before the surrounding graph is ready.

A loop between causal participants is normal fixed-step feedback, not an algebraic loop, and
gives no warning. If the mission needs feedback without delay, put it into one Modelica model.
See [domains as packages](38-domains-as-packages.md#2-the-two-level-rule).

## 7. Verification

In this order: schema and asset checks, negative composition tests, Modelica tests, USD
connection tests, then a real scene in the production binary. Report each level separately.
A green parser is no evidence for a working scene, and a clean run is no evidence for a visual
claim until someone looked at a frame.
