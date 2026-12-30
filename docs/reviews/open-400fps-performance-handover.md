# Open: performance targets and remaining work

This is the one open performance file. The method is in the
[performance skill](../../skills/performance-profiling/SKILL.md) and the drivers are in
[`scripts/perf/README.md`](../../scripts/perf/README.md).

## Targets

| Target | Value |
|---|---|
| Window frame rate at authored High quality | 150 FPS |
| Active physics step | below 0.5 ms |
| 8x simulation | 480 coupled intervals per second, so 2.083 ms for each; achieved rate within 1 % |

## State

No target is qualified on the current build. The simulation now has
[its own thread](../architecture/63-simulation-thread-ownership.md) and shadow maps are kept while the light
and the casters do not change. Profiles from before these two changes do not describe the present frame.

**Next step:** take a new baseline of Griffin descent, Griffin landed, Crater Cup and Summer Space School before
you optimize. Time the window frame and the physics step separately.

## Open work

| Area | Problem | Owner | Next step |
|---|---|---|---|
| Plume | `when sample(0.0,1.0/60.0)` makes a time event at every tick and recomputes the jet profile | `assets/models/LunCo/Propulsion/PlumePhotometry.mo` | Scale one similarity solution by the operating point. Check it in `plume_field_contract.wesl`. Nozzle wall temperature stays in Modelica |
| Modelica outputs | every observable is evaluated, also those without a wire or subscriber | Rumoca and `lunco-modelica-worker` | An observation scope for wired and subscribed outputs |
| Modelica events | latched rows are evaluated in one group with the indicators; fixed indicators are not skipped | Rumoca | Separate them, with bit-identical results |
| First-order lags | a lag driven to zero decays without end and keeps the solver active | the Modelica component | Seat the state at zero, as `Turbopump` and `PressureFedValve` do |
| Powered descent | it has other costs than the landed scene | `lunco-cosim`, `lunco-physics` | Profile it as its own case |
| Heavy Twins | Crater Cup and Summer Space School are not qualified at 4x and 8x | `lunco-luncosim-simulation` | Measure the achieved rate, not the requested one |
| Raster | the opaque terrain draws were the largest pass | `lunco-render-bevy`, `lunco-terrain-surface` | Confirm on the new baseline before any change |

## Tried without gain

Do not repeat these without new evidence.

- Moving the terrain distance calculation behind the far-cascade branch.
- Keeping the RK45 step across a write to a continuous input. It also breaks bit identity.
- Gating BigSpace propagation in a moving scene: the gate opens in nearly every frame.
- Native occlusion culling in the landed Griffin scene.

## Acceptance

- Use the production binary, authored quality, a ready scene, a settled window and no competing work.
- Do not lower quality, substeps, collider detail or the simulation rate to reach a number.
- Do not report Tracy runs as product FPS. The profiler has a cost.
- Do not measure under Xvfb: its present call is several times slower than a GPU Wayland surface. Use a private Weston
  output (`--private-wayland`) or a GPU desktop.
- Keep the window visible. A compositor sends no frame callbacks to a hidden window.
- UI and determinism rules stay in force: [UI frames](../architecture/42-ui-frame-discipline.md),
  [deterministic runtime](../architecture/62-deterministic-runtime-and-async-boundaries.md).
