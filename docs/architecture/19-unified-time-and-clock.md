# 19 — Unified Time, Clocks & Animation

> Status: Active · Audience: contributors working on time, simulation clocks, and animation

`lunco-time` owns the mission-time spine: the fixed simulation tick, transport,
calendar anchor, causal `WorldTime`, the ordinary render interpolation sample,
and its affine celestial domain. `CelestialTime` is the presentation snapshot;
physical celestial inputs evaluate that same domain at explicit master ticks
through `CelestialClock`.

## 1. Master time and transport

`SimTick` is the deterministic master for causal simulation. `TimeTransport` is
the single authority for play/pause and rate; UI, API, and input surfaces use
`SetTimeTransport` rather than keeping another pause or rate state.

`TransportAuthority` names who decides that transport. A process decides its own
by default. A session client follows its host: the session layer installs the
host state on joining and replaces it with each transport the host reports.
`SetTimeTransport` issued there is validated and left to the session layer to
carry to the host; `follow_host_transport` applies the reported transport, with
the same lifecycle edges, once the local scene has installed its time. A scene
that is still selecting its epoch keeps its own pause until then.

`SimulationLifecycleChanged` is the discrete time-owner contract for Started,
Paused, Unpaused and Stopped. The first admitted automatic fixed tick publishes
Started; accepted mode changes publish Paused/Unpaused only for a simulation
that has started. Duplicate commands and rate-only changes produce no edge.
`SetTimeTransport` validates the complete request before mutation and rejects
invalid rates with a terminal error. Scene resource retirement closes the
lifecycle and retains only a one-shot Stopped notice until after teardown has
cleared outgoing presentation state. The next lifecycle service (or an admitted
replacement tick) publishes that notice once. Single stepping, compilation,
loading and participant holds do not change this transport lifecycle.

`lunco-telemetry-core` projects these typed facts to the discrete Info channels
`SIMULATION_STARTED`, `SIMULATION_PAUSED`, `SIMULATION_UNPAUSED` and
`SIMULATION_STOPPED`, using the existing authoritative telemetry stamping seam.
`lunco-luncosim-presentation` maps the typed facts to the Simulation source in
StatusBus; the existing Recent Events reader displays them. This is a fixed
projection of four owner facts, with no selection, permission or authored policy
requiring a Rhai hook. The retained application scenario
`scenarios/tests/simulation_lifecycle.rhai` verifies real command, tick,
duplicate/rejection, hold and teardown behavior in the production app; the
private presentation bridge test checks exact history messages across reset.

`lunco-core-runtime::SimTick` is the integer master. `SimulationTimeline` owns the
live simulation rate and maps every tick boundary to seconds. Its rate segments
are retained, so a boundary keeps its seconds after a rate change, and `SimTick`
runs continuously across scenes. Consumers convert ticks and seconds only through
this resource. `SetSimulationRate { hz }` (bounds
`MIN_SIMULATION_HZ..=MAX_SIMULATION_HZ`, 1–10000 Hz) changes the step for
intervals that start at the current boundary and moves `Time<Fixed>` onto it; an
interval already in progress keeps its step. A request outside the bounds, or a
request for another rate while an owner holds the rate (a networking build:
lightyear fixes its tick duration), is a terminal command rejection. A request for
the rate the owner holds is already satisfied, so a scene without its own step
rate loads in a networking build; a scene that authors another rate faults there
with `simulation-rate-invalid`.

**Scene step rate.** A scene authors its rate with the standard PhysxSceneAPI
field `physxScene:timeStepsPerSecond` on its `PhysicsScene` prims. Omitted, it
is `DEFAULT_SIMULATION_HZ` (60 steps per second). The value must be an integer in
`1..=10000`, and every `PhysicsScene` that authors it must agree, because one
scene has one simulation clock. The shared reader is
`lunco_usd_avian_reader::scene_steps_per_second`. The scene-time selection reads
it with the epoch facts. `ApplySceneTimeSelection` changes the timeline's rate and
sets Bevy's fixed timestep at the same tick that anchors the mission clock. Fixed
ticks stay held until then, so a scene's first tick already runs at its rate. An
invalid rate raises the runtime fault `simulation-rate-invalid` and holds
scene-time admission; lint reports the authored cause as
`physics-scene-step-rate-invalid`. Retiring a scene resets the rate to
`DEFAULT_SIMULATION_HZ`. Physics, Modelica dispatch, FMUs, telemetry stamps, Rhai
clocks and readiness ages all follow the timeline. The headless host paces one tick
of the live rate per realtime cycle.

`TickClock` admits participant intervals from the master exactly once, with
checked tick arithmetic, and records each admitted interval's rate. Modelica
demand and communication endpoints are integer ticks; floating seconds are derived
from the participant clock at dispatch, never accumulated. An omitted Modelica
communication period exchanges on every tick; an authored period must be a whole
number of ticks at the rate in force, or the participant faults at its next
communication point. An FMU steps each admitted interval and checks it against a
declared fixed internal step.
A participant pause reanchors its child without accruing intervals; reset or
recompilation resets that child's origin. Global pause admits no master ticks,
and speed changes alter tick demand without changing the interval.

