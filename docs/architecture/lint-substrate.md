# Lint substrate — facts in Rust, rules in policy

> Status: Active · Audience: contributors adding lint facts or authoring lint rules

Substrate `crates/lunco-lint`; USD facts
`crates/lunco-usd-avian-lint/src/lib.rs`; rules `assets/scripting/policy/lint_usd.rhai`;
entry points `RunLint` (live scene), `ValidateAsset` (file), and `ValidateTwin`
(Twin-wide resolver pre-flight).

## What it is for

Some authoring mistakes have no symptom. In July 2026 every rover in the luncosim
lost all four drive motors on the first physics step:
`components/mobility/motor.usda` applied `PhysicsRigidBodyAPI`, the motors were
children of the chassis body, and no joint named them — so each was a separate,
free, collider-less body that fell through the hull and was left on the regolith.
The rovers still drove, still steered, still hit their authored top speed. Every
parity gate stayed green. The bug was found in a screenshot.

That is the class this substrate exists for: **wrong in the authoring, invisible
in the simulation.** A runtime test can only catch it by simulating the exact
situation; a lint catches it by reading what was written.

## The split

| Layer | Where | Why there |
|---|---|---|
| **Facts** | Rust, in the crate that owns the subject (`lunco_usd_avian` for standard joints, `lunco_usd_sim` for gear drives, `lunco_modelica_ast` for Rumoca AST facts) | Only the owning projection or parser can answer its subject questions. Each owner supplies the fields its runtime reader actually consumes, and the command layer composes them into one fact map |
| **Rules** | rhai policy, `assets/scripting/policy/lint_<domain>.rhai` | A rule that needs a rebuild is a rule nobody writes, tunes, or silences. These are editable against a **running** sim |
| **Findings** | `lunco_lint::LintReport` for mounted-stage and Twin passes; `lunco_doc_bevy::DocumentDiagnostics` for explicit documents | Reports stay scoped to the stage/document that was actually analyzed |

`lunco-lint` is substrate: it knows what a finding is and how a domain asks
policy for one. It knows nothing about USD, rhai or Modelica.

Modelica source-editor diagnostics from Rumoca's maintained `rumoca-tool-lint`
are a separate parser-facing service. `ModelicaLintPlugin` runs that source
linter asynchronously for open document generations and publishes its findings
to `DocumentDiagnostics`; the workbench and `GetDiagnostics` read that shared
report. It does not run the authored `lint.modelica` policy or replace explicit
`ValidateAsset`/`RunLint` checks.

## One linter per domain

Domains are separate because their subjects, vocabulary and audiences are
separate — one giant rule file is read by no one:

```
domain "usd"      → hook `lint.usd`      → assets/scripting/policy/lint_usd.rhai
domain "rhai"     → hook `lint.rhai`     → assets/scripting/policy/lint_rhai.rhai
domain "modelica" → hook `lint.modelica` → assets/scripting/policy/lint_modelica.rhai
domain "sysml"    → hook `lint.sysml`    → assets/scripting/policy/lint_sysml.rhai
domain "twin"     → hook `lint.twin`     → assets/scripting/policy/lint_twin.rhai
domain "physics"  → hook `lint.physics`  → assets/scripting/policy/lint_physics.rhai
domain "runtime_ui" → hook `lint.runtime_ui` → assets/scripting/policy/lint_runtime_ui.rhai
```

The authored `lint.rhai` policy rejects behavior that branches on the Rust
build profile (`is_debug()` or `debug_assertions`). Runtime behavior must use
the authored audience contract (`is_unattended()`), so this rule is replaceable
Rhai policy rather than a tutorial-specific Rust scan. The negative fixture and
`rhai_lint_policy` scene test exercise it through `ValidateAsset`.

A domain is just a name: `lunco_lint::run_lint(hooks, domain, facts)` invokes
`lint.<domain>` in the given App registry and parses the findings. **No policy registered ⇒ no findings**,
so an app built without scripting behaves exactly as before. The USD domain is
wired end to end; `modelica` facts come from the pure `lunco-modelica-ast`
parse/extraction boundary, and `sysml` facts come from the pure
`lunco-sysml-ast` semantic projection. `ValidateAsset` supplies the shared
file facts and applies the corresponding policy. Both policies derive findings
from AST-backed facts in Rhai, so changing a rule does not rebuild the parser
crate. Rust does not scan source for lint keywords; it only projects evidence
the owning parser already produced.

### The policy contract

```rhai
fn lint_usd(facts) -> [ #{ rule, severity, subject, message }, … ]
```

`severity` is `"error" | "warn" | "info"`; anything else reads as `warn` — a typo
in a rule must not silently delete the finding it was written to raise. A policy
fault or invalid result shape produces an explicit error finding, so validation
cannot report a clean result when linting did not run. The finding is
diagnostic: it does not prevent the scene from loading.

Write a rule as a method of the facts: `fn my_rule() { for b in this.bodies … }`,
called as `facts.my_rule()` in `lint_usd` and `this.helper(x)` from another rule.
Rhai copies an argument of a script function and passes `this` by reference. The
facts of a large scene take tens of milliseconds to copy, so a helper that takes
`facts` and runs once per prim makes the check quadratic in the size of the scene.
Look a prim up with `this.prim_at[path]` (`()` when it is absent), not with a loop
over `this.prims`, which copies the list.

### What the USD rules see

