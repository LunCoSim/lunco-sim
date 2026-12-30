---
name: author-rhai-tests
description: >
  Author and review LunCoSim behavioral, asset-backed, component, mission,
  visual, and requirements-verification tests. Use when a test observes a
  Twin, USD stage, Modelica participant, runtime asset, or authored policy;
  keep the test in the Twin's Rhai scenario and run it through production.
  Use Rust tests only for generic engine mechanisms that Rhai cannot observe.
---

# Author tests in the right layer

Use this skill whenever a test is intended to prove what a mission Twin does,
what an authored component looks like, whether a USD relationship is wired,
whether a Modelica participant responds, or whether a public runtime command
or query produces the required result.

## Ownership rule

The default decision is simple: if the test includes an authored asset or
runtime behavior, author it in Rhai beside the Twin asset and execute it with
the production `luncosim` scene-test/runtime surface. This includes USD,
SysML/KerML, Modelica, terrain, materials, component files, scene paths, and
visual evidence. A Rust implementation does not make an observable behavior a
Rust-owned test.

Rust tests are reserved for generic mechanisms that Rhai cannot observe
without already depending on the mechanism under test: pure math/lowering,
parser and schema contracts, serialization, generic path/identity resolution,
and lifecycle/resource seams. Keep those fixtures inline or temporary and
generic; do not embed a repository or Twin asset path in a Rust test. A Rust
resolver test may prove the generic TwinRoots contract, but it must not become
a second asset acceptance runner.

Use `scripts/api/test_simulation_core_fourth_pass.py` with `LUNCOSIM_BIN` set to
the built production binary for initialization, run-control, input priority,
live-frame, low-load and canonical-precision regressions. It runs authored Rhai
verdicts, creates geometry through typed document operations, and checks that
the fixture source files remain unchanged. Negative wheel and joint cases must
observe the structured owner fault and detailed Error event while the process
remains available.

`scripts/api/test_simulation_core_fifth_pass.py` covers independent actuator
quantities, sleeping mass changes, native arithmetic rejection, joint seating,
live COM allocation, moving-support contacts, and ordered Modelica lifecycle
commands. Its Python adapter supplies typed unsaved fixtures and process
lifecycle; every behavioral verdict belongs to the authored Rhai scenario.
The `--case tires-subnormal` gate applies signed subnormal drive torques to
unloaded raycast wheels and checks continued native ticks. It releases the
rear axles and the front-right axle. Under bearing drag, the rear pair settles
at one signed speed unit and the front-right axle reaches zero. Braking then
stops all four wheels.

`scripts/api/test_simulation_core_sixth_pass.py` covers native accumulated
increment rejection, finite combined force/gravity, bound static/terrain material
failure, revolute swing/twist, scoped raycast pause, prescribed force receivers,
and qualified Modelica source/compile receipt lifecycle. Tiny anisotropic and
isotropic rotor controls exercise native gyroscopic support at `1e-17` and
`1e-30` inertia scales. Delayed-worker receipt and in-place native body-mode
transitions are generic Rust lifecycle seams; authored USD mode edits reproject
and retire the old input leases, so their production gate admits fresh intent
against the new dynamic endpoint.

The source-of-truth split is:

| Fact or behavior | Authoritative source | Test owner |
| --- | --- | --- |
| Prim identity, topology, transforms, dimensions, materials, physics schemas | USD | Rhai scene gate |
| Requirement intent, traceability, scalar limits, verification names | SysML/KerML | Rhai verifier reading the mounted SysML report |
| Continuous equations and participant state | Modelica | Rhai observer through the public runtime surface |
| Sequence, stimulus, policy, verdict, visual inspection rubric | Rhai | Rhai |
| Generic parser, resolver, serializer, or engine invariant | Rust owner crate | Rust unit/integration test |

Do not copy a threshold, prim path, clock value, or component parameter into a
test when it is already authored in SysML or USD. Load the authoritative
source, then use the generic helpers in
`assets/scripting/tools/sysml_requirements.rhai` and the public query/command
surface to evaluate it.