Simulation Rhai `dt()`, `elapsed_seconds()`, execution contexts and their timers
use the same timeline. `dt()` and `clock_snapshot().simulation_dt_s` are the
current step; `admitted_sim_elapsed_s` is the integer master's seconds projection. The native
`fixed_*` and `physics_*` duration fields retain nanosecond-representable values
for scheduler and solver diagnostics. They must not be accumulated as a second
Modelica or timer clock. `simulation_timestep_seconds` rejects a native timestep
that does not represent the current step.
`clock_snapshot().steps_per_second` reports the rate in force.

The live transport exposes one bounded ladder: `0.1x, 0.25x, 0.5x, 1x, 2x,
4x, 8x, 16x, 32x, 64x`. Every accepted positive rate advances the fixed-step
world. The transport rate never changes the tick step, so a higher rate performs
more completed physics ticks per rendered frame.

Pause, scene preparation and manual holds use the native pacing clock's paused
flag while retaining its configured positive rate. Transport commands validate
the complete requested state before mutation. The same owner validates runtime
projection: invalid resource state raises `simulation-transport-invalid` and
holds the existing clock rather than clamping or substituting a rate. Projection
runs before frame time sampling. A command issued inside a fixed tick updates
the transport authority immediately; the pacing clock projects it at its next
frame boundary. Several admitted fixed ticks can run before that boundary.
Transport rate changes preserve the tick step and all previously admitted
elapsed demand.

The time owner holds one `FramePacingDemand` realtime request while automatic
transport or queued manual cycles need service. Native background pacing therefore
services a running world even when it has no Modelica participants. Pause and
manual hold release only this owner's request; other cadence owners retain theirs.
The request has application lifetime and follows the transport's scene retirement.

Native solver readiness also wakes the window host. `SimulationCompletionSources`
owns one channel-readiness waiter, and the window adapter supplies the winit
wake callback. The waiter never receives participant results or advances a clock.
Notifications coalesce until `SimulationCompletions` has admitted results through
the existing deterministic owners, then rearm. Late registrations join the same
waiter; worker leases retire sources, and dropping the host closes the waiter.
Failure to create the waiter raises `simulation-completion-waker-failed` through
the existing runtime-fault owner and holds simulation admission.
The UI never waits for a worker, and headless deadline waiting retains its owner.
The native pipelined render host receives the previous render world through
Bevy's public `RenderAppChannels` API. Rendering overlaps the next update's
clock admission and simulation. The native host removes Bevy's optional render timestamp
receiver: automatic time samples the main-thread monotonic clock once in `First`;
manual recording/test strategies retain their selected source.
When complete fixed demand remains after ordinary fixed work, the main thread
services already admitted cycles and ready completions while the prior render
world is outstanding. It pumps the main-thread executor and checks render
readiness before every new cycle. Service uses otherwise blocked render time,
not a new fixed-time sample or a second clock. The renderer's return ends this
opportunity immediately at the next complete-cycle boundary. Any remaining
ordinary slice admits ready work without waiting on a participant. When demand or
the shared count allowance runs out, presentation overlaps the remaining render
work. A host without an interactive window of its own (the headless host,
which is also the simulation thread of a windowed run, and the offscreen
recorder) declares `HostAwaitsReceipts` and uses the same continuation before
presentation sampling: it waits for each outstanding worker receipt and runs
the next admitted cycle until nothing is pending or the ordinary service
deadline, in every execution mode and for every time source. A recorder's
grant of the held clock is settled by this one rule.
Extraction receives any outstanding render world and submits the next frame
after presentation producers. The fixed-loop diagnostic reads the final debt
and includes both service phases, with pure waiting outside its timer.
Fixed debt remains queued through pauses and is drained on resume;
catch-up must not be mistaken for a change to the requested transport rate.
A new transport rate retires the whole steps still owed: a computer that
reached 6x of a requested 10x runs at 1x as soon as 1x is asked for.
Scene retirement is a different boundary: the time owner resets the requested
rate to 1×, clears the outgoing fixed overstep and clears the already sampled
virtual delta. A replacement scene never catches up time owed to its predecessor.
Completed master ticks, fixed elapsed time and the fixed quantum remain unchanged.
The render frame is application-owned, never shared with a concurrent World
evaluator.
This is a generic host-service invariant, with no authored routing or selection
decision requiring a Rhai policy hook. The native window gate is
`scripts/api/test_simulation_transport_rate.py`: it verifies actual 2x, 4x and 8x
completed time while unfocused, without `--no-throttle` or HTTP polling during
measurement. `--twin` and `--participants` run the same authored gate on a Twin.
Requested rates are targets, not a promise of measured completion throughput.
The scene-owned `TransportThroughput` observes completed master ticks per
monotonic real second in one-second windows. The Time menu and
`SimulationTimingProfile.transport` read the same result; pause, changed rates,
manual time sources and scene retirement invalidate the measurement. It is
diagnostic only and cannot select physics cadence or admission.
`scripts/api/test_physical_presentation_time.py --windowed` exercises pause,
single stepping, transport changes and bounded monotonic physical presentation
in the native host; its default mode exercises the scene-test host.