```
facts.bodies[]  #{ path, type, kinematic, simulated, collider, subtree_collider,
                   host_body, jointed }
facts.joints[]  #{ path, type, bodies[], resolved_bodies[], missing[] }
facts.vehicle_parts[] #{ path, type, vehicle, body, purpose, collision_api,
                         collision_state, wheel_projector, physical_wheel,
                         rigid_body_api, collision_attribute_authored,
                         render_excluded_by_proxy, visual_only, shape_valid,
                         contract }
facts.stage     #{ meters_per_unit_authored, meters_per_unit, fixed_hz,
                   step_rate_error, physics_substeps, physics_substeps_error,
                   substep_dt }
facts.drives[]  #{ path, joint_type, body0, body1, valid, realization,
                   stiffness, damping, max_force }
facts.armatures[] #{ path, joint_type, armature, valid, error }
facts.gear_drives[] #{ path, valid, realization, ratio, rest_offset,
                       target_velocity, stiffness, damping, max_force }
facts.prims[]   #{ path, type, parent, schemas[], attributes[],
                    connected_attributes[], connections[], reals,
                    direction_target_id, celestial_direction_id }  ← the GENERIC projection
facts.site_gravity_anchors[] #{ path, body_id, body_valid }
facts.celestial_bodies[] #{ path, body_id, body_id_valid }
facts.mass_inertia[] #{ path, diagonal_inertia_authored, principal_axes_authored }
facts.nested_gprims[] #{ path, type, ancestor, ancestor_type }
facts.model_kinds[] #{ path, kind, model_kind, in_model_hierarchy, parent,
                       parent_kind, parent_group_kind }
facts.unregistered_properties[] #{ path, name }
facts.prims[].connections[] #{ name, target_type, sources[] }
facts.prims[].connections[].sources[] #{ path, path_valid, prim_exists,
                                         property_exists, runtime_provider,
                                         runtime_provider_name, type }
facts.runtime_connections[] #{ subject, source, source_prim, source_property,
                               direction, port_name, provider, projected,
                               port_exists, pending }  // loaded RunLint only
facts.control_bindings[] #{ prim, intent, port, valid }
facts.collision_enabled_without_api[]  ordinary non-terrain, non-wheel paths
                                          authoring `physics:collisionEnabled=true`
                                          without `PhysicsCollisionAPI`; terrain
                                          and wheel realizations use dedicated
                                          owner-contract rules
```

`bodies`/`joints` are pre-chewed answers to the questions we already ask.
`stage` carries the fixed-step contract from `lunco-core`/`lunco-physics`; rules
must read it rather than hardcoding a substep count. The engine-wide contract is
Avian's eight substeps per 60 Hz fixed tick. Prismatic drives use Avian's native
constraint solve; there is no target-specific second joint solve in the
production path.
`drives` contains composed dimensional coefficients from the same typed USD
reader used by runtime projection. Native force and acceleration laws are
integrated implicitly at the owning Avian substep, so authored/computed mass
omission is not a stability lint error. The reader's `valid` fact uses the same
parameter validation as runtime admission. Rhai reports negative gains,
non-finite targets or gains, and negative or NaN force limits. Omitted limits
and explicit positive infinity retain the USD unlimited-force default.
`armatures` lists each authored `physxJoint:armature` in kg m^2 with the
runtime's own validation: a finite, non-negative value on a revolute joint.
`gear_drives` similarly comes from the canonical
`lunco-usd-sim-authoring` reader; its owner integrates valid coefficients
implicitly, without guessed asset-specific gain caps.
`prims` is the escape hatch that makes the rhai half real: a rule about a schema
nobody anticipated (`mass-outside-any-body` is the worked example) needs **no
Rust change**.

`prims` lists only prims that apply a schema or carry a connection.
`mass_inertia`, `nested_gprims`, `model_kinds` and `unregistered_properties`
answer questions about every prim, so each is a compact list of the prims its
question concerns. Shape types, kinds and declared property names come from the
composed stage's own schema registry. `prims[].reals` maps each authored real
scalar to its value, so a rule can compare parameters across wired prims.

`control_bindings` is a composed-stage projection from the same
`lunco_control_core::parse_user_intent` authority used by the loader. Rust supplies only
the authored binding, port text, and validity bit; `lint_usd.rhai` owns the
severity and message for an unknown intent. There is no second spelling table
for suggestions, so adding or removing a canonical intent cannot leave lint
policy accepting a stale name.

`vehicle_parts` is the composed collision contract for every renderable gprim
under a `kind = "assembly"` rigid-body root. `contract` is `collider` for a
supported enabled `PhysicsCollisionAPI` shape, `projector` for an owning
`PhysxVehicleWheelAPI`, and `visual-only` only when the part explicitly opts out
with `physics:collisionEnabled = false`, inherited `purpose = "guide"`, or
render geometry excluded by a body's `purpose = "proxy"` shape. An ordinary
renderable vehicle gprim with no one of those owners is an authoring error; the
fact is composed from the same purpose, schema, and collider builder used by
the Avian projection.

### Connection preflight has two evidence planes

The authored USD facts validate every source path that can be proven from the
composed stage. A missing source prim, missing authored property, invalid USD
property path, or declared type mismatch is an error at the consuming
property. The sink property may be newly created by a typed `SetConnection`;
the source must still resolve.

Some runtime owners publish scalar ports only after projection. Avian
body/joint/raycast state, environment probes, and compiled program surfaces are
therefore marked with `runtime_provider` instead of being faked as authored USD
attributes. On a loaded stage, `RunLint` performs the second check against the
live `PortRegistry`: the exact source name and direction must exist, otherwise
`connection-source-runtime-port-missing` is an error (or
`connection-source-runtime-port-pending` while the owner explicitly advertises
that its surface is still being installed). This catches a typo such as
`outputs:positon_x` without rejecting a real `outputs:position_x` body port.

