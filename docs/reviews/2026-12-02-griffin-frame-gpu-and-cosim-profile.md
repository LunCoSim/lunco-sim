# Griffin frame, GPU and co-simulation profile

Status: measured diagnosis, revised optimization plan, step 1 implemented,
step 2 partly implemented (Rumoca branch), photometry redesign proposed.
Engine `931ea3620` (`usd` = `main`), model repository `sight-lines`
(`620156c` for the profile, `2fa4c40` for the step 1 and 2 replays). Rumoca
`c2782fc8`. Supersedes the ranking proposed in conversation on 2026-12-01,
which relied on the 2026-11-05 fixture numbers.

## Cohort

- Scene `twins/astrobotic-griffin-1/scenes/griffin_1_surface_ops.usda`, opened
  with `OpenFile` through `scripts/perf/twin_startup.py`, landing handoff
  qualified. The measured window is the **settled post-touchdown surface
  phase**, not powered descent.
- RTX 5060 Laptop GPU, NVIDIA 595.104.02, Vulkan, 1600×1000, High profile,
  `--no-throttle`, XWayland window (`--pointer-passthrough`); surface selected
  Immediate. Weston and Xvfb are not installed on this host.
- Two other headless debug simulators were running (about 0.8 cores in
  total). The load average was about 12 at the start of the uninstrumented run,
  left over from the release build that had just finished.
- Receipts: `target/perf/griffin-20261202-plain/` (product) and
  `target/perf/griffin-20261202-tracy/` (Tracy 0.14.1, 581 MB, symbols
  retained).

A windowed `OpenTwin` run on the native Wayland session never reached scene
readiness, and its log went silent after the Twin's libraries loaded. The likely
cause is that the compositor stops frame callbacks for a window that is not on
screen. Use a private compositor or the X11 path for unattended windowed
measurement.

## Product result (uninstrumented)

| Metric | Value |
|---|---:|
| Mean FPS | 84.75 |
| Frame p50 / p95 / p99 | 12.52 / 14.48 / 16.55 ms |
| Fixed-tick service p50 / p95 | 3.89 / 4.91 ms |
| Achieved simulation rate | 1.009× |
| Modelica worker time per physics tick, summed over 24 participants | 13.56 ms |
| Physics-ready after `OpenFile` (headless, warm cache) | 18.0 s |

The 150 FPS (6.67 ms) target is not met.

## GPU: not the limit, but over the 150 FPS budget

GPU timestamps from the Tracy run, 994 frames, settled window:

| Pass | Mean (ms) |
|---|---:|
| Directional shadow, 4 cascades of 4096 px | 3.42 |
| Main opaque (including procedural skybox, 0.29) | 1.84 |
| Early depth prepass | 1.13 |
| Main transparent | 0.36 |
| Bloom, MSAA writeback, tonemapping, clustering, upscaling | ~0.43 |
| **Total recorded** | **~7.2** |

The frame takes 12.5 ms while the GPU records 7.2 ms, so the GPU has headroom
and the frame is bound by the CPU. On its own, 7.2 ms would still cap the scene
near 140 FPS. A shadow pass that re-renders a static landscape every frame is
the outlier. Games reach high frame rates mainly by not redrawing static shadow
casters: distant cascades are cached and only the moving objects are drawn.

## CPU: the main thread is the frame

The Tracy run averaged 20 ms per frame (55 FPS). Instrumenting about 2,200
systems per frame inflates the absolute numbers, so read the table below as
proportions. Main-thread `Main` schedule per frame:

| Schedule | ms | Main contents |
|---|---:|---|
| Fixed loop (one tick) | 8.1 | Avian 2.47 (8 substeps; 560 bodies, 17 dynamic, 310 contacts), `tick_rhai_scenarios` 0.56, `admit_simulation_completions` 0.49, `handle_modelica_responses` 0.40, `propagate_connections` 0.35, `sync_modelica_outputs` 0.29, `publish_endpoint` 0.26 |
| PostUpdate | 4.6 | directional-light and camera CPU visibility 0.83, `run_primary_ui_pass` 0.41, big_space propagation 0.38, `calculate_bounds` 0.22 |
| Update | 2.9 | 513 systems, about 1.2 ms of it gaps between them; the largest system is 0.19 ms |
| PreUpdate | 2.4 | `bevy_picking::mesh_picking::update_hits` 0.85 every frame |
| First, Last, rest | ~1 | |

