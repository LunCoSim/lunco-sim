# 03 — Cosim: when a Model flies physics

> **Pair with:** the *Model Meets Physics* in-app lesson (**Scenarios → Tutorials**).
> **Reference:** [Co-Simulation Domain](../architecture/22-domain-cosim.md) ·
> [compose-multidomain-twin](../../skills/compose-multidomain-twin/SKILL.md) ·
> [inspect-simulation](../../skills/inspect-simulation/SKILL.md)

A rover that drives, a lander that descends, a balloon that rises — when the
*behaviour* lives in a [Modelica](https://modelica.org) model and the *motion*
lives in the physics engine, the two run side by side and exchange values at
declared communication points. That is **co-simulation** (cosim). This walkthrough uses the lander asset
`vessels/landers/descent_lander.usda` — a real, working cosim vessel, referenced by
`scenes/luncosim/lander_ops.usda` — to show the whole loop, then points at how to
wire your own.

## The pattern in one paragraph

A Modelica model is attached to an entity. The fixed master clock advances the
world; at each participant's declared communication point, model outputs
propagate through `SimConnection`s, Avian applies the resulting forces, and the
new state becomes the next model input sample. Outputs are held between points.
The causal ordering is shaped like the [FMI master algorithm](https://fmi-standard.org/).
The internal Modelica participant is not packaged as an FMU; native FMI 3
Co-Simulation import is available separately through `LoadFmu`
([`lunco-fmi`](../../crates/lunco-fmi/README.md)), and not every participant is
forced to communicate at the physics tick rate.

## Read it off the vessel

The scene only says *where* the lander starts; the cosim chain travels with the
vessel. Open `assets/vessels/landers/descent_lander.usda` and read the root prim.
A model is a PROGRAM, and a program is a prim with typed ports — exactly as a
`UsdShade` shader is a prim. Three things do the work:

```usda
# 1. Name the model. The lander's flight-control system is inseparable from the
#    airframe, so the vessel prim authors the `info:*` properties on ITSELF
#    (a bolted-on program — a guidance law, a supervisor — is a child prim instead).
uniform asset info:sourceAsset = @lunco://models/Lander.mo@

#    It drives a force on a body the client predicts, so it must promise it steps
#    fast enough to be trusted with one.
uniform bool lunco:program:realtimeSafe = true

# 2. Wire it. A wire is a native USD connection, authored on the prim that CONSUMES
#    the value, and derived into a SimConnection — the FMI/SSP pattern.
float inputs:force_y.connect = </DescentLander.outputs:force_y>
float inputs:q_w.connect     = </DescentLander.outputs:quat_w>
#    (…see the asset for the full set of edges.)

# 3. Modelica owns the condition; USD connects its 0/1 output to the event bus.
def LunCoEvent "LowFuel" {
    double inputs:trigger.connect = </DescentLander/MainPropulsion.outputs:low_fuel>
    uniform token lunco:event:name = "lander_low_fuel"
    uniform token lunco:event:severity = "warning"
}
```

`Lander.mo` holds the guidance law and exposes command inputs (`throttle`,
`pitch`, `roll`, `yaw`) plus a `piloted` gate that yields control to whoever
possesses the vessel. The forces the model computes land on the body as
`PendingForces`; Avian applies them. No script steps the loop — it is pure
wiring.

## Watch it from the side

A small supervisor script (`assets/scenarios/lander_subsystems.rhai`) rides on the
same vessel as a `def Scope "Subsystems" (prepend apiSchemas = ["LunCoProgramAPI"])` child prim — bolted on, so deleting
the prim removes it. It does **not** drive the lander — it only reacts, which is the
right shape for cosim orchestration:

The child is the authored attachment point, while the runtime passes the owning
vessel as `me`. The supervisor resolves `/GNC` from `usd_path(me)`, the canonical
USD topology address; walking to `parent(me)` would address the scene above the
vessel and lose the typed latch handoff. `name(me)` is only a presentation label.

```rhai
fn on_event(me, evt, ctx) {
    // The fuel events, from the connected `LunCoEvent` prims above.
    if evt.name == "lander_low_fuel"  { notify_kind("Lander low on fuel.", "warn"); }
    else if evt.name == "lander_depleted" { notify_kind("Propellant depleted.", "warn"); }
}
```

Landing transitions use the same explicit projection. The scene wires the native
`engine_cutoff_contact` predicate into the GNC, and wires the GNC's accepted
`landing_engine_cutoff`/`landing_handoff` modes back into `Lander.mo`. The GNC then
publishes `landing_engine_cutoff_request` and `landing_handoff_request`, while
`Lander.mo` publishes the settled `touchdown` predicate; USD maps them to the
latched `lander_engine_cutoff`, `lander_flight_handoff`, and `lander_touchdown`
events. A mission joins those three source-qualified events before releasing a
payload. The script contains no polling, threshold math, or second touchdown state
owner.

## Verify the chain is live

Don't trust the picture — read the ports. Over the HTTP API
(`--api 4101`, see [the API doc](../architecture/12-api.md)):

- `CosimStatus` — snapshots the co-simulation graph and live Modelica variables,
  including per-session solver-step service time, response latency, and
  available native worker backlog diagnostics. Set `include_values: false` for
  a bounded fleet view without input/output maps or verbose model/error details;
  use `include_entities: false` for aggregate Modelica worker metrics only.
- `ReadPorts` — reads selected typed named ports from one entity. Discover exact
  names with `ListPorts`, then pass them in the required `port_names` array.
- `GetBrokenConnections` — reports terminal and pending wiring diagnostics.

If `CosimStatus` lists the entity and its variables are changing, the
Modelica→physics chain is real.

## A circuit instead of a signal: the battery on a rover

`assets/models/LunCo/Electrical/Battery.mo` sets the bus voltage and integrates its
charge from the current that flows through its pin. It has no
`input Real current_in`: `Pin` carries a `flow` variable, so the circuit decides
the current from every load and source on the bus at once. Nobody sums the draw.
That is why the electrical domain is acausal; see
[54 — The Electrical Domain](../architecture/54-electrical-domain-and-modelica-libraries.md).

`assets/vessels/rovers/skid_rover.usda` shows it at work. Its `power` variant
`battery` puts the battery, the motors and the solar panel into the rover's
`CollectionAPI:components` collection, and that collection is one Modelica network.
A second load changes the share of the first without an edit to either.

Drive the rover and read `ReadPorts` with `port_names: ["soc_out"]` on its battery:
it falls as the bus draws. `drained` rises to 1 inside the last 0.1 % of charge, a
usable reserve, and is the output to connect to a `LunCoEvent`.

To add a part of your own, author it with
`uniform asset info:sourceAsset = @lunco://models/…@` (never a bare relative path to
a shipped file) and include it in the same collection.

## Where models live and how to edit them

The **Lunica** perspective of LunCoSim is the full Modelica workbench:
open `Lander.mo`, `LunCo/Electrical/Battery.mo`, or a class from any installed
Modelica library, edit the source or the diagram, compile, and run with live plots. The
standalone *lunica* application is the same workbench without the 3D scene.

See [`../architecture/22-domain-cosim.md`](../architecture/22-domain-cosim.md)
for the master-loop schedule and the `SimConnection` / `PortRegistry` contract.
