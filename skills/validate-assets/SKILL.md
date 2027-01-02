---
name: validate-assets
description: Check a LunCoSim asset before you run it - .usda, .mo, .wesl, .rhai, .sysml, .kerml or runtime UI .css - or a whole Twin folder, with luncosim --validate, ValidateAsset, ValidateTwin or RunLint. Use for "does this file parse", "validate my Twin", "missing reference", "lint error usd/nested-body-no-joint", "shader does not compile", "unknown function in a script", "name collision", or to add or change a lint rule. Not for proof that something works while running (use test-via-api or author-rhai-tests) and not for running SysML verification cases (use sysml-requirements).
---

# Validate an asset before running it

Owners: [`crates/lunco-scene-validation`](../../crates/lunco-scene-validation/src/validate.rs) reads and checks,
`assets/scripting/policy/lint_<domain>.rhai` holds the rules
([lint design](../../docs/architecture/lint-substrate.md)).

| Question | Use |
|---|---|
| Does this file parse, compose and pass the rules? | `luncosim --validate <file>` |
| Is this Twin consistent: scenes, names, declared documents? | `luncosim --validate <folder>`, or `ValidateTwin` |
| Is the scene that is loaded now, with its edits, correct? | `RunLint`, then `GetDiagnostics` |
| Does it work? | not this skill: [`test-via-api`](../test-via-api/SKILL.md) |

Validate every file you touched, and every scene that uses it, before you launch anything.

## CLI — no window, no GPU

```bash
"$LUNCOSIM_BIN" --validate \
  assets/models/LunCo/Electrical/Battery.mo \
  assets/vessels/rovers/skid_rover.usda \
  assets/shaders/rover_hull.wesl
```

| Exit code | Meaning |
|---|---|
| **0** | every report is `ok` |
| **1** | at least one report failed |
| **2** | `--validate` without a path |

- Paths are everything up to the next argument that starts with `--`. `--validate=path` and `-v` are not parsed.
- Each file prints `OK  <path> (<kind>)` or `FAIL  <path> (<kind>)`, then indented lines that start with `error`,
  `warning`, `info` or `hint`. **Warnings never fail a file, so read them.**
- A file belongs to the Twin of the nearest `twin.toml` above it, so its `twin:/` paths and the Twins it uses
  resolve. The CLI cannot resolve a `twin://` address as an argument; give the file path.
- A folder is checked as a Twin with the `warn` policy: `OK|FAIL  <folder> (twin, N scenes)`.

## What each type checks

