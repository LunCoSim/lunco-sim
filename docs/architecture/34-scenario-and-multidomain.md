# 34 — Scenarios & Multi-Domain Vehicles

> Status: Active · Audience: contributors who compose vehicles and missions

How to build one vehicle from several domain models and run a mission over it.
Walkthrough: [lander and rover mission](../tutorials/01-lander-rover-mission.md).
Procedure: [`compose-multidomain-twin`](../../skills/compose-multidomain-twin/SKILL.md).

## One program prim per domain

Give each domain (guidance, power, thermal, communications) its own prim with
`LunCoProgramAPI`, and wire their ports. An entity has one input and output map, so do
not put several solvers on one prim.

```usda
def Xform "Lander" (prepend apiSchemas = ["PhysicsRigidBodyAPI"])
{
    float inputs:force_local_y.connect = </Lander/GNC.outputs:thrust>

    def Xform "Battery" (
        prepend references = @lunco://components/power/battery.usda@</Battery>
    ) {}

    def Scope "GNC" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @lunco://models/DescentGuidance.mo@
        uniform bool lunco:program:realtimeSafe = true
        float inputs:altitude.connect = </Lander.outputs:position_y>
        double inputs:engine_enable.connect = </Lander/Battery.outputs:soc_out>
    }
}
```

- One owner takes one executable Rhai program. Two are rejected, and neither runs.
- A vessel whose control law is part of the airframe may carry the program on its own
  prim.
- Wire gravity from an environment probe. Do not hardcode 9.81.
- Values that must change during a run are Modelica `input`s, not `parameter`s.

### Domain coupling: causal across, acausal within

Physical connections (`connectors:<name>.connect`) stay inside one domain network, which
is solved as one model. Between networks, connect `outputs:` to `inputs:`, with one tick
of delay. A wire between an electrical pin and a heat port is impossible.

- A rover's electrical network holds battery and motors. Its thermal network reads each
  motor's `outputs:heat` directly from that motor. Do not hide the producer behind a
  forwarded root port, unless the port is a public one for scripts.
- Models that only drive a picture (plume, nozzle glow) belong in a separate network, so
  that they do not slow the physical one. Nothing physical may read them.
  `network_boundary` plans the routing.
- One model may couple two domains, such as `ThermostatHeater`. It lives in the network
  that owns its switching state.
- Connector types come from the Modelica declarations, not from USD names.

## Writing inputs

`SetPorts`, `SetModelInput`, Rhai `write_ports()`, Python and wires all end at the same
port owner, with the priority in
[22](22-domain-cosim.md#names-bindings-and-numerical-exchange). Rhai
`set(id, "Component.field", v)` tunes a component of this process; it never writes a
port.

## A scenario is a USD scene

A scenario scene holds the vehicles as references, the wires, one script for each
vehicle, and one mission script on a program prim:

```usda
def Scope "Scenario" ( kind = "component" )
{
    def Scope "Mission" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @scenarios/rover_surface_ops.rhai@
    }
}
```

- The mission script sequences phases with `task`, `seq`, `par_all`, `par_race` and
  `repeat`, on events and port values. Objectives are conditions in Rhai; there is no
  scoring engine.
- A landing needs three facts: engine cutoff and flight handoff from guidance, and
  touchdown from the airframe. Wait for each with its source.
- Zones raise `enter:<name>` and `exit:<name>` when `lunco:triggerZone` names them.
  Model conditions raise events through `LunCoEvent`. `evt.source` names the emitter,
  and `wait_for_from(name, src)` waits for one of them.
- Set per-instance options as typed `lunco:param:<name>` attributes and read them with
  `param(me, key, default)`. Do not match on names.
- For new assemblies use the `model_authoring` checks
  ([scripting guide](../scripting-guide.md#model-and-assembly-authoring-human-and-ai)).

## Resource models

| Budget | Model |
|---|---|
| Energy | `LunCo/Electrical/Battery.mo`, `SolarPanel`, `SolarChargeController` |
| Heat | `LunCo/Thermal/ThermalMass.mo`, `ThermalConductor`, `Radiator`, `ThermostatHeater` |
| Data | `LunCo/Comms/CommsLink.mo`: range to data rate to buffer |

`DescentGuidance.mo` is a flat, velocity-scheduled law with live gains, integration only
near the set-point, and a manual override. Reuse the library's `PIDAxis` and
`PositionPID3D` for new controllers.