The render thread used 11 ms per frame and the executor's worker threads
stayed mostly idle. The cost is serial latency: roughly 1,450 systems per
frame across barriered schedules, plus a fixed tick that runs on the main
thread. No single heavy system explains it.

CPU visibility, CPU mesh-uniform building and `no_gpu_preprocessing` batching
are active (`check_visibility_cpu_culling`, `extract_meshes_for_cpu_building`,
`prepare_cpu_mesh_uniforms`). Before treating that cost as fixed, check whether
GPU preprocessing is disabled on purpose; the `bevy-cpu-uniforms` worktree
suggests it may be.

## Co-simulation: restarts on input changes, and display-only models

Per participant per tick, settled window:

| Participant | Admit inputs | Integrate | Observe | Total |
|---|---:|---:|---:|---:|
| AttitudePropulsion (weight 2717) | **1.45** | 1.44 | 0.78 | **3.67** |
| Each of 7 MainEnginePresentation models (weight 358) | 0.25 | 0.62 | 0.12 | ~0.9 |
| ElectricalPower | 0.27 | 0.52 | 0.16 | 0.96 |
| MainPropulsion (weight 1063, inputs unchanged) | 0.008 | **0.026** | 0.45 | 0.49 |
| AttitudeActuation (inputs unchanged) | 0.008 | 0.001 | 0.45 | 0.46 |

- **Changed inputs are the cost.** When every input is bit-identical,
  integration takes 0.001–0.026 ms. When any continuous input changes,
  `MeSimulationSession::set_inputs` does all of the following:
  - truncates the deferred live yield;
  - writes the inputs under rollback;
  - restarts the plugin history (`restart_plugin_history` → `initialize`).

  The restart re-evaluates the event indicators and resets RK45 to
  `initial_step` (tick/3) with no FSAL. The following advance then rebuilds
  its step size from scratch.

  The 2026-11-05 finding that input admission is negligible held only for
  models whose inputs do not change, and the 2026-12-01 conversation wrongly
  generalized it.
- **The seven presentation (plume) models cost ~6.3 ms of worker CPU per
  tick** with the engines off after touchdown.
- **MainPropulsion is no longer the critical participant after touchdown.**
  Its cost is now almost all observation: reading 3,295 values.
- **Simulation speed depends on frame rate.** A second fixed cycle in one
  update waits on Modelica receipts behind the co-simulation barrier. At
  55 FPS (Tracy) the simulation ran at 0.82× with a 21 s backlog. The same
  limit caps time-warp.

## Which inputs change

A temporary, env-gated bit comparison in `LiveStepper::set_inputs` (reverted)
counted changed inputs over the first 3,000 ticks, covering descent and the
surface phase. Uninstrumented frame timing in that run matched the product
cohort (84.14 FPS, 12.50 ms p50).

- Nearly every participant with physics-derived inputs (attitude, IMU,
  altimeter, leg displacement and velocity, sun direction, positions, ray hits)
  saw a change on 2,990–2,999 of 3,000 calls. This is genuine coupling, so
  restarting on every input change is a cost the architecture pays on almost
  every tick. Griffin's modelling is not the cause.
- AttitudePropulsion received new `available_fuel_mass_kg` and
  `available_oxidizer_mass_kg` values from MainPropulsion on 2,994 calls. Its
  valve commands changed on about 1,400 calls, during descent.
- Each presentation model's four engine inputs changed on 2,160 calls, so the
  changes continued after touchdown, while the engines shut down.
