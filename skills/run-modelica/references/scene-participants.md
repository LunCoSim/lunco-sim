# Modelica participants in a scene

Read this when a model is attached to a USD prim, exchanges ports with physics, or
does not start in a scene. The owner contract is
[co-simulation](../../../docs/architecture/22-domain-cosim.md).

## Attach and inspect

Attach with `AttachProgram { doc_id, spec }`, or in Rhai with
`assembly_edit::attach_program`. It authors the program prim, scalar inputs and
outputs, and connections in one undo step. Then check, in this order:

1. `GetReadiness`: a rejected program shows `program_failed` with its reason, also
   when no solver was created. Recent Events shows one `PROGRAM_FAILED` error.
2. `ListPorts` and `GetBrokenConnections`: a source without declared ports is
   source-only and does not step.
3. `CosimStatus`: a terminal error is a failed admission, not a slow compile.

A library-only source is rejected before a participant exists. Replacing a live
program with one stops the participant and keeps the diagnostic.

If the endpoint also carries `InputPorts`, that component is the one public command
boundary: `SetPorts` and Rhai writes go there, and the bridge copies only names that
the compiled model accepts. Do not add a vehicle-specific setter.

A readable constant, input or parameter is not an output port. A native output keeps
its owner even when an input on the same entity has the same name.

## Initialization

- Interface check comes first: the worker compiles the authored bindings without a
  solver. Then acyclic inputs start from producer samples, and feedback loops use a
  bounded initialization job that the live participants certify.
- Wait order: Twin directory namespaces, then USD wiring, then initial samples.
  Inspect `CosimStatus.pending_initial_inputs` and `initial_input_sources`. A
  native producer is ready when its owner publishes `PortSurfaceReady`.
- A missing or ambiguous namespace after loading is a terminal configuration error.
- `CosimStatus.last_coupled_initialization` shows the certified preparation. A
  constructor that succeeds alone does not prove certification.
- State admission constrains only free initial coordinates. An unsupported hybrid or
  history feature rejects a nonredundant constraint. This is not general state
  transfer or a start-value override.
- USD names cannot address an indexed scalar. Expose scalars on a live root.
- Replace a bound input default with an instance modifier. Partial arrays need
  declared defaults.

## Rate, pause and reset

- Without `lunco:program:communicationPeriod` values are exchanged every tick. A
  longer period must be a whole number of ticks; outputs are held between points.
- `lunco:program:solverTolerance` (1e-13 to 0.01, default 1e-6) limits the error of
  one solver step. Lower it for long integrations such as orbits. A generated
  network takes the strictest value of its members. A realtime-safe program uses a
  fixed step and ignores it.
- A participant that drives a client-predicted body needs `realtimeSafe` and the
  `fixed-rk4` capability. It never falls back to an adaptive solver; see
  `GetReadiness.fault`.
- Pause keeps a pending interval. Replacement drains it. Reset needs an idle,
  compiled participant and uses current inputs. `ReadModelicaStepSamples` gives the
  inputs and interval of each step.
- Compare time with `clock_snapshot().simulation_dt_s`.
- A rejected input or invalid observation stops the participant with a
  `modelica-step-failed` fault.

## Edit a parameter

`SetModelicaParameter` edits an editable document's source and installs a checked
replacement. Compile the current source first and await each terminal result. It
rejects busy, read-only, stale, final, unknown, wrong-type and out-of-range edits
before anything changes. The new session starts from current inputs; continuous
state is not carried over. A USD participant without an editable document rejects it:
edit the parameter in USD.

## Physical models: what to check

- **Power**: `Lander.control_powered` takes solved computer availability. Keep
  supply switching in the electrical model. `RegulatedLoad` needs device-authored
  `voltage_off_v` and `voltage_on_v`; 18 V and 20 V are illustrations.
- **Data and radio**: `BoundedDataStore` owns the queue; watch rejected and unserved
  traffic. `CommsLink.rate_bps` is capacity, `delivered_rate_bps` is traffic. Require
  `snr_valid=1` before you read its dB values. Wire `available_rf_power_w` to
  `tx_power_w`.
- **Losses**: `GearRatio.eta` is mesh efficiency in either direction.
  `GearRatio.max_output_torque` is a rating: above it the model publishes
  `overload_ratio` and continues. Connect `heat` through `HeatLoad`. Wheels publish
  `bearing_heat`, `brake_heat`, `tire_heat` and `contact`; never infer a loss from a
  command. Ground conductance must reach zero in the air.
- **Solar**: use the probe's `sun_irradiance_w_m2`, `sun_visibility` and direction;
  keep incidence and conversion in Modelica. A missing demanded sample is a fault.
  `parameters:area` is a parameter. Bus voltage can stay positive at night. To prove
  charging, start with a partly discharged battery in your own session.
- **Panel heat**: `SolarPanel.cell_temperature_k` and `heat_w`, with
  `LimitedCoolingSink`. A prescribed temperature does not qualify a thermal design.
- **Battery empty** uses the authored 0.1% reserve in `Battery.mo`.
- **Cryogenics and sensors**: supply `CryoTank.saturation_temperature_k` from the
  operating point; connect both pins of `ElectricalSensor` across the branch.
- **Tanks**: group centroids and specific inertia come from the same stations as the
  tanks. An equation check does not prove vehicle wiring; run the landing gate too.
- **Materials**: take properties and units from the typed SysML source, never from a
  `UsdShade` preset or a second table in `.mo`. No shared material catalogue exists;
  report a missing property as a gap. See the
  [material gate](../../interactive-component-authoring/references/mission-engineering-quality.md#physical-materials-and-engineering-properties).
- **Plumes**: reuse `LunCo.Propulsion.computePlumePhotometry` or `PlumePhotometry`.

Keep solver effort separate from physical heat, and state capacities, conductances
and averaging as study assumptions.
