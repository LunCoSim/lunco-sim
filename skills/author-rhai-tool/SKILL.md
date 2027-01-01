---
name: author-rhai-tool
description: Create, extend, register or debug a reusable Rhai tool library in LunCoSim, called as name::function(...) from any script. Use for "make a reusable function", "add a tool to my Twin", "share this between scenarios", RegisterToolLibrary, "Module not found", a USD plan builder, a component lint, a measurement report, or a script that builds scenes without a simulation (`luncosim run`). Not for a mission sequence (use author-scenario), a decision that the engine asks for (use author-hook-policy), a test verdict (use author-rhai-tests) or using the existing assembly tools (use edit-usd-assembly).
---

# Author a reusable Rhai tool library

A tool library is named, reusable policy. It computes a plan or reads facts; the existing typed owners change USD,
physics and documents. Verb and prelude reference:
[scripting guide, Tools](../../docs/scripting-guide.md#e-tools-shared-libraries).

Read when needed:

- [references/tool-authoring-contract.md](references/tool-authoring-contract.md): you write a planner, a report or an
  observer. It has the function shapes, the edit transaction and the gap report.
- [references/assembly-tools.md](references/assembly-tools.md): the tool works with parts, mounts, wiring, meshes,
  dimensions or relations. Most of that exists.

## 1. Look for an existing tool

Query `DiscoverSchema`, `ListToolLibraries` and `GetToolLibrary`, and search `assets/scripting/tools/` and the Twin's
`tools/`. Compose what is there. A new library is right when it adds a reusable contract, a missing combination of
operations, or a repeatable report. It is wrong when it only shortens one call or hides a refused command.

## 2. Choose its home

| Scope | Place |
|---|---|
| Every project | `assets/scripting/tools/<name>.rhai`. The policy `scripting.source.classify` admits it. |
| One Twin | `<twin>/tools/<name>.rhai`. It must not leak into another Twin. |
| One mission | a scenario, not a tool |
| Control equations | Modelica |
| A generic operation that does not exist | report the gap; do not add a vehicle-specific Rust path |

Name the library after its boundary (`component_requirements`) and functions after their intent: `*_plan`, `*_report`,
`*_lint`, `*_query`. A library name is one portable file stem: no Windows device name, reserved character, or dot or
space at the end.

## 3. Keep four jobs apart

1. **Plan**: a pure function from explicit inputs to a list of typed operations. No `cmd`, no edit, no repair.
2. **Apply**: the caller sends the reviewed plan to the document owner with `assembly_edit::batch`, or propose, review
   and commit.
3. **Inspect or lint**: read-only. It returns facts, errors, warnings and `ok`. It never changes the model so that it
   passes.
4. **Test**: an observer with one verdict ([`author-rhai-tests`](../author-rhai-tests/SKILL.md)). Test components and the
   assembly separately.

## 4. Write it

- Pass everything as arguments: `doc_id`, `edit_target`, paths, generation, tolerances. A function cannot read the
  caller's `let`.
- State units and the return shape. Return `()` or a structured error for missing data, never a default that looks
  valid.
- Address prims by full path and assets by `lunco://` or `twin://`. Never find a part by its name prefix.
- Import another tool by name; it loads on first use. A Twin tool can import an engine tool this way. A path import
  (`./helper`, `lunco://…`) names a file.
- A joined client gets the files `tools/*.rhai` of the host's Twin with the scene, so a `@peer both` or `client`
  script imports them by name. Files in folders below `tools/` are not libraries.

```rhai
import "assembly_edit" as assembly_edit;
```

- Use `Vec3` and `Quat` for geometry. `world_pos3`, `world_forward3` and `world_rotation_quat` return them;
  `vadd`, `vsub`, `vscale`, `vcross`, `vdot`, `vlen`, `vnorm` and `qrot` work on them. Convert with `vec3_array` or
  `quat_array` only at a USD literal, a query parameter or telemetry. Do not write your own vector helpers or shadow
  `sin`, `sqrt` and the like.
- Write powers as `pow(x, y)`; `**` is deprecated.
- Check dynamic values with `f64_from` (accepts any number), `f64_only` (needs an authored f64), `array_is`, `map_is`,
  `string_is`, and `sysml_model_is`, `sysml_quantity_is`, `sysml_enum_is`. Do not compare `type_of(value)` strings.
- Take algorithm tolerances from `numerical_settings.rhai` once per report. A tolerance that a requirement defines comes
  from SysML and appears in the evidence.
- Split long conditions and large records into named functions. The compiler limits expression depth.

## 5. Register and call it

Edit the file, then register the source in the running session:

```json
{
  "type": "ExecuteCommand",
  "command": "RegisterToolLibrary",
  "params": { "name": "component_builder", "source": "..." }
}
```

The command compiles the source with the production engine first. A syntax error, a missing import or an import cycle is
refused and nothing is saved. With an active Twin it then writes `<twin>/tools/<name>.rhai`. The module is callable after
the next update; no rebuild.

If the file is open in the source Editor, save it there (`OpenTwinSource`, then `SaveSourceText`, or **Save and
update**). Do not patch the file behind its buffer.

Verify in this order:

1. `RegisterToolLibrary` accepted the exact name.
2. `GetToolLibrary` shows the expected scope, functions, `callable: true` and no `diagnostics`.
3. A small call works from where it will run: `RunRhai` for one shot, `RunScenario` for a lasting hook.

A listed name does not prove that it can be called.

## Command-line tools

A script that generates files, such as the scenes of a Twin, needs no simulation. Write it in Rhai, not in Python:

```sh
luncosim run tools/build/scenes.rhai sim/scenes
```

- Put it in a folder such as `<twin>/tools/build/`. A `.rhai` file directly in `tools/` is registered as a library of
  the running simulation.
- `import "lunco://scripting/lib/usd_write.rhai" as usd;` has prims, materials, meshes and layers as text.
  `write_text` checks a layer and saves it. A new Twin starts from `CreateTwin { path, starter: "generated" }`, which
  has the build script, the test script and two cases. A larger example is
  [`examples/summit_line`](../../assets/scripting/examples/summit_line/build.rhai).
- `cmd`, `query` and the prelude do not exist there, and its functions do not exist in a simulation.
- Write a referenced layer before the layer that refers to it. Name the generated files in the Twin's `AGENTS.md`.
- Check the exit code: 0, 1 for an error with its file and line, or the code of `exit(code)`.

Functions and limits: [scripting guide, Command-line tools](../../docs/scripting-guide.md#p-command-line-tools).

## Traps

- **`Module not found` for a listed tool**: wait one update and check the active Twin. The active Twin's library hides
  one of the same name in application, core and standard scope. If it still fails, report it with the response. Do not
  paste the library into scenarios.
- **UI callbacks** pass the Twin that owns the flow in `RunRhaiToolHook.owner_twin_id`. Test it: queue a call, close the
  Twin, open another with a tool of the same name, and prove that it does not receive the old call. Rules:
  [one-shot ownership](../../docs/architecture/rhai-integration.md#how-to-load--run-a-scenario).
- **A stale generation** makes the whole batch fail. Inspect again and plan again; do not retry the same plan.
- **An acknowledgement is not a result.** Read the composed prims back and look at a screenshot. A screenshot does not
  prove physics.
- `luncosim --validate` finds syntax errors and unknown functions. It does not prove module scope or commands in a live
  Twin.

## Handoff

Name the library, its scope and public functions with units and return shapes, the `GetToolLibrary` result, the test
with one failing input, which numbers are public data and which are the Twin's own assumptions, and any missing engine
capability.