`ValidateAsset` is intentionally file-only and cannot prove a dynamic runtime
name; its composed USD result remains useful for authored topology, while the
loaded-stage `RunLint` result is the acceptance gate before simulation. Both
planes are explicit—lint is not run on load or every physics tick.

### Projected port-owner diagnostics

The live `RunLint` path also projects the already resolved owners from the
shared `PortRegistry` into `runtime_port_collisions` facts. The authored
`lint.usd` rule emits a structured `error` finding with rule
`port-owner-collision` to `LintReport` (or the document-scoped report). It names
the composed entity, each owner's `inputs:`/`outputs:` property path and source,
and the actual registry precedence. Repeated inspection views from one owner
are deduplicated; different backends remain visible. Input, output, and
bidirectional collisions are reported on the ambiguous access side and make
the lint report fail. Resolve each collision at the authoring boundary before
relying on the ambiguous port.

The repair is made at the authoring boundary: one semantic public port name has
one authoritative owner. Rename or remove the duplicate (for example, use
`dock_release` for a separate actuator). Do not add a per-frame retry, fallback,
or vehicle-specific Rust input handler. Because projected runtime owners do not exist
in a file by themselves, this diagnostic is available from live `RunLint`, not
from `ValidateAsset`'s file-only preflight.

## Runtime query preparation

`lunco-scene-validation` owns one-shot preparation for `ValidateAsset`,
`ValidateTwin`, `ValidateSysml`, and single-file `AnalyzeSysml`. Initial typed
parameters admit one operation. Its `pending` result carries an `operation_id`;
poll the same query with only that ID. `ready` carries the actual report and
read-source revisions; `failed` carries a terminal diagnostic. Terminal results
are consumed once. Unknown, consumed, and retired IDs reject; there is no
name-only result cache or automatic retry.

Logical sources use the registered asset reader and the shared USD closure
owner. Native file ingress uses captured `FileDocumentAdmission::read_bounded`.
Native USD files inside the admitted Twin retain its `TwinReadScope`; native
Twin-directory validation uses its explicit declared source scope. Read revisions
keep authored logical Twin identities. Registered-reader revisions resolve those
identities against the captured origin and retain exact load authorities for
publication checks. A logical source name is never looked up as a mount lease,
and a retired origin cannot bind to a reopened Twin with the same source name.
Public Twin root and file URIs name stable logical source identities. Admission
resolves that identity through `TwinRoots::mounted_authority_for_logical` once;
the prepared source and publication fence retain the resulting private mount.
File reads replace the public source identity with that captured load authority
at the registered-reader boundary; the report still echoes the public path.
Twin `RunLint` checks its captured mount before admitting that same public source
identity. A raw private mount is not an alternate public root identity.
`QueryPreparationLimits` exposes the existing `StageClosureLimits`; queries read
serially by default. Twin preparation inspects one USD closure at a time and
releases its stage and layer bytes before the next source. It retains scoped
namespace facts, diagnostics and unique source revisions; conflicting content
for one revision identity rejects the preparation. Remaining source-byte
allowance accounts for retained Modelica text and bounds each transient USD
closure before dependency allocation. Shared dependencies are not retained and
charged repeatedly across scene recipes. USD crate bytes still
fail the current text-layer dependency inspector explicitly.

Native requests use `AsyncWorkAdmission::submit_transport`: temporary worker
occupancy leaves the operation pending in the shared bounded priority queue.
A full waiting queue rejects admission. The scoped request cancels its exact
queued incarnation on retirement; a dispatched worker checks the owner's lease
before reading sources and sends its typed result through a one-slot channel.
The shared permit lasts through running work and its unconsumed result, including
the retained Twin lint continuation. Retirement drops the result receiver, so
late immutable completions cannot publish. Publication checks
exact document runtime ownership, mount incarnation, indexed source input,
and policy identity; the report identifies the bytes actually read. Mounted
SysML validation captures the ready immutable analysis and requires that exact
analysis allocation to remain current at publication. A preparing, failed, or
missing source-set analysis rejects admission with its actual diagnostic.
`AnalyzeSysml` source-set observations expose the owner state as `pending`,
`ready`, `failed`, or `unprepared`. Only `ready` includes selected analysis facts;
`failed` and `unprepared` include their diagnostics, and an unknown or unmounted
source rejects the query. Callers may observe `pending` until the source-set
snapshot is ready, then admit `ValidateSysml` once.
Preparation evaluates captured standalone lint registrations against immutable
facts with the caller's original typed execution context. Full SysML facts and
structural policy also run in that job. Twin preparation additionally prepares
the query's typed response off the World thread. Live Twin lint consumes those
same prepared diagnostics; publication remains serial and source-fenced. Browser
preparation reserves immediate shared capacity on Bevy's cooperative executor,
without an off-main CPU guarantee.
Native CLI and bounded native SysML constructors retain their synchronous
contract over the shared validators. Browser synchronous constructors require
an already-prepared exact mounted snapshot or reject visibly.

Mounted SysML source-set queries continue reading their revision-fenced analysis
snapshot directly. File callers must use preparation. Authored scenarios use
`lunco://scripting/tools/asset_preflight` to retain IDs and Ready reports in their
own state and run assertions once after preparation completes.

## Twin-wide namespace inspection

`RunLint { scope: "twin" }` and `ValidateTwin` share the read-only inspector in
`lunco-scene-validation::twin_lint`. It builds deterministic entries from the
active Twin's indexed files and existing resolver owners:

- Modelica declared classes are scoped to the manifest/discovered Modelica
  source root.