For Modelica observable publication, use the required `ModelicaVariables.values`
reflection surface and public output ports. Owner-controlled snapshots carry `ReflectReadOnly`:
negative cases reject whole-component and nested map mutation, including generic
`add` insertion/replacement, while retaining
named reads and typed control commands. `modelica_variable_projection`
checks snapshot retention while paused, then resumes the solver after a public
input command to compare the native snapshot, output port and accepted result.
`modelica_variables_missing` removes
required state and uses the runner's expected-runtime-fault verdict for
`modelica-variables-missing`; a stopped clock must not leave the test waiting
for another tick. Buffered-result rejection remains a low-level lifecycle seam.

When a gate must inspect state after a fault or a scene projection, run a
retained presentation observer through `scripts/api/runtime.py`'s
`run_authored_scenario`, or `wait_for_authored_verdict` when the fixture
already admits its observer. Require its named verdict and exact assertion count;
fault arrival alone does not prove the remaining assertions. The
`connection_units` gate uses this path to verify the rejected connection and
preserved native mass in both headless and windowed hosts.
`connection_transaction` also verifies that a rejected live Modelica sample
leaves its companion target unchanged and prevents native integration.

## Twin verification suites

A Twin author runs every registered case with one command,
`"$LUNCOSIM_BIN" test-twin --twin <folder>`. It runs the preflight plus each
`[verification]` case, prints a per-case verdict with the engine build, and
exits non-zero if anything fails; see
[sysml-requirements](../sysml-requirements/SKILL.md#run-every-verification-case-of-a-twin).
`--jobs N` runs N cases side by side, `--case TEXT` (repeatable) runs only the
cases whose name contains TEXT, `--case-timeout SECS` counts a case still
running after that wall time as `TIMEOUT`, and `--logs DIR` chooses the folder
of the per-case log files.
Register each case in `twin.toml` so the suite runs it. Do not gate a case
behind an environment variable or a manual step.

## Authoring workflow

1. Split the behavior into the smallest independently verifiable component
   (bus, leg, wheel, ramp, panel, tank, joint, controller, or mission phase).
   Give the component its own authored requirement/verification mapping and
   Rhai observer when the contract is independently useful.
2. Inspect the owning USD/SysML/Modelica source and existing tool libraries
   before adding helpers. Put reusable mechanics in a namespaced Rhai library;
   keep the observer short and declarative. If a helper needs engine state that
   the public API cannot expose, add one generic Rust capability at its owner,
   then consume it from Rhai.
   Preserve unsigned document, generation and admission identities. Use `()`
   for a missing document rather than comparing its `u64` id with a negative
   sentinel. Compare identity strings exactly; use checked `parse_int` only
   when a bounded unsigned tick must be compared with signed `sim_tick()`.
   A helper that changes a state map must return it and the caller must assign
   it back to `this`; a terminal verdict must stop the observer's later work.
3. Make positive conformance evidence the default: prove that the required
   component, topology, relationship, datum, or runtime outcome is present and
   correct. Do not write a negative test merely to assert that an obsolete
   implementation name, old shape, or superseded path is absent; update the
   positive requirement and observe the required result instead.

   Add a negative case only when rejection or safe failure is itself a real
   contract, for example malformed source, non-finite values, missing
   safety-critical relationships, invalid units or clocks, stale-generation
   mutation, unsupported commands, or a required fail-safe response. Such a
   case must be bounded, non-destructive, and reach the public
   diagnostic/verdict boundary without crashing or silently substituting a
   default. A historical regression example alone is not sufficient reason
   to add a negative test.
   Script helpers that receive a state map return the updated map, and callers
   assign it back to `this`; argument mutation does not update the caller's
   bound state. Keep the terminal verdict latched in that state so stop hooks
   cannot emit a contradictory second result. Timeout diagnostics preserve an
   earlier failure and identify the current awaited operation.
4. For requirements, read the mounted SysML snapshot and evaluate composed USD
   evidence. Keep the requirement ID/limit in SysML and emit structured check
   evidence (name, measured value, units, criterion, source revision, and
   pass/fail) from Rhai.

   For support-gated motion, distinguish authored geometry from runtime state:
   `QueryPhysicsState.support_footprint_count` is only the number of declared
   probes, while `support_contact_count` is the latest evaluated contact count
   and `support_sample_tick` proves freshness. Treat a missing (`null`) contact
   count as unavailable evidence and fail the check; never infer contact from a
   non-empty footprint.

   For collider acceptance, read `QueryPhysicsState.collider_present` and
   `collider_source_paths` after admission. Authored `PhysicsCollisionAPI` and
   geometry queries alone do not prove that the intended live body contains a
   shape. Declare each queried body in `entity_reads`. Use
   `contact_debug(body, other)` for exact narrow-phase pair evidence, including
   the other body's wheel hierarchy; terrain contacts cannot establish rover-leg
   contact. For compound hardware, read `contact_debug(...).parts` and require
   `source1` or `source2` to name an admitted source, with a real applied
   `normal_impulse`. The enclosing body's response alone cannot identify its
   contacting member. Observe impact ticks without gaps, assert native penetration and
   geometric clearance, and verify final support on every required pad.
5. For visual requirements, define the camera, lighting/time contract,
   reference artifact, measurable geometry/placement rubric, and capture
   window. A screenshot is evidence only when the observer records the exact
   camera/source revision and verdict; visual inspection must not be reduced to
   an unbounded “looks good” assertion.
6. Run the narrowest production gate. Use `--validate` only as parse/preflight
   evidence; it is not a behavior or visual verdict. For a live Editor session,
   use `RunRhai`/`run_rhai_test.sh` or an attached `RunScenario` and preserve
   the current process and camera. Do not rebuild Rust for a Rhai-only change.
   A terminal runtime fault ends stepping immediately. Declare
   `expect_runtime_fault(kind)` before triggering an intended negative case;
   unexpected kinds fail with the owner's diagnostic.
   Scene discovery is recursive and uses the owning Twin's prepared asset-path
   context, including USD search paths. Require `luncosim test --list` to resolve
   the complete catalog before a suite pass. Give independent Editor fixtures nested
   one-scene directories so each windowed run mounts its own Twin and preview
   state. The production test wrappers give each process a run-scoped
   `LUNCOSIM_CONFIG`, isolating saved workspace/session state as well as
   ephemeral settings and runtime overlays.
   `luncosim test --list` uses the owning Twin's admitted asset context and
   prepared composed USD reads. A bare `scripts/probe.rhai` searches beside
   the contributing layer before the Twin root; `./scripts/probe.rhai` is
   strictly layer-relative. Preserve that spelling in resolution fixtures and
   verify catalogue discovery as well as the authored runtime verdict. Do not
   copy a missing layer-local script or add a separate runner search path.
7. Repeat with deterministic clocks and explicit seeds. Record the clock
   contract, timestep/substeps, source revision, and finite-state result. A
   repeatability check compares the same sampled evidence, not merely a zero
   exit code. For an owner-only hook, exercise valid context through its real
   production owner and rejection from an authored off-cycle invocation. Use
   `RunRhai`'s `Application/Repl/Evaluation` route for deliberate policy
   inspection; it does not stand in for the live owner context.
   World-bound `RunRhai` requests drain one per application update in FIFO
   order, and excess queue submissions or over-budget invocations return
   terminal errors. Keep public command behavior assertions in authored Rhai;
   test only the generic batch and FIFO seam in Rust.

For cross-run determinism, keep profile selection and state comparison in the
authored Rhai test. It reads the runner's typed parameters, selects a matching
profile from
`scripts/tests/fixtures/deterministic-physics-reference.json`, and
requests only the expected row for each selected state. Rust decodes that JSON
at the `luncosim test --determinism-reference PATH` process boundary and serves
typed rows through the existing `query(...)` bridge. Rhai compares the six
selected physics checkpoints, the sparse Modelica checkpoints, articulated
checkpoints, and the explicit final stage with exact equality
(`numeric_tolerance=0`). It also deliberately alters one selected physics row
and verifies the comparison rejects it. It retains only the selected tick
numbers and the first mismatch message; it does not accumulate a state trace or
emit a result bundle.
`report_verdict` and the scene-test process exit code are the completion
contract. The Bash and PowerShell matrices in
`scripts/test-deterministic-physics-profiles.sh` and
`scripts/test-deterministic-physics-profiles.ps1` invoke the production test
for each profile and stop on a nonzero exit; they do not parse logs or compare
JSON. The Windows matrix waits for the GUI-subsystem executable and reads its
exit code from the process, because the PowerShell call operator does neither.
Rhai print/log lines remain diagnostics.

To see what happens within a run, let the runner write ports to a file instead
of printing them from the scenario:

```sh
luncosim test --scene S --record-signals /World/Rover.position_y,/World/Hoist.force \
  --signals-out run.csv --signals-window 48.5,51
```

The file has one row per fixed step, with the tick, the simulated seconds and
each value, and is written also when the test fails. A port that the ready scene
does not have ends the run before the scenario starts. Recording reads state
only, so the verdict is the same with and without it.

To find drawn parts that pass through each other, let the same run look for them:

```sh
luncosim test --scene S --check-overlaps --overlap-allow allowed.txt --overlap-out overlaps.json
```

It compares the drawn meshes, not the colliders, of parts that move against each
other, at rest and every 0.1 s (`--overlap-every S`), and ends the run as failed
when two of them overlap by more than 5 mm (`--overlap-depth M`). The report names
both prims, the greatest depth, the place and the first and last time. The allow
file has one entry per line: `/A` leaves a prim and its subtree out, `/A /B` lets
that pair overlap; write the reason behind a `#`. Allow what is built that way, a
rope that runs into its drum, and never a part that only happens to be hidden. A
part wholly inside another crosses no face and is not found.

To assert on what the process logged, name `LoggedWarnings` in `query_reads` and
call `query("LoggedWarnings", #{ after: cursor })`. It covers both Worlds,
headless or windowed; the fields and the `dropped == 0` rule are in
[`test-via-api`](../test-via-api/SKILL.md#read-the-logged-warnings-and-errors).
`clean_start_warnings.rhai` is the example.

One reference holds for every computer. A last-bit difference on another system
is a fault: look for a standard-library `sin`, `powf` or `exp` in simulation code
(`scripts/check_portable_math.sh`), a script that uses `**` instead of
`pow(x, y)`, or a kernel chosen by processor type.
`scripts/check_same_bits.sh` imitates another computer on this one.

When refreshing that reference, capture an identified pre-change production
artifact, then require its uninstrumented authored gate to replay every profile
before testing the candidate against those same rows. Preserve profile inputs,
checkpoint ticks, identities, zero tolerance and the deliberate mismatch check.
Review drift from an older fixture against the current physics/Modelica owners;
a fresh capture alone is not proof that the candidate preserves behavior.
Record pool width from `clock_snapshot().physics_compute_threads` with
`physics_profile_known=true`; CLI `threads=0` alone does not observe the width.
For update-cadence sensitivity, vary `--tick-hz` or jitter while retaining the
production physics clock. `clock_snapshot().fixed_dt_s` observes its quantum;
the runner's `sim` duration measures completed physics time. Cover default
Modelica exchange, explicit subrates, pause/rate changes and telemetry with the
`modelica_initialization_network` gate at a different manual update cadence.

For manual admission, run `shared_simulation_step` through the production
scene-test host. Its presentation task observes exact shared physics/Modelica
cycles, frozen clocks, preserved user pause/rate, and atomic rejection of zero
or ambiguously running step requests. Presentation waits use their typed owner
clock; simulation-only time helpers must remain rejected outside that cycle.

The scene-test host also runs a presentation World on its own thread at the
manual update cadence in wall-clock time. Observe it with
`query("PresentationWorldStatus")` (declare it in `query_reads`): updates,
offered and followed generation, projected prims, bound and pending
identities, mirrored versus unmatched snapshot bodies, and `stalled` /
`stalls_completed`, and `posed_bodies`, `pose_error_m` (largest composed-grid
versus mirrored distance), `pose_failure`, `ease_alpha` (fixed-step overstep
fraction in [0, 1]), `eased_bodies` (moving) and `resting_bodies`, plus `stage_ops_applied`,
`stage_replacements` and `stage_error` for mirrored USD edits, and
`signals_demanded`, the simulation signals whose samples the window plots
read (see `signal_demand_mirroring.rhai`), and `transport_rate`,
`transport_paused` and `presented_rate`, the transport the window presents
and the simulated seconds it presents per wall second (see
`fast_physics_sync.rhai`).
`cmd("StallPresentationWorld", #{ seconds })` holds it (0 < seconds <= 10);
the window World owns it, so `cmd()` returns `pending`. The outcome of every
such command arrives as the `command_settled` event, whose value is
`#{ id, command, ok, status, error }`; a test that steps on every tick may
poll `command_result(id)` or the prelude `window_command(key, name, params)`
instead. A refusal is also logged and shown in Recent Events, and it does not
fail the test: assert on the outcome. `engine_panels.rhai` waits for the event
of an applied command, a refused one and a refused screenshot path. The
window-owned query `ReadPresentationAttribute` answers with the composed real value on the
presentation stage (`data`) and rejects an attribute without one. A query the
other World serves cannot be read with the blocking `query()`, which rejects
it: `let id = request_query(name, #{ ... })`, then poll `query_answer(id)`
until `status` is no longer `pending` (`ok`/`data` on success, the `query()`
failure value otherwise). `request_query` also answers a query this World
serves, at once. Production scenarios do not poll: they subscribe to
`query_answered`, whose value is the request id, and read the answer there, and
to `command_settled` for the commands they send to the window.
The simulation outruns it, so bound presentation waits
in real time with `timestamp()`, not ticks. The `presentation_world`
gate covers follow, stall, recovery, mirrored runtime edits (replayed op and
stage replacement), restart and retirement.

For an intentional owner-contract repair that changes initialized state, first
demonstrate the fault and trace state differences to the authored inputs and
equations. Compare complete selected rows across Compute widths and jitter
before replacing the reference, then replay every profile with diagnostic
instrumentation removed. Keep zero tolerance and the negative control, identify
the artifact and inputs, and report the behavior change explicitly; paired
determinism does not imply preservation of the previous trajectory.

A finish helper must update the actor's actual state before reporting. For a
script-defined receiver method, use `this` in its body and call
`this.finish(...)`; passing the state map as an ordinary function argument
copies it. Verify a runtime gate emits one terminal verdict and stops querying
or mutating its completed scenario during subsequent ticks and scene replacement.

A fresh-scene startup test asserts that `on_start` observes tick 0 and the first
`on_tick` observes tick 1; startup readiness must hold the shared clock until
those callbacks can begin in order.

A fixed tick runs the scenario before it steps physics. On tick k the scenario
clock (`sim_tick()`, `clock_snapshot().fixed_elapsed_s`) already reads k·dt,
while the physics state it reads is from (k−1)·dt, which is
`clock_snapshot().physics_elapsed_s`. A port write (`write_ports()` or
`SetPorts`) on tick k is admitted at the next fixed tick, acts over step k+1,
and is first visible on tick k+2; `SetPorts` values stay latched until written
again. Label physics samples with `physics_elapsed_s`, and allow the one-step
command delay when a controller is compared with another simulator.
`physics_clock_alignment.usda` is the gate for this contract.
For USD Modelica networks, the startup gate also covers member-source resolution,
network synthesis, and generated port-surface publication; the binding epoch
must not classify authored connections while that interface is pending. Solver
compilation publishes the initialized time-zero state; do not advance Modelica
or physics clocks to prime a first exchange before opening the scenario gate.
The first live exchange uses the shared fixed tick and its normal causal barrier.
Keep the production scene-test's connection diagnostics in the pass condition.
Do not normalize startup ticks or reset elapsed time to make a trace begin at
zero. The production fixed runner completes a started causal cycle and retains
its remaining fixed time while an owner hold is active; verify startup stays at
tick 0 with no fixed elapsed time or overstep before readiness.
Never subtract a scenario start tick or translate traces to a relative tick
sequence. Match equivalent authored subjects by their USD-owned stable facts,
and omit ECS allocation and wall-clock timing from the comparison.

For observable multi-actor ordering, attach scenarios to distinct authored
hosts and assert the same-pass handoff in Rhai. Keep Rust coverage for the
generic identity key and reverse-completion commit mechanism; a Rust assertion
alone does not prove the production script path.

When a public query reports asynchronous analysis, a test may sample that
query from its test-only `on_tick` until the exact requested generation reaches
a terminal state. Assert `pending` as retryable and inspect diagnostics only
after `ready`; do not use elapsed wall time to decide which result is current.
If a running scenario needs those facts before it can initialize, declare the
owner and identity in `simulation_dependencies(...).required_inputs` and assert
from `on_start` that the committed source revision is available. The generic
scenario lifecycle test may verify Pending-to-Ready hold/release mechanics;
the authored scene gate must verify the domain key and source revision.

For runtime route curves, obtain the presentation identity using
`waypoint_editor::ribbon_entity(doc, route)`. Use `InspectUsdCurveView` to
wait for completion, fail on `state == "failed"` and require an applied
revision equal to the requested revision. Check one `result_segment_count`
per leg. Reducing an existing curve below two points hides it and reports
zero segments. Restoring two points publishes a new revision under the same
identity. First activation, drag and cancel preserve document generation.

For ordered asynchronous scene checks, author the sequence with the existing
Rhai task tree (`seq`, `once`, `wait_until`, `check`, and `sel`) rather than a
numeric `phase` switch in `on_tick`. Use named `Fn("callback")` leaves when a
step needs persistent test state; the task driver binds that state's `this` to
the callback. Prefer `wait_for`/`wait_for_from` when the owner publishes the
completion event; use `wait_until` only when no suitable event exists. `wait`
uses deterministic simulation time, not wall time. For an interruptible
sequence, put a cheap state guard in `reactive_seq` and let a failed `check`
cancel its running child; event handlers can update that guard's state, which
the task kernel observes on its next deterministic pass. Keep test-only
`on_tick` for a bounded fixed-step watchdog that reports the exact condition
that timed out. When the wait is for worker threads (terrain, shaders, assets),
a fixed time measures how busy the computer is: use `t_progress` and fail only
after real time without any change. A headless run is not paced to real time, so
simulated seconds can pass before a worker answers. Bound a wait that shows no
progress, such as `ValidateAsset`, in real time: keep `timestamp()` at the start
and compare its `.elapsed`, as `shape_under_shape_lint.rhai` does. The scene
runner sets every clock of `clock_snapshot()`, so in a headless run
`wall_elapsed_s` counts simulated time.

`task(me, ctx)` only builds the tree and has no bound `this`; read and write
`this` in the step closures or in `on_start`. `find_path` returns a negative id
for a missing prim, so wait with `find_path(path) >= 0`; do not compare
with `()`.

Do not add a separate Rust timer callback or phase runner: task
progression already owns deterministic waits and callback cadence. Any future
task deadline must specify its clock and cancellation/failure result as part of
the task contract. The shared `auto_tests.rhai` prelude already owns assertions
and terminal verdicts; do not add a parallel test DSL unless the Rhai task
surface demonstrably cannot express a required contract.

### Tests of what the window draws

A test of an HTML surface or a dock panel is a task tree of the nodes in
`assets/scripting/prelude/ui_test.rhai`. Do not define `ask`, `press`,
`shown` or a numbered step counter in the test:

```rhai
fn task(me, ctx) {
    seq([
        ui_step("the panel opens", [
            ui_do("FocusPanel", #{ id: "field-notes" }),
            ui_see("field-notes", "its headline shows", |view| ui_text(view, "headline") == "Plot 7"),
        ]),
        ui_step("the button reports", [
            ui_press("field-notes", "field-mark"),
            ui_see("field-notes", "the action arrives", |view| this.actions == ["field.mark"]),
        ]),
        ui_finish("FIELD NOTES", "FIELD_NOTES"),
    ])
}
```

| Node | Does |
|---|---|
| `ui_step(name, [nodes])` | Names a part of the test; failures carry the name. Insert a step by adding one. |
| `ui_do(command, params)` | Issues a window command that must be accepted. |
| `ui_refused(command, params, reason)` | Issues one that must be refused with `reason`: the negative case. |
| `ui_see(surface, what, \|view\| …)` | Waits until the closure holds for the surface's `InspectRuntimeUiNodes` answer, then records `what` as passed. |
| `ui_see_docked(surface, what, \|view, bench\| …)` | The same with the `InspectWorkbench` answer; declare that query in `query_reads`. |
| `ui_press(surface, id)`, `ui_press_label(surface, label)` | Waits until the control is on screen and enabled, then presses it with the pointer. |
| `ui_key(name)`, `ui_type(text)`, `ui_input(event)` | Keyboard and raw input where the focus is. |
| `ui_pause(answers)` | Lets the window answer that many times, before a check that something did not happen. |
| `ui_shot(path)` | Saves a screenshot. |
| `ui_finish(title, channel)` | Reports the verdict of every recorded check. |

In a closure use `ui_node(view, id)`, `ui_labelled(view, role, label)`,
`ui_shown(view, id)`, `ui_text(view, id)`, `ui_visible(view)` and
`ui_inside(rect, area)`; the closure runs with the test state as `this`, so it
can read what `on_event` collected. A wait counts the window's answers (900,
or `this.ui_patience`). The first wait that gives up records what the surface
held and skips the rest, so the verdict arrives at once.
`assets/scenarios/tests/workbench_html_panel.rhai` is the worked example.

## Pixel evidence

When a contract is about what a camera shows, measure the rendered window
instead of trusting entity poses. Before the first picture wait until
`this.window_query("loaded", "GetReadiness", #{})` answers `ready == true`: the
view stays covered until its pipelines are compiled, however many frames that
takes. `cmd("MeasureScreenshot", #{ threshold,
region, request })` reads back the next frame and publishes
`viewport.image.measured` (`width`, `height`, `mean_luma`, `mean_rgb`, `max_luma`,
`lit_count`, `lit_fraction`, `lit_bbox`) or `viewport.image.failed` with the
same `request`; handle them in `on_event`. Luma is display-referred Rec. 709
in `0..=1`. Compare two measurements that differ only in the subject, for
example shown and hidden through `SetSceneView`, so window chrome and the
background cancel. One window capture runs at a time and a second request is
refused while one is pending; the offline recorder owns the target during a
`graphics` run, so pixel gates use `TEST_KIND = "editor"`, or
`"render-contract"` when they need no window. The orbit camera gate
`orbit_follow.rhai` is the reference.

To assert that a named control is drawn, and not only laid out, find it by
element id with `InspectRuntimeUiNodes`, measure its own `rect`, close the
surface and measure the same rectangle again: it must be lit first and dark
afterwards. `offscreen_ui_drawn.rhai` is the reference, for a button and for a
billboard label.

## Production commands

Resolve the production binary once:

```bash
export LUNCOSIM_BIN="${LUNCOSIM_BIN:-luncosim}"
./scripts/run_scene_tests.sh --no-build --exact <scene-name> -j 4
```

Use `-j 1` when diagnosing ordering or nondeterminism. Keep the production
binary and API session explicit; never substitute an old sandbox executable,
`cargo run`, or a temporary Rust runner. For same-session iteration, register
or reload the Twin Rhai library, run a minimal namespaced call, then execute
the observer through the API as described by
[`test-via-api`](../test-via-api/SKILL.md).

## Review checklist

- Is this observable behavior or an authored asset? If yes, it is Rhai-owned.
- If a test loads, composes, edits, or inspects a USD/Modelica asset, author it
  as a Twin Rhai scenario. Keep Rust tests for pure, asset-free engine
  primitives and routing predicates; do not embed fixture documents or asset
  identifiers in core tests.
- Does the test load the real Twin/USD/Modelica source rather than recreate it?
- Are requirements and dimensions read from SysML/USD instead of duplicated?
- Is the component independently scoped and its evidence structured?
- If a negative case exists, is rejection or safe failure an explicit contract,
  and does it have a named, non-crashing diagnostic? Do not require a negative
  case for ordinary conformance or obsolete-implementation cleanup.
- Are units, coordinate frame, camera/time contract, and deterministic clocks
  explicit where they affect the result?
- Is canonical numeric state kept as native `f64`/USD `double`, with any
  `f32`/`float` conversion explicit and limited to a renderer/GPU boundary or a
  USD field whose schema requires it?
- Is the test short enough to reuse libraries rather than becoming a batch
  builder or a second runtime in Rhai?
- Did the run use the production binary/API and prove a real verdict?

Defer to [`sysml-requirements`](../sysml-requirements/SKILL.md) for SysML
source-set and traceability rules, [`interactive-component-authoring`](../interactive-component-authoring/SKILL.md)
for the one-component Editor loop, and [`validate-assets`](../validate-assets/SKILL.md)
for parse/lint preflight.
