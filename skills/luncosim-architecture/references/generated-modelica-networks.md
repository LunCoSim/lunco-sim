# Generated Modelica networks

Read this when a change touches network synthesis, its Rhai policy, or the
generated diagram. To author a network in a vehicle, use
[`compose-multidomain-twin`](../../compose-multidomain-twin/SKILL.md).

## One root, one participant

One `CollectionAPI:components` root produces one Modelica participant with one
public boundary. The synthesizer may split its graph into several Modelica units;
they are not extra ECS entities.

- A member input produced outside the collection enters through the root's own
  `inputs:` boundary.
- Another root reads a member output through the wrapper alias. The alias exists
  only for outputs that the member class declares directly; read an inherited
  output from the producing root's published outputs.
- Conservation connectors (`Pin`, `HeatPort`, `FluidPort`, `Flange`) stay inside
  the root whose solver owns their equations. A connection between two roots is
  causal and may be one step late; it is not `connect()`.
- For zero-delay two-way coupling, put the parts in one root. Do not add a Rhai
  polling loop, duplicate state or a hidden fallback. Islands are not fused
  automatically.
- A cycle of typed scalar connections between participants is explicit one-step
  feedback, not an algebraic loop, and must not warn. Force-producing cycles still
  need the `realtimeSafe` promise.
- Separate roots solve in parallel, so render-only programs get their own roots.

## Ownership

- USD owns graph, instances, port names, parameters and connections.
- The Rhai policy (`synth_acausal_network.rhai`, `synth_actuator_wrench.rhai`)
  owns generated source, layout, icons and `member_output_aliases`. Select it by
  domain descriptor, never by a Rust `if` on a domain or vehicle.
- Rust supplies composed facts, validates and publishes. It names no library,
  chooses no alias and encodes no domain poster.
- Modelica owns the equations. Reuse maintained classes before you write a wrapper.

## Lifecycle

1. Domain discovery revisits only roots queued by typed USD changes, or roots that
   use a changed source class. A root waits until every member class has a terminal
   verdict. Stable frames scan nothing.
2. Synthesis runs with `Twin/Lifecycle/Preparation` context. Fence async results by
   Twin and USD generation.
3. Validate the source, publish it with its interface, and link it to the normal
   Modelica document. Lifecycle compile admission sends the compile. USD projection
   never sends one directly.
4. Retire the generated document (origin `generated/`) with its projection entity.
   Resolved member-class facts are asset-owned and stay.

`UsdWiringDirty` wakes connection projection; unchanged `SimConnection` entities
are kept.

## Strict result contract

The policy must return `source`, `units`, `layout.units`, `layout.members`,
`source_roots` and `member_output_aliases` (which may be empty). Rust checks the
exact root name and boundary, undeclared causal ports, promotions that exist in the
member class, complete units, and overlapping members within one unit. Native
members sit in units, never directly on the root. `layout.units` uses root
coordinates; `layout.members` is local to its unit. A missing field is an error,
not a reason for a Rust fallback. `source_roots` is the required library manifest;
the live worker rejects roots that are not in it.

## Diagram

- The Twin browser's **Generated Modelica** view reads the generated-source
  registry. The document is read-only, because USD and the policy own it; offer
  `Duplicate to edit`, never a drag that does not persist.
- Take connector types from the loaded member source. Never infer a domain from a
  class or instance name.
- Physical edges stay `connect()` equations. Causal links are directed orthogonal
  lines: one per component pair, trunks for high fan-out. Exact variable names stay
  in the equations.
- Use the shared power rail only when every connected port is
  `LunCo.Electrical.Pin`. Pick the hub by incidence; `LunCoModelicaTopologyAPI`
  roles (`source`, `storage`, `load`) only break ties and choose sides. They do not
  set flow direction.
- Flow animation reads declared `flow` variables from live state. Do not add a
  domain renderer. Zero or missing flow stays idle.
- The canvas gets namespaces with `AdmitModelicaSourceRoots` and reprojects on the
  source-root event. No direct package read, second parser, or engine mutex held
  while painting. Missing classes are explicit states, not invented nodes.

Keep policy assertions in Rhai scene tests under `assets/scenarios/tests/`;
standalone probes run through `scripts/api/run_rhai_test.sh`.
