# Tank starter

A small working Twin to grow your own application from. A tank is filled by a
recorded inflow and drained through a valve you control from the dashboard.

| Part | File | Owns |
|---|---|---|
| Tank dynamics | `models/Tank.mo` | Level, valve outflow and spill over the brim (Modelica) |
| Inflow input | `models/InflowRecording.mo` | A recorded inflow, replayed offline (Modelica) |
| Scene and wiring | `scenes/tank.usda` | The parts and the wire `Inflow.outputs:inflow` → `Tank.inputs:inflow` (USD) |
| Dashboard | `ui/` | Readouts and the level chart, read straight from the Tank's ports |
| Valve control | `scenarios/dashboard.rhai` | Turns the `−`/`+` buttons into the Tank's `valve` input (Rhai) |
| Verification | `scenarios/tests/verify_*.rhai`, `scenes/verify_*.usda` | The two cases in `twin.toml` |

## Run it

Open the folder in LunCoSim; `scenes/tank.usda` opens with the dashboard. Run
the checks with:

```sh
luncosim test-twin --twin <this folder>
```

Both cases must pass:

- `Starter::TankFollowsRecordedInflow` checks that, with the valve half open,
  the level rises and the tank does not overflow.
- `Starter::ClosedValveOverflowIsDetected` is the negative case. It closes the
  valve through the dashboard's own action and requires the overflow to be
  reported.

## Replace the model with yours

1. Put your model in `models/` and point `/Starter/Tank`'s `info:sourceAsset`
   at it (Editor ▸ select the prim ▸ Properties).
2. Keep, or rename together, the ports the rest of the Twin reads: input
   `valve` (dashboard and scripts), output `level` (dashboard chart and
   checks), and `outflow`, `spill`, `overflowing` (checks and readouts). Update
   `ui/runtime_surfaces.json` and the two `verify_*.rhai` files for any port
   you rename.
3. Keep the negative case meaningful. It must fail for a model that never
   overflows. Check this once after you replace the model: raise your model's
   brim far out of reach, run `test-twin`, and see
   `ClosedValveOverflowIsDetected` fail, then restore it. The brim height in
   `verify_overflow.rhai` (`BRIM`) must match your model's.

## Replace the recorded inflow with a live source

`InflowRecording` keeps the Twin working offline. To use a live source, write
the value to `Tank.inputs:inflow` from a Rhai script (`SetPorts`) or from a
serial or web feed, and remove the wire from `Inflow`. Change the dashboard's
"Inflow source" line so it names the new source. Keep a recording for the
verification scenes, so the checks never depend on a network or a device.