- USD files contribute only read errors: each one is composed to show that it
  can be. Prim paths are not entries, because composition gives each path of a
  stage to one prim, so they cannot collide.
- Rhai tool libraries are scoped to the active tool registry, including Twin
  `tools/*.rhai` modules and the Standard/Core/Application modules they can
  shadow. Twin-scoped live registrations are represented by the indexed Twin
  files and are not counted a second time as engine owners.
- WESL shader modules and other Twin assets use their containing directory as
  the resolver scope, so equal names in independent directories are legal.

Only entries with the same namespace, name, and resolution scope become a
collision. Every collision retains owner, source, domain, scope, and the
resolution rule. The inspector never renames files, chooses a silent winner,
or treats an unreadable source as an empty namespace.

`luncosim --validate <twin>` and the suite preflight compose the files and check
the scenes side by side, on up to 16 threads (`parallel.rs`); the report keeps
the order of the files. The `ValidateTwin` operation prepares one source at a time.

The default policy is a warning. CI can make collisions fail with `error`:

```rhai
cmd("RunLint", #{scope: "twin", policy: "warn"});
let preparation = query("ValidateTwin", #{path: "/work/rover-twin", policy: "error"});
// At the next caller-owned boundary, poll with only preparation.operation_id.
```

The equivalent HTTP/MCP calls use `ExecuteCommand` with `command` set to
`RunLint` or `ValidateTwin`. `RunLint` reads the active Workspace Twin;
`ValidateTwin` admits a current mounted Twin address on either platform or a
native directory/file URI, then uses the operation protocol above. Prepared
source-read failures fail its report; namespace collision severity remains
controlled by the authored policy.

`ValidateTwin` (not Twin `RunLint`) also validates every loadable scene of the Twin — the
`[usd] default_scene` plus each `.usda` matched by `[usd] scenes` (or the
default `scenes/**`/`sim/scenes/**` globs) — exactly as `ValidateAsset`
validates one `.usda`: composition, wheel and program-parameter checks, and the
authored `lint.usd` policy. `report.scenes` holds one asset report per scene;
each scene error also enters `report.errors` as `scene <path>: …` and fails the
report. Layers outside the declared scenes are referenced content and are not
validated as scenes. The production gate is
`luncosim test --scene scenes/tests/twin_scene_validation/runner.usda`.

Twin `RunLint` captures its exact Workspace Twin, live mount, lint revision,
scene generation, and caller runtime context at dispatch. Its queued typed Ack
identifies the requested scope revision. The deferred admission boundary checks
those facts, then shares `QueryPreparations` tasks, permits, registered readers,
closure budgets, and publication fences with `ValidateTwin`; native and mounted
browser Twins use the same path. The command handler dispatches preparation;
source I/O, parsing, immutable Twin policy and result preparation stay in the task.
Native tasks use the shared bounded admission;
browser task execution remains cooperative on the page executor.

The private `PendingTwinLint` owner retains only the exact operation ID and
publication facts. The worker evaluates the common pure lint mechanism with
the captured scope, clock, registration and logical sequence. One serial
consumer applies its typed prepared diagnostics. `GetDiagnostics` carries the actual pending/ready/failed
scope; the queued Ack does not assert a completed lint result. Source failures
emit owner errors and fail the scope independently of collision severity.
Closing the exact Twin, changing its scene/mount/policy, or superseding the
scope cancels/discards the operation. A retired completion cannot update a newer
scope, and the permit remains held through serial result consumption.

Native CLI inspection keeps its bounded synchronous adapter. File composition
preserves available sibling content when a dependency is missing; the shared
Twin inspector exposes those dependency diagnostics as source errors, so a
partial stage cannot produce a successful Twin lint scope. Loaded-stage lint
remains available on both platforms.

## Explicit authoring/preflight only

Linting is something you **run**, not something that runs at you. A check firing
on every scene load, every physics tick, or on a background cadence trains its
reader to scroll past it and taxes play with an opinion about authoring. So:

```rhai
cmd("RunLint", #{});             // explicit; live checks are queued
query("GetDiagnostics", #{scope: "loaded_stages"});
                                // { complete, ok, errors, warnings, diagnostics[] }
cmd("RunLint", #{domain: "usd", doc_id: 7});
query("GetDiagnostics", #{doc_id: 7}); // includes per-producer generation and state
```

…and the same verb over HTTP/MCP (`{"type":"ExecuteCommand","command":"RunLint"}`).
After an authored change, the editor or launcher may issue the command again for
that selected stage; it is still an explicit lint run. There is no cadence,
background stage watcher, per-tick physics lint, or emergency clamp. `ValidateAsset`
applies the file-derived rules to one composed file; it cannot observe projected
runtime port owners. Automatic discovery may call loader-only preflight to hide
assets that cannot load, but it must not invoke authored lint policies. Stage/file policies
run only when a user explicitly invokes `RunLint`, `ValidateAsset`,
`ValidateSysml`, `ValidateTwin`, or the CLI validation command.
`GetDiagnostics` reports `complete:false` while its composed and live evidence
pass is pending; only a completed `ok:true` report is a clean acceptance
result. Status and revision are tracked independently for `loaded_stages` and
`twin`. The small native solver-profile producer uses its own `physics` scope.
The runtime connection facts are produced in Rust, while direction, pending
versus missing severity, and message text remain in the Rhai policy. Emergent contact/topology failures still require
the relevant behavioral test; a static lint must report "conditionally stable"
or "not certifiable" rather than claim a nonlinear assembled mechanism is safe.

Rules are hot-swappable at that same level:

```rhai
bind_policy("lint.usd", "lint_usd", my_rules_source);    // next RunLint obeys
unbind_policy("lint.usd");                                // remove the active implementation
```