`ClockProjectionSet` projects `TimeTransport` and preparation/manual holds onto Bevy's
virtual clock in `First`, before `TimeSystems` samples the next delta.
The Modelica execution host drains and validates completed worker transactions
before this projection, after message rotation. An outstanding causal
participant still holds fixed-cycle admission while pacing demand accumulates;
completed work can resume execution during
the same update without waiting for a later lifecycle cycle.
`SimulationAdmissionSet` is the `PreUpdate` boundary after lifecycle and
readiness owners publish their current holds. The fixed runner checks admission
before each complete `FixedMain` cycle; if a hold appears during a cycle, that
cycle finishes and the remaining fixed time stays in `Time<Fixed>::overstep`
until admission resumes. When a participant holds pending fixed work, the runner
services `SimulationCompletions` once before checking the next cycle's admission.
Ready receipts can release that cycle in the same application update; unfinished
work returns control to the host without waiting. Completed fixed elapsed time
plus pending overstep
equals the duration admitted to the fixed clock: each completed cycle moves one
fixed timestep from overstep into elapsed time. A hold retains the pending
balance without changing either clock value.
The runner drains at most `MAX_FIXED_STEPS_PER_SERVICE` (128) complete cycles
per host update at every transport rate; telemetry derives its delivery capacity
from this same count. `FixedServiceLimits` bounds ordinary host wall service to
1/30 s, independently of the physical timestep, checked between complete cycles.
This provides two maximum-rate demand quanta per 30 Hz host update. The native
render-wait continuation shares the count limit, but is bounded by renderer
readiness rather than the ordinary wall deadline. A single slow cycle remains
indivisible. These are generic host scheduling mechanisms, not authored mission
decisions. Bevy's virtual delta is admitted without
wall-time clipping (`max_delta = Duration::MAX`); budget exhaustion retains
the whole remaining duration in the same fixed accumulator. There is no second
debt clock, timestep change, or skipped tick. Pause and causal holds stop new
admission and preserve the already admitted balance. Manual scene-test and
recording drivers select input durations without installing a separate cap.
`lunco-time` also owns `StepSimulation` and `SimulationStepControl`. A manual
hold stops automatic advancement without changing user pause/rate. Positive
step requests while held or paused add exact fixed-cycle demand to the same
runner and accumulator; they never bypass preparation, native admission,
participant barriers or runtime faults. The runner takes one cycle of demand
before the cycle begins, marks that complete cycle active, and restores
transport projection afterward. A cycle the runner rejects is requested again,
so a request runs exactly its count of completed cycles.
`SimulationStepControl` registers its scene lifetime at initialization; its
final reset follows shutdown and entity-removal callbacks.

Every request keeps a receipt, and `StepSimulation` is a deferred command: it is
admitted as pending and settles once all of its cycles have completed, with
`cycles`, `sim_tick` and `fixed_elapsed_s` in its data. A hold-only request
settles at once with `cycles = 0`. An HTTP caller receives that result on its
request; a Rhai caller reads `command_result(id)`. While held, nothing else
advances the simulation, so the state read after settlement is the state at
the end of the last requested cycle. Releasing the hold settles open receipts
as rejected, a terminal fault as failed, and scene teardown as rejected, each
with the reason. A cycle callback may release the hold safely.

**External lock-step control.** An external controller holds the simulation
(`StepSimulation {hold: true}`), writes its inputs (`SetPorts`, for example a
joint `angle` target), requests `steps: N` and waits for that request's
response, then reads the state. Inputs written while held act from the first
requested cycle. One request for N cycles and N requests for one cycle reach
the same state; `lockstep_control` gates both, the receipts, and the rejected
cases. A request is answered at the end of the host frame that completes its
cycles, so its round trip is about one frame whatever the batch size. On the
two-hinge gate scene, through HTTP on a local headless debug build: one cycle per
request took a median of 19 ms (2–23 ms); ten cycles took 17 ms; sixty cycles
took 21 ms (0.36 ms per cycle).

Control rate: a controller's decision rate in simulated time is the scene's
step rate. A scene that needs finer control authors a higher
`physxScene:timeStepsPerSecond`, for example 1000 for a 1 kHz joint servo.
`simulation_rate` gates that rate with lock-step joint control and the rejected
rates. Each external request still costs about one host frame of wall time.
A controller that needs a decision on every tick of a fast scene, faster in
wall time than that, runs in-process as Rhai or Modelica on the fixed schedule.
A slower external controller requests several cycles per decision.
Native `PhysicsHolds` project their own `PhysicsIntegration` progress key;
editor dragging owns a distinct `SceneInteraction` key. Both gate complete
simulation admission. These are engine admission mechanisms; authored Rhai
chooses shot sequencing and explicit step requests. Presentation scenarios use
the existing scenario FSM/task interpreter with `@timing presentation`, so
recording waits do not require simulation ticks while the world is frozen.