- Most of the tiny changes first listed here as floating-point noise
  (`bearing_heat_*` ~3e-16, `gravity_world_x` 6e-10, panel irradiance 3.6e-7,
  `brake_heat_*` ~2e-7, `body_com_y` 1.4e-5) are real. They follow the resting
  lander's and rover's contact-solver micro-motion, or propellant depletion,
  and they share a participant with larger physical changes. Removing them
  would not stop a restart, so they were left alone.
- The one numerical artefact was in the main-engine valves, and it drove the
  two most expensive surface-phase changes (see "Step 1" below).

## Steps 1 and 2: implementation and replay checks

### Step 1: a seated main-engine valve (done)

After touchdown, with the throttle and RCS flow at exactly 0, a live probe
showed the main-engine valves never closed:

- the opening hovered at about 1e-6;
- engine thrust flickered between 0 and 0.003 N, and the mixture ratio between
  0 and 0.85;
- both tanks drained at about 7.5e-7 kg/s.

`PressureFedValve` closes with `der(opening) = (target - opening)/τ`
(τ = 0.08 s). Once the opening falls below the live absolute tolerance
(1e-6), RK45's error estimate no longer limits the step, and the step grows
past the lag's stability limit. The opening then oscillates at tolerance
level instead of reaching zero. That residue changed MainPropulsion's tank
outputs on every tick, so AttitudePropulsion (which reads the available
masses) ran an input event every tick. It also kept the plume models' engine
inputs changing.

The fix, in `assets/models/LunCo/Propulsion/PressureFedValve.mo`:

- a seat parameter, `seated_opening = 1e-3`; flow is the travel above the seat,
  so at or below it the valve passes exactly no flow;
- an open command maps onto the travel above the seat, so steady flow and the
  lag between open settings are unchanged;
- a close command drives the travel to 0.

A second probe confirmed it: after touchdown, all 192 samples had constant
tank masses and exactly zero engine flow, thrust and activity. The only user
of this valve is Griffin's `pressure_fed_engine.usda`.

### Step 2: cheap restart on input change (measured; not adopted)

Spans inside Rumoca's `set_inputs` (Tracy, EngineOut case, 4,356 input
batches) showed that the restart was never the cost:

| Path | Calls | Mean |
|---|---:|---:|
| Continuous-time write (admission, write, restart, indicator refresh) | 484 | ~9 µs |
| Input event: write in Event Mode | 2,141 | 129 µs |
| Input event: discrete-state iteration and exit | 2,141 | 253 µs |
| Plugin restart (`initialize`) | 4,338 | 0.9 µs |
| Retained-indicator refresh | 5,301 | 0.6 µs |

Of 2,625 changed batches, only 484 qualified for the continuous write; the
rest went through a full input event. Keeping RK45's step across a continuous
write was implemented and replayed bit-identical on all 11 Griffin cases, but
it changed nothing measurable. It also breaks a Rumoca invariant (five
`continuous_input_writes` tests): a continuous write must leave the same bits
as the same batch forced through the input event. It was reverted. Selective
indicator refresh would save under 1 µs.

What sends batches to the input event:

- **Every USD-composed `*_System` model fails the reach analysis closed.**
  `derive_input_event_reach` marks every input as reaching an event owner when
  the algebraic refresh contains a projection block: AttitudePropulsion,
  MainPropulsion, ElectricalPower, AttitudeActuation, FLIP and FLIP thermal.
  Leaf models (IMU, altimeter, attitude reference, PID, Lander) get a precise
  reach of zero inputs and use the continuous path. Failing closed is
  deliberate: an input event re-settles a simultaneous block from its warm
  start and commits it as the integrator seed, so a plain continuous write
  would not be bit-identical.
- **The plume models schedule a time event on every tick.**
  `PlumePhotometry.mo` recomputes `profile_geometry` in
  `when sample(0, 1/60)`, which coincides with every communication point.
  Each of the seven models runs an event iteration per tick even when nothing
  changed, and its input writes are refused before the reach is consulted.
  The geometry's arguments are connected from `NozzleDesign` and are constant
  in practice. `RCSJet` already computes the same geometry as a parameter.

### Step 2, continued: certified causal schedules (Rumoca, done)