## Change-driven solver-profile lint

`lunco-physics` owns the live native `SubstepCount`, the default of eight and the
supported range 1–64, and the count a scene authors with
`lunco:physics:substeps`. A live count above the scene's own remains allowed. The owner
publishes `PhysicsSolverConfigurationChanged` after an actual configuration
change; writing the same value does not publish again.

`lunco-scene-validation::physics_lint` consumes that event and invokes
`lint.physics` with typed integer facts `{substeps, standard_substeps}`, where the
standard is the count the scene authors or the default, and the
contact facts described below. The
startup-installed application policy chooses the threshold, severity and wording.
The execution context is Application / Lifecycle / Event; it does not inherit a
Twin simulation clock. Explicit `RunLint` preserves the command caller's typed
execution context through the same consumer; document-scoped physics requests
reject instead of inspecting an unrelated live solver. The hook is optional in hosts without scripting; hook
failures and malformed decisions use the shared lint error semantics.

The shipped rule `physics-substeps-above-standard` emits an **error-level
advisory** describing a potential performance issue. This finding changes no
solver state and raises no runtime fault. The same result is stored in
`LintReport` and emitted as `physics.solver-profile` status telemetry. The native
StatusBus consumes its severity/message into Recent Events. An unchanged finding
does not emit again. Restoring eight clears the current diagnostic; Recent
Events retains the historical report.

The producer wakes on owner changes, policy-generation changes, and scene-cache
reset. It never traverses the stage. Policy runs only when a limit is crossed, not on every simulation tick. Its cache
uses the shared scene lifecycle so a retired Twin cannot retain current findings.
`RunLint {domain: "physics"}` invokes this same consumer explicitly;
`GetDiagnostics {scope: "physics"}` reads its current report. A host without the
native physics owner reports a failed scope with an explicit availability reason;
it cannot report a clean physics lint. Full stage lint remains explicit.
Production verification is
`scripts/api/test_physics_solver_profile.py`: authored Rhai checks 16/64 remain
enabled and non-faulting, eight clears findings, repeated writes do not spam,
and out-of-range inputs are rejected without changing the admitted setting.

## Live contact-penetration lint

`lunco-physics::contact_limit` reads the native contact graph after every admitted
physics step and compares the deepest point of each touching body pair with its
limit. Entering and leaving a violation wakes the same `physics_lint` consumer,
which passes `facts.contacts[]` to `lint.physics`:

```
#{ body0, body1, penetration_m, peak_m, limit_m, authored, ended,
   approach_speed_mps, substep_s }
```

`penetration_m` is the value when the contact first exceeded its limit; `peak_m`
is the deepest value while it stayed over. Entries are latched until they are
read, so a one-tick peak is still reported. A contact clears at 80 % of its limit
and is then reported once more with `ended` set and its final peak.

A discrete solver cannot keep penetration below about one substep of travel at the
approach speed. The default rule therefore reports depth up to
`max(limit, 1.5 × approach_speed_mps × substep_s)` as information about the impact
and depth beyond it as a warning. A 300 m/s crash test reads as an impact; a leg
that sinks 50 mm at 7 m/s is still a warning.

| Scope | How to change it |
|---|---|
| Object or assembly | apply `LunCoContactLimitAPI` and author `lunco:contact:maxPenetration` (metres) |
| Twin or scene | author the same API on the scene root; the nearest authored ancestor applies |
| Rules, severity, silencing | replace `lint.physics` in the Twin's policy manifest |
| Nothing authored | `DEFAULT_CONTACT_PENETRATION_LIMIT_M`, 5 mm |
| Applies to | touching pairs with a dynamic body: two rigid bodies, or a body and a collider that has none (static). A pair of kinematic and static bodies is not measured, because the solver does not resolve it |

When both bodies have an authored limit, the stricter one applies. A missing,
non-positive or non-finite value is an error and installs no limit. Each new finding
is emitted as `physics.contact-penetration` and reaches Recent Events. The lint
changes no contact, body or clock. Production verification is
`assets/scenes/tests/contact_penetration_lint.usda`.

## Two entry points, one rule set

| | Subject | Reached by |
|---|---|---|
| `RunLint` | every **loaded** stage — including runtime spawns and edits no file describes; with `doc_id`, one synchronized Editor document | `cmd`/HTTP/MCP |
| `ValidateAsset` | one **file**, composed pre-flight as a file of the Twin with the nearest `twin.toml` above it | `luncosim --validate <path>`, HTTP query |
| `ValidateTwin` | one explicit Twin folder and its resolver closure | HTTP query / Rhai `query` |

Both hand the policy the **same file-derived facts in the same shape**.
`RunLint` additionally inspects the live projected `PortRegistry`, because only
that path can see runtime owners that came from composed Modelica, USD, physics,
device, or Rhai projections. `ValidateAsset` merges the domain facts at top level
for exactly that reason: nest them and `facts.bodies` becomes
`facts.subject.bodies`, every rule matches nothing, and a broken file gets a
clean bill of health. That happened once and is now pinned by a test. A
file-only validation cannot report a runtime-owner collision it cannot observe.

`ValidateAsset`'s own per-extension checks are unchanged and are a different
tier: they are what the **loader** would refuse (parse, compose, `WheelParams`),
compiled because they are the loader's own code paths. Lint findings are what is
merely **wrong** — `error` severities join `errors`, everything else joins
`warnings`.

## The shipped USD rules

