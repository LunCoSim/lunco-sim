---
name: validate-assets
description: >
  Pre-flight a LunCoSim `.mo`, `.usda`, `.sysml`, `.kerml`, `.wesl`, `.rhai` or runtime UI `.css` asset with
  `ValidateAsset` or the production CLI, or inspect one Twin's resolver
  namespaces with `ValidateTwin`. Use for parse, reference, schema,
  shader-parameter, Modelica, SysML, namespace, or authored-lint checks. These are
  read-only queries; use `RunLint` for a loaded scene and test-via-api for
  runtime behavior.
---

# Validate an asset (pre-flight)

`ValidateAsset` answers one question — **does this file parse, and would the
engine accept it?** — without mounting a scene or starting simulation. Runtime
queries prepare fresh source facts and evaluate captured standalone policies
asynchronously, preserving caller scope and clock; Twin namespace queries also
prepare their typed response there. Serial publication checks source and policy
leases. Browser preparation uses the cooperative executor, not a promised
separate CPU worker.

Implementation: [`crates/lunco-scene-validation/src/validate.rs`](../../crates/lunco-scene-validation/src/validate.rs).
Related: [`author-usd-component`](../author-usd-component/SKILL.md) (author the
file), [`use-asset-library`](../use-asset-library/SKILL.md) (get it discovered),
[`build-vehicle`](../build-vehicle/SKILL.md) (wheels), [`test-via-api`](../test-via-api/SKILL.md)
(drive the running app once it validates), and
[`sysml-requirements`](../sysml-requirements/SKILL.md) (Twin source sets and
verification cases).

## Two invocation forms

### CLI — no app, no window, no GPU

```bash
"$LUNCOSIM_BIN" --validate \
  assets/models/LunCo/Electrical/Battery.mo \
  assets/vessels/rovers/skid_rover.usda \
  assets/shaders/rover_hull.wesl \
  requirements/system.sysml
```

A directory path is validated as a Twin, like `ValidateTwin` with the `warn`
policy: namespaces plus every loadable scene, printed as
`OK|FAIL  <folder> (twin, N scenes)` with `scene <path>:` error lines.

A file is validated as a file of the Twin with the nearest `twin.toml` above it,
so its `twin:/` paths and the Twins it uses resolve. A `twin.toml` that cannot be
read is an error of the file.

The flag is intercepted in `crates/lunco-luncosim/src/bin/luncosim.rs`
**before** the Bevy `App` is built, and the process `exit`s — nothing is
rendered, no window opens, no port is bound. Run it anywhere, any time.