Logging why each model failed the input reach showed that AttitudePropulsion,
AttitudeActuation and the plume models have no algebraic loop at all: every
block is a singleton. Their causal certificate was cleared by a *forward
read*. `order_refresh_rows` orders rows by their value footprint, but the
execution-order check proves every read a row's evaluated prefix performs,
guards included. A tuple call such as `{…} = computePlumePhotometry(…,
observation_length_m, …)` evaluates its whole call for each output. It was
issued before `observation_length_m`'s producer because that argument feeds
only an assertion, not `color_r`'s value. The check then refused the plan,
which ran on the uncertified projection path and failed the reach closed.

Rumoca now orders a causal refresh by execution reads first and falls back
to the value footprint when they are cyclic; the checker still decides.
Results are unchanged: all 9 Griffin replay cases are bit-identical to
current `main`. Rumoca suites pass (eval-solve 634, ir-solve 1426, solver
920, sim 488); the MSL corpus was not run, because no MSL checkout is
available here.

| µs per tick, LandingStability (two runs each) | Before | After |
|---|---:|---:|
| Descent, all participants | 15,844 / 16,122 | 13,867 / 14,283 |
| Surface, all participants | 9,172 / 9,175 | 8,268 / 8,520 |
| AttitudePropulsion, descent | 4,807 / 4,881 | 4,176 / 4,176 |
| AttitudeActuation, descent | 648 / 622 | 388 / 468 |

AttitudeActuation now has a precise reach and writes its inputs in
Continuous-Time Mode. AttitudePropulsion's 14 inputs genuinely reach event
owners: each feeds a relation (`if` clamps on valve commands, feed
availability), and every relation has a discrete latch row as well as its
indicator. MainPropulsion, ElectricalPower and both FLIP models have real
coupled blocks.

Indicator-gated admission (write in Continuous-Time Mode, keep it if no
indicator leaves its frozen domain) was prototyped and passed Rumoca's
bit-identity harness. It was not kept: with the current lowering no input
reaches only an indicator, because each relation also has a latch row in
`discrete.rhs`, so the gated path could never run. Making it useful needs a
structural proof that a latch row's value is fixed by its root's indicator
sign, so that latch rows can be grouped with the indicators.

The Rumoca work is pushed to the LunCoSim fork. The engine pins `6b524aad`
on `perf/input-static-refresh`, which contains this change and the ones
below. The diagnostics are enabled with
`RUST_LOG=info,rumoca_solver::fmi_me=debug,rumoca_eval_solve::input_event_reach=debug,rumoca_eval_solve::refresh=debug`.

### Root scans, observation and input-only rows (done)

Spans inside Rumoca showed two costs that the earlier analysis missed:

- **Root scans.** `scan_with_retained` samples every event indicator on a
  grid of a 24th of a tick. AttitudePropulsion evaluated its indicators about
  57 times per tick in descent and 42 on the surface. A live session holds
  inputs within an accepted interval, so when every indicator of a component
  is fixed under held inputs, the scan is now skipped. The skip is all or
  nothing per component: a 324-root component (27 roots for each of 12 RCS
  jets, so almost certainly AttitudePropulsion) goes from 168 searched roots
  to 0, while each plume model still has 17 of 38 that can move. Model errors
  that would surface only at an interior sample are no longer raised there.
- **Observation.** Each step rebuilt every visible name and a map. The engine
  now reads a value vector and keeps its interned names per layout stamp.

Refresh rows that read only parameters and inputs are also cached by value.
That change alone showed no measurable gain.

All 9 Griffin replay cases are bit-identical to `8465bad21`: about 9,200
logged numbers compared, none differing. `EngineCommands` fails the same way
in both.

LandingStability under Tracy, two interleaved pairs on a loaded machine (load
average 7 to 10). Models these changes barely touch moved by up to half
between runs, so read only the large changes as real:

| µs per tick | Before | After |
|---|---:|---:|
| Descent, all participants | 24,107 / 21,376 | 18,952 / 15,115 |
| Surface, all participants | 16,017 / 19,864 | 11,680 / 8,500 |
| AttitudePropulsion, descent | 6,957 / 6,128 | 3,346 / 2,638 |
| AttitudePropulsion, surface | 3,289 / 4,359 | 1,081 / 736 |

Next for root scans: skip individual fixed indicators, which the plume models
need.

### Replay checks

Each case ran headless with the gate profile (`luncosim test`, one compute
thread, no jitter). A comparator matched every scenario log line, blackbox
event and verdict by message template, ignoring engine-assigned IDs and
wall-clock fields.

| Case | Baseline | Step 2 variant | Step 1 |
|---|---|---|---|
| SurfaceOperations | pass | pass, bit-identical | pass |
| LandingStability | pass | pass, bit-identical | pass |
| EngineOut | pass | pass, bit-identical | pass, identical evidence |
| FuelExhaustion | pass | pass, bit-identical | pass |
| OxidizerExhaustion | pass | pass, bit-identical | pass |
| RcsRuntime | pass | pass, bit-identical | pass, identical evidence |
| GncHandoff | pass | pass, bit-identical | pass |
| PowerThermal | pass | pass, bit-identical | pass |
| EngineCommands | fail (`PLACEHOLDER` avatar) | same | same |
| PilotAttitude | no verdict (Rhai type error, line 524) | same | not run |
| EngineOffImpact | no verdict (stops at tick 517) | same | not run |

The last three failures exist on the unmodified engine. The `PLACEHOLDER`
failure is the `#[sync_local]` limit described in the 2026-12-01 operator
review. With step 1, PropulsionRequirements and TankRequirements also pass.

Step 1 changes results only slightly, as expected when valve dynamics change
inside a closed guidance loop:

- touchdown is one tick earlier in LandingStability (1423 against 1424) and
  two ticks later in PowerThermal;
- the touchdown point moves about 5 cm, and maximum lateral drift falls from
  18.6 mm to 4.2 mm;
- 0.7 g more oxidizer and 0.3 g more fuel remain at fuel and oxidizer
  exhaustion;
- final panel temperatures move by up to 0.03 K, and the tether descent traces
  differ by a few centimetres.

### Cost

Per participant, Tracy, deterministic headless LandingStability: descent is
ticks 200–1400, the settled surface is from tick 2000.

| µs per tick | Baseline | Step 1 | Steps 1+2 variant |
|---|---:|---:|---:|
| Surface, all participants | 11,500 | **9,172** | 9,234 |
| Surface, AttitudePropulsion | 3,187 | **2,067** | 2,105 |
| Surface, each plume model | 550–740 | 430–580 | 430–575 |
| Descent, all participants | 15,639 | 15,844 | 15,591 |

On the surface, step 1 cuts worker time by 20%. AttitudePropulsion's input
admission falls from 1,209 to 12 µs per tick. Its remaining 2 ms is
integration (0.94 ms) and observation (1.1 ms) of twelve plume-photometry
calls per right-hand-side evaluation, with unchanged inputs. Windowed product
runs were too noisy to resolve the change: 91.6–98.5 FPS across the three
configurations, because the frame is bound by the main thread.

## Revised plan, in order

1. **Done: seat the main-engine valves** (above). The `Turbopump` spool had
   the same first-order lag to zero and is seated the same way
   (`seated_speed = 1e-3`): after the descent lander's touchdown its residue
   had flickered main thrust up to 0.1 N. Look for the same pattern
   elsewhere: a first-order lag driven to zero by an explicit integrator
   leaves a tolerance-level residue.
2. **Partly done: input admission in Rumoca.** Done: causal schedules are
   certified when their only obstacle was row order (above). Left: latch
   rows grouped with their indicators, so relation inputs (AttitudePropulsion)
   can be gated; and a bit-identical continuous write for models with real
   coupled blocks, by settling the block as the event exit does.
