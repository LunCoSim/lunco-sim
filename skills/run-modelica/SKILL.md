---
name: run-modelica
description: >
  Recipe for running Modelica models and building experiments/graphs in
  lunica (LunCoSim), driven from the HTTP API with curl. Trigger whenever
  you need to: launch the workbench, open/compile a Modelica model, run it
  live (interactive realtime) or as a fast batch, sweep parameters across
  many runs, read simulation results/trajectories, poke runtime inputs, or
  plot and compare runs — without asking the user to click. Covers the
  `--api` launch, the `POST /api/commands` envelope, the command + query
  catalog, run bounds/solver semantics, and reading experiment results.
  Prefer curl for reproducibility and exact wire responses; every MCP tool has
  a curl equivalent shown here.
---

# Run Modelica models & build experiments

lunica exposes a reflect-registered command API and structured query
providers over `POST /api/commands`. **Drive everything with curl.** The
`mcp__lunco__*` tools mirror this API when the MCP bridge is configured; curl
is the primary surface because it is available in every build and exposes the
exact wire response.

To write or restructure a large stepped model (a plant, factory, ISRU line or
logistics loop) before running it, use
[`author-modelica-system`](../author-modelica-system/SKILL.md). It also covers
discrete models that Rumoca rejects and OpenModelica accepts.

## Find Modelica sources in the native browser

In the Twin Browser, select **Modelica** to browse installed package roots,
open standalone documents, and every `.mo` file
indexed by the active Twin. Native builds include the engine's structured
Modelica packages even when no external source library is installed. Expand a
package to browse it; an active filter searches all installed package roots on
background workers and filters Twin files by their indexed relative paths.
Opening a Twin row uses that Twin's indexed relative path. Installed source
files use the shared read-only source loader.

Select **Generated Modelica** in the same dropdown to browse the current
scene’s synthesized networks, separately from authored sources. Search by
network path, human-readable model name, generated `.mo` filename, or member
identity. Models group by their composed owner paths; expand a model’s
disclosure to inspect its exact identity, topology and ports. The **Source**
button opens the exact generated document in the ordinary read-only Modelica
text view; click the network name to navigate to its model diagram. The list
reflects current projection metadata and retires with the scene. Closing a
generated model’s tab only closes the view, never its running network.
A generated document drives a scene participant whose class and clock belong
to the scene. Compile or Run from its view may re-apply the running class;
a different class, such as a nested network class shown by a drilled-in tab,
is rejected with a warning and leaves the running session untouched. Reset and
Restart are not offered there and reject over the API; restart the scene instead.
Use Fast Run or `Duplicate to edit` to simulate another class of that document.

Opening a `.mo` file displays its source and parse diagnostics; it does not
establish that the file is runnable alone. For example, a component such as
`LunCo.Electrical.SolarPanel` may require inputs supplied by its composed USD
network. Keep missing required inputs visible and validate that component in
its owning composed scene rather than assigning fabricated standalone values.

## 0. Launch an app in API mode

For disk-source admission errors, keep native absolute paths unchanged through
discovery, document facts and renames. In particular, `\\?\` Windows paths must
not become `//?/`. The compiler strips the native root before converting the
relative content identity to `/`; resource resolution still needs the native
source address. Verify this seam with the compiler's
`source_root_content_closure_preserves_native_discovery_paths` test.

For loading checks, open a model while its canvas is hidden or in Text mode.
Opening completes when the document is installed; diagram projection is separate
demand-driven work. Verify source readiness and the disappearance of the opening
notice without requiring a switch to Diagram mode.

Modelica runs inside any app that embeds `LunCoApiPlugin` + the Modelica
workbench. Build the named binary in the current worktree, then invoke it
directly. The API server only exists when you pass `--api`. Default port is
**4101** (`lunco_api_contracts::DEFAULT_API_PORT`).

Native execution uses the existing thread-affine worker pools. Constructed
live sessions reserve affinity by compiled scalar inventory; the reservation is
released on owner retirement, not on the first dropped mailbox clone. Keep the
ordered receipt barrier and separate preparation pool. The pinned
Rumoca JIT enables inline stack probes, including on fresh Windows worker
stacks. Do not substitute larger stacks, stack pre-touching, or simpler
physical models for correct native code generation. Check `GetReadiness` and
the participant error state for terminal compilation, initialization and step
failures; those errors must leave the application available for inspection.
Rust panic handling alone cannot contain a native access violation. See the
[native execution contract](../../docs/architecture/20-domain-modelica.md).

Predicted participants resolve through LunCoSim's solver capability registry.
The `fixed-rk4` capability selects Rumoca's `SimSolverMode::FixedStep` through
the public `SimulationSession`. Rumoca owns model compatibility and component
diagnostics.
Inspect a construction failure in Recent Events and `GetReadiness.fault`. A
predicted participant must not fall back to an adaptive solver.

For a participant that stays `Compiling` without a compiler outcome, inspect
its connected producers and input admission before diagnosing compiler work.
`PendingInputConnections` also holds compilation while a USD source is being
projected. Native producers can expose valid ports without a Modelica or
`PortSurface` component; their owner publishes `PortSurfaceReady` when the
backend is installed. Inspect `CosimStatus.pending_initial_inputs` and
`initial_input_sources` on each uncompiled participant to distinguish missing
connections, a pending source declaration and an unavailable sample. Preserve
the actual initial-sample gate rather than seeding a value to release admission.
Scene interface and generated-document admission also wait for Twin directory
loads to publish their Modelica namespaces before resolving dependencies. Check
the source-root load outcomes when startup is held. A missing or ambiguous
namespace after publication is a terminal configuration error.
Exercise both outcomes with `scripts/api/test_twin_modelica_namespace_startup.py`.

Before creating a new Modelica file, inventory the maintained package roots and
the closest composed USD network in the current checkout. Reuse existing
component classes through USD or the generated wrapper when their equations and
public contract fit; add a new mission/vehicle model only when the equation or
interface is genuinely absent. An isolated Modelica compile proves neither USD
wiring nor runtime physics.

Live Modelica demand and communication endpoints derive from the integer physics
`SimTick` through `TickClock`. Global pause and speed affect master admission;
participant pause/reset affect only its child origin. A `SetSimulationRate` change
applies to later intervals; the child clock keeps each interval's step. Check timing against
`clock_snapshot().simulation_dt_s`, not the rounded native `fixed_dt_s` diagnostic.
Use the authored `modelica_initialization_network` and `shared_simulation_step`
production gates to verify mixed rates, pause, speed and explicit stepping.