| Rule | Severity | Says |
|---|---|---|
| `nested-body-no-joint` | error | a body inside a body that no joint names — it will fall out of the vehicle. **The motor bug.** Exempt: disabled bodies, and `PhysxVehicleWheelAPI` wheels, which the drivetrain realizes (jointed in `physical`, raycast-driven in `raycast`) |
| `mass-without-collider` | error | a prim under a body authors a non-zero `physics:mass` but has no enabled collider at or beneath it. UsdPhysics counts only enabled colliders toward a body's mass, so the mass is absent. Exempt: a body that authors its own total mass (it overrides its subtree) and a `LunCoMassContributionAPI` point mass. Reads the `mass_parts` fact. Test: `scenes/tests/mass_without_collider_lint.usda`. |
| `mass-contribution-with-collider` | error | a `LunCoMassContributionAPI` point mass contains enabled colliders. The point mass authors its own mass, inertia and centre of mass, so its colliders have no consistent share and the physics owner faults the body (`usd-rigid-body-mass-invalid`). Applies whatever the body authors. Reads `mass_parts.point_mass`. Test: `scenes/tests/mass_contribution_with_collider_lint.usda`. |
| `site-anchor-celestial-body-missing` | error | a scene with a simulated dynamic body has a site anchor whose ID matches no composed `LunCoCelestialBodyAPI`; compose the matching celestial system or use a non-anchored flat-gravity scene. The runtime reports the same code and holds physics. Test: `scenes/tests/site_gravity_missing_body.usda` |
| `site-anchor-body-invalid` | error | a scene with a simulated dynamic body has a site anchor with a zero, malformed, or non-integer body ID, so its celestial gravity source cannot be resolved |
| `joint-target-not-a-body` | error | `physics:body0/1` names a prim that resolves to **no body at all** — the joint is dropped at load and the mechanism is silently rigid. Naming a non-body that sits *under* a body is fine and is how every mounted mechanism attaches (below) |
| `joint-same-body` | error | Both endpoints resolve to one rigid body, including aliases under that body; native admission is refused |
| `collision-enabled-without-api` | error | ordinary non-terrain, non-wheel geometry authors `physics:collisionEnabled=true` without `PhysicsCollisionAPI`, so the USD-to-Avian reader ignores the intended solid shape |
| `raycast-wheel-collision-contract` | error | a query-only `PhysxVehicleWheelAPI` prim has a rigid body or enabled/malformed collision; explicitly disabled collision metadata is valid |
| `wheel-visual-contract` | error | a wheel has overlapping visible proxy/render geometry, multiple active render roots, an off-center render root, or a root that resets its wheel-local transform stack |
| `physical-wheel-collision-contract` | error | a standard revolute joint selects a `PhysxVehicleWheelAPI` prim as a physical wheel, but its authored rigid-body/collision contract is missing, disabled, malformed, or unsupported |
| `vehicle-part-collision-contract` | error | a non-wheel renderable gprim under an assembly body has no usable collider or explicit visual-only intent; unsupported enabled shapes are reported too |
| `connector-requires-network-root` | error | a `connectors:*.connect` **wire** authored outside every `CollectionAPI:components` scope — no compiler network owns it, so no `connect()` equation is generated and the pin solves as unconnected. A bare declaration is exempt (below) |
| `dynamic-body-no-collider` | warn | a simulated, non-kinematic body with no collider in its subtree — it cannot touch the world |
| `mass-outside-any-body` | warn | `PhysicsMassAPI` on a prim that is not a body and sits inside none — the mass reaches no solver |
| `inertia-principal-axes-unpaired` | warn | a `PhysicsMassAPI` prim authors only one of `physics:diagonalInertia` and `physics:principalAxes`. The moments are stated along the axes, so UsdPhysics needs both. Test: `scenes/tests/inertia_principal_axes_unpaired_lint.usda` |
| `shape-under-shape` | warn | a Gprim holds other shapes at any depth. Reported once per outer shape, on that shape. Test: `scenes/tests/shape_under_shape_lint.usda` |
| `light-stands-for-missing` | error | `lunco:light:standsFor` names a prim that is not in the stage. Test: `scenes/tests/light_stands_for_lint.usda`, for the next two rules too |
| `light-stands-for-not-a-volume` | error | `lunco:light:standsFor` names a prim whose material has no shader on `outputs:volume`, so the lamp would never be left out |
| `light-stands-for-ambiguous` | error | `lunco:light:standsFor` names more than one prim |
| `volume-light-not-a-volume` | error | `VolumeLightAPI` is on a prim whose material has no shader on `outputs:volume`. Test: `scenes/tests/volume_light_lint.usda`, for the next rule too |
| `volume-light-input-unread` | warn | a volume light authors a light input such as `inputs:intensity`; the emission of its material is the light |
| `shader-stage-refused` | error | the WESL shader does not fit the terminal of its material: a volume with its own `@fragment` or without `light_along`, or a surface that reads the scene's depth. The renderer refuses the same shaders. Test: `scenes/tests/shader_stage_lint.usda` |
| `air-not-on-root` | error | `LunCoAtmosphereAPI` is on a prim that is not the root of the scene, so nothing reads it. Test: `scenes/tests/sky_lint.usda`, for the next four rules too |
| `air-without-body` | error | a scene without a site applies `LunCoAtmosphereAPI` and names no body |
| `air-body-twice` | error | a scene with a site authors `lunco:atmosphere:body` too |
| `air-on-airless-body` | warn | `LunCoAtmosphereAPI` states air on a body that has none |
| `air-with-flat-light` | warn | a scene with air has a `DomeLight` without a picture, a flat light over that of the sky |
| `kind-outside-model-hierarchy` | warn | a prim that is not a group or an assembly holds component, group or assembly prims, so USD does not treat them as models (`UsdPrim::IsModel`). Reported once, on the prim that breaks the chain. Test: `scenes/tests/kind_outside_model_hierarchy_lint.usda` |
| `lunco-property-undeclared` | warn | an authored `lunco:` property that no registered schema declares. `lunco:param:`, `lunco:factor:` and `lunco:offset:` are exempt: their last name is the author's. Test: `scenes/tests/lunco_property_undeclared_lint.usda` |
| `axle-inertia-too-small` | warn when unstable, info when it only rings | a driven wheel's `physxVehicleWheel:moi` is too small for the motor behind it; the message states the minimum. The [formula](../../skills/build-vehicle/SKILL.md#wheel-physics-one-parameter-set-two-realizations) is in the vehicle skill. Not judged: a drivetrain the stage does not state in full, or a network with an authored `lunco:program:communicationPeriod`. Test: `scenes/tests/axle_inertia_too_small_lint.usda` |
| `joint-drive-invalid-parameters` | error | drive targets or gains are non-finite, or the force limit is negative or NaN |
| `joint-drive-negative-stiffness` | error | a drive has negative stiffness and injects energy |
| `joint-drive-negative-damping` | error | a drive has negative damping and injects energy |
| `joint-armature-invalid` | error | `physxJoint:armature` is negative, non-finite, or authored on a joint other than a revolute; the runtime rejects that joint |
| `invalid-gear-drive` | error | a `PhysxPhysicsGearJoint` angular drive has values the canonical USD-sim reader refuses to install |
| `invalid-network-synthesizer` | error | the composed `CollectionAPI:components` members have incompatible domain roles and runtime cannot select an owner |
| `port-owner-collision` | error, live `RunLint` | one composed entity exposes the same public port name through multiple runtime owners; routing follows registry precedence, so the owners need distinct names |
| `connection-source-path-invalid` | error | a connection source is not a valid USD property path |
| `connection-source-prim-missing` | error | the source prim is absent from the composed stage |
| `connection-source-property-missing` | error | the source property is absent and no runtime provider owns the source prim |
| `connection-source-type-mismatch` | error | source and sink fail native Sdf type agreement (underlying values and role aliases agree, distinct roles and array shapes do not) |
| `connection-source-runtime-direction-invalid` | error, loaded `RunLint` | a runtime source omits the standard `inputs:` or `outputs:` namespace |
| `connection-source-runtime-port-missing` | error, loaded `RunLint` | a known runtime provider exists, but the exact projected source name/direction does not |
| `connection-source-runtime-port-pending` | warn, loaded `RunLint` | the provider has explicitly published a pending port surface; rerun after projection completes |