Pre-integration actuation uses the admitted `Time<Fixed>::timestep()` for
impulse bounds. `Time<Physics>::delta()` describes the preceding native step
and is zero after a hold until integration runs. Joint braking bounds torque
with the current fixed duration so the first resumed or manual cycle can brake
without reversing the joint coordinate.

Native transitions back to automatic sampling use `lunco_time::set_time_update_strategy`.
Returning from manual duration to automatic sampling reanchors Bevy's native
wall-time sample without advancing its elapsed time. The next sample admits
only time since that handoff, preserving fixed debt and timer continuity.
Recording saves the source before arming and restores it on completion or
cancellation, including a cancellation before visual readiness. The headless
realtime-mode transition uses the same time-owner function.

Each step first publishes its own start as `WorldTime` and `CelestialTime`
(`StepTimeSet`, after `SimTickSet` and before the simulation set). One update
runs no step while a model is late and several to catch up, so a value published
once per update would make results depend on the speed of the computer. Whatever
models or scripts read in a step is solved in that step: solar poses and links
follow `StepTimeSet` under their own cadence. Between steps they are solved only
while the simulation is parked (`simulation_is_parked`): paused, held for single
steps, or before the scene's first step.

The window World presents the simulation's ticks but takes no steps of its own.
It does not run `StepTimeSet`: its planets, spacecraft and camera all use the
moment it draws (`ResolveDrawnTime`), also in a frame that presents a tick.

After the runner, `WorldTime` is published from the latest completed
`SimTick`. Its mission seconds, elapsed seconds, and epoch are derived from
`MissionClock`; no consumer accumulates its own calendar time.
`SetMissionEpoch` re-anchors the calendar at the current tick without creating
another running clock.

Between updates `CelestialTime` resolves from the published `WorldTime` in
`PreUpdate`. Its
angular-error gate commits the epoch consumed by rendered body placement,
rotation, light/shadow projection and presentation geometry queries. Physical
providers use `CelestialClock::epoch_at_tick` to evaluate the same affine domain
at their exact communication boundary, which need not be the start of the step.

Fixed-step producers use the shared `SimTickSet` ordering anchor. The scripting
set runs after that anchor, so lifecycle hooks and event delivery read the tick
for the step they are changing. Telemetry records the tick and the `MissionClock`
seconds derived from it, so collection does not use a render or wall-clock
accumulator.

Native contact impulses describe the last solved master interval. The physics
owner normalizes that graph through `contact_of`, using the native Duration
representation of the solved interval's step from `SimulationTimeline`. Port and telemetry readers share this path.
The live `Time<Physics>` delta is admission state: it becomes zero during holds
and cannot reinterpret a retained physical sample. Pause, worker latency and
presentation cadence therefore preserve the reported contact load.

Scene time selection is one application policy: `scene.time.select`, installed
by `assets/scripting/policy/startup.rhai` from `policy/index.toml`. Startup
installs the policy; it does not choose an epoch before a scene exists. The USD
scene lifecycle invokes it once at `SceneTransitionCompleted`, after the
composed stage dependencies and queued structural projection have settled.
CPU-generated render meshes may continue streaming because they do not affect
the selected epoch. A completion notification that did not enter the loading phase is
ignored, so an idempotent load of the active scene does not select or apply time
again. Its typed facts include the selected root path, composed epoch API and
value status, celestial-source presence, and a fresh computer UTC→TDB candidate
or its conversion error (`computer_time_tdb_jd` and `computer_time_error`, with
the unavailable member represented as unit).
Rhai selects a valid non-zero root `lunco:time:epochJd` when present; otherwise
it selects current computer time. Rust verifies that the returned epoch matches
one of those candidates and passes the result to the time owner. The hook call
uses `Twin/Lifecycle/Preparation`, keyed by that exact `SceneTransitionId`, with
no elapsed clock. The deferred `SceneTimeSelection` carries the same id; the
time owner ignores an apply, failure, or clear edge when it belongs to an older
transition. One-shot policy inspection uses its separate
`Application/Repl/Evaluation` context.

`lunco-time` uses native Celestial UTC parsing, leap-second validation,
UTC→TAI→TT→TDB conversion and ISO 8601 formatting. Enter a complete UTC date
and time such as `2026-10-24T12:30:00.000Z`. Conversion errors stay errors:
a valid authored epoch is independent of computer-clock availability; choosing
computer time requires its successful checked conversion. A required policy
failure faults scene-time admission and holds the coupled simulation. The sky
clock displays unavailable UTC explicitly, and rejected seeks/Now actions emit
a warning instead of committing a value from another time scale.

