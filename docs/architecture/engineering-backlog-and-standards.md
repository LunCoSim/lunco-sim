# Engineering Backlog and Standards

> Status: Design · Audience: anyone planning work or proposing a standard
>
> Work that is not built, why it matters, and standards we looked at and did not take.
> When an item lands, delete it here and describe the result in its subsystem doc.
> Open problems with evidence are in [reviews](../reviews/README.md).

## 1. Orbits

**Replace the own Kepler solver** in `crates/lunco-celestial/src/kepler.rs` with a maintained
library such as [lox-space](https://github.com/lox-space/lox). It is a clamped Newton iteration
for `e < 1`, which can fail quietly at high eccentricity. The replacement must give the same bits
on every computer. Small.

## 2. Export: FMU and SSP

Import of FMI 3 co-simulation models exists ([`lunco-fmi`](../../crates/lunco-fmi/README.md)).
Export would let other tools run a LunCoSim model or a wired system. Use the contracts in
`lunco-port-core` and the USD wiring; do not add a second topology or unit model. State the
supported FMI profile. Medium to large.

## 3. Robotics

- **ROS 2 bridge** ([notes](../../crates/lunco-networking/ROS2_BRIDGE.md)) through `zenoh-bridge-ros2dds`: a separate process and a small adapter from
  ports to topics, without linking DDS. Medium.
- **Test robot imports**: load the output of Newton's `urdf-usd-converter` and
  `mujoco-usd-converter`, and list what breaks. Small.

## 4. Network version

**Derive `WIRE_VERSION` from the message layout.** It is a constant that people raise by hand
(`crates/lunco-networking-sync/src/sync.rs`). Two builds with the same number and different
layouts corrupt data silently. The Modelica web worker already uses a build hash,
`LUNCO_WIRE_BUILD_ID`. Changes of meaning still need a manual step. Small to medium.

## 5. USD

- **AOUSD Core Spec conformance.** Run its suite against the `openusd` Rust crate we use. Today
  composition is checked case by case. Fixes go upstream. Medium.
- **Model hierarchy.** Many shipped layers have a `component` whose ancestors have no `kind`. Fix
  part files and rovers first, because their scenes repeat the finding. Rules for `kind`:
  [domains as packages](38-domains-as-packages.md#3-which-schema-to-use). Keep `assembly` on
  vehicle roots; the explode preview and `vehicle-part-collision-contract` need it. Done when lint
  `kind-outside-model-hierarchy` is silent.
- **No shape under a shape.** New parts put shapes side by side under one `Xform`. Existing parts
  move one at a time, together with every reference, override, binding, joint and script path that
  names them. A wheel stays a `Cylinder` until `authored_wheel_collider` can read the collider from
  a child. Done when lint `shape-under-shape` and the OpenUSD check are silent.
- **Graph editor for any domain:** see [38](38-domains-as-packages.md#6-not-built).
- **Electrical network check.** Compare an MSL electrical network, built from USD, with known
  numbers in the production binary, and set a budget for its cold compile.
- **Layered edits still serialize.** Authoring on a layered document writes data into an in-memory
  resolver before it opens a stage. Avoiding that needs a native way to add layers, or use of the
  live stage, with document revision and edit target kept.

## 6. Dependencies

- `pyo3` 0.23 has open RustSec advisories. It is behind the `python` feature of `lunco-scripting`.
  Upgrade when Python co-simulation is next changed.
- Unused dependencies were flagged and not verified. Prove each removal by building every feature
  set that uses it; macros and `cfg` hide uses.

## 7. Tests and CI

- `lunco-worker-transport` and `lunco-luncosim-server` have no unit tests.
- `lunco-command-macro` keeps its logic in `proc_macro` entry points, which unit tests cannot call.
  Move it to `proc_macro2` functions, or test with `trybuild`.
- **CI does not compile shaders.** `cargo check` does not either, so a rename can break them
  unnoticed. Run `luncosim --validate` on `assets/shaders`; it needs no GPU. Small.
- **CI does not build crates one by one.** A workspace build turns features on for everybody and
  hides a missing one. Use `cargo hack --each-feature` or a matrix. Small.

## 8. Watch list

| Item | Act when |
|---|---|
| SSP 2.0 | before a scenario container format is fixed |
| XTCE export of commands and telemetry | a mission control system integrates |
| SimReady electrical and thermal schemas | before a LunCo electrical schema is added |
| USD and FMI mapping at the AOUSD | it is published |
| MaterialX, OpenPBR | keep `UsdShade` authoring compatible; no runtime |
| GPU-driven terrain LOD | main-thread LOD cost limits the browser |
| International Lunar Reference Frame | it is standardized |

## 9. Decided against

- **Full rollback networking.** State sync with a visual lead fits this kind of vehicle simulation;
  rollback would replicate every predicted body.
- **Protobuf on the wire**, until clients outside LunCo exist.
- **DCP**: no demand. **SMP2**: name it to ESA partners; do not implement it.
- **Compiled USD schemas**: codeless schemas work.
- **`bevy_terrain`**: it only renders. Physics, spawning and drawing need the one height source of
  [the terrain substrate](terrain-substrate.md).
- **Fabric and OmniGraph as a runtime**: Rhai stays the rule engine and runs in the browser.