Network ownership is derived from the same composed role classifier used by the
runtime domain projection. A collection of `LunCoForceActuatorAPI` members is
owned by `actuator-wrench`; a collection of `LunCoProgramAPI` members is owned
by the generated Modelica synthesizer. The linter must not interpret an absent
selector as the default Modelica owner for a physical actuator collection. A
mixed or otherwise invalid role set is reported as `invalid-network-synthesizer`
instead of being assigned a fallback owner.

## Runtime UI stylesheet rules

`ValidateAsset` reads a `.css` file as kind `runtime_ui`
(`crates/lunco-scene-validation/src/runtime_ui_lint.rs`). A stylesheet alone
cannot say what it styles, so the facts pair it with the `runtime_surfaces.json`
beside it and the parts that manifest names (the documented layout keeps the
manifest, templates and stylesheets together in `ui/`) and with every template that manifest renders under the
stylesheet: a surface's own template and its collection row templates, or a
workspace page's. The companions are read through the same reader as the
stylesheet: the registered asset reader for `lunco://` and `twin://` sources,
the admitted bounded file reader for files. Templates are read for element,
`id`, `tag:class` and shown text only; the runtime still mounts them with HUI.

```
facts.stylesheet   path of the stylesheet
facts.manifest     #{ path, readable, error } of runtime_surfaces.json with its parts, or ()
facts.templates[]  #{ path, readable, error }
facts.rules[]      #{ selector, line, declarations[] #{ property, value },
                      matches[] #{ template, element, id, classes[], holds_text },
                      resolved }
```

`matches` lists the template nodes a rule's selectors match: element, `#id`,
`.class`, descendant and child combinators; pseudo-classes select the same
node. A selector with attribute or sibling combinators has `resolved: false`.
`holds_text` is true for a node that shows text at or below it, including
`input`, `select`, `table` and `chart`.

| Rule | Severity | Says |
|---|---|---|
| `scale-over-text` | warn | `scale` or `transform: scale(...)` applies to a node that shows text, or to a container of text. Glyphs are rasterized at the authored size, so scaling stretches them; size text with `--font-*` tokens and `rem`, boxes with lengths. Scaling a text-free node is allowed |
| `scale-unchecked` | warn | a scaling rule whose targets could not be checked: no readable manifest beside the stylesheet, no surface that uses it, an unreadable template, or an unmodelled selector |

The headless scene test `scenes/tests/runtime_ui_scale_lint.usda`
(`assets/scenarios/tests/runtime_ui_scale_lint.rhai`) validates a scaling, a
clean and an unpaired stylesheet of the fixture Twin
`scenes/tests/runtime_ui_scale_lint/`.

### Runtime UI manifest rules