| File | Checks | Does not prove |
|---|---|---|
| `.usd`, `.usda` | layer syntax, all sublayers, references and payloads (also in variants), wheel parameters, `lint.usd` | motion, contact, clearance, visibility |
| `.usdc` | fails today: binary layers do not pass the text-layer boundary | |
| `.mo` | syntax, declarations, `lint.modelica` | that it compiles or solves |
| `.sysml`, `.kerml` | parsing, resolution, requirement facts, `lint.sysml` | that a verification case passes |
| `.wesl` | syntax, the `struct Material` parameters and `//!@` annotations; the CLI also [compiles](#wesl--syntax-schema-and-compile) | other pipeline variants, bindings |
| `.rhai` | syntax; the CLI also checks [calls by name](#rhai--calls-are-checked-by-name) | behavior |
| `.css` | runtime UI stylesheet with its `runtime_surfaces.json`, parts and templates, `lint.runtime_ui` | layout |
| other | an `unsupported extension` error | |

### `.mo` — declarations only

Validation never compiles Modelica. An undeclared input, a wrong connection unit or a `.connect` target that the
model does not have shows only when the simulation admits the program: the `modelica-compile-failed` fault, the
unit check, `BrokenConnection`, and a readiness item that names the program. `info` has `model`, `params`, `inputs`
and `input_defaults` (literal numbers only); `outputs` is always `null`. A declaration whose owner cannot be proved
has `kind = "unknown"` and gives a warning.

### `.rhai` — calls are checked by name

`luncosim --validate` and the `test-twin` pre-flight compile every script that a scene or a `[verification]` case
names, and check each function name and argument count against the script, its imports, the prelude and the engine
of this build. An unknown call is an error with its line. In a `.rhai` file validated alone it is a warning,
because the file may be part of a larger program.

Not judged: method calls, function pointers, computed import paths, names tested with `is_def_fn`, and tools that
the pre-flight engine does not hold.

### `.wesl` — syntax, schema and compile

The CLI links the shader with its imports and Bevy's modules and runs naga's parser and validator. It does so for a
`.wesl` path, for each shader that a `.usda` material names, and for the scenes of a Twin folder. A failure reads
`shader does not compile: <file>:<line>: …`.

- `ValidateAsset`, `ValidateTwin`, the `test-twin` pre-flight and a build without the `ui` feature only **parse**
  shaders. Their `ok: true` does not mean that the shader compiles.
- The compile covers a lit mesh in the main pass. Only a render proves prepass, shadow and terrain variants.
- For a `.wesl` that no material names, the check cannot know whether it is a fragment or a vertex stage. The USD
  `Shader` prim states that with `info:wesl:sourceAsset` and `info:wesl:vertexAsset`.
- Warning "no reflectable `Material` struct": the shader has no parameters that `SetObjectProperty` can drive.
- Warning `not prop-pickable`: an `//!@engine` field that props do not fill. It still works as a scene shader
  ([shaders in the library](../use-asset-library/SKILL.md#add-a-shader-wesl)).

### Check USD dependencies

A clean report does not find two faults: a reference that points back to its own file and prim, and a missing binary
leaf such as a GLB mesh. Check them when you add or change an arc:

1. `OpenFile` the exact path, wait for `/api/ready`, then `InspectUsdDocument {doc_id, path}` with the **prim** path.
2. Follow the USD layers in `composition.dependencies`. Compare each resolved layer and target prim with the chain
   above it. A pair that repeats in its own chain is a cycle; a sibling that uses the same asset is legal.
3. Test each non-USD file for existence, relative to the layer that names it, and look at it in the renderer.
4. For a collision group, follow every `collection:colliders:includes` target. A missing prim gives
   `collision-group-include-missing`.
5. `info.wheel_prims` lists wheels with `ok` and `missing`.

To make these faults on purpose in a scratch copy, read
[references/usd-dependency-exercise.md](references/usd-dependency-exercise.md). Before you edit a shared asset, make
the [dependency map](../use-asset-library/SKILL.md#map-dependencies-before-editing-usd). Prove clearance and contact
in a [running scene](../author-usd-physics/SKILL.md#2-a-prismatic-joint-carries-moment).

After a change to the text of USD layers, also run the stock OpenUSD validators with
`scripts/tests/usd_validation_check.py`: LunCoSim accepts some text that they refuse
([external tools](../../docs/usd-external-tools.md#every-layer-in-the-stock-validator)).

## API — against a running luncosim

```bash
curl -s -X POST http://127.0.0.1:4101/api/commands \
  -H "Content-Type: application/json" \
  -d '{"type":"ExecuteCommand","command":"ValidateAsset","params":{"path":"lunco://models/LunCo/Electrical/Battery.mo"}}'
```

1. The first answer is `{"state":"pending","operation_id":N}`.
2. Send the same query with only `"params":{"operation_id":N}` until it returns `ready` or `failed`. Do not send
   `path` again: that starts another operation.
3. `ready` has `report` and `source_revisions`; `failed` has `diagnostic`. Each result can be read once.

```json
{"path":"…", "kind":"modelica|usd|sysml|wesl|rhai|runtime_ui|unknown",
 "ok":true, "errors":[], "warnings":[], "info":{}}
```

- `path` repeats what you sent, not the file that was read. Use `lunco://…` or `twin://<source-identity>/…`; a bare
  relative path depends on the working directory.
- An operation on a Twin that was closed or reopened is refused. Start a new one.
- A browser build reads registered logical addresses only.
- `lunica` has no `ValidateAsset`. Use the CLI.

## Validate a whole Twin

```bash
curl -s -X POST http://127.0.0.1:4101/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"ExecuteCommand","command":"ValidateTwin","params":{"path":"/work/rover-twin","policy":"error"}}'
```

`path` is a folder, a file URI, or `twin://<source-identity>` for a mounted Twin. Poll as above. The report covers:

- **Scenes**: `[usd] default_scene` and every `.usda` that `[usd] scenes` matches (default `scenes/**` and
  `sim/scenes/**`), each like `ValidateAsset`. Errors appear as `scene <path>: …`. Other layers are checked only as
  content of a scene.
- **Names** that collide in one resolver namespace. `policy: "warn"` (default) reports them, `"error"` fails. Equal
  names in separate Modelica roots, folders or stages are fine. The check never picks a winner.
- **`[documents]`** entries that cannot be read: errors. A HUD manifest, input bindings or tutorial catalog that
  `twin.toml` does not declare: warning `twin-document-undeclared`
  ([declared documents](../../docs/architecture/13-twin-and-workflow.md#declared-documents)).
- **Runtime UI manifests**: `ui-file-missing`, `ui-template-invalid` and `ui-condition-invalid` are errors;
  `ui-binding-undeclared` and `ui-property-undeclared` are warnings.
- **Every `.wesl`** in the folder, parsed only.

It does not report unknown `twin.toml` fields. Opening the Twin does: `TWIN_MANIFEST_UNKNOWN_FIELDS` in Recent Events,
and the next save of the manifest drops those values.

For SysML source sets, wait until `AnalyzeSysml {path, tables: []}` says `ready`, then admit `ValidateSysml` with the
same `twin://` path and poll its `operation_id` ([`sysml-requirements`](../sysml-requirements/SKILL.md)).

## The rules are authored — the lint layer

The loader refuses files that it cannot use. The lint rules answer another question: **is it right?** A finding
starts with its domain and rule id:

```
[usd/nested-body-no-joint] /Rover/Motor_FL — applies PhysicsRigidBodyAPI inside
the body </Rover> but no joint names it …
```

The file parsed and composed; it would load and then behave wrongly. Fix the authoring. USD rules include:

- **error**: `nested-body-no-joint`, `mass-without-collider`, `mass-contribution-with-collider`,
  `joint-target-not-a-body`, `joint-same-body`, `collision-enabled-without-api`,
  `raycast-wheel-collision-contract`, `physical-wheel-collision-contract`, `vehicle-part-collision-contract`,
  `wheel-visual-contract`, `joint-drive-invalid-parameters`, `joint-drive-negative-stiffness`,
  `joint-drive-negative-damping`, `joint-armature-invalid`, `invalid-gear-drive`, `invalid-network-synthesizer`,
  `light-stands-for-missing`, `light-stands-for-not-a-volume`, `light-stands-for-ambiguous`,
  `volume-light-not-a-volume`, `draw-merge-unknown`, `shader-stage-refused`, `air-not-on-root`, `air-without-body`, `air-body-twice`;
- **warning**: `air-on-airless-body`, `air-with-flat-light`, `volume-light-input-unread`, `draw-merge-without-schema`,
  `dynamic-body-no-collider`, `mass-outside-any-body`, `inertia-principal-axes-unpaired`, `shape-under-shape`,
  `kind-outside-model-hierarchy`, `lunco-property-undeclared`, `axle-inertia-too-small`.

The authoring rules behind them are in
[`author-usd-physics`](../author-usd-physics/SKILL.md#6-a-part-is-not-a-body).

### Change a rule

Edit `assets/scripting/policy/lint_<domain>.rhai`; no rebuild is needed. In a running session,
`bind_policy("lint.usd", "lint_usd", my_rules)` changes the next explicit run. Add Rust only for a new *fact*, and
only when no existing one answers the question; `facts.prims[].schemas` answers most. Production gates:
`scenes/tests/runtime_ui_manifest_lint/runner.usda` and `scenes/tests/twin_scene_validation/runner.usda`.

### The loaded scene — `RunLint`

A file check says nothing about a scene that was edited after loading. Lint that on request; nothing runs it for you:

```rhai
cmd("RunLint", #{});
query("GetDiagnostics", #{scope: "loaded_stages"});

cmd("RunLint", #{scope: "twin", policy: "warn"});
query("GetDiagnostics", #{scope: "twin"});
```

- Read `GetDiagnostics` until `complete` is true. Before that, `ok: true` means nothing. Repeat after each change.
- Only `RunLint` sees runtime ports. `port-owner-collision` names two owners of one port: rename one of them in USD
  or Rhai, for example a separate actuator to `dock_release`. Do not add a retry or a Rust input handler.
- It also checks connections against the projected `inputs:`/`outputs:` names: a missing port is an error, a surface
  that is still pending is a warning. `control-binding-unknown-intent` names a wrong control binding.

Whether an assembly is complete enough to use is another question: call `model_authoring::readiness_report`
([model authoring](../../docs/scripting-guide.md#model-and-assembly-authoring-human-and-ai)).