While a scene is loading and until its selection is installed, `SceneTimeState`
holds the physical fixed loop; USD time-sample animation, celestial
placement/presentation, and USD DEM terrain construction run only once the
selection is ready. With no scene mounted, the fixed loop is not held by scene
time, so an Application participant such as a workbench Modelica model advances
whenever the transport runs. Applying the selection reanchors the mission
calendar at the current global `SimTick` and installs the selected scene epoch;
it does not reset `SimTick` or `Time<Fixed>`. A replacement scene therefore
starts its local mission time at zero while every fixed-cycle consumer retains
the same monotonic tick history. The clock-domain sample history is cleared at
this boundary. In the following `PreUpdate`, the terrain bridge resolves
authored DEM prims and the simulation assembly records their exact progress
holds before `SimulationAdmissionSet`. This includes Twin manifest
scans and downloads that have not produced a terrain request yet. Pending DEM
data, collider construction, and the browser worker's full result keep `SimTick`,
Rhai simulation hooks, Modelica, and Avian held while render and UI schedules
continue. Physics readiness then covers fixed-step body and joint admission.

The retained scene-time selection is applied directly at the typed
`ApplySceneTimeSelection` boundary and never invokes the policy again. This
keeps a replacement scene from consuming the outgoing scene's epoch while its
assets and projections are still arriving. A missing epoch warns when celestial
sources are present; an invalid `LunCoEpochAPI` value always warns. Both select
current computer time, and the `epoch-api-missing-time` lint reports the issue
before runtime. A valid root epoch makes celestial scenes repeatable across
launches.

