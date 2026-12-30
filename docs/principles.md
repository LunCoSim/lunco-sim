# LunCoSim principles

LunCoSim is a digital twin of the Solar System, built on open standards. These are
the design commitments behind it. The daily working rules are in
[`AGENTS.md`](../AGENTS.md).

## Core principles

### I. Everything is a hotswappable plugin

Every feature is a modular plugin that can be replaced without touching the
others. Authored parts (USD, Modelica, Rhai, WESL, HTML) change while the
simulation runs; Rust plugins are added and removed per application.

### II. TDD-first (non-negotiable)

No feature code is written until a test for it exists and fails.

### III. USD is the executable source of truth

The composed USD stage is authoritative for the scene that runs: prim identity
and hierarchy, geometry, physics, program prims, ports, connections and authored
parameters. A Twin is a folder of USD, Modelica, Rhai, SysML and configuration
files, each in its native format; USD composition joins them into one system.

- **Modelica** owns continuous equations and state.
- **Rhai** owns policy, observations and events.
- **SysML v2** owns requirements and logical structure. It never defines or
  changes the executable scene by itself.
- **`twin.toml`** owns the Twin's configuration.

**Interop.** Each file uses only the standard syntax of its format, so a `.sysml`
file opens in Cameo, a `.mo` file in Dymola and a `.usda` file in Omniverse.
Tool-specific configuration goes into `twin.toml`, which other tools do not read.

### IV. Mathematical rigor with Modelica

Physical and system dynamics (power, thermal, life support) are Modelica models.
Bevy runs them; it does not replace them.

### V. Multi-engine physics

Avian solves local contact and joints; orbital models solve spaceflight. The
architecture must allow a handoff between the local and the orbital context.

### VI. Human-centric UI

The UI must stay clear and fast, also with a large amount of telemetry.

### VII. Extensibility and open standards

Researchers add their own models and missions in USD, Modelica and SysML, with
authored policy and no Rust rebuild.

### VIII. Headless-first (non-negotiable)

The simulation core must run without a GPU or a window. Rendering and windowing
stay decoupled from the simulation, for automated validation and Monte Carlo runs.

### IX. The engineering ontology has authority

Entities, signals and layers use the terms of the
[engineering ontology](architecture/01-ontology.md).

### X. Everything is a tunable parameter

Offsets, colors, thresholds and constants are parameters in their owner's
setting, resource or component, never magic numbers in code.

### XI. Responsive UI

Heavy work, such as trajectory sampling, terrain meshes and collider building,
runs off the main thread. Blocking the UI is a violation.

### XII. Documentation

Modules, functions, structs and enums carry Rust doc comments. They are short and
say why the design is as it is, for the next person or agent who maintains it.

## Technical standards

### State persistence

Persistent state of a Twin lives in its USD layers, Modelica and Rhai sources and
the settings in its manifest.

### Quality gates

- Full test coverage of math and logic modules.
- Performance measurements for physics and rendering changes.

### Data precision

- **Physics.** Magnitudes, dimensions and spatial vectors are `f64`.
- **Solver limit.** Avian 0.8's rigid-body solver is `f32` inside; world positions
  stay `f64`. Authored parameters, domain calculations, signals and saved values
  also stay `f64`. Conversions at that boundary are explicit, and widening a
  solver result does not bring precision back. Open: measure the boundary against
  the accuracy that joints, contacts and long runs need.
- **Signals and control.** Every exchanged signal is one `Port` carrying `f64`, as
  in FMI/SSP. Command arguments may be `f32` where message size matters.

## Changing a principle

These principles win over ad-hoc decisions. A change to one is made here, together
with a plan for the existing models that it affects.