When composing a component with bound input defaults, supply replacements as
instance modifiers. Follow the
[declaration-scoped input contract](../../docs/architecture/20-domain-modelica.md#declaration-scoped-input-defaults)
and validate the composed participant through its production scene gate.
Numeric parameter bindings enter the compiler before strict instance checking,
so an authored value can satisfy an otherwise unbound parameter. Structural
values use Rumoca's typed root-modifier API before instantiation; checked tunable
scalar overlays enter solver lowering. Indexed structural bindings are rejected
when the maintained modifier API cannot represent them. The compiled artifact
records structural values and the live owner verifies them before construction. Do not discard a structural override or mutate a
compiled DAE to bypass a recompilation diagnostic. Cache identities retain the
exact authored override bits.

Photovoltaic temperature feedback uses `SolarPanel.cell_temperature_k` and
`SolarPanel.heat_w`, with `HeatLoad` bridging into an acausal thermal network.
`LimitedCoolingSink` supplies configurable heat-rejection capacity, minimum
reservoir temperature and conductance. Use
`scripts/api/test_solar_temperature.py` to verify the coupled equations and
negative cases; prescribed-temperature operation does not qualify a vehicle's
thermal design or supplier temperature coefficient.

Automatic target selection requires a runnable model, block, or class. A file
containing only packages, records, connectors, types, or functions has no
simulation target. Component metadata uses Rumoca's complete expression
rendering and already-decoded string values; preserve literal quotes,
backslashes, and description concatenation when inspecting authored facts.
A prolonged native `source-library` loading phase after parsing requires tracing
declaration indexing, not clearing its status. The Rumoca package-definition map
reuses its validated session revision, avoiding a whole-library signature rebuild
per lookup while preserving edit/removal invalidation. For cold validation, use
an owned local library root through `library.local_root_override`; preserve the
user's shared source and generated caches and wait for actual editor-index readiness.
Cold indexing reads documentation from the admitted AST and stores each qualified
class once in its flat inventory. For deep multiple inheritance, Rumoca's shared
lookup resolves base names before expanding the current class's inherited
contents; member lookup still includes inherited types. Keep these contexts
distinct and retain missing-base/cycle diagnostics when tracing indexing delays.
Scope reads share immutable cached interfaces; source edits replace the affected
file's facts and leave retained snapshots isolated.
Canvas diagrams consume the shared engine's resolved declaration snapshot.
Before that query, resolve the selected name with the admitted AST's
`qualified_class_name`; document-relative index names must carry their authored
`within` prefix into the compiler. When a parsed file fails after reloads,
inspect the projection diagnostic and test a fresh open as well as retained
documents. A parsed AST and a ready world do not prove a completed diagram.
The source-library indexer requests the same owner's `ClassInterface` scope;
canvas projection requests `ComponentGraph`. Bulk indexing must not construct
unused internal component graphs or icons. Graphical ports must resolve to public
connector-class instances; plain causal variables stay in the semantic interface
and telemetry without gaining connector icons. Author actual terminal positions
and sizes with Modelica `Placement` annotations. Missing or cyclic types
reject projection visibly; indexed classes retain their diagnostic state. Wait for source-root admission
and inspect the projection diagnostic; a type's spelling cannot supply ports,
causality or an `Interfaces` package. Component types and inherited icon bases use
the same lexical/import scope, including imports on enclosing packages stored in
other files. A `within` document waits for its package root before its relative
references are classified as missing source roots, and a terminal dependency
error stays visible until the source, target, or source roots change. Routes decorate edges from the selected
class's equations. Diagram placement defaults are configured presentation only.
Dynamic icon values use the component's exact runtime path; only Modelica's
built-in `time` reads the participant or selected experiment clock. A missing
component value cannot read an unrelated root variable with the same leaf name.

Compiled reuse requires the exact target and admitted source unit. Class
documentation uses qualified declaration ownership and Rumoca-decoded strings.
Optional compiled-DAE records use the exact clean Rumoca build identity; an
unknown or dirty compiler build disables disk reuse.

Live `ListTelemetryChannels` facts come from the checked DAE scalar declarations,
including inherited units and scalar array entries. Editing a draft does not
change live units or descriptions; recompile to install a new inventory. A name
such as `p.v` alone implies no electrical unit. Use
`modelica_compiled_metadata.rhai` for that lifecycle contract.

Library-only sources remain inspectable documents. USD program admission rejects
them before creating a solver participant; replacing a live program with such a
source stops that participant and retains the source diagnostic. Exercise
`modelica_source_target.usda` and its attached `modelica_source_target.rhai` for the
valid-source, missing-target, replacement, recovery and retirement cases.
Its `CosimStatus.modelica_construction_profile` assertions also cover installed
construction timings, compact readback and retirement of rejected profiles.

For cyclic initial admission, run `modelica_initialization_network.usda` and
the inconsistent `modelica_initialization_failure.usda` production gates.
Inspect `CosimStatus.last_coupled_initialization` for the certified worker
preparation's scene, solver identity and construction timings. This bounded
initialization job uses Rumoca's reference evaluator to return the composite's
initial values. Each live participant prepares its own execution programs. See the
[coupled admission guidance below](#omitted-library-inputs) for source fencing
and state constraints. Missing diagnostic timings are unavailable; they do not
block numerical admission.
`scripts/api/test_modelica_initialization_receipt.py --output <evidence-directory>`
requires both the initialization verdict and the receipt's retirement across a
scene replacement in one owned production session.

For a native Twin distribution, prebuild the exact scene using the production
binary. Verify both artifact families on first open after another Twin has been
active and compare initialized values across the cold and prebuilt runs.
Use the [Modelica artifact deployment instructions](../../docs/architecture/20-domain-modelica.md).

Compile admission preserves an existing participant/vehicle name; generated
class identity belongs to simulation metadata. Verify a control HUD against
the physical vehicle identity after compile and reload.

For shared plume calculations, reuse
`LunCo.Propulsion.computePlumePhotometry`. `PlumePhotometry` supplies named USD
ports; `RCSJet` calls the function directly with static nozzle parameters.
See [USD-driven visuals](../../docs/architecture/50-usd-driven-visuals.md) for
the fixed-size result contract. Validate model refactors through the production
`rcs_feed_starvation` and `rocket_engine_plume_defaults` scene gates, then
measure cold solver preparation and running-step cost separately.

For material-dependent equations, use the component's typed SysML material
assignment and property source described in the
[mission engineering material gate](../interactive-component-authoring/references/mission-engineering-quality.md#physical-materials-and-engineering-properties).
Keep values and units typed until the Modelica-source emission boundary, and
derive generated parameter literals from that source rather than maintaining a
second hand-edited material table in `.mo`. The shared material catalogue and
generic cross-domain binding are not yet established; if the current bridge
cannot provide a required property with its unit and applicability, report that
generic gap instead of substituting a copied constant.

For radiation or surface thermal models, also resolve the typed finish/coating
assigned to the analyzed face and use its sourced engineering optical/thermal
properties. `UsdShade` shader presets are presentation mappings only and must
not be used as Modelica property sources.

For solar-driven electrical or thermal models, use the probe’s required physical
`sun_irradiance_w_m2`, sampled `sun_visibility`, and framed direction. Keep
incidence and conversion in Modelica; connect incident radiant power to thermal
equations with authored absorption properties. Missing demanded samples fault
the exchange rather than becoming zero. See the
[physical illumination contract](../../docs/architecture/terrain-layered-rendering.md)
for area sampling, explicit optical proxies and production scene gates.

| App | Launch | Modelica surface |
|---|---|---|
| **`lunica`** | `"$LUNICA_BIN" --api 4101` | **The Modelica workbench itself** — nothing to switch to. Prefer this for pure Modelica work. |
| **`luncosim`** | `$LUNCOSIM_BIN --api 4101` | Ground-physics simulator; an explicit `--scene` launch opens **View**, while Modelica lives under the **`modelica_analyze` perspective** — switch to it (below) before diagrams/plots render. |
| **`luncosim-server`** | `$LUNCOSIM_SERVER_BIN --api 4101` | Headless LunCoSim host; use the GUI `luncosim` command for the workbench. |

For a presentation plot, `NewPlotPanel.signals` selects the requested variables.
Live bindings use the active/pinned document's simulator, or an explicit
`target_gid` for a scene participant. A batch-only document has no implicit live
source; it must never borrow the first car or other model in the scene.
`AddSignalToPlot` uses the same source rule and updates experiment picks too.
Use `SetPlotSignals` for an exact replacement, including retirement of old live
bindings and historical picks. An empty selection stays empty; the graph does
not automatically substitute other variables. An explicit `SetPlotSignals` request seeds the canonical plot through its domain
owner before its first paint; arbitrary unknown plot IDs are rejected.
`SetPlotScrubTime {plot:1,time_s:0.5}` selects the existing historical cursor.
Native DynamicSelect diagrams consume that same sample; it does not advance
the simulation. Omit `time_s` to return to the latest sample. An authored Rhai
presentation can move this cursor per captured frame to replay a completed
experiment with real recorded values. Keep the selected run and document scope
explicit; this does not synthesize intermediate physics or invent a new run.
`ConfigureLinePlot` sets the plot's saved style, which the live signals and the
runs share: line width, plot-only `text_size`, reference Y bounds and
`show_controls=false`. For one explanatory trace, `show_legend=false` avoids
repeating raw variable names; `caption` is the quantity title above the chart.
Use `show_hover_values=false` to turn off zoom, pan and the pointer readout in
a presentation.
Use `series_color:[r,g,b]` for a single-quantity plot's persisted curve colour,
including completed experiment results. An empty array restores automatic
colours. Give small multiples distinct colours and retain them across views.
Use short labels and keep the explanatory narrative separate. Keep source context
explicit when historical bench results accompany a different live scene. Read back the actual experiment/series selection and
inspect the image before recording; labels never convert units or samples.
`time_window_s=5` shows the last five seconds up to the newest sample, and zero
shows everything recorded. While a chart follows its newest samples the value
axis holds round limits and moves only when a value leaves them. This is a
viewing control, independent of telemetry retention.For clean Modelica and connection diagrams, dispatch
`ConfigureDiagramPresentation {show_controls:false,use_authored_colors:true,show_hover_values:false}`.
The shared preferences hide editing and zoom chrome without changing topology,
models or live values, and keep deliberate dark icons from being inverted by
the library's default theme adaptation. Presentation programs use this typed
command; they may not mutate reflected resources directly.
`show_hover_values=false` suppresses component and wire hover cards while
retaining the diagram's authored DynamicSelect readouts.
`FitCanvas` addresses the visible diagram host after moving it into a smaller
floating panel. Embedded scopes use a `PlotNode` record, bare or qualified as
`LunCoAnnotations.PlotNode`; arbitrary record names are not plot annotations.

When authoring the USD assembly behind a generated model, apply
[Usable USD system models](../compose-multidomain-twin/references/inspectable-usd-systems.md).
Generated equation diagrams and the complete USD Connections view have distinct
scopes; verify both before claiming full system coverage.

Generated USD unit diagrams place connected causal branches together, route
high fan-out outputs on shared trunks with target taps, and group boundary
inputs shared across members on labeled buses. A boundary input with one target
is drawn and named once, at the network boundary; the receiving member does not
repeat it. Each member and connector-domain group is named, and repeated causal
chains have outlined groups. These are Modelica diagram
annotations; inspect the generated declarations and `connect()` equations for
the authoritative bindings and physical topology.
When changing boundary-input graphics, run the authored production scene
`assets/scenes/tests/generated_boundary_graphics.usda`. It checks that two
inputs on one receiver each draw one boundary caption and retain their solved
bindings.

**In `luncosim`, switch to the Modelica view before plotting/screenshotting.**
The compile/run/experiment *commands and query providers work regardless* (they're
headless-safe), but the diagram/plot panels only paint when their perspective is
active. Switch with:

```bash
curl -s -X POST http://127.0.0.1:4101/api/commands -H "Content-Type: application/json" \
  -d '{"type":"ExecuteCommand","command":"ActivatePerspective","params":{"id":"modelica_analyze"}}'
# other ids: "sandbox_view", "rover_build". Reset a broken layout: {"type":"ExecuteCommand","command":"ResetWorkspaceLayout","params":{}}
```

- Add `--no-ui` for a headless compile/run server (no window, no GPU).
  `RunModelicaSolve` takes an explicit `doc_id`, `class`, `source_generation`,
  `t_start`, `t_end`, `dt`, and `label`; optional `inputs` is a map of finite
  constant Real bindings and `tolerance` sets the integration tolerance.
  `RunExperiment` (explicit overrides and bounds) runs parameter sweeps.
  `GetExperimentResult`/`SnapshotVariables` give full numeric results headless.
- Use production `luncosim` for scene-test and visual evidence. Use
  `luncosim-server` or `luncosim --no-ui` for numeric/API evidence only, and
  report the binary, revision, readiness state, and evidence type separately.
- Launch your own session on an explicitly free API port. Never reuse or stop
  another session. Verify PID, executable, and checkout before controlling your
  session; use its API `Exit` and verify shutdown before replacing its binary.
- Standalone Modelica ports exclude entities with `SimComponent`; the
  co-simulation backend owns their topology publication. Live sample changes
  must not invalidate resolved handles without a structural contract change.

### Shared physical-model review

Use `scripts/api/test_model_physics.py --output <directory>` for the authored
44-check energy, PID, connector and allocation regression; repeat with
`--headless` to exercise scratch documents and cold `RunModelicaSolve` package
admission without the workbench. Provide `LUNCOSIM_BIN` explicitly. The gate
uses the existing source-root owner and queries a bounded, named trajectory;
constant columns must retain the same final sample row as time.

For distributed propellant mass properties, run
`scripts/api/test_propellant_mass.py --output <directory>`. It compares the
production `PropellantStatus` trajectory with an independent four-point load
sum through uneven depletion and the dry limit, and checks compatibility with
the default point-load model. Vehicle tank-group centroids and specific
inertia must come from the same authored stations as the modeled tanks; scale
the intrinsic group inertia with live mass. This equation check does not prove
vehicle wiring or flight mass calibration: also exercise the vehicle's native
mass/COM/inertia propagation and powered landing gate.

Compile controllers with their required inputs and acausal components inside
closed networks. An open current source, torque source or heat source need not
initialize alone. Inspect compiler and solver diagnostics separately. The
`ModelPhysicalContracts` fixture also closes the pump/chamber, series electrical
sensor, non-loading thermal sensor and prescribed-temperature phase-change
boundaries. Supply `CryoTank.saturation_temperature_k` from the operating point;
connect both `ElectricalSensor.p` and `.n` across the measured branch.

Use `scripts/api/test_mechanical_losses.py --output <directory>` (also
`--headless`) for 53 passive transmission, bearing and stored-heat checks.
`GearRatio.eta` is mesh efficiency in either power direction, not a global
vehicle multiplier. `GearRatio.max_output_torque` is a rating: above it the model
keeps solving and publishes `overload_ratio`. Use an explicit clutch/slip model
for a physical torque limiter. `GearRatio.heat` and
`BearingFriction.heat` connect through the existing `HeatLoad` to an authored
thermal bank. Native wheel surfaces publish `bearing_heat`, `brake_heat`,
`tire_heat` (W) and `contact` (0/1) through the existing directed port surface.
Thermal wiring consumes the actual producer; do not add a second Modelica force
or infer losses from a controller command. FLIP's 25-check route gate observes
all four bearing/tire paths, braking heat and wheel/ground thermal response.
Ground conductors consume support as `conductance_scale`; zero must isolate the
ground while airborne. Bound native-material contacts do not declare the
shared-tire heat endpoint; a wire to that unsupported producer must fail visibly.
Keep numerical solver work separate from physical heat, and declare capacities,
conductances and spatial ground averaging as study assumptions.

Use `scripts/api/test_storage_power.py --output <directory>` (also
`--headless`) for 67 storage, powered-equipment, RF and thermal checks, including
eleven invalid configurations. `BoundedDataStore` owns finite queue state;
observe accepted/delivered and rejected/unserved traffic, not only fill percent.
`MassMemory` retains data while its electrical service is off. Regulated loads
require device-authored `voltage_off_v` and `voltage_on_v` thresholds; 18/20 V
are illustrative defaults, not equipment calibration.

`Lander.control_powered` accepts solved computer availability; wire the generated
network's exported powered signal to that input. The shared controller gates
throttle and torque without replacing engine dynamics. Keep supply switching in
the electrical model and continuous controller expressions event-free. Run
`scripts/api/test_lander_power.py --output <directory>` for 108 powered, interrupted
and recovery checks, then verify the vehicle's actual electrical wiring.

Connect the transmitter's
`available_rf_power_w` to `LunCo.Comms.CommsLink.tx_power_w`, and route actual
`heat_w` through `HeatLoad` when the assembly needs a thermal budget. The
link's `rate_bps` is capacity; `delivered_rate_bps` is actual transmitted traffic.
Require `snr_valid=1` before interpreting its dB values. The authored
`scenes/tests/powered_equipment_assembly.usda` gate checks the generated network
from reusable camera, transmitter and radio parts (12 checks):
`python3 scripts/api/run_headless_scene_test.py --port <free-port> --log <log>
--timeout 60 -- --scene scenes/tests/powered_equipment_assembly.usda
--verdict-channel POWERED_EQUIPMENT --max-ticks 1200 --threads 1`.

### No-API alternative
The standalone runner is owned by `lunco-modelica-execution`, not
`lunco-modelica-core`. For a one-shot current-source compile and fixed-step
solve with CSV output:

```bash
cargo run -p lunco-modelica-execution --bin modelica_run -- \
  assets/models/AnnotatedRocketStage.mo AnnotatedRocketStage.RocketStage \
  --duration 30 --dt 0.001 --input valve_opening=70 \
  --record altitude,velocity --output /tmp/run.csv
```

This runner uses the shared compiler and solver path, but it is not a substitute
for the active Twin/API test when the source depends on Twin-indexed packages,
Editor state, or scene composition.

Wait for readiness with an `until` loop (never chained `sleep`s):

```bash
until curl -s -o /dev/null -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{"type":"ExecuteCommand","command":"Ping","params":{}}'; do sleep 1; done
```

Stop with the `Exit` command (never `pkill`/`kill` — those need user confirm):

```bash
curl -s -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" -d '{"type":"ExecuteCommand","command":"Exit","params":{}}'
```

### Structured package lookup

### Attach a Modelica source to a USD body

For a multi-domain run, use the shared `AttachProgram { doc_id, spec }` command
instead of writing marker components or maintaining a separate binding table.
The spec authors the `LunCoProgramAPI` child, explicit scalar inputs and
outputs, and native USD connections in one journaled change set. In Rhai the
same surface is `assembly_edit::attach_program(...)` with
`assembly_edit::program_input_connection(...)`,
`assembly_edit::program_input_default(...)`, and
`assembly_edit::program_output(...)` helpers. Verify the
result with `ListPorts`, `CosimStatus`, and `GetBrokenConnections`; a source
without declared ports is reported as source-only and does not step.
Inspect `GetReadiness` as well: a rejected program has a `program_failed`
item labelled `<program> failed: <reason>`, even when no solver was created, and
Recent Events shows one `PROGRAM_FAILED` error with its prim path. Removing that program retires its exact
readiness ticket while preserving its physical host. A terminal `CosimStatus`
error is a failed admission, not an unfinished compile or a performance sample.

Modelica packages under `assets/models/<Root>/` and inside a Twin use the standard
`package.mo`/`package.order` layout and members' `within` declarations. A Twin may
declare `[modelica].paths` (Twin-relative, with `"."` meaning the Twin root) and
`externals` in `twin.toml`. Without that section, the Modelica owner derives roots
from the indexed Twin `.mo` files, so package discovery does not depend on a
hard-coded folder. A qualified reference such as `LunCo.Electrical.Battery` is
resolved by its root segment through the normal Modelica search-path inventory;
do not add a library-specific Rust load call. Every live compile admits its
required roots through the existing `LoadSourceRoot` worker path before it
sends `Compile`. File-backed source assets carry root requirements from their
prepared AST interface, document compiles derive them from the primary and
sibling ASTs, and a generated policy's `source_roots` list is its required root
manifest. The worker commits root preparations in admission order before
compilation, rejects unadmitted roots, and reports failed roots without retrying
synchronous discovery. Synchronous compiler helpers remain for standalone CLI
callers.

Source-interface parameter/input bindings and explicit causal ports belong to
the selected class. Generated source uses its exact validated root class;
sibling, nested, and connector declarations do not merge into that boundary.
For native Twin startup, Modelica asset reads and parsing start from the mounted
composed snapshot before USD finishes ECS projection. Inspect the same source,
port, wiring, and initial-sample admission used by both native hosts when
diagnosing delayed solver readiness.
Source-root admission still covers the complete source definition. Inheritance,
alias causality, evaluated defaults, and runtime metadata come from checked
compiler facts. The production `modelica_source_target.rhai` gate checks scoped
preflight facts as well as source replacement and participant retirement.
The worker's successful load acknowledgement carries the authored top-level
namespaces parsed by that exact source-set operation. The registry retains those
names on the scoped owner entry, and compile admission resolves each qualified
namespace to its unique source-set ID. Missing or ambiguous namespace ownership
is a terminal diagnostic. Failed or stale acknowledgements cannot publish Ready
or recreate a retired namespace; Twin close removes the entry and its names.
Verify Twin package admission through the existing authored
`path_interoperability.rhai` namespace assertions: load a Twin package, compile a
separate wrapper using its qualified member, inspect the solved output, then
verify a missing namespace produces a terminal compile error.
An unqualified source asset already present in an admitted root compiles the
root-owned class only when its exact source CID is in the admitted content
closure. Changed or conflicting source text is rejected; update and readmit
the source root before compiling it. This prevents a second URI from duplicating
the same root definition while preserving the root's authority.
For Windows source-identity failures, check the compiler's
[source-root path contract](../../docs/architecture/20-domain-modelica.md)
and its `source_root_content_closure` tests before changing model definitions.
The policy list does not replace composed USD facts for member-class
discovery. The compiler retains bounded checked DAE artifacts. Cache identity
uses the admitted source bytes, numeric structural values, Rumoca build identity,
and host platform; it never includes initialized solver state. USD participants
submit canonical source URIs for checked compilation. Asset reads and worker
result admission retain the exact mount lease.

Generated USD networks compile their complete synthesized source plus admitted
source roots; unrelated editor documents are not sibling inputs. The reserved
bundled `generated/` filename namespace records provenance. Generated documents
reuse the synthesis worker's strict AST for the same source generation. Check
indexed generated classes, model readiness and document retirement through the
production runtime after changing this path.

Domain discovery does not resynthesize ordinary scene-owned networks when a
content prim receives its GID: that identity does not enter their namespace.
Instance-scoped identities and unsettled provenance remain discovery inputs,
alongside prim paths, stage revisions, wiring, and member-source events.

Initial network results may publish as a bounded four-root prefix only while
their own fixed-clock admission hold is present and no prior projection is
installed. Live replacements remain one per Update; repeated results for a
root wait for ECS publication. Worker completion never bypasses the oldest
request or its Twin/stage/source-revision validation. Independent prepared
networks evaluate Rhai on bounded worker jobs and share one telemetry index at
publication.

On native runs, one dedicated Rumoca actor owns the mutable compiler session and
shared DAE cache. Native experiment `CompileBatch` requests use this same actor
and admitted package context; copies retain their `within` scope without
injecting imports. The typed batch reply carries the DAE and participating
source CID. Cancellation releases the run's scheduler slot promptly, while the
compiler returns from its current operation before the canceled result is
discarded. Source-root installation, `Compile`, `Reset`, parameter updates and
cache-invalidating Step auto-init share a FIFO. The worker commits results in
submission order after entity-session and library-generation checks. Session
construction uses Rumoca's public `SimulationSession` API on the owning worker
lane. Wasm keeps compilation and session operations inside its Modelica Web
Worker.

Windowed, headless, and offscreen LunCoSim install the compiler and execution
plugins through `LunCoSimSimulationPlugin`. Workbench plugins add presentation
to that engine; they do not start another worker. Standalone `lunica` installs
the same compiler/execution pair before choosing its host presentation.

Native worker budgets come from the startup-captured
`lunco_modelica_worker::worker::ModelicaWorkerLimits` resource. The independent
`preparation` pool defaults to six maximum workers and the scene
`live_execution` pool to every host thread; both reserve two reported CPU
threads and retain one worker on small hosts. One coupled communication point
steps every due participant while the simulation waits, so live owners use all
spare threads. The `document_execution` pool defaults to one owner. Insert the resource before
`ModelicaExecutionPlugin` to configure capacity. Invalid zero capacity fails
visibly; changing the resource after launch does not resize pools or alter
solver clocks.

`lunco_modelica_runtime::ModelicaCacheLimits` captures the compiled-DAE memory
entry capacity at worker startup; it defaults to 64. Native optional disk reuse
is configured through `ModelicaArtifactDiskLimits`, defaults to 128 records and
256 MiB per artifact family, and stores checked compiled-DAE artifacts. Rumoca
constructs every live session from the admitted DAE. Cache eviction releases
only the shared immutable artifact reference; active sessions retain their own
state. For disk decode and retention changes, run the focused compiled-artifact
cache tests and the storage directory transaction tests on native platforms.

Batch output admission belongs to LunCoSim. `sim_target::output_times` builds
the canonical grid under `SAMPLE_CAP`; `RunResultLimits` checks all output
columns and the time vector before trajectory allocation. The runner advances a
public Rumoca session through those observations and checks cancellation between
operations. Rumoca main exposes no cancellation hook inside compilation or
numerical kernels, so an operation already in progress must return first.

For shared browser worker transport changes, run the generic `worker_lifecycle_`
tests in a real browser and compile both Modelica execution and DEM bake
consumers. Replacement must release the old handlers, including replacement
inside an executing callback; failed replacement leaves an empty slot. For
native compiler heartbeat changes, run the generic `compile_heartbeat_` lifetime
tests; ensure normal, error, and unwind exit interrupt the wait and release the
owned thread.

Bundled and workspace source roots are parsed to completion before admission and
installed as one parsed source set. A failed member therefore keeps the root out
of the Rumoca session; do not treat a nonzero parsed count as readiness.

The registry marks each root as Application- or Twin-owned. Twin root IDs include
the stable Twin ID. `TwinClosed` removes only that Twin's source sets and queues
ordered unloads to the Rumoca actor; other Twin and application roots remain.

Twin closure also retires its open Modelica documents through the core
`CloseDocument` owner: document-created `EditorModelicaActor`s are despawned,
while supplied scene actors (for example a USD vehicle prim) keep their entity
and lose only `ModelicaModel` and its runtime pin; scene teardown despawns them
with their physics retired. Workspace replacement
closes every editor document before `TwinAdded`; unfinished UI preparations are
canceled and file-read completions are fenced by their admitted runtime owner.
Individual document closure also cancels parse preparation, save-close
continuations, and document-owned modals before retiring the editor state.
Normal application close prompts once per dirty document and retires all its
views after Save or Don't save. Cancel, save failure (`DocumentSaveFailed`),
or a cancelled/unsupported Save-As picker cancels the remaining close request.
The finalizer waits for exact document retirement in Workspace.
Reopening the same Twin starts a new workspace/mount lifetime. `RestartScene`
reloads its source while retaining the Twin and editable documents;
`ResetSceneRuntime` rebuilds scene-owned execution from the mounted stage.

Operation IDs fence an in-flight file read from installing a source set after
its owner closes. If the worker has not created its channel yet, pending unloads
stay queued and are sent before a later Twin load. A disconnected channel is a
terminal unload failure: it reports a runtime fault, retains the queued
operation, and blocks later Twin root admission instead of retrying on every
update.

For policy-owned generated models, keep contract assertions in authored
`assets/scenarios/tests/*.rhai` scenes; standalone live probes may use
`assets/scripting/tests/*.rhai`. Rust should provide the composed facts and
invoke the registered policy; Rhai should assert the generated source,
topology, layout, and UI metadata. The policy result is strict: it must return
`source`, `units`, `layout.units`, `layout.members`, `source_roots`, and
`member_output_aliases` (the last may be an explicit empty array). Missing or
invalid fields are projection errors; do not add a Rust-side generated-model
fallback. `layout.units` uses root-diagram coordinates, while each entry in
`layout.members` is local to the owning unit diagram; member overlaps are
checked within that unit coordinate system.

On native development checkouts, the active prelude and policy files are read
from `assets/scripting/` at startup, so Rhai edits require a restart rather than
a Rust rebuild. A present editable directory is authoritative: unreadable or
empty directories and parse failures are errors. Packaged/wasm builds use their
compiled-in asset set because no editable source tree is available.

When reviewing a generated diagram, select **Generated Modelica** in the
Twin browser and click its network row. A
single-unit network opens the unit-level class and shows its real members;
multi-unit networks open the root wrapper. Use `FitCanvas` after drill-in when
the tab was opened alongside the root, since navigation is scoped to the
focused Modelica tab.

For a pure electrical generated network, verify its labelled power bus and
follow at least one routed `connect(...)` branch through the rail. Mixed-domain
units group and label members by their declared connector type, retain native
acausal connector routes, and draw directed orthogonal lines for scalar causal
links. Shared sources use labeled trunks and each target has an explicit tap.
Disconnected physical circuits occupy separate rows with a common-name heading
and short member captions. Exact variable names stay
in the generated source equations, while promoted output telemetry stays in
the interface and equations without one visual wire per output. The rail
appears only when every connected port is `LunCo.Electrical.Pin`. A single-unit
generated root opens as `network_system`;
multi-unit roots use the source-derived unit names in the root diagram. Use
`FitCanvas` to review larger networks rather than assuming the six-member
electrical demo's geometry scales.
Components that need directional presentation apply
`LunCoModelicaTopologyAPI` with `source`, `storage`, or `load`; this metadata
does not alter acausal solver direction.
Member icons must resolve from
their native Modelica classes; a fabricated card or direct solar-to-motor wire
is a projection defect, not an acceptable fallback.

When an authored Modelica endpoint also carries `InputPorts`, that component is
the single public command boundary. `SetPorts` and Rhai writes land there, and
the generic Modelica bridge mirrors only names accepted by the compiled model
into its solver input buffer. External live `SetPorts` commands with a stable
producer id enter the shared next-fixed-tick queue and are captured as ordered
named writes; Simulation-clock Rhai writes remain derived behavior. Do not add a
vehicle-specific setter. External API/direct and non-Simulation Rhai
`ReleasePort`/`ReleaseControl` commands use the same producer identity and
ordered session boundary. Releases clear local holds only; Twin policy sends
explicit setpoints with `SetPorts`. Battery
empty events use the authored 0.1% usable-storage reserve in `Battery.mo`, not
a solver-epsilon comparison.

Node movement has two valid outcomes. On an editable `.mo` document, drag a
component and verify that the standard `annotation(Placement(...))` changes in
the source and survives a re-projection. On a generated document, the canvas
is intentionally read-only because USD plus the Rhai policy owns the source;
use `Duplicate to edit`, then perform the same placement check. A drag that
appears to work but disappears on reload is a product bug, not an acceptable
generated-model editing mode.

Parse original UTF-8 source through `rumoca_phase_parse`'s strict or recovering
entry point. The parser accepts a single leading BOM and keeps raw byte offsets;
loaders and editor paste must preserve the text and line endings.
Verify source preservation, original-source batch compilation and current-generation
parser rejection through `assets/scenarios/tests/modelica_source_encoding.rhai`.

Run dispatch requires a current parsed document snapshot. Resolve explicit and
default run targets against the document index's eligible candidates and parsed
`within` metadata through `sim_target::resolve_requested_class`; use its qualified
identity unchanged. Verify both run APIs and an unrelated-prefix rejection through
`assets/scenarios/tests/modelica_class_compile.rhai`.

Compiler admission parses each unique URI through Rumoca's public
`ParsedSourceDocument` and retains it beside the serializable LunCo
`SourceFileSnapshot`. Install source roots with Rumoca's source-bearing session
APIs so provenance includes exact source bytes, including for `twin://` URIs.
Serialized source libraries retain snapshots; the preparation worker rebuilds
Rumoca documents from those bytes. Reuse a loaded root only for exact admitted
source bytes. Single-source and multi-source compiles share this admission
boundary. An empty `within;` uses the document's top-level class names as its
source-root identities.

LunCo's `ModelicaDefinitionExt` selects exact source declarations from parsed
name tokens and authored `within` scope. Use `rumoca_adapter::resolve_class_name`
to select the current indexed declaration: an exact top-level class owns its name
even when a library package declares the same leaf, and any other unqualified name
must be unique. Resolve references with `resolve_class_in_scope`. Do not split qualified names on dots:
quoted identifiers can contain them. Do not add a second class index, miss
cache, first-leaf search, or guessed member classification.

`DescribeModel.class_name` is the canonical authored name. Verify duplicate
leaves, quoted identifiers, document-relative requests under `within`, and
terminal ambiguity/unresolved-inheritance diagnostics through
`assets/scenarios/tests/modelica_class_identity.rhai`. Qualified and quoted
compile acceptance plus wrong-package rejection are covered by
`assets/scenarios/tests/modelica_class_compile.rhai`. Source query and compile
acceptance remain distinct boundaries.

For class source extraction, use Rumoca's `ClassDef.location` against the same
parsed bytes. It includes declaration qualifiers, the terminating semicolon and
element constraints. Check the range and UTF-8 boundaries at the source reader;
invalid coordinates are errors. Name/end-name tokens own only identifier spans.
Read-only library views also require exact qualified identity. The generic
library extraction seam checks sibling leaf names and a missing sibling without
reading repository fixtures.

Duplicate admission pins its original target scope and resident source snapshot.
Check an exact nested qualified class when sibling packages share a short name;
known-source errors must report failure without installing a substitute document.
Closing the source or target lifetime during preparation must cancel publication
and release pending names, tabs and status. Use inline parser tests for span and
rewrite boundaries, and authored Rhai commands/queries for these public lifecycle
outcomes. `assets/scenarios/tests/modelica_duplicate_lifecycle.rhai` exercises
qualified siblings, quoted names and complete commented declaration extents,
error diagnostics and exact-name reuse,
observed pending source-close cancellation, original-target Twin replacement
without retagging, and a valid successor. Run it in a UI-capable host with
Application/Retain lifetime and API-authored `root_a`, `root_b`, `entry_scene`
fixtures.
Application hosts require a settled scene to open scenario lifecycle; pass
the application fixture through `RunScenarioAsset.scene_asset` while leaving
`owner_twin_id` omitted for this gate. The default host receives its identity
through session admission before declared simulation queries execute.
Asynchronous folder scanning permits a duplicate to install while its
old Twin is live; the gate preserves that valid retained-source outcome. Exact
Twin/connection retirement of never-ready tasks belongs to the generic resource
seam test, since public folder replacement cannot force that worker boundary.
Native preparation runs on the existing task pool; browser Bevy tasks
retain the browser editor's deferred parsing contract.

For Editor checkpoints, use `modelica_editor::inspect(doc)` to combine native
source and compile facts, then `authoring_session::checkpoint("modelica", doc)`
to require the current compiled model. Await `CompileModel`'s terminal result:
success means the exact requested session has installed its initialized state,
even when it remains paused. In Rhai, resolve a returned pending command through
`command_result(id)`; `CompileStatus` supplies current diagnostic facts.
Exercise that path, invalid current source,
and closed-document rejection with `modelica_editor_checkpoint.rhai`.

Projection must remain responsive while a native package or inherited icon is
being resolved. Verify that `/api/ready` stays responsive, the canvas shows an
explicit loading/error state, and the completion event reprojects the authored
icons. Do not add a synchronous parse, mutex wait, invented icon, or domain
specific visual retry path to hide a miss.

Energy-flow animation is generic Modelica behavior, not generated-policy code:
`LunCo.Electrical.Pin.i` is a standard `flow Real`, just like the rocket and
lander `FluidPort` flow variables. Confirm the connector projection reports the
flow variable and that a non-zero live `instance.p.i` moves dots along the
rendered edge; zero current must remain visually idle. If dots are absent,
inspect the flow metadata and node-state keys in `canvas_diagram/live.rs` before
adding any policy-specific renderer.

## 1. The request envelope

Everything is one endpoint: `POST /api/commands`. The JSON shape is always
`{"type":"ExecuteCommand","command":"<Name>","params":{...}}`. **Always include `params` even when
empty** (`"params":{}`) — this keeps every request explicit and discoverable.

```bash
curl -s -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{"type":"ExecuteCommand","command":"<Name>","params":{ ... }}'
```

Two kinds of `command` share this envelope:

- **Commands** (fire-and-forget mutations): return `{"data":{"accepted":true}}`; result-returning commands put their command-specific payload in the same `data` envelope.
  Invalid parameters return HTTP 422. A deferred command may complete its
  command acknowledgement later on the same request; that acknowledgement is
  not necessarily completion of the domain work. In particular,
  `RunExperiment` returns its exact `experiment_id` once the run is registered,
  while the numerical solve continues asynchronously. `CompileModel` instead
  resolves after initialized session installation or terminal failure; retirement
  and supersession reject the pending request. Paused success is complete.
- **Query providers** (return data): return the payload directly, e.g.
  `{"runs":[...]}`. `ListRuns`, `GetExperimentResult`, `DescribeModel`,
  `SnapshotVariables`, `CompileStatus`, `GetDiagnostics`, `ListCompileCandidates`,
  `ListBundled`, `ListOpenDocuments`, `FindModel` are all query providers —
  invoked with the same tagged `ExecuteCommand` form. Built-in discovery and
  entity listing use their own explicit `type` values.

`doc_id: 0` always means "the active document/tab".

## 2. Two run modes — pick the right one

| | **Interactive (live)** | **Batch (Fast Run / Experiment)** |
|---|---|---|
| Verb | `RunActiveModel` | `FastRunActiveModel` / `RunExperiment` |
| Pace | wall-clock realtime, steps forever | as fast as possible, `t_start→t_end`, then stops |
| Use for | inspection, physics-in-loop, 3D viz, possession | parameter sweeps, regression, "what if I bump this constant?" |
| Read results | `SnapshotVariables` (live), `ReadPorts`/`WatchPorts` | `GetExperimentResult` (full trajectory) |
| Poke inputs | `SetModelInput` (admitted for the next fixed tick in a live session) | overrides baked into the run request |
| Stored as | live stepping model | first-class `Experiment` in the registry (plot/compare) |

## 3. Recipe A — run a model live (interactive)

```bash
API=http://127.0.0.1:4101/api/commands
post(){ curl -s -X POST $API -H "Content-Type: application/json" -d "$1"; }

# 1. Open a model. Prefer the unified opener (bundled example / qualified source-library name / path):
post '{"type":"ExecuteCommand","command":"Open","params":{"uri":"bundled://SpringMass.mo"}}'
#    bundled://Name.mo | Library.Examples.Sample | /abs/path.mo | mem://Untitled
#    List embedded examples first: {"type":"ExecuteCommand","command":"ListBundled","params":{}}

# 2. Wait for the AST parse (background). Poll CompileStatus until ast_parsed:true:
post '{"type":"ExecuteCommand","command":"CompileStatus","params":{"doc_id":0}}'   # -> {state, ast_parsed, candidates, picker_pending, ...}
#    Read parser/compiler/lint findings and actionable Rumoca suggestions.
#    Poll while complete is false; pending is not a clean result.
post '{"type":"ExecuteCommand","command":"GetDiagnostics","params":{"doc_id":0}}' # -> {state,complete,channels[],diagnostics:[{domain,source,code,severity,message,uri,line,column,suggestion}]}

# 3. Compile + play. class REQUIRED if the file has >1 non-package class
#    (the GUI picker can't be shown over the API). Discover choices:
post '{"type":"ExecuteCommand","command":"ListCompileCandidates","params":{"doc_id":0}}'   # -> {candidates:[{qualified,short}]}
post '{"type":"ExecuteCommand","command":"RunActiveModel","params":{"doc_id":0,"class":"SpringMass"}}'

# 4. Read live values (t + parameters + inputs + variables). Filter with names:
post '{"type":"ExecuteCommand","command":"SnapshotVariables","params":{"doc_id":0,"names":["x","v"]}}'

# 5. Poke a runtime input live (no recompile, admitted for the next fixed tick):
#    For an open workbench model, use doc_id and keep producer_id stable.
post '{"type":"ExecuteCommand","command":"SetModelInput","params":{"doc_id":0,"name":"F","value":10.0,"producer_id":4101}}'
#    For a live Twin participant, use its stable target_gid from ListEntities
#    and leave doc_id at 0; do not pass both selectors.
post '{"type":"ExecuteCommand","command":"SetModelInput","params":{"doc_id":0,"target_gid":123456,"name":"throttle","value":0.5,"producer_id":4101}}'

# 6. Pause / Resume / Reset / Restart:
post '{"type":"ExecuteCommand","command":"PauseActiveModel","params":{"doc_id":0}}'
post '{"type":"ExecuteCommand","command":"RestartActiveModel","params":{"doc_id":0}}'   # reset t=0 then run
```

`RunActiveModel` compiles the selected class when its admitted source context is
stale, then plays it. Reuse requires the exact requested class, document leases,
candidate source generations and admitted source-root operations to match.
When compilation is needed, Run keeps its original receipt pending until the
checked session installs or fails. Await `command_result(id)` just as for
Compile; an external ambiguous target rejects and requires `class`.
`CompileStatus.stale` reads that same source owner. `CompileModel` compiles only (stays paused);
`ResumeActiveModel` unpauses only. Pause and Resume also update the latest run
intent while source analysis or compilation is pending; installation preserves
that intent. Await terminal outcomes for Pause, Resume and Restart, including
invalid targets. Restart is one checked Reset followed by its requested running
state, and a failed Reset must reject Restart.
Pause changes future run intent; an already dispatched Step still owns the
shared-clock barrier until its exact result is admitted. Replacement compilation
also drains that receipt before retiring its session, and prevents further old
session steps while queued. Qualified sibling identity comes from the parsed
class inventory; actual duplicate qualified declarations reject with
both source document identities instead of dropping a sibling source. Wait for that endpoint
to settle before asserting frozen observations. Compile commands retain arrival
order, including different classes in one document; only consecutive identical
requests share an installation and all their completion listeners. Without an
explicit `class`, Compile and Run use the issuing tab's drill pin, else the pin
all open tabs of the document share, else the document's default class.
Use `simulation_core_fifth_modelica.rhai` in a windowed production host for failed
and ambiguous Run, explicit target ordering, coalescing and settled Pause.
The focused launcher is
`python3 scripts/api/test_simulation_core_fifth_pass.py --case modelica --port 4943`
with `LUNCOSIM_BIN` pointing to the production binary. Its failed-Run negative
case runs last and requires its terminal compiler rejection before the verdict.
Generated-source regeneration fences its own document and library operations;
unrelated editor namespace publication or retirement does not stale that unit.
A session whose leases changed before installation is rejected with the
changed leases named (document generation or URI, or source-root operation),
so the rejection says which source or library load invalidated it.
Editable document libraries remain protected by the ordinary source-document
leases described in [the runtime contract](../../docs/architecture/29-rumoca-runtime-contracts.md).

A strict compile failure is terminal and appears as a Modelica Error in Recent
status events. Selecting the row expands Rumoca's checked phase diagnostic;
`GetDiagnostics` exposes the structured compiler findings. Correct the authored
equations or constraints before requesting another solve.

## 4. Recipe B — build an experiment (batch + parameter sweep)

`RunExperiment` is the agent-facing sweep verb: overrides come from the
**command**, not the UI, so you can sweep parameters without touching source.
Each run is stored as an `Experiment`. Its command acknowledgement contains
the exact `experiment_id` after registration; the acknowledgement is not a
completed numeric result. Retain that id, poll `RunStatus` with it, and read the
trajectory with `GetExperimentResult` using the same id. Do not identify a run
by its label or by whichever run is newest.

Runs capture their exact `ExperimentOrigin` at admission: a pinned local document
runtime lifetime or an authenticated replicated connection/mount. Presentation
grouping never determines ownership. Definition replay under another origin
rejects before mutation; same-origin replay preserves terminal history. Closing that Twin
cancels unfinished runs and retires late updates and playback signals; completed
results stay queryable within the bounded history. Loose-document runs have
application lifetime. A run's execution definition freezes when its registry
row becomes `Queued`, before runner admission. Change bounds, parameters, or
inputs by creating a new run; retained results keep the definition that produced
them. An identical definition replay preserves later display labels and results,
and conflicting replay is rejected visibly.
A completion must match its immutable pending-handle origin before registry
publication. A completion from an inactive Twin cannot automatically
select the replacement Twin's plot, and a different pinned experiments document
cannot receive its automatic plot selection. Registry deletion and bounded
eviction also remove the retained document/owner attribution and plot visibility.
Closing a Twin retires its document pins and archived plot selections. A run
receives immutable source text at admission, and annotations are read from its
current document; a same-name model in another Twin cannot supply either. Native cancellation uses the admitted run flag at evaluation and simulation-driver
checkpoints. An executing numerical kernel returns before its next checkpoint;
no cancelled trajectory publishes, and worker exit releases the scheduler slot.

For a production lifecycle regression, admit a run from a Twin document and
queue another behind it, replace the Twin, then query both exact run ids for
`Cancelled`. Verify the replacement's plot and playback signals receive no old
completion. Include an application-owned loose-document run as a negative
ownership case, plus a completed run whose retained result remains readable.
For the same-name source/bounds regression, launch
`RunScenarioAsset` with `source_asset:
"lunco://scenarios/tests/modelica_run_admission_isolation.rhai"` in an owned
UI-capable Modelica host. Its bounded asynchronous gate uses two scratch
documents, the ordinary `RunExperiment` acknowledgements and exact run ids,
and verifies that the unannotated document keeps the one-second default and
each trajectory retains its own admitted source. Require the authored
`MODELICA_RUN_ADMISSION_ISOLATION` verdict; launch acceptance alone is insufficient.

```bash
# One run with a parameter override + custom bounds + a label:
post '{"type":"ExecuteCommand","command":"RunExperiment","params":{
  "doc_id":<id>, "class":"AnnotatedRocketStage.RocketStage",
  "overrides":[{"name":"dry_mass","value":"1200"}],
  "inputs":[{"name":"valve_opening","value":"100"}],
  "t_start":0, "t_end":30, "n_intervals":300,
  "solver":"bdf", "tolerance":1e-6,
  "label":"dry_mass=1200"
}}'
```

### Worked example: a parameter sweep
The question: how far does the mass of `SpringMass.mo` swing past its rest
position, for four values of the damping `d`? Send every run first, keep
the id each one returns, then collect the results by id. The scheduler runs
several at once and queues the rest.

Start a session of your own (`"$LUNCOSIM_BIN" --no-ui --api 4101`), then from the
repository root:

```bash
PYTHONPATH=scripts/api python3 - <<'PY'
import csv, sys, time
from pathlib import Path
from runtime import request_json

PORT = 4101
VALUES = [0.1, 0.5, 1.0, 2.0]

def api(command, **params):
    reply = request_json(PORT, {"type": "ExecuteCommand", "command": command, "params": params})
    if reply.get("error"):
        raise SystemExit(f"{command}: {reply['error']}")
    return reply["data"]

def wait(what, ready, seconds=120):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = ready()
        if value:
            return value
        time.sleep(0.2)
    raise SystemExit(f"{what}: no answer in {seconds} s")

doc = api("OpenFile", path=str(Path("assets/models/SpringMass.mo").resolve()))["doc_id"]
wait("parse", lambda: api("CompileStatus", doc_id=doc)["ast_parsed"])

# "class" is a Python keyword, so it goes in through a dictionary.
runs = {d: api("RunExperiment", doc_id=doc, t_end=5, n_intervals=500, label=f"d={d}",
               overrides=[{"name": "d", "value": str(d)}],
               **{"class": "SpringMass"})["experiment_id"]
        for d in VALUES}

def finished(run):
    status = api("RunStatus", experiment_id=run)
    return status if status["state"] in ("done", "failed", "cancelled") else None

table = csv.writer(sys.stdout)
table.writerow(["d", "state", "x_end", "x_min"])
for d, run in runs.items():
    status = wait(f"d={d}", lambda: finished(run))
    if status["state"] != "done":
        table.writerow([d, status["state"], status.get("error", ""), ""])
        continue
    x = api("GetExperimentResult", experiment_id=run, variables=["x"])["series"]["x"]
    table.writerow([d, "done", x[-1], min(x)])
PY
```

Check the table before you use it: every row is `done`, and the lowest position
`x_min` comes closer to zero as `d` grows. Equal rows mean that the override
did not reach the model. Stop the session with the `Exit` command.

To sweep two parameters, put both in `overrides` and loop over the pairs. Use
one session for the whole sweep: it keeps the loaded libraries. The experiment
history is bounded, so read each result before a long sweep pushes it out.

A sweep of a whole scene (bodies, contacts, scripts) is not a `RunExperiment`.
Use `run_batch` of `scripts/api/batch.py`, described in
[`docs/architecture/25-experiments.md`](../../docs/architecture/25-experiments.md).
The command-line `modelica_run` sets inputs with `--input`; it has no option for
a parameter.

`overrides` / `inputs` are `[{name, value}]` with **string values** (string
injection, v1). Each value is one number or Boolean written as text; another text
fails the run, and an empty one is skipped. `overrides` = top-level
`parameter` literals; `inputs` = runtime input variables.

### Bounds & solver semantics
- `t_start` / `t_end` — sim horizon (seconds). Default from model annotation.
- `dt` — output **Interval** (seconds between samples). Mutually exclusive with…
- `n_intervals` — output **NumberOfIntervals**: emits `n+1` evenly-spaced
  samples. Takes precedence over `dt` when set.
- `tolerance` — solver tolerance.
- `solver` — registered ID: `"bdf"`, `"rk45"`, or `"fixed-rk4"`. Omission selects
  the highest-ranked capable backend. Unknown IDs are rejected. `bdf` is not
  deterministic: its last digits depend on the computer, so compare its results
  with a tolerance. `rk45` and `fixed-rk4` give the same bits everywhere.
- `h0` — initial step size (seconds).
- Omit any field to fall back to the model's `experiment(...)` annotation, then
  the backend default.

Bounds admission rejects nonfinite or non-increasing horizons, nonpositive
explicit `dt`, `tolerance`, or `h0`, and output grids exceeding 200,000
intervals. `n_intervals` must be positive. Rejection returns the owning error
without registering a run or changing the requested grid. A used authored
`NumberOfIntervals` must also be a finite positive integer within that limit;
only authored `Interval=0` has the documented omitted-spacing meaning.
`QueryExperimentBounds` reports invalid annotation bounds as a query error.
Production regression: attach
`lunco://scenarios/tests/modelica_run_bounds_admission.rhai` with
`RunScenarioAsset` to an addressable loaded scene root in an owned Modelica
host. It checks rejected explicit and authored bounds leave no experiment
rows, then requires a valid successor to complete.

`FastRunActiveModel` is a window verb: it reads the class picker and the run setup
of the Experiments panel, which `OpenFastRunSetup` also shows in a dialog, and sends the same explicit `RunExperiment`. Prefer
`RunExperiment` for scripted/agent runs. Without `class`, `RunExperiment` runs the
document's only runnable class and rejects a document with several.

For Rhai callers, `cmd("RunExperiment", ...)` can return a pending command
record while the deferred acknowledgement is being assembled. Poll
`command_result(command_id)` only until that acknowledgement supplies the
`experiment_id`; then poll `RunStatus` by that exact experiment id. The
`modelica_editor::experiment_ticket` / `poll_experiment_ticket` helpers wrap
both phases in a bounded, non-blocking caller-owned ticket. Keep the returned
ticket across ticks, and do not block the Editor/Rhai thread in a wait loop.
The ticket also binds readback to the explicit Modelica document and source
generation so a changed model cannot be mistaken for the solved source.

## 5. Recipe C — read experiment results

```bash
# List runs (newest first). Optional {"doc_id":N} filter. Each row is self-describing:
# experiment_id, name, state (Pending|Queued|Running|Done|Failed|Cancelled),
# wall_time_ms, the overrides that produced it, and the bounds it ran under.
post '{"type":"ExecuteCommand","command":"ListRuns","params":{}}'

# Pull a full trajectory: times + series (dotted Modelica path -> samples).
# For an explicit RunExperiment, always use its exact experiment_id:
post '{"type":"ExecuteCommand","command":"GetExperimentResult","params":{
  "experiment_id":"<id returned by RunExperiment>",
  "variables":["altitude","velocity"], "max_points":500
}}'
# max_points = strided downsample, final sample always kept. Omit = uncapped.
# Returns {state:"done", times:[...], series:{"altitude":[...], ...}} or an
# error if the run has no completed result.
```

`RunStatus` is the query provider for one run's progress and terminal state:

```bash
post '{"type":"ExecuteCommand","command":"RunStatus","params":{"experiment_id":"<exact id>"}}'
```

Poll until `done`, `failed`, or `cancelled`; only request the trajectory after
`done`. `ListRuns` is useful for discovery and UI review, not as a substitute
for retaining the id returned by the dispatch you just made.

Batch progress reports lifecycle state only. A successful run publishes one
validated complete trajectory; a failed or cancelled run publishes no new
trajectory. `modelica_output_budget.rhai` verifies visible failure without
result publication and completion of the valid successor.

A native worker panic, thread-admission failure, or disconnect without a
terminal result produces `failed` with its cause and retires the handle.
Live-worker startup or transport failure produces a worker-wide typed diagnostic,
holds the affected simulation, and rejects subsequent live compiles. Scene reload
does not restart a failed application worker; restart the owned app after resolving
the reported startup problem.
The scheduler releases the worker slot on every exit. A compiler poisoned by a
panic rejects subsequent compilation visibly; treat that diagnostic as a
failed run rather than polling indefinitely.

Cancel / clean up:
```bash
post '{"type":"ExecuteCommand","command":"CancelExperiment","params":{"all":true}}'           # or {"experiment_id":"<uuid>"}
post '{"type":"ExecuteCommand","command":"DeleteExperiment","params":{"all":true}}'           # terminal runs only
post '{"type":"ExecuteCommand","command":"RenameExperiment","params":{"experiment_id":"<uuid>","name":"baseline"}}'
```

## 6. Recipe D — visualize & compare runs (plots)

### How the experiment→plot model works
The Experiments panel **is** the comparison view — unlike Dymola/OMEdit you
don't juggle `.mat` filenames. It's one multi-series plot that draws a curve
for **every _visible run_ × every _picked variable_**. So:

- **Variables** you pick (e.g. `altitude`, `velocity`) = which series shape.
- **Runs** that are visible = which experiments overlay on top of each other.
- A 4-run sweep with 1 picked variable → 4 curves (one per value), auto-
  labeled by run. Pick 2 variables → 8 curves. Comparison is the default.
- New runs **overlay automatically** as they finish `Done` — no re-plotting.

Two pickers live on the panel header (GUI): **▾ Variables N/M** (which signals)
and **▾ Runs** (which completed runs to overlay). Y-axis auto-groups by unit.

### Driving it from the API
```bash
API=http://127.0.0.1:4101/api/commands
post(){ curl -s -X POST $API -H "Content-Type: application/json" -d "$1"; }

# Open a plot tab seeded with the variables to compare across runs.
# source=0 = fresh panel; source=<VizId> = clone another plot's signal set + picks.
post '{"type":"ExecuteCommand","command":"NewPlotPanel","params":{"title":"Ascent","signals":["altitude","velocity"],"source":0}}'

# Add another signal to an existing plot (plot=0 = the default graph):
post '{"type":"ExecuteCommand","command":"AddSignalToPlot","params":{"plot":0,"signal":"mass"}}'
```

`signals` in `NewPlotPanel` become the plot's **picked variables**; every
completed run then contributes those series. Run one sweep (§4), open the plot
once with the variables you care about, and each new run lands on the same axes.

### Typical end-to-end: sweep → compare
```bash
# 1. sweep 4 runs (see the worked example in §4) with labels d=0.1..2.0
# 2. open the comparison plot on the variable of interest
post '{"type":"ExecuteCommand","command":"NewPlotPanel","params":{"title":"Damping sweep","signals":["x"],"source":0}}'
# 3. confirm the runs landed, then screenshot for the human
post '{"type":"ExecuteCommand","command":"ListRuns","params":{}}'
curl -s -X POST $API -H "Content-Type: application/json" \
  -d '{"type":"ExecuteCommand","command":"CaptureScreenshot","params":{}}' -o /tmp/sweep.png   # then Read the PNG
```

### Numbers vs pixels
- **Analysis / assertions → `GetExperimentResult`** (§5). Raw `times`+`series`;
  compare runs by fetching each `experiment_id` and diffing arrays. Never scrape
  a plot widget for values.
- **Show the human → `CaptureScreenshot`** (needs the UI build, not `--no-ui`).
- **Export → CSV**: the GUI's per-panel CSV export mirrors `GetExperimentResult`;
  for scripted export just persist the `GetExperimentResult` JSON yourself.

## 7. Command & query catalog

**Discovery / docs**
| command | params | returns / effect |
|---|---|---|
| `Ping` | `{}` | readiness check |
| `CreateNewScratchModel` | `{source, name}` | create a Modelica Editor document and return its exact `doc_id` |
| `ListBundled` | `{}` | embedded example models (`bundled://` URIs) |
| `FindModel` | `{query, limit?}` | fuzzy search examples/Twin/source libraries/open docs → URIs |
| `Open` | `{uri}` | open bundled/source-library/path/mem into a tab |
| `ListOpenDocuments` | `{}` | `doc_id, title, kind, origin, dirty, active` per tab |
| `DescribeModel` | `{doc, class?}` | AST: components, connections, inputs, parameters, outputs and scoped `scalar_type` / `has_array_dimensions` facts (pre-compile) |
| `CompileStatus` | `{doc}` | `state, ast_parsed, candidates, picker_pending, drilled_in_class` |
| `GetDiagnostics` | exactly one of `{doc_id}` or `{scope}` | shared parser/compiler/lint diagnostics; poll `complete`, then read channel states, stable codes, source locations, and suggestions. `scope` is `loaded_stages` or `twin` |
| `ListCompileCandidates` | `{doc}` | `{candidates:[{qualified,short}]}` — the picker choices |

**Compile & run**
| command | params | effect |
|---|---|---|
| `CompileModel` | `{doc_id, class?, force?, resume_after_compile?}` | terminal result after initialized session installation; paused unless resume requested |
| `SetModelicaParameter` | `{entity, key, value}` | checked edit of the selected participant's mutable source parameter; terminal success after exact replacement installation |
| `RunActiveModel` | `{doc_id, class?}` | resume a clean target or complete after checked compilation/initialization; an ambiguous document without `class` rejects with its candidates |
| `PauseActiveModel` / `ResumeActiveModel` / `ResetActiveModel` | `{doc_id}` | checked live stepping control with terminal outcomes; Reset rejects a scene participant |
| `RestartActiveModel` | `{doc_id}` | checked reset t=0 and running intent; terminal outcome after replacement installation; rejects a scene participant |
| `FastRunActiveModel` | `{doc, class?, t_end?, dt?, n_intervals?, tolerance?, solver?, h0?}` | window verb; draft bounds, then sends `RunExperiment` |
| `RunExperiment` | `{doc, class?, overrides[], inputs[], t_start?, t_end?, dt?, n_intervals?, tolerance?, solver?, h0?, label?}` | dispatch a batch run; acknowledgement returns exact `experiment_id` |
| `SetModelInput` | `{doc_id, target_gid?, name, value, producer_id?}` | select an editor model by `doc_id` or a live Twin participant by `target_gid`; live API, direct typed, and actorless Rhai callers need a stable nonzero `producer_id` |
| `CompileFromView` | `{doc_id, class?, run}` | window gesture: the view's drill pin, the shared drilled class or the class picker, then `CompileModel`/`RunActiveModel`; automation sends those directly |
| `ConfirmClassPicker` | `{qualified?, cancel?}` | answers the open class picker; a class it does not offer is refused |
| `OpenFastRunSetup` | `{doc_id}` | asks for the run setup in a dialog, then sends `FastRunActiveModel` |

**Results & viz**
| command | params | returns / effect |
|---|---|---|
| `SnapshotVariables` | `{doc_id, names?}` | one-shot live `{t, parameters, inputs, variables, metadata}` |
| `ListRuns` | `{doc?}` | experiment rows (newest first) |
| `RunStatus` | `{experiment_id}` | one run's progress/terminal state |
| `GetExperimentResult` | `{experiment_id? \| doc, variables?, max_points?}` | full trajectory `{times, series}` |
| `CancelExperiment` / `DeleteExperiment` / `RenameExperiment` | see §5 | run lifecycle |
| `NewPlotPanel` / `AddSignalToPlot` | see §6 | plotting |
| `CaptureScreenshot` | `{}` | raw PNG bytes (save `-o`, then Read) |

## 8. Gotchas

- **Direction-to-joint controller**: write the coordinate contract before
  changing equations: world direction, inverse mount frame, joint axes/order,
  and the mesh's physical boresight. A compiling model or its own zero error is
  insufficient; inspect the live direction inputs, setpoints, measured joint
  angles, and rendered mechanism after a full scene reload.

- **Missing `params`** → silent no-op. Always send `"params":{}`.
- **Multi-class file** → `CompileModel`/`RunActiveModel` need `class`. Without it, a
  file with several candidates and no single preferred one is rejected with
  the candidates. Call `ListCompileCandidates` first, pass the short or qualified name.
- **Fire before parse** → `no compilable top-level class`. Poll `CompileStatus`
  until `ast_parsed:true` before compiling/running a just-opened doc.
- **`GetExperimentResult` errors** unless the run has a completed result.
  Check `ListRuns` state first; a big sweep runs async.
- **Unified opening**: prefer `Open{uri}`. `OpenClass` resolves a Modelica
  class through the source-aware document/library path; `OpenFile` resolves a
  filesystem URI or registered `.mo` asset URI. Registered assets admit their
  stable identity through `load_source_uri` before `SchemeRegistry` resolves
  the captured load address on the file worker; the engine's
  `LoadModelicaDocument` installs the result and announces
  `ModelicaDocumentLoaded`. Twin source opens must retain that exact admitted
  Twin lifetime. Use `OpenModelicaSource` for an attached
  USD program's source URI and exact `info:sourceAsset:subIdentifier`; the same
  class selection drives standalone USD co-simulation.
- **File lifetime**: native file opens pin canonical local/replicated root ownership
  before installation; browser mounted files read OPFS, while picker/private saves
  have Application lifetime. Closing the admitted owner retires file work even
  when the source remains in the editor registry. Dirty source cannot transfer
  owners through a path reopen; save or close it before a clean explicit reopen.
  Alias reopens resolve source and resident identities on the file worker. Their
  captured owner/generation must still match at install, so a late read cannot
  replace a concurrently changed or newly installed different-owner source.
- **Browser imports and saves**: shared picker results carry request-owned bytes
  into the existing asynchronous file-load pipeline; same-name picks create
  distinct pathless Application documents. Browser Save marks the document saved
  only after download admission succeeds. Verify cancellation/read failure,
  same-name overlapping reads and App teardown through the shared picker browser
  tests; see the [picker owner contract](../../docs/crates-index.md).
- **Portable Twin saves**: Save All and Save As Twin preflight generated filenames
  with the shared `lunco-assets-path` component validator before any save or manifest
  command. Reserved device names (even with `.mo`), final dots/spaces and forbidden
  characters reject visibly; no replacement filename hides invalid state. Rename
  uses lossless command paths and confines the actual source parent through Storage.
  Verify name algebra with the asset-path tests and source scope through the authored
  `modelica_save_all_scope.rhai` production gate; these prove different boundaries.
- **Complete result admission**: finite ordered times, matching series/metadata
  lengths, and finite values are required before a trajectory is marked Done.
  `experiments.result_limits` supplies the shared budgets; defaults are 8,000,000
  scalar values and 256 MiB artifact bytes. Failed runs retain their diagnostic
  without publishing a trajectory. A malformed optional artifact warns without
  replacing a valid runtime result.
  Native and browser Fast Runs capture the same limits at admission. Actual
  lowered output dimensions and the requested grid are checked before batch
  trajectory allocation; event samples also consume the scoped recorder budget.
  Stored and queried results retain all checked event samples, including both
  sides of a discontinuity. Exercise `modelica_batch_events.rhai` to verify
  off-grid reinitializations independently of plot decimation.
  Exercise `modelica_output_budget.rhai` with the documented default value cap
  and `max_parallel=1` to prove visible rejection and valid successor completion.
- **Durable batch history**: completed Twin-owned results persist asynchronously
  with their immutable definition and actual compiler source CID. Application
  runs have no Twin destination. Inspect `source_cid` and `restored_history` in
  `GetExperimentResult`; an archived result never claims the currently edited
  source or starts playback. Parsed-only contributing libraries without source
  bytes warn that persistence is unavailable while the run remains valid.
  Prepare fresh seed/restore sessions with `CreateTwin` around an API-authored
  scene and `OpenTwin` on the saved Twin respectively. Launch
  `modelica_artifact_history.rhai` with the active Twin owner and verify the UUID
  artifact is durable before stopping seed. Scratch-source closure cancels live
  work and retains completed history. Include
  a corrupt optional artifact and changed same-name source; history must retain
  its original CID and values. See the [artifact owner contract](../../docs/architecture/25-experiments.md#durable-completed-history).
- **Lint generations**: lint findings belong to the captured source generation,
  while parser readiness follows that generation’s syntax cache. A stale parser
  channel remains pending; an older lint completion cannot publish as current.
  `modelica_lint.rhai` checks the shared diagnostic channels and source identity.
- **File diagnostics**: `GetFile` acknowledges asynchronous read admission. It
  uses the same captured native/OPFS source path as document opens; inspect its
  log text or structured read-error diagnostic. Closing the admitted Twin or
  replicated lifetime retires the pending request before publication.
- **Live ≠ batch**: `SnapshotVariables` reads the *live* stepping model;
  `GetExperimentResult` reads a *stored batch run*. They are different objects.
- **Blank plot/diagram in `luncosim`** → the Modelica perspective
  isn't active. `ActivatePerspective{"id":"modelica_analyze"}` before capturing
  (§0). In `lunica` it's already the whole app. Commands/results don't need it —
  only the visible panels do.
- **Don't restart to "start clean"** — drive the API to add the state you need.
- **MCP parity**: when the MCP bridge is available or the user asks for it,
  every command above maps to an `mcp__lunco__*` tool (`compile_model`,
  `run_scenario`→rhai only, `set_input`, `snapshot_variables`, `read_ports`,
  `describe_model`, `find_model`, `open_uri`, `list_bundled`,
  `list_open_documents`). Batch experiment verbs
  (`RunExperiment`/`ListRuns`/`GetExperimentResult`) have **no dedicated MCP
  tool** — use curl (or the generic `mcp__lunco__execute_command`).

### Solar generation and charging

Use the reusable `components/power/solar_panel.usda` probe and Sun-direction
connections. A generated assembly exposes `target_mount_x/y/z` boundary inputs
from the panel's `Environment.outputs:sun_direction_*` source; inherit the panel's
input wiring. Keep `parameters:area` as a parameter and author only inputs that
the current Modelica source declares.

Observe delivered power together with generated current and shared terminal
voltage. The panel's public voltage/current/available-power channels target its
physical USD prim and resolve through the generated participant. Bus voltage can
remain positive at night while solar current is zero. To verify charging, use an
owned session with a temporary partly discharged battery and observe SOC rising;
a full pack cannot rise above 100%. Do not persist diagnostic battery overrides.

### Omitted library inputs

Omitted inputs retain the owning Modelica library's defaults, including nested
components in generated USD networks. Explicit authored inputs take precedence.
The worker's initialized solver observation supplies runtime readback; do not
copy defaults into each Twin to compensate for a lifecycle bridge replacing
unbound slots with zero. Verify after advancing physics, not only at compile time.

Rumoca owns these defaults as qualified DAE input initialization expressions;
internal and connected bindings remain equation-owned. Verify class and instance
isolation, override, reset, batch execution, and invalid-default diagnostics with
`modelica_scoped_input_defaults.rhai` in an owned production session.

Run the focused production regression after building the normal `luncosim`:

```sh
LUNCOSIM_BIN=target/debug/luncosim LUNCOSIM_EPHEMERAL_SETTINGS=1 \
LUNCOSIM_ISOLATED_RUN=1 python3 scripts/api/run_editor_scene_test.py \
  --port 4261 --timeout 90 --scene scenes/fixtures/usd_query_api/site.usda \
  --scenario lunco://scenarios/tests/modelica_scoped_input_defaults.rhai \
  --log target/modelica-scoped-input-defaults.log
```

The fixture admits a Twin owner; the runner attaches the observer to that owner,
requires a real Rhai verdict, then verifies API Exit and port release.

Modelica index warming reads `LUNCOSIM_WARM_DIRS` as the operating system's
path list: colon-separated on Unix and semicolon-separated on Windows, so
Windows drive letters remain intact. Shipped package roots use the fallible
asset-library resolver; root failures are reported before admitting sources.
USD participant/network source loads use the stage's prepared typed load
address, retaining literal filenames and native reference admission during
initial load and parameter recompilation.
Program format selection preserves `#` in named/native filenames; HTTP source
URLs use their path component when selecting the executor.
Twin Modelica directories may use `.` to designate the admitted Twin root;
the directory resolver preserves this manifest semantic without permitting
parent traversal or using it as a concrete file address.

For causal USD models, prepare the exact checked scalar interface before waiting
for connected samples. USD admission batches the required source roots and
waits for their operations to settle; the worker then compiles the authored
binding intent without constructing a solver. Interface and initialization results share one scene-owned preparation
mailbox; source, session, generation and library-cohort receipts fence publication.
Live construction reuses that checked artifact and its exact binding intent.
Acyclic inputs initialize from finite producer samples; feedback uses a bounded
initialization-only worker job followed by live-participant certification.
Initialization-only and batch compilation use the checked DAE and bindings. Live
and interface requests project parameter edit metadata from the same source
context, including when they reuse a numerical artifact.

A readable Modelica constant, input or parameter is not a directional output port. Native
outputs remain with their registered owners, including when a Modelica input on
the same entity has the same name. Diagnose a stalled certificate through exact
port ownership and samples, not just successful solver construction. Native
initial algebraic relations remain typed owner facts. Coupled state admission
constrains only compiler-owned free initial coordinates and preserves the
original residual checks. Exact identity, duplicates and domains are validated
before bit-identical constraints normalize to no change. Unsupported hybrid or
history features reject nonredundant state constraints; ordinary initialization
and matching coordinates still undergo post-initialization certification. This
is not general hybrid-state transfer or a start-value override.

See [coupled initial admission](../../docs/architecture/20-domain-modelica.md#coupled-initial-admission)
for the owner contracts. External environment sources enter acausal collections
through explicit network boundary inputs. Input binding replacements use valid
whole-aggregate modifiers from checked shape and scalar order; partial arrays
require checked static declaration defaults, never starts or fabricated zeros.
Numeric parameters travel separately as exact qualified compiler overrides.
Standard USD scalar-port authoring cannot name indexed scalars; the
`modelica_initialization_arrays.rhai` gate exercises the shipped source policy
with typed aggregate facts rather than authoring invalid USD property names.

Verify connected initialization through both production scenes on a free owned
port, using the already-built production binary:

```sh
"$LUNCOSIM_BIN" test --api 4275 --scene scenes/tests/modelica_initialization_network.usda --max-ticks 300 --readiness-timeout 100
"$LUNCOSIM_BIN" test --api 4275 --scene scenes/tests/modelica_initialization_failure.usda --max-ticks 300 --readiness-timeout 100
```

The first requires a real Rhai verdict and solved participant outputs. The second
requires the exact terminal `modelica-initialization-failed` fault and a surviving
process. Omitted `lunco:program:communicationPeriod` exchanges on each simulation
tick at the live rate. Author a longer period, a whole number of ticks at the
rate in force, only for intentional multirate exchange; outputs are held between those declared points. The worker applies
the complete ordered input vector as one atomic solver transaction. Each interval
retains the inputs sampled at its start coordinate, including across intervening
physics ticks for slower participants. `ReadModelicaStepSamples` reports those
same inputs and interval coordinates. Pause preserves a pending interval;
replacement compilation drains it before changing session. Reset requires a
settled boundary; terminal worker failure retires the interval visibly.

Input rejection and invalid solver observations stop the affected participant
with a `modelica-step-failed` runtime fault. Check this boundary through the
production negative gate:

```sh
"$LUNCOSIM_BIN" test --scene assets/scenes/tests/modelica_observation_failure.usda \
  --max-ticks 120 --threads 1 --api 4261
```

Use an explicit free port owned by the task. A passing gate requires the declared
terminal fault; advancing past the invalid observation fails the authored verdict.

`modelica_controller_inputs.rhai` accepts the exact authored DescentGuidance
source snapshot in `RunScenarioAsset.params` (`source` and
`source_uri: "lunco://models/DescentGuidance.mo"`). It checks sensor feedback,
current gain initialization, paused input changes, and the authority gate.
Reset admits current values even when the worker has not stepped after a write.
It requires an idle compiled participant and retains the installed source and
class lease. The worker prepares the retained immutable checked DAE with the
current initialization inputs and solver plan, without consulting mutable
compiler libraries. Initialization and the published input snapshot must use
the same admitted values. Await its terminal command result: submission is
pending until the matching rebuilt session is installed or rejected. Busy,
uncompiled or retired targets reject before installed state changes. Internal compile/reset results
remain available with `ui+scripting` even when the transport API feature is off.

Tune a document-backed participant through `SetModelicaParameter`, using its
stable entity id and exact parameter key. Compile the current source first,
then await its terminal `command_result` before another edit. The owner rejects
busy, read-only, stale, protected, final, unknown, type-invalid and out-of-range
edits before changing source or replacing a live session. Integer values must
be integral and within their checked scalar range. The parameter inventory uses
Rumoca's initialized values, including expressions and inherited declarations.
A USD participant without an editable Modelica document
rejects this command; edit the parameter at its authored USD owner instead.
Replacement reinitializes the selected class with current inputs and retained
sibling sources and instance overrides. It does not transfer continuous state.
Use `modelica_parameter_contracts.rhai` with a compiled standalone USD
`InitialFeedback` participant supplied as `params.no_document_entity` to check
positive edits, exact class identity and the negative ownership boundary.
Run that scenario in a windowed production session: its scratch-document
`CompileModel` command belongs to the workbench. `SetModelicaParameter` itself
is available in the headless core. Document-created participants receive stable
entity ids through shared session identity admission and can be resolved by
their compiled class name with `find`.

Run `scripts/api/test_simulation_core_second_pass.py --case modelica-lifecycle`
with `LUNCOSIM_BIN` set to the production binary for the windowed lifecycle gate.
It covers exact selected classes, sibling-source freshness, initialized numeric
parameters, typed edit rejection before mutation, and checked editing after
compiled artifact reuse. Query `CompileStatus` for public activity facts; worker
in-flight fields intentionally remain outside component reflection.

Await `SaveDocument`, explicit-path `SaveAsDocument`, or their active-document
wrappers' command results before
assuming a native write or browser download was admitted. A native picker result
with `picker_requested: true` acknowledges the picker request; the follow-up save
owns actual write completion. A failed write leaves origin and saved-generation
state intact and reports `modelica-save-failed` in Recent Events. The native
lifecycle gate also checks Save As URI invalidation, failed writes, and saving
the subsequently edited source.
Active wrappers capture their target and source lease at admission, retain the
original command identity and producer origin, and delegate to the same save
owner. Changing the active tab cannot retarget an admitted save.

`SnapshotVariables.metadata` carries checked scalar `unit`, `description`,
`minimum`, and `maximum` facts for the installed component, using the same
optional `names` filter as values. Input sliders use those compiled bounds.
`GetExperimentResult.metadata` returns the units and descriptions compiled for
that run, using the same `variables` filter as its series. Draft edits and later
runs cannot change those retained facts. `modelica_run_metadata.rhai` exercises
this contract through production runs; version 2 completed-history artifacts
retain the same facts across persistence.

For authoring type facts, use the engine's inheritance-merged declaration query.
Rumoca resolves alias causality and primitive/array types through the admitted
source context. Input/output suffixes never classify a declaration. Missing
class/type metadata must remain visible; do not substitute an empty input list.
Experiment editors use `parse_scalar_run_value` with the resolved primitive enum,
retain declaration defaults on omitted values, and reject invalid text before
changing the draft or dispatching a run. `modelica_type_prefixes.rhai` is the
production authoring gate for signal aliases, record-name negatives and alias
array dimensions.

Modelica draft reparsing is paced by that document's source-edit timestamp and
bounded worker admission. API edits waive the typing debounce; unrelated UI
activity cannot block parsing. `modelica_run_metadata.rhai` verifies that a
replacement draft compiles while earlier runs retain their checked facts.

For Modelica execution acceptance, run `modelica_execution_smoke.rhai` through the production scene runner. It checks inline equation execution, a dynamic trajectory, output units, and terminal rejection of an unresolved class without requiring an optional library. Test an installed library through its indexed source and normal compile/run path; do not make the generic execution gate depend on one library being present.

### Which library packages load

The runtime loads a library package for a model when the model, or a class in
its file, names the package in an `import`, an `extends`, a component type or a
dotted function call in a declaration, an equation or an algorithm, such as
`LunCo.Atmosphere.standardAtmosphere1976(h)`. Two limits remain:

- A constant read by its full name does not select its library. Import it.
- A call of two segments, such as `Medium.density(...)`, is read as a relative
  name and selects no library where another file can declare that name: the file
  has a `within` clause, or the class or one around it has an `extends` or an
  `import A.*`. Write the full path of three or more segments, or import the
  function. A call into the file's own top-level package counts at any length.

An authored `within` clause sets the compiler namespace; it does not itself
request an external source library. The Modelica AST adapter derives external
root names from Rumoca's parsed `StoredDefinition` and `Name` facts through
`lunco-modelica-ast::source_dependencies::required_source_roots`; the pinned
Rumoca revision does not expose a source-root dependency query. The same
stateless result feeds compile admission and diagram projection, then the shared
source-root registry loads missing roots before compilation. Do not infer roots
from type strings or make root selection depend on previously loaded scenes.

For documentation/Bitmap resources, use the admitted package URI and the shared
asset resource path. Scheme matching is case-insensitive; percent-encode standard
URI components. A nested package keeps its qualified resource directory even when
stored in its parent's `.mo` file. `OpenAssetResource { uri }` opens the common
preview and displays pending/missing/invalid outcomes. Verify the rendered result
in an owned windowed session; compiler or byte-read success alone does not prove
an image was displayed. Do not derive a resource path from the source cache or
from the component palette, which does not enumerate package declarations.

An editor view inside an admitted directory must retain that directory owner.
Its current parsed generation overlays only its source file; sibling-file
members remain admitted. Pending/invalid parses reject resource requests.
Saving commits those facts even during an in-flight source-root admission;
closing drops the unsaved overlay while preserving the saved directory facts.
Use the shared resource acceptance driver to cover edit, save, close and parse
recovery, together with directed screenshots in the owned production session.

Native file/folder renames relocate source and package provenance at that same
owner, fence pre-rename admission and reload affected disk roots on the existing
worker after the automatic class/save transaction. Exercise
`scripts/api/test_asset_resource_renames.py` for open/closed directory moves,
file rename/save/close/reopen, retired declarations and a missing resource.

`show_latest_value:true` adds the last measured value for a single displayed
trace, with its unit, in the chart. It uses the actual series endpoint; multiple
traces omit that readout to avoid assigning one number to several quantities.
For live presentation, combine it with `time_window_s:5`.

Canvas navigation commands compose against their destinations: `SetZoom`
preserves a pending pan/focus target, and `PanCanvas` preserves the requested
zoom. For a repeatable model insert, focus the document, finish its opening
and projection, select the view, then issue `FocusComponent` and `SetZoom`.
Inspect the resulting frame before accepting the take; cadence receipts do not
prove that the model was framed correctly.
