# 38 — Domains as Packages

> Status: Active (the convention) · Design (the graph editor and domain descriptor) · Audience: contributors adding a physical domain or USD structure
>
> **"Electrical" is content, not engine code.** A physical domain is USD structure,
> Modelica equations and Rhai rules on a core that knows only ports, connections, graphs
> and hooks. Adding thermal, hydraulics or radio must need no new Rust enum, match arm or
> registry.

## 1. How a domain is built today

| Part | Where it lives |
|---|---|
| Parts and their values | reusable USD assets, `kind = "component"` |
| Equations | a Modelica library ([electrical example](54-electrical-domain-and-modelica-libraries.md)) |
| Which program a prim runs | a `LunCoProgramAPI` prim with one `info:*` source |
| Ports | `inputs:` and `outputs:` attributes |
| Wires | native USD attribute connections, authored on the consuming input |
| Network | the prim that contains the parts, with `CollectionAPI:components` and boundary ports |
| Generated model | `lunco:synthesizer` picks the generator; the result is ordinary Modelica source |
| Rules and checks | Rhai policies and lint |

Radio links are the worked example: the core has only a generic
[link kernel](49-connectivity-link-kernel.md) (range, elevation, occlusion). What makes it
"communications" is authored on top.

A child `Scope` for a network is needed only when it is a separate solver, as with the
thermal model of a vessel. Per-domain sublayers are a good way to let one team own one
domain: the same motor prim gets electrical and thermal opinions from different layers.

## 2. The two-level rule

**Acausal inside one Modelica model; causal between participants.**

- USD connections have a direction. They cannot carry a pin, where voltage and current obey
  Kirchhoff's laws. Keep such networks inside one generated model and wire only its boundary.
- Several sources on one input add up. That sum is LunCoSim's rule, not USD's.
- `lunco:factor:<port>` and `lunco:offset:<port>` on the consuming prim scale the input,
  for all its sources together.
- Connections are the only authored wiring. `SimConnection` and `CompiledWiring` are caches
  derived from the composed stage. **Never spawn a `SimConnection` by hand**: it would miss
  the journal, undo and other peers. Edit wires with `UsdOp::SetConnection`.
- The fixed-step exchange uses resolved port slots and reads no USD, so wiring edits cost
  nothing per tick. See [port exchange](22-domain-cosim.md).
- Port values live in `PortRegistry`; USD owns their names and wiring. Do not author every
  internal Modelica variable as a USD port, only the public interface.

## 3. Which schema to use

Take the first that fits. Details and the schema workflow are in
[clean architecture](clean-architecture-and-usd-standards.md).

1. **A USD standard schema** wherever USD defines the concept.
2. **A registered LunCo schema** for a concept USD does not have: program binding, links,
   terrain, celestial data, light cutoff (`lunco:light:range`; UsdLux has no cutoff, and
   `inputs:radius` is the size of the lamp).
3. Never an undeclared attribute.

A capacity, resistance or gain is a **program parameter**, not a schema property: author it
as an `inputs:` value of the bound program, with the name the Modelica class uses.

`kind`: `component` for a reusable part, `assembly` for a composed vehicle or scene root,
`group` for a prim that only groups models, `subcomponent` for a part inside a component.
Every ancestor of a model must be a `group` or an `assembly`. The lint rule
`kind-outside-model-hierarchy` reports breaks.

## 4. One vocabulary

| Concept | USD | Runtime (FMI, SSP) | SysML v2 |
|---|---|---|---|
| component | prim, `kind = "component"` | `SimComponent` | part |
| port | `inputs:x`, `outputs:x` | port name and slot | port |
| wire | attribute connection | `SimConnection` | connection, interface |
| parameter | attribute with a constant | parameter | attribute |
| which model it runs | `LunCoProgramAPI` | backend | allocation |

## 5. Other standards stay separate

USD is the spine for scene, assets and wiring. Other standards keep their own files and are
referenced:

- **SPICE, ephemerides:** projected to transforms; USD is no authority for frames.
- **FMI:** imported by [`lunco-fmi`](../../crates/lunco-fmi/README.md). Watch the USD and
  FMI work at the AOUSD.
- **SysML v2:** owns requirements and system structure ([SysML](24-domain-sysml.md)).
- **CCSDS, XTCE:** a telemetry port may carry an XTCE id; USD does not own the dictionary.
- **URDF, SDF, MJCF:** import formats only. Convert them to USD.
- **Robot and sensor schemas:** no ratified USD standard. Follow the shapes of NVIDIA's
  Isaac schemas where useful.
- **OmniGraph:** its way of storing graphs in USD is useful; its runtime is not used.

## 6. Not built

- **A USD graph editor for any domain.** `lunco-canvas` is generic: nodes, ports and edges
  carry free-text kinds. The Modelica diagram is its main adapter. A USD adapter would map
  prims to nodes, connections to edges, and canvas edits to `UsdOp`s. Store node positions in
  the standard `ui:nodegraph:node:pos`.
- **A domain descriptor**: one authored asset that names a domain's parts library, connector
  kinds, generator and editor setup. The Modelica editor should be its first user.
- **Connection legality per domain**, such as pin to pin only. Make it a Rhai rule from the
  descriptor, not a Rust enum.
- **3D geometry from a Modelica model.** `Modelica.Mechanics.MultiBody` models run and
  publish shape and frame variables; nothing turns them into USD prims yet. A Modelica
  output that drives an authored USD joint works.