3. **Photometry as a similarity solution, not a per-tick Modelica model.**
   `computeFreeJetProfile` factors exactly:
   - station radii and Mach numbers depend only on the nozzle;
   - station temperature is the stagnation temperature (∝ exit gas speed²)
     times a constant;
   - station gas speed is the exit gas speed times a constant;
   - station density is mass flow ÷ exit gas speed times a constant;
   - after normalisation, emission is radiant power (∝ flow × speed²) times
     a constant shape, because the flow factor cancels.

   So all 25 profile values are a nozzle-only shape table times two
   operating-point scalars (mass flow, and exit gas speed from thrust, flow
   and ambient pressure). Today the shape is recomputed, with logs, exps,
   Gauss quadrature and Mach solves, in every right-hand-side evaluation of
   seven plume participants, plus a `sample` time event on every tick.
   Proposed split:
   - the nozzle computes its free-jet shape once, as parameter outputs;
   - the engine model publishes the operating point it already has (flow,
     thrust, exhaust velocity, mixture ratio), plus momentum flux and radiant
     power where a consumer needs them physically (dust, lighting);
   - `plume.wesl` scales the shape by the interpolated operating point per
     frame.

   That removes the seven plume participants and the twelve per-evaluation
   RCS photometry calls inside AttitudePropulsion. It keeps a single
   simulation clock, and the plume stays a deterministic function of recorded
   simulation state. The mass, energy and thrust residuals are checks of the
   closed form and belong in `tests/plume_field_contract.wesl`, not in every
   step. The nozzle wall's thermal model has real state and stays in
   Modelica.
4. **Observe only what is used.** Add a Rumoca observation scope that covers
   wired outputs and subscribed telemetry, and read it through value
   references. MainPropulsion and AttitudeActuation spend about 0.45 ms each
   reading values nobody uses, and AttitudePropulsion now spends 1.1 ms
   observing its twelve plume calls. Results stay bit-identical.
5. **Cut the main-thread frame.**
   - Run mesh picking only on pointer motion or a click.
   - Use run conditions and merge the many small Update systems.
   - Confirm the CPU-visibility and GPU-preprocessing choice.
   - Measure the fixed tick's Avian share: 8 substeps for 17 dynamic bodies.
   - Profile the receipt admission and sync systems against the
     `ParticipantIo` single-store design.
6. **Shadows on the GPU.** Cache static casters per cascade and redraw only
   when the sun direction or the cascade frustum changes. Draw dynamic casters
   (lander, FLIP, tethers) every frame. The 2026-11-25 handover already lists
   static/dynamic caster indexing as remaining work. Then measure whether the
   depth prepass (1.13 ms) is still needed, and bake the procedural skybox
   (0.29 ms).
7. **Decouple simulation rate from frame rate.** Let fixed cycles whose
   barrier is satisfied continue within the service slice, and pipeline the
   next dispatch while receipts are pending. Keep the one-tick wire delay and
   the receipt order unchanged.
8. **Profile powered descent separately.** The 2026-11-25 replay measured
   MainPropulsion at 6.44 ms per step in flight. This cohort covers only the
   surface phase.

Steps 4 and 6 leave results unchanged. In step 2, the remaining coupled-block
route must stay bit-identical under Rumoca's paths-agree harness. Latch
gating, step 3 (rendered plume comparison) and step 7 need replay evidence
before merging; the comparison harness used above can be reused.

Binaries and receipts under `target/perf/`:

- `luncosim-plain` and `luncosim-tracy`: the profiled engine (`931ea3620`).
- `luncosim-main`: current `main`, unpatched.
- `luncosim-order2` and `luncosim-order2-tracy`: current `main` with the
  Rumoca branch.
- `replay-baseline`, `replay-seat`, `replay-main`, `replay-order`: replay
  logs.
- `tcase-*/worker.csv`: per-participant Tracy zones.

`target/release/luncosim` currently links the Rumoca branch through a
`--config` patch. Rebuild it without the patch before other use.

The `fixed-rk4` solver is registered under that id, but `rumoca_options` and
`live_for_solver` match `fixedrk4`, so resolving it for a predicted body
would fail. It wasn't exercised here; it's noted for the prediction work.
