# 54 — The Electrical Domain, and Modelica Libraries from USD

> Status: Active · Audience: contributors on co-simulation, USD assets and the Modelica library

How a power system is built from USD parts and Modelica models, the rules for writing
device models, and how the library reaches the compiler. Builds on
[20](20-domain-modelica.md), [22](22-domain-cosim.md) and
[38](38-domains-as-packages.md).

## 1. Where a number lives

- **USD** assembles: what exists, where it sits, and every parameter value, authored as
  a port (`inputs:*`) or `parameters:*`.
- **Modelica** holds every equation.
- **Rhai** decides, for example when to switch off a load.

Do not author an electrical number that no equation reads. A panel that claims 800 W
beside 72 m² of efficient cells is wrong, and nothing would report it.

## 2. A network is a USD collection

A component applies `LunCoProgramAPI` and names a `.mo` class. A network root applies
`CollectionAPI:components` and lists the members. The runtime generates one Modelica
model from them and solves it as one participant. The root may be the vehicle itself.

```usda
def Xform "Rover" (prepend apiSchemas = ["CollectionAPI:components"])
{
    double inputs:drive_left
    double outputs:soc.connect = </Rover/Battery.outputs:soc_out>

    uniform token collection:components:expansionRule = "explicitOnly"
    prepend rel collection:components:includes = [ </Rover/Battery>, </Rover/Motor_FL> ]

    def Xform "Battery" (
        prepend references = @lunco://components/power/battery.usda@</Battery>
    ) {}

    def Xform "Motor_FL" (
        prepend references = @lunco://components/mobility/motor.usda@</Motor>
    )
    {
        double inputs:demand.connect = </Rover.inputs:drive_left>
        custom token connectors:p.connect = </Rover/Battery.connectors:p>
    }
}
```

- `connectors:*` are physical connections and become `connect()` equations, also with
  several targets. `inputs:` and `outputs:` are signals with exactly one source.
- A member gets no solver of its own. A prim with `connectors:*` outside any collection
  is an error.
- Members set `info:implementationSource = "sourceAsset"`. A class is chosen with
  `info:sourceAsset:subIdentifier` when a file has several, never from the path.
- Separate circuits in one collection are valid and are checked separately.
- Only an authored root output leaves the network. Read the root's port names; generated
  instance names such as `RockerL__Motor_FL` are for diagnosis.
- A solver that needs a member's value connects to the member
  (`</Rover/Battery.outputs:soc_out>`). A root output is for scripts and other readers.

The `synth.<name>` Rhai policy chooses unit grouping, names, telemetry aliases and
diagram layout. Rust reads and checks the graph. The generated document is read-only in
the workbench, and its diagram shows live current on the wires.

## 2a. Authoring a device model: the rules that are not obvious

**One pin, no `Ground`, one voltage source.** LunCo devices have one `Pin`; the vehicle
bus is the reference. Exactly one device per circuit, the battery, sets the node voltage:

```modelica
p.v = open_circuit_voltage_v + p.i * R_internal;
```

Every other device reads `p.v` and states its current. Two voltage sources
over-determine the circuit and none leaves it singular; neither error names the cause.

**State current, not power.** `p.i = -power / p.v` divides by an unknown and couples all
devices nonlinearly. Divide by a nameplate parameter instead:

```modelica
p.i = -(area * efficiency * irradiance * max(0.0, cos_incidence)) / v_mp;   // panel
```

**Test under load.** At zero demand a broken motor model still runs. A test must drive
the vehicle and check a non-zero current.

**Declare `output Real`** for every value that must leave the model.

## Powered equipment and finite data service

- `LunCo.Electrical.RegulatedLoad` is the shared converter for camera, computer, lamp,
  memory and transmitter. It switches off below one voltage and on again above a higher
  one. The defaults, 18 and 20 V, suit a 28 V device. It has no start-up delay or
  current limit. Load shedding is a Rhai decision.
- `Transmitter.available_rf_power_w` is what it could radiate; wire it to the link.
  `rf_power_out_w` is the average it does radiate. Keep both, so that a link can be
  acquired from idle.
- Route each device's `heat_w` through `HeatLoad` into a thermal network.
- `LunCo.Comms.BoundedDataStore` is the one queue behind `DataBuffer`, `MassMemory` and
  `CommsLink`. Rejected data is reported. It models flow, not packets.
- In `CommsLink`, `rate_bps` is capacity and `delivered_rate_bps` is what is served.
  Read dB values only when `snr_valid` is 1.

Check: `scripts/api/test_storage_power.py`.

### 2b. Prove a photovoltaic source reaches the battery

A mesh and a `SolarPanel` entity prove nothing. The network must publish positive
`solar_power` and `solar_incidence` in sunlight, and the battery must charge. Begin below
full charge. Panel voltage is the bus voltage, also at night, so it is no evidence. Read
the network root's ports:

```bash
curl -sS -X POST http://127.0.0.1:4101/api/commands \
  -H 'Content-Type: application/json' \
  -d '{"type":"ExecuteCommand","command":"ReadPorts","params":{"api_id":<electrical-api-id>,"port_names":["solar_power","solar_incidence","soc"]}}' \
  | jq '.data.ports[]'
```

The `api_id` comes from `ListEntities` for the root. `components/power/solar_panel.usda`
owns its environment probe; its cells face +Y.

### 2c. Cell temperature, panel heat and cooling

- `cell_temperature_k` may come from a thermal network. Power changes by
  `power_temperature_coefficient_per_k`, −0.0037 by default, from 298.15 K. This is the
  [PVWatts](https://samrepo.nlr.gov/help/pvwatts_system_design.html) value for silicon.
- `temperature_curve_min_k` and `temperature_curve_max_k` bound the validity. Zero, the
  default, means no bound. Below the
  minimum the coefficient is held and `curve_limited` reports it. Above the maximum the
  model fails.
- `heat_w` is absorbed minus delivered power. Connect it to a thermal mass and feed the
  temperature back. The default absorptivity, 1, is an ideal, not a measurement.
- `LimitedCoolingSink` removes `min(Qmax, G * max(0, T - Tmin))` to an ideal reservoir.
  Pump power and a coolant loop need their own models.

Check: `python3 scripts/api/test_solar_temperature.py --headless --output <dir>`.

## 3. Library loading

`assets/models/LunCo/` is a standard Modelica package (`package.mo`, `package.order`,
`within`), so other Modelica tools can read it.

- The compiler scans a source for the root names it needs and loads those packages
  before it compiles ([29](29-rumoca-runtime-contracts.md#compilation-and-source-identity)).
  No name is special, `LunCo` included. An unknown root is an error.
- A Twin's own packages are selected by the `twin.lifecycle` policy from
  `[modelica].paths`, `[modelica].externals` or the indexed files.
- Package files are read through the storage layer
  (`lunco_assets_runtime::models`), never by a panel.