The [shader compile](#wesl--syntax-schema-and-compile) cannot decide whether a
WESL file that no USD material references is a fragment or a vertex stage. The
USD `Shader` prim authors that role (`info:wesl:sourceAsset`, optional
`info:wesl:vertexAsset`) and the production USD/render boundary checks it. Test
that contract with an authored USD + Rhai scene, not with a Rust test that reads
a repository shader path.

This ownership rule applies to every asset type: if a test names a shipped or
Twin asset, author the fixture and assertion beside the asset as USD/Rhai and
observe it through `ValidateAsset` or the live API. `lunco-assets-core` and
`lunco-storage` are the correct access path for a Rust test of an asset-owning
mechanism, but do not make an authored asset contract a mechanism test. Rust
fixtures are inline or temporary and test only the generic parser, resolver, or
storage behavior.

| Exit code | Meaning |
|---|---|
| **0** | every report `ok` |
| **1** | at least one report failed |
| **2** | `--validate` given with no paths |

Paths are everything after `--validate` up to the first argument starting with
`--`; `--validate=path` and `-v` are not parsed. Output per file is
`OK  <path> (<kind>)` / `FAIL  <path> (<kind>)`, then indented stdout lines that
start with the severity: `error`, `warning`, `info` or `hint`.

### API — against a running luncosim

```bash
curl -s -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{"type":"ExecuteCommand","command":"ValidateAsset","params":{"path":"lunco://models/LunCo/Electrical/Battery.mo"}}'
```

The initial request admits one operation and returns
`{"state":"pending","operation_id":N}`. Poll the same query with
`"params":{"operation_id":N}` and nothing else until it returns `ready` or
`failed`. `ready` contains `report` and `source_revisions` from the actual
reads; `failed` contains its actual `diagnostic`. Both terminal results are
consumed once. Unknown, consumed, or retired operation IDs reject visibly.
Never resubmit `path` while waiting: that would admit a different operation.

Admission is bounded by the shared `AsyncWorkAdmission`; running tasks and
unconsumed results retain their permit. The CLI runs the same validators
synchronously.

Keep source identity and runtime ownership distinct. Native files under the
admitted Twin compose with its captured read scope; a native Twin directory, and
the Twin around a file outside the admitted one, declare their own. Reports retain logical `twin://` revision names, while
registered reads fence publication by their exact origin's load lease. Public
`twin://<source-identity>/<file>` queries resolve that identity once at admission
and keep its private mount through the read and publication check. Private load
authorities are not public source aliases: do not reconstruct one from the
manifest name or retry a retired operation against a reopened Twin.

Twin namespace validation releases each USD closure before reading the next
source, keeping namespace facts, diagnostics and deduplicated source revisions;
per-closure read limits remain enforced. A source changing between closures is a
terminal inconsistency, not a second accepted revision in one report.

## The report

```json
{"path":"…", "kind":"modelica|usd|sysml|wesl|rhai|runtime_ui|unknown",
 "ok":true, "errors":[], "warnings":[], "info":{}}
```

Runtime `ready.report` contains this shape; native CLI reports use it directly.

`ok == errors.is_empty()`. **Warnings never fail a file.** `path` echoes what you
passed, *not* the resolved disk path; pass an unambiguous one.

### Twin-wide pre-flight

Use `ValidateTwin` when the question spans the complete Twin. It reads the
indexed Twin folder, validates its loadable scenes, and compares only names that
share a real resolver namespace and scope. The report includes each entry's
owner, source, domain, scope, and resolution rule, plus the complete collision
group. Equal names in independent Modelica roots, asset directories, or USD
stages are not reported.

```bash
curl -s -X POST http://127.0.0.1:4101/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"ValidateTwin","params":{"path":"/work/rover-twin","policy":"error"}}'
```

`path` is required: the stable `twin://<source-identity>` for a mounted Twin on
either platform, or, for native callers only, a directory or standard file URI.
Poll the returned operation ID as for `ValidateAsset`. `policy` is optional:
`warn` (the default) makes namespace collisions warnings; `error` makes them
fail the report. Source-read failures fail the prepared report. The query does
not rename files or choose a winner. Its Rhai policy is
`assets/scripting/policy/lint_twin.rhai`, so a running session can replace
`lint.twin` for the next explicit check.

It also applies the `lint.runtime_ui` manifest rules to each runtime UI manifest
of the Twin: `ui-file-missing`, `ui-template-invalid` and `ui-condition-invalid`
are errors; `ui-binding-undeclared` and `ui-property-undeclared` warn about a
value the template can never show.

It validates every loadable scene of the Twin — the `[usd] default_scene` plus
each `.usda` matched by `[usd] scenes` (or the default `scenes/**`/
`sim/scenes/**` globs) — exactly as `ValidateAsset` validates one `.usda`:
composition, wheel and program-parameter checks, and the authored `lint.usd`
policy. `report.scenes` holds one asset report per scene; each scene error also
enters `report.errors` as `scene <path>: …` and fails the report. Layers outside
the declared scenes are referenced content, not validated as scenes.

The production gates are `luncosim test --scene` with
`scenes/tests/runtime_ui_manifest_lint/runner.usda` and
`scenes/tests/twin_scene_validation/runner.usda`.

Validation never compiles Modelica. An undeclared authored input, an
incompatible connection unit, or a `.connect` target that the model does not
declare is known only after compilation, so it is reported when the simulation
admits the program, by the runtime: the `modelica-compile-failed` fault, the
connection unit check, and `BrokenConnection`. The readiness item then names
the failed program.

Workspace Twin opens tolerate unknown `twin.toml` fields, publish a
`TWIN_MANIFEST_UNKNOWN_FIELDS` Warning to Recent Events and telemetry, and drop
the values when the manifest is next saved; malformed TOML or invalid values for
recognized fields still fail the open. `ValidateTwin` does not report these
warnings. It does report every `[documents]` declaration its owners cannot read
(unknown or engine-only role, unsafe path, missing file, wrong `kind`) as an
error naming the declaration; opening the Twin publishes the same problems as
one `TWIN_MANIFEST_DOCUMENTS_INVALID` Warning. When the Twin holds a HUD manifest, input bindings or tutorial catalog
whose role `twin.toml` does not declare, `ValidateTwin` warns with
`twin-document-undeclared`. See [declared documents](../../docs/architecture/13-twin-and-workflow.md#declared-documents).

For the active Twin in a running scene, use the live command instead:

```rhai
cmd("RunLint", #{scope: "twin", policy: "warn"});
query("GetDiagnostics", #{scope: "twin"});
```

`RunLint` and `ValidateTwin` share namespace facts and Rhai policy. Runtime
`ValidateTwin` captures indexed source identity, owner, mount, and policy at
admission and rejects publication after retirement or indexed source-set
changes. Twin `RunLint` uses the same async preparation owner on native and
mounted browser sources. Its queued Ack identifies the lint revision; inspect
`GetDiagnostics` until that scope is ready or failed. Source failures fail the
scope independently of collision severity. Captured owner, mount, scene, policy,
and Rhai context fence publication; superseded or retired work is discarded.
Loaded-stage lint works on either platform.

For a composed document, `ValidateAsset` is still the file-level gate. Whether
the assembly is understandable and ready to use is the question of the live Rhai
`model_authoring` facades. Call `model_context` first, then `readiness_report`
with the Twin's explicit policy; use `port_graph`/`wiring_plan` for cross-domain
endpoints and `publish_component` before an explicit Save-As. They validate
composed document identity and generation and return dry plans; they do not
mutate the stage or silently save. See the [model-authoring guide](../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai).

## What each extension actually checks

| Ext | Checks | Can it FAIL? |
|---|---|---|
| `.mo` | rumoca `parse_to_syntax` + AST facts + authored `lint.modelica` policy | yes |
| `.sysml`/`.kerml` | SysML parser/resolver + typed requirement/verification facts + authored `lint.sysml` policy | yes |
| `.usd`/`.usda`/`.usdc` | byte-layer preparation → **compose the reference closure** → strict `WheelParams::read` on every `PhysxVehicleWheelAPI` prim | yes |
| `.wesl` | syntax, and the `struct Material` uniform + `//!@` annotations; `luncosim --validate` also [compiles shaders](#wesl--syntax-schema-and-compile) | yes; a missing `struct Material` is a warning |
| `.rhai` | syntax, nothing executed; `luncosim --validate` also checks [calls by name](#rhai--calls-are-checked-by-name) | yes; an unknown call in a file validated by itself is a warning |
| `.css` | runtime UI stylesheet split into rules, paired with the `runtime_surfaces.json` beside it, the parts it names and its templates, + authored `lint.runtime_ui` policy (`scale-over-text`, `scale-unchecked`) | yes, for an unbalanced stylesheet; lint findings are warnings |
| anything else | `unsupported extension` error | yes |

Text USD layers compose normally. Binary USDC currently fails the dependency
inspector's UTF-8/text-layer boundary with a diagnostic; recognizing its
extension does not establish binary composition support.

For a Twin source set, use `ValidateSysml` for source status, diagnostics, and
source identity. It uses the same one-shot pending/ready/failed envelope as file
validation: admit with `path: "twin://<source-identity>"`, then poll only its
`operation_id`. The ready report comes from the captured immutable analysis;
source replacement or mount retirement rejects publication. Source-set analysis
must already be ready; its preparing/failed/missing state rejects admission.
Observe `AnalyzeSysml {path, tables: []}` first: `pending` means preparation is
still running; `ready` includes its source revision; `failed` and `unprepared`
are terminal states with diagnostics. Unknown or unmounted sources reject the
query. Admit validation once after `ready`; do not retry a rejected request. Use
selected `AnalyzeSysml` tables when a policy needs typed semantic facts. Rhai
policy joins manifest bindings, a separate active-Twin contract read, with SysML
identities. See [`sysml-requirements`](../sysml-requirements/SKILL.md).

### `.mo` — parse and declaration validation

`ValidateAsset` parses once through `lunco-modelica-ast` and supplies typed
source facts to the reloadable `lint.modelica` Rhai policy. Conditional
expressions and events are checked by compilation and the selected solver;
preflight does not prove runtime behavior. Prediction's fixed RK4 backend admits
parameter-only event partitions through Rumoca's checked proof; parameter
assertions still execute. Dynamic events and discrete updates remain outside
that solver's contract.

`info` carries `{model, params, inputs, input_defaults, outputs:null}`. `inputs`
lists declared names; `input_defaults` contains only literal numeric source
bindings, not evaluated initialization values. `outputs` is always `null`: they
are not knowable before a compile.

> **Lint boundary:** parse failures and declaration conflicts remain visible.
> Recovered AST facts are best-effort; unproven declaration ownership carries
> `kind = "unknown"`, which the policy reports as a warning.

### Check USD dependencies

Preflight the defining file and every affected scene. `lunco-usd-compose`
follows USD sublayers, references and payloads, including arcs in variants.
Validation checks the composed wheel attachment topology and passes suspension
and tire paths to `WheelParams::read`. Inspect `info.wheel_prims` for `ok` and
`missing`. Lint checks include collider ownership and shape support. Verify
clearance and contact under motion in a [production scene test](../author-usd-physics/SKILL.md#2-a-prismatic-joint-carries-moment).

Use the [API](../test-via-api/SKILL.md) on your own free port. Send each
command as `{"type":"ExecuteCommand","command":"…","params":{…}}` to
`/api/commands`. For a [dependency map](../use-asset-library/SKILL.md#map-dependencies-before-editing-usd),
stop before writing until the target layer and intended consumers are clear.

1. `OpenFile` with the exact `path`. Match its origin in `ListOpenDocuments`
   and wait for `/api/ready` to report ready with no fault. Use
   `InspectUsdDocument {doc_id, path}`
   with the **prim** path. Record origin, generation, `layers.root.id` and dirty
   state. Recurse through the USD layers in `composition.dependencies` and
   check non-USD files separately, relative to their contributing layer.
   Compare `prim.references.authored.root` with `prim.references.composed`.
2. For the exercises below, start each time with a clean checkout's
   `assets/props/ball_static.usda` at `/BallStatic`. Use `SaveAsDocument`
   with its `doc_id` and a fresh absolute scratch `path` outside the library.
   Use `CloseDocument {doc_id}` and reopen that copy. Repeat step 1 and
   require the scratch origin.
3. Use `ApplyUsdOps` with the current `doc_id`, `parent_gen` from inspection,
   a `label` and the indicated `ops` array. Use the inspected persistent
   `@root@` here. Require `status: "applied"` and the expected paths. On success
   `SaveDocument {doc_id}`, close, reopen and inspect again with the new ID.
   Require clean state and the expected opinion. Run
   `"$LUNCOSIM_BIN" --validate "$path"` on each saved file. A clean report
   alone cannot rule out either of the first two faults below.

**Self-reference.** In `self.usda`, compare each resolved layer and target
prim with the active chain before applying the proposed arc. This one returns
directly to the same pair. Reject it in real work. A sibling using the same
asset is legal. For the disposable test, if admitted, verify that
`prim.references.authored.root.items` points back to the same file and prim.

```json
[{"SetReferenceArcs":{"edit_target":"@root@","path":"/BallStatic","list_op":"Explicit","references":[{"asset_path":"./self.usda","prim_path":"/BallStatic"}]}}]
```

**Missing mesh.** In `mesh.usda`, inspect `/BallStatic/Visual`. Binary leaves
such as GLB bypass layer parsing. For this local relative arc, check
`test -f "$scratch/missing.glb" && test -r "$scratch/missing.glb"` with
`scratch` set to the contributing layer's directory. It must fail. For
logical URIs use the [registered asset owner](../use-asset-library/SKILL.md#the-lunco-scheme).
Check any asset label separately and verify visibility in the renderer.

```json
[{"AddPrim":{"edit_target":"@root@","parent_path":"/BallStatic","name":"Visual","type_name":"Xform","reference":null,"reference_prim_path":null}},
 {"SetReferenceArcs":{"edit_target":"@root@","path":"/BallStatic/Visual","list_op":"Explicit","references":[{"asset_path":"./missing.glb","prim_path":null}]}}]
```

**Broken collider link.** In `group.usda`, start with the valid group below.
Use `QueryUsdPrim` with `doc_id`, `path: "/BallStatic/Group"` and
`rels: ["collection:colliders:includes"]`. Follow each returned `relationships`
target. Require an existing subtree with the intended enabled collider.
Inspect `/BallStatic/Body` for the sphere and `physics:collisionEnabled = true`.
Repeat step 3 with only `SetRelationship`, changing the target to
`/BallStatic/Missing`. Expect `prim.exists = false` there and
`collision-group-include-missing` on the group.

```json
[{"AddPrim":{"edit_target":"@root@","parent_path":"/BallStatic","name":"Group","type_name":"PhysicsCollisionGroup","reference":null,"reference_prim_path":null}},
 {"SetRelationship":{"edit_target":"@root@","path":"/BallStatic/Group","name":"collection:colliders:includes","targets":["/BallStatic/Body"]}}]
```

### `.rhai` — calls are checked by name

`luncosim --validate` and the `test-twin` pre-flight compile every Rhai source
that a scene or a Twin's `[verification]` case names, and check each call by
name: the function and its argument count must exist in the script, its imports,
the prelude or the engine of this build. An unknown call in such a script is an
error with its line. In a `.rhai` file validated by itself it is a warning,
because the file may be one part of a larger program.

Not judged: method calls, function pointers, computed import paths, names that
the script tests with `is_def_fn`, and tools imported by bare name or called
without an import when the pre-flight engine does not hold them. The
`ValidateAsset` query only parses a script.

### `.wesl` — syntax, schema and compile

Every form parses the file; a syntax error fails the report with its line. The
`luncosim --validate` CLI also compiles without a GPU: it links the shader with
its imports and Bevy's modules, then runs naga's parser and validator. It does
this for a `.wesl` path, for each shader a `.usda` path's materials name, and for
the shaders of a Twin folder's scenes. A failure is the error `shader does not
compile: <file>:<line>: …`. A `luncosim` built without the `ui` feature links no
renderer and only parses.

`ValidateAsset`, `ValidateTwin` and the `test-twin` pre-flight only parse
shaders. Twin validation parses every `.wesl` file in the folder. The compile
uses the definitions of a lit mesh in the main pass; only a render proves other
pipeline variants (prepass, shadow, terrain) and the material's bindings.

The report carries the reflected param schema (`info.shader_params` with `name`/
`type`/`offset`/`ui`/`default`, plus `uniform_size`) and two possible warnings:

- no reflectable `Material` struct — the shader exposes no tunable params and
  cannot be driven by `SetObjectProperty`.
- `not prop-pickable` — it declares an `//!@engine` field that props do not
  fill, so the prop-material picker skips it; it still works as a scene shader. See
  [`use-asset-library` § Shaders](../use-asset-library/SKILL.md#add-a-shader-wesl).

## Source admission and path resolution

Runtime logical `lunco://` and current `twin://` addresses use the registered
Bevy asset reader and the shared USD dependency-closure reader. Literal `#`,
`%`, and Unicode path characters retain their typed asset identity. Native
paths and standard file URIs use captured `FileDocumentAdmission` and bounded
storage reads on the preparation task, then validate exact ownership before
publication. A raw native path is checked as given before native engine-root
resolution; prefer a root-qualified logical address to avoid CWD ambiguity.

Browser callers use registered logical sources; unmounted USD file sources
reject explicitly. The native CLI tries the native path first, then the engine
asset owner; it has no live Twin mount registry.

The host may configure the public `QueryPreparationLimits` resource. Its
`StageClosureLimits` bound files, depth, and bytes; query reads are serial by
default. Twin preparation passes its remaining aggregate budget into each
closure before any dependency read. A completed query records the source content
revisions it read.

## The rules are authored — the lint layer

Everything above is what the **loader** would refuse, in the loader's own
compiled code. A second tier runs on the same call and answers a different
question — **is this right?** Those rules live in
`assets/scripting/policy/lint_<domain>.rhai` behind the `lint.<domain>` hook, so
adding, tightening or silencing one is an edit to a script, not a rebuild.

Findings arrive in the same report: `error` severity joins `errors` (and flips
`ok`), everything else joins `warnings`. Each line is prefixed with its domain
and rule id, which is what you grep for:

```
[usd/nested-body-no-joint] /Rover/Motor_FL — applies PhysicsRigidBodyAPI inside
the body </Rover> but no joint names it — it is a SEPARATE body held by nothing
and will fall out of the vehicle. …
```

The USD rules include:

- **error**: `nested-body-no-joint`, `mass-without-collider`,
  `mass-contribution-with-collider`, `joint-target-not-a-body`,
  `joint-same-body`, `collision-enabled-without-api` (ordinary geometry; wheel
  realizations use their dedicated contract rules),
  `raycast-wheel-collision-contract`, `physical-wheel-collision-contract`,
  `vehicle-part-collision-contract`, `wheel-visual-contract` (overlapping,
  ambiguous or incorrectly framed wheel render roots),
  `joint-drive-invalid-parameters`, `joint-drive-negative-stiffness`,
  `joint-drive-negative-damping`, `joint-armature-invalid`,
  `invalid-gear-drive`, `invalid-network-synthesizer`,
  `light-stands-for-missing`, `light-stands-for-not-a-volume`,
  `light-stands-for-ambiguous`, `volume-light-not-a-volume`,
  `shader-stage-refused`, `air-not-on-root`, `air-without-body`, `air-body-twice`;
- **warn**: `air-on-airless-body`, `air-with-flat-light`,
  `volume-light-input-unread`, `dynamic-body-no-collider`, `mass-outside-any-body`,
  `inertia-principal-axes-unpaired`, `shape-under-shape`,
  `kind-outside-model-hierarchy`, `lunco-property-undeclared`,
  `axle-inertia-too-small` (info when the axle only rings).

Collection ownership is derived from the composed member role schemas by the
same runtime classifier; an absent selector does not make a physical actuator
collection a Modelica network. See
[`author-usd-physics`](../author-usd-physics/SKILL.md#6-a-part-is-not-a-body)
for the authoring rule they enforce and
[`docs/architecture/lint-substrate.md`](../../docs/architecture/lint-substrate.md)
for the design.

### The file is not the scene — `RunLint`

`ValidateAsset` lints a **file**. No file describes a scene that was spawned into
and edited; lint **that** with the verb:

```rhai
cmd("RunLint", #{});        // explicit loaded-stage lint
query("GetDiagnostics", #{scope: "loaded_stages"}); // poll complete; read diagnostics[]
```

or `{"type":"ExecuteCommand","command":"RunLint"}` over HTTP/MCP. Nothing lints
automatically at load, on a physics tick, or on a background cadence —
deliberately. Repeat the command after an authored change.
`bind_policy("lint.usd", "lint_usd", my_rules)` re-shapes the rules for the next
explicit run without a rebuild. Loaded lint evidence can be deferred for one or
more frames; wait until `complete:true` before using `ok:true` as a clean result.

`RunLint` also checks the live projected port surface through the shared
`PortRegistry`, passing its owner collision facts to the authored `lint.usd`
policy. A `port-owner-collision` error identifies the composed entity,
`inputs:`/`outputs:` path, owner source/domain/backend, and the registry
precedence that wins reads or writes; repeated views of one owner are
deduplicated. This is live-only: `ValidateAsset` cannot see runtime owners that
projection introduces. Repair it in USD/Rhai authoring so one semantic public
name has one owner; rename a separate actuator (for example to `dock_release`)
instead of adding retries, fallbacks, or vehicle-specific Rust input handlers.

USD connections have a second, explicit preflight contract. Static file lint
reports invalid property paths, missing source prims/properties, and authored
type mismatches. Loaded `RunLint` additionally checks runtime-provider
connections against the exact projected `inputs:`/`outputs:` port name: a missing
port or a runtime source without the standard direction namespace is an error, an
explicitly pending surface a warning. Rust only supplies these facts; the Rhai
USD policy chooses rule IDs, severity, and wording.

Control-binding validity comes from the canonical
`lunco_control_core::parse_user_intent` parser, with no second spelling list; the
same Rhai policy reports unknown bindings as `control-binding-unknown-intent`.

## Where it fits

```
edit .usda / .mo / .wesl / .rhai
        ↓
--validate            ← seconds, no GPU. Catches: syntax, broken refs, missing
        ↓               wheel attrs, invalid Modelica declarations, shaders that do
        ↓               not compile, unparsable rhai, calls to unknown functions.
load the scene        ← test-via-api
        ↓
drive it / assert     ← author-scenario, drivetrain_parity
```

Validate **every file you touched** before you launch anything.

After a change to the text of USD layers, run the stock OpenUSD validators with
`scripts/tests/usd_validation_check.py`: LunCoSim accepts some text they refuse. See
[`docs/usd-external-tools.md`](../../docs/usd-external-tools.md#every-layer-in-the-stock-validator).

## Anti-patterns

- ❌ Launching the full luncosim to find out whether a file parses.
- ❌ Sending `ValidateAsset` to **lunica**: it is luncosim-only; use the CLI.
- ❌ Treating a `.wesl` `ok: true` from `ValidateAsset` as "the shader compiles":
  the query only parses. Use the CLI; only a real load proves every pipeline.
- ❌ Passing a bare `models/X.mo` from an arbitrary CWD and trusting which file
  was read — `path` in the report echoes your input, not the resolved path.
- ❌ Passing a `twin://` address to the CLI — unresolvable; use the filesystem path.
- ❌ Reading `ok` and ignoring `warnings` on a `.wesl`: a shader without a
  `struct Material` compiles, and exposes no parameters.
- ❌ Reading a `[usd/…]` lint error as broken syntax. The file parsed and composed;
  it would load and then behave wrongly. Fix the authoring.
- ❌ Validating a file and concluding the running scene is clean: use `RunLint`.
- ❌ Adding a rule in Rust. Rules go in `assets/scripting/policy/lint_*.rhai`;
  only new FACTS are Rust, and only when no existing fact can answer the
  question (`facts.prims[].schemas` answers most of them).