An authored epoch together with a root site anchor also aims the Sun of a scene
that has no celestial bodies: its direction follows `CelestialTime`, so
`SetCelestialClock` moves it as it moves a celestial sky. Such a scene without
an authored epoch keeps its authored light direction. See
[the Sun of a dated site](23-domain-environment.md#the-sun-of-a-dated-site).

The hook owner is `lunco-time`; its typed input is the settled scene event, root
path, authored epoch status/value, celestial-source presence, and sampled
computer time or conversion error. Its output is a source, the selected candidate, and an optional
warning. A missing or invalid policy result faults the application and leaves
time-dependent consumers held. The production Rhai hook test checks both
selections, authored time with an unavailable computer clock, and rejection of
unavailable computer time; `artemis_motion` and `lint_selftest` cover authored and
computer-time scene behavior through the production scene-test runner.

The rate ceiling and fixed-step catch-up budget live in `lunco-time`; consumers
must not add another rate path or silently drain an unbounded fixed-step burst.
The canonical labels are supplied by `lunco-time` so fractional slow-motion
rates are rendered consistently by every UI.

## 2. Physical-time presentation sample

Render-only physical consumers read one `SimulationPresentationTime` snapshot.
`SimulationPresentationTimeSet` publishes it in `RunFixedMainLoop` after fixed
execution, before physical transform easing. USD animation consumes the same
snapshot in `PostUpdate`; follow cameras consume the eased body transforms.
For the latest completed master tick `n`, the requested running sample is
`n - 1 + clamp(Time<Fixed>.overstep_fraction(), 0, 1)`. The published cursor
cannot move behind its previous sample within the same mission. Its
`interpolation` field identifies that cursor inside the completed interval.

The native host checks the shared clock's fixed demand before presentation.
Queued full cycles can use ready completions during the previous render.
When no cycle is queued, presentation proceeds immediately and receives the
render world at extraction. Only the pre-presentation boundary can admit
further fixed cycles.

Coupling readiness only admits fixed execution: it does not select a render
phase. While a participant is pending, retained pacing demand advances the
sample toward the completed endpoint and then holds there. Explicit transport
or admission pause presents that endpoint immediately. Resuming cannot rewind
it; interpolation continues when a newer completed interval is available.
Mission re-anchoring resets this presentation history at the current completed
tick. No render read consumes or discards queued simulation duration.

The physical easing consumer reads the snapshot's fraction directly. Native
interpolation retains endpoint capture, change invalidation and FixedFirst
restore; its public nonlinear-easing markers select the application consumer.
A body that ends a tick where it started has no endpoints until it moves again.
The sample's simulation seconds, MET, and Julian date use the same
`MissionClock` mapping as `WorldTime`.

This presentation cursor does not change the master timestep, Avian substeps,
Modelica communication periods, or the wall-rooted interaction clock.
`CelestialClock::epoch_at_tick` continues to evaluate physical celestial inputs
at their exact master-tick boundary. Celestial rendering uses `CelestialTime`,
the separately rate-scaled child of `WorldTime`, under its angular-error budget.
A World that only draws the simulation carries `ResolveDrawnTime`: its clock
tree resolves from the `SimulationPresentationTime` sample of the frame before,
so an orbit moves with the bodies eased between two ticks. At 1000x one tick is
a degree of a low orbit, and a spacecraft eased against an orbit that steps
would visibly swing. Explicit `TimeBinding`
playback retains its own seek/rate semantics. The production
`scripts/api/test_physical_presentation_time.py` gate covers fractional samples,
pause/resume, single steps, transport rates, epoch reset and a 100,000x celestial
child through the existing scene-test host and authored Rhai verdict.

Ordinary USD time-sampled transforms, visibility, and material channels use
this physical presentation sample. Avian and other causal simulation state
advance from `WorldTime` at integer fixed ticks; celestial body state reads
`CelestialTime`. Ordinary render-only consumers may interpolate between
completed physical states, but they do not advance on wall time.

Celestial frames, body positions, and body rotation use `CelestialTime`; the
window's sample lies between two ticks. By default it has identity rate and zero offset over `WorldTime`; `SetCelestialClock`
may change its rate or seek its epoch, but it cannot change the parent. At
100,000×, physical ephemerides and irradiance use that mapping at each
communication boundary while rendering retains its geometric error budget.
`lunco-celestial-spatial` samples interval-start inputs after `SimTickSet` and
before environment computation, then refreshes endpoint poses after native
writeback. The sample carries the admitted cycle tick; its epoch is evaluated
at the preceding boundary for inputs and the completed boundary for outputs.
Initialization samples the current boundary. Physics and Modelica keep their
ordinary fixed cadence. Physical directions and solar visibility use the shared
`SimulationPoseQuery`, including seeded native poses for moving mounts.
A prim on an authored Kepler orbit is placed every frame from the current
celestial time, in its body's rotating grid, so a fast orbiter moves smoothly
while the tree solve stays gated: in LEO the 0.01° budget opens about every
0.16 s, during which the orbiter covers more than a kilometre. Typed
`SetCelestialCadence` sets the budget for the session without persisting it;
the scene runner solves every frame unless a test sets the production budget.
The celestial presentation gate applies its certified angular error budget and
stays closed while a mounted scene is waiting for the required
`scene.time.select` policy to commit its epoch. The first celestial solve then
uses that selected sample; an unresolved bootstrap epoch must not turn the
negative-infinity solve sentinel into per-frame celestial work. Hosts without
scene lifecycle state retain standalone solve behavior. The Time menu and
optional sky-clock HUD expose the same rate and seek controls;
`SetTimeTransport` still controls the separate 0.1×–64× physical transport.
Both UI surfaces share one seek draft scoped to the installed
`SceneTimeState.transition_id`. A replacement seeds the draft from its own
celestial epoch; neither surface accepts a seek while scene time is pending.
A presentation World receives the simulation's state ahead of the events of the
same update. A load that settles within one update can therefore be heard to
start after its time was installed; `SceneTimeState` ignores a start for the
transition it already holds, so the clock stays ready instead of closing again.

Every direction input selects a source by wiring a target id to an
EnvironmentProbe output triplet. Finite targets use their simulation pose;
static directional lights supply a framed ray through the same resolver. An
authored light is a static `sun` source only when no celestial source owns the
scene, and only after the active composed root has completed celestial-source
classification. The USD celestial projector publishes that result as
`CelestialSourceClassification` on the scene root. The static source and
`SetEnvironmentLight` direction and illuminance controls wait for this
classification. A celestial scene obtains both channels from its provider.
The celestial USD projector marks each scene prim after its one-time admission,
but only decodes authored celestial/connectivity fields for the root, prims
with a `lunco:` property, `DistantLight` prims whose parent may be a body, and
non-root prims carrying `LunCoEpochAPI` so their misplaced-epoch diagnostic is
preserved. Ordinary prims keep the completion marker without repeated field
probes.
Do not seed a static ray that could coexist with a subsequently projected
finite Sun target. When a celestial source owns the root, withdraw any static
ray left by an earlier classification pass. Missing or invalid targets clear
their probe samples, publish a RuntimeDiagnostic, and fault an already-running
consumer rather than feeding it a zero vector. `RunLint` checks target identity,
cardinality, complete double-precision triplets, and provider consistency. At
every celestial rate—
including the default 1× and maximum 100,000×—Modelica reads the latest sample
at its ordinary fixed-step communication point; no physical microsteps are
added.

Celestial source hierarchy creation is independent of the optional observer
camera's input bindings. Invalid bindings withhold that interactive camera and
report the settings error; they must not suppress finite Sun/Earth/Moon targets
or environment inputs used by physics and Modelica.

Probes publish the scene Sun as fixed outputs; any other target is named by a
`LunCoSightLine` relationship, with celestial declarations resolving to their
ephemeris body through `PhysicalPresence`.

## 3. Clock tree

A `TimeDomain` is an affine child:

```text
local_t = offset + scale * parent_t
```

The only raw roots are:

- `Tick`: deterministic simulation time, frozen by the physical transport;
- `Wall`: `Time<Real>`, non-deterministic and never paused.

`Clocks` publishes the `real`, `sim`, wall-rooted `interaction`, and
`WorldTime`-child `celestial` handles. The interaction domain drives camera,
avatar, and UI easing that must remain responsive while the simulation is
paused. `CelestialTime` is the resolved calendar view of the celestial child;
it is never re-parented to `Wall`.

A derived domain follows its parent. A driven domain adds `Playback` with its
own seekable head, range, rate, loop, and pause state. `TimeBinding` attaches an
entity to a domain. `ResolvedDomains` resolves these explicit bindings once per
frame. An unbound entity uses its documented owner clock; an explicit binding
that is absent from `ResolvedDomains` is unavailable. Its owner reports the
missing domain and holds that operation instead of silently switching clocks.

## 4. Animation funnel

Authored animation has one projection path:

```text
physical presentation time or an explicit TimeBinding
        -> USD timeSamples
        -> visual projection
```

Unbound USD animation follows the interpolated physical timeline. A deliberate
editor or cinematic preview can bind its entities to `AnimationPreview` or a
camera-track domain and use `ControlAnimation`; this binding is explicit and
does not replace the scene's physical-time default.

The USD animation adapter samples authored xform, visibility, and supported
material channels in `PostUpdate`, after the physical presentation sample is
published and before transform propagation. Camera paths remain an explicit
driven-domain feature; see [`51-cinematic-camera.md`](51-cinematic-camera.md).

Pure tweens and state machines may use a domain, but must not add another
independent clock resource. Authored time samples remain USD data and are
evaluated by the shared adapter.

## 5. Coupling and rates

`DomainRegime` distinguishes the reason a domain exists:

| Regime | Meaning |
|---|---|
| `Kinematic` | Pure function of time; may seek and rate-scale when explicitly bound. |
| `Causal` | Integrates state; rate is bounded by solver stability and communication points. |

A causal participant advances on its declared communication point. It must not
be turned into a kinematic playback shortcut to simplify UI controls.

## 6. Pause and cadence

Pausing the physical transport freezes `SimTick`, physics, and render samples
derived from that tick. The interaction schedule remains available for camera
and UI response. The celestial child follows `WorldTime`, so it freezes with
the simulation even when its rate is scaled. A terminal runtime fault holds the
shared fixed clock, so Rhai and co-simulation cannot advance from invalid
causal state.

A coupling hold gates complete fixed ticks while the pacing clock retains
running demand in `Time<Fixed>::overstep`. User pause and scene preparation
freeze pacing. Native headless waiting ends on solver response readiness or
the next fixed deadline; only the shared completion-admission system consumes
and validates receipts. Mission timeline waits and telemetry deadlines remain
on their declared simulation clocks, independent of that host wait. They do
not acquire a wall-clock timer to compensate for slow simulation.

UI exposure refresh uses `Time<Real>` at its bounded presentation cadence.
Its dirty-state gate coalesces unchanged facts; simulation pause and transport
rate do not change that timer. Physics service time, coupled response latency,
and rendered frame time are separate observations.

The fixed-step catch-up budget lives in `lunco-time`; consumers must not add a
second rate path or drain an unbounded burst. Celestial recomputation may use
its shared geometric error budget, but that cadence selects when derived
presentation is refreshed, not a new time source.

Per-body physics suspension uses the body mechanism such as
`RigidBodyDisabled` and `ColliderDisabled`. It does not create a clock per body:
contact islands and one solver step require a coherent physics cadence.

## 7. Networking and determinism

Only deterministic simulation state and authoritative transport decisions are
network state. Local animation-preview seeks are presentation decisions, not
physics ticks. A camera path's playback is local unless its authored shot is
part of the shared scene contract.

The production composition publishes `PhysicsComputeProfile`, which records
the observed Bevy Compute pool width. `clock_snapshot()` exposes
`physics_profile_known` and the optional `physics_compute_threads` value; an
absent profile or unavailable pool raises a runtime fault. A one-thread Compute
profile controls one source of scheduling variation. It is not a verdict that
physics or the whole simulation is deterministic, and it does not constrain IO
or AsyncCompute. The snapshot also reports fixed and physics clock deltas, the native
`physics_substep_dt_s` (unit when unavailable), and elapsed time, pause state, and the active `PhysicsHolds` reasons so an authored
test can check whether physics advanced at the expected fixed boundary. A
scenario's `FixedUpdate` callback runs before that tick's Avian
`FixedPostUpdate` step, so at a constant rate `physics_elapsed_s` must equal
`(sim_tick - 1) * fixed_dt_s` there: the physics state a scenario reads on
tick k is from (k−1)·dt, one step behind its clock. A port write on tick k is
admitted at the next fixed tick and acts over step k+1. This read-then-command
ordering is intended. Label physics samples with `physics_elapsed_s`, and count
the one-step command delay when comparing a controller with another simulator.
`physics_clock_alignment.usda` checks both. A hold or coupling barrier can clear
`physics_dt_s` when it pauses the clock; that sampled delta is not a
physics-cycle counter. Use elapsed-time conservation to validate completed
physics cycles. The native physics owner records completion at the end of
Avian's solver and validates exact `Duration` agreement in `FixedLast`. A
completed solver with a mismatched clock raises
`simulation-physics-clock-diverged`. The
snapshot delegates to that same validator; an active cycle permits the native
clock to expose the preceding completed interval before integration. It also
reports `manual_simulation_hold`, `queued_simulation_steps` and
`simulation_cycle_active`. During `FixedMain`, controllers and exchange use the
prospective tick and fixed endpoint. Avian opens its physics and substep clocks
before the solver. If admission stops the solve, the physics owner restores
both clocks and rejects the interval in `FixedLast`. The shared runner restores
the completed tick, fixed clock and any manual pacing advance before publishing
world and mission time. Automatic fixed debt remains queued. Modelica and FMI
dispatch and both numerical recorders require an accepted interval. A fault
after native integration retains the integrated tick. A faulted scene stays
terminal because controls and scripts may already have acted during the
attempt. Scene replacement initializes the new native clock at the committed
fixed epoch with zero delta.
Discrete fault events retain the time of the attempted operation. The playable
Crater Cup gate `scenarios/tests/crater_cup_clocks.rhai` checks all eight local
Modelica communication endpoints through a manual hold and further steps. The production
replay gate accepts clock arithmetic within
`1e-9` seconds and requires exact equality (`numeric_tolerance=0`) for serialized
state traces across runs.

`RuntimeCycleSet` supplies ordering vocabulary, not an active clock sample or
an independent cadence driver. Every system and callback must use the clock
owned by its cycle. Nested functions and hooks inherit that execution context;
events preserve their producer clock stamp and are consumed at the subscriber's
declared cycle boundary. See
[`62-deterministic-runtime-and-async-boundaries.md`](62-deterministic-runtime-and-async-boundaries.md)
for the cross-domain invocation and async-commit contract.

Telemetry samples are read on their simulation-domain clock, then delivered
through the plugin-owned bounded `Telemetry` cycle after the fixed schedule.
The delivery cycle preserves each sample's source tick and never acquires a
simulation progress hold.

Rhai scenario preparation and hooks receive the scenario owner's typed cycle,
phase, clock sample, sequence, and event producer stamp. Paused lifecycle/event
callbacks receive no elapsed-time clock. One-shot REPL and tool calls use the
application cadence. `sim_tick()`, `dt()`, and `elapsed_seconds()` reject calls
outside the simulation cycle as a Rhai invocation error; missing mandatory
simulation clock resources remain a runtime fault.

Never replicate a private floating-origin cell/local split as the time
contract. Coordinate projection and time authority are separate boundaries.

## 8. Invariants and owners

1. Store one causal master (`SimTick`); derive calendar and consumer views.
2. Presentation samples completed physical ticks and never advances beyond the
   latest one.
3. Ordinary scene animation uses the physical-time sample. Celestial state and
   its model inputs evaluate the one celestial child of the tick root at their
   declared boundary; presentation uses its `CelestialTime` snapshot.
4. Causal state advances only on the fixed simulation cadence.
5. The USD sampler is the shared authored-animation funnel.
6. Interaction cadence serves camera/avatar/UI response and remains separate
   from the physical simulation cadence.

| Layer | Owner |
|---|---|
| master tick and transport | `lunco-core` / `lunco-time` |
| mission/calendar anchor and `WorldTime` | `lunco-time` |
| physical presentation sample | `lunco-time` |
| `CelestialTime` child and resolved sample | `lunco-time` |
| explicit domains, playheads, and bindings | `lunco-time` |
| USD value evaluation and visual projection | `lunco-usd-bevy-animation` |
| celestial render projection | `lunco-celestial-spatial` |
| Modelica stepping and communication points | Modelica/cosim owners |
| physics stepping | Avian and the fixed simulation schedule |
| avatar/camera/UI presentation cadence | `InteractionSchedule` |

`SetTimeTransport` controls the physical simulation. `SetSimulationRate` changes
the tick step at the current boundary. `SetMissionEpoch` changes
the calendar anchor at the current tick. `SetCelestialClock` rate-scales or
seeks the `WorldTime` child without changing its parent or the physical cadence.
A new rate starts from the celestial time of the current tick, not from the
per-frame `ResolvedDomains` sample, which can be several ticks old. Times before
that tick keep the earlier rate (`TimeDomain::earlier`): a window draws between
the last two ticks, and would otherwise move the sky for one frame.
`ControlAnimation` controls explicitly bound preview or driven domains.
An unavailable target, non-finite seek/rate, or invalid mission epoch returns a
terminal command rejection with a concise owner warning before changing state.
Mission-epoch and animation-owner rejections publish named runtime errors
through the shared event/status bridge for Recent Events.
Default animation requests resolve the installed preview owner explicitly.
`SetSimulationExecutionMode` controls host pacing only; it does not change
`TimeTransport.rate`.