The Twin inspector shared by `ValidateTwin` and `RunLint { scope: "twin" }`
also reads the `runtime_ui` document the Twin declares
([declared documents](13-twin-and-workflow.md#declared-documents)); after its
`kind` check it becomes one `lint.runtime_ui` call with
`facts.document == "manifest"`:

```
facts.manifest     the manifest's Twin-relative path
facts.surfaces[]   one per surface and per workspace page (`surface/page`):
                   #{ id, files[] #{ role, path, external, readable, error },
                      template_checked, template_error, declared[], used[],
                      bindings[] #{ name, css } }
```

`declared` lists the template's `<property name>` declarations; `used` lists
every `{name}` it interpolates in text or attribute values. Templates are read
as the HUI parser reads them: a bare `&` is text and attribute values are taken
as written. A path with a scheme names an asset outside the Twin
(`external: true`) and is not read. The runtime projects a bound or
script-supplied value only into a declared property, which is what makes these
rules exact rather than heuristic:

| Rule | Severity | Says |
|---|---|---|
| `ui-file-missing` | error | a template, stylesheet or row template the manifest names is not in the Twin or cannot be read |
| `ui-template-invalid` | error | the surface's template does not parse |
| `ui-binding-undeclared` | warn | a binding targets a property the template does not declare, so its value is never shown |
| `ui-property-undeclared` | warn | the template interpolates `{name}` without declaring it, so nothing can supply it |
| `ui-condition-invalid` | error | a `tag:ui_show` condition cannot be read |

Whether a binding's exposure, port or signal exists, and whether a Twin
surface's namespace is ever published, are facts of the running scene. The
runtime reports them as the `binding-source-missing` and `surface-unbound`
surface diagnostics (see "Surface diagnostics" in
`runtime-authored-ui.md`). The headless scene test
`scenes/tests/runtime_ui_manifest_lint/runner.usda`
(`assets/scenarios/tests/runtime_ui_manifest_lint.rhai`) runs `ValidateTwin`
over a Twin with one clean surface and one with each fault.

### Two rules that were measured firing on the whole fleet

Both were tightened after the shipped sweep reported them 387 times, and both
tightenings say the same thing: **a rule must fire on the claim, not on the
vocabulary the claim is made in.**

**A joint endpoint resolves upward.** UsdPhysics resolves an endpoint that is not
itself a body to its nearest ancestor body, and
`joint_endpoint_that_is_not_a_body_resolves_to_its_nearest_ancestor_body` in
`lunco-usd-avian` pins that the loader does it. That resolution is the whole
mounting mechanism for a *component*: `components/comms/antenna_tracking.usda` names its
own root `Xform` for `body0` because it is referenced onto rovers, landers, masts
and ground stations and knows none of their paths. The joint attaches the
resolved bodies; passive geometry follows the ordinary hierarchy. Reading "not itself a body" as the fault reported 73 antennas, dishes
and booms as broken mechanisms; the fact is now "resolves to no body", and
`missing` in the fact table means exactly that.

**A declared connector is an interface, not a wire.** `custom token connectors:p`
is the USD spelling of Modelica's `Pin p`, and a catalogue part cannot know
whether the vehicle composing it will wire that pin —
`components/mobility/motor.usda` declares its pin unconditionally, and
`rocker_bogie.usda` binds it to the selected power source in each `power` variant;
the default `power = "infinite"` realization uses an authored ideal source, while
the finite realization uses the stable battery assembly child. Reading the
declaration as the fault reported 314 errors, one per motor per rover, none of
them fixable without either wiring a source the scene deliberately omits or
stripping the pin from the part that owns it. The facts now carry `connectors`
**and** `connected`, and the rule reads the second.

The authoring rule underneath all of it: **hierarchy is namespace, a joint is
attachment.** An internal part is mass + geometry with no body; a part that must
move relative to its host gets a body **and** a joint, together — which is what
`AttachSpec` already authors for a mount. UsdPhysics says the same (a descendant
collider belongs to its ancestor body; a descendant body is a second body), and
so does every robotics dialect: URDF lumps a fixed-jointed link into its parent's
inertia, MJCF treats a jointless nested body as welded, and neither has a notion
of a link inside a link attached to nothing.

## What keeps it honest

- `assets/scenes/tests/lint_selftest.usda` + `scenarios/tests/lint_selftest.rhai` —
  the chain end to end (facts → hook → rules → report → query), including the
  false-positive guard that a correctly jointed nested body stays silent. This
  authored scenario is the executable lint gate; its negative USD fixture and
  Rhai verdict replace a Rust test that walked assets with `std::fs` and called
  preflight directly.
- `assets/scenes/tests/connection_preflight.usda` +
  `scenarios/tests/connection_preflight.rhai` — a small standard-USD fixture
  proving terminal command rejection, authored source diagnostics, and the
  exact live runtime-port/direction checks through the production scene-test
  binary. It covers both direct body providers and standard revolute/prismatic
  joint providers, including missing source prims.
- `assets/scenes/tests/parts_attached.usda` and
  `assets/scenes/tests/parts_attached_ackermann.usda` — the **behavioural**
  counterpart: each pair drives for 12 s, and no descendant may move more than
  0.5 m relative to its vessel. The pair fixtures keep physical warmup stable
  while covering both rover types and both drivetrain realizations. Lint catches
  the authoring; this catches the physics.

## Traps

- **rhai's expression-complexity cap.** A four-field map literal nested in two
  `for` loops fails to *compile*, which takes down the whole policy and leaves
  the linter registering nothing. Build findings field by field (the `finding()`
  helper) and messages with `+=`.
- **A rule with no runner is a comment.** Every rule shipped here is exercised by
  `lint_selftest.usda`; add a fault there when you add a rule.
- **Noise kills linters.** A rule earns its place only when the mistake is always
  wrong, invisible at runtime, and decidable from the authored stage alone.
  Anything that already fails loudly does not belong.
