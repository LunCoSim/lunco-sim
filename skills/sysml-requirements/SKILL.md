---
name: sysml-requirements
description: >
  Author, inspect, validate or verify SysML v2 requirements in a LunCoSim Twin.
  Use for `.sysml` or `.kerml` files, "write a requirement", "is this requirement
  verified", satisfy/verify traceability, `ValidateSysml`, `AnalyzeSysml`,
  `sysml_requirements`, the SysML Requirements panel, `[verification]` cases in
  `twin.toml`, `luncosim test --verification` or `luncosim test-twin`. Do not use
  it to claim full KerML execution, or for ordinary scene tests without
  requirements (author-rhai-tests).
---

# Manage SysML v2 requirements

SysML says what the system must be and why. USD holds what is authored and
observable. Modelica holds continuous equations. Rhai selects observations and
formats evidence. The `[verification]` registry in `twin.toml` maps a case to a
scene and a script; it never repeats requirement text or a threshold.

Read when you need more:

| Need | Read |
|---|---|
| Values, units, vectors, type identity, constraint IR, Modelica lowering | [Values, units and constraints](references/values-units-and-constraints.md) |
| Paged reads, snapshots, operation states, large sources | [Queries and snapshots](references/queries-and-snapshots.md) |
| Panel, status words, running tests from the window | [Panel and status](references/panel-and-status.md) |
| Domain boundary | [SysML domain](../../docs/architecture/24-domain-sysml.md) |
| Verification contract | [Requirement verification](../../docs/architecture/24-domain-sysml.md#sysml-v2-requirement-and-verification-contract) |
| Provenance, ConOps, margins, off-nominal cases | [Mission engineering quality](../interactive-component-authoring/references/mission-engineering-quality.md) |

## What works and what does not

Works: standard textual SysML v2 (packages, imports, parts, ports, connections,
requirements, `satisfy` and `verify`), typed literals with units, source spans, a
deterministic `source_revision`, structural lint, a bounded constraint IR
(`lunco-sysml-ir`), and its lowering to Modelica (`lunco-sysml-modelica`).

Does not work: general KerML constraint, state or behaviour execution, a full SysML
or diagram editor, and automatic SysML-to-USD projection. Name the exact gap; do not
hide it with a Rhai parser, Twin-specific Rust, parallel arrays, or a table of
names.

The `sysml` feature is on by default in the application and the server. Python is
not part of this workflow.

## Workflow

1. Search the Twin for the existing vocabulary, evaluator checks and cases.
2. Pass the [quality gate](#requirement-quality-gate); ask the user what is missing.
3. Author standard SysML and select files in `twin.toml`.
4. Validate the source, then the mounted Twin.
5. Write or update the Rhai observer.
6. Run the case with `--verification`, then the whole Twin with `test-twin`.
7. Read the evidence: requirement and verification names, USD paths, actual and
   expected values, `source_files`, `source_revision`.

A change to `.sysml`, `.kerml`, `twin.toml` or Rhai needs no Rust build.

## Requirement quality gate

A request is a stakeholder expectation until it can be verified. A requirement
states one subject and one behaviour with `shall`, plus the measure, unit, limit,
operating condition and verification method
([NASA guidance](https://www.nasa.gov/reference/appendix-c-how-to-write-a-good-requirement/)).
Check:

- **Subject and scope**: which system, part, interface or mode, under which
  condition or stimulus.
- **Observable measure**: what is measured, inspected, demonstrated or analysed,
  with unit, sampling rule, time window, population and reference.
- **Pass criterion**: a bound, tolerance, count, state or finite rubric. "Good",
  "stable", "fast" and "looks right" are not criteria. A qualitative requirement
  needs a constraint bound to its named rubric; a verification case alone is not
  one.
- **One thought**: split `and`, `or` and compound paragraphs, unless the clauses
  can only be verified together.
- **Traceability**: id, source or parent goal, rationale, priority, qualified
  verification case. Leave out design choices unless they are the constraint.
- **Desired outcome only**: write no implementation status, failing result, proxy
  caveat, missing data or history in a requirement. Report those under its id in the
  gap or status report; put sources in the typed evidence catalogue.
- **Time**: name the mission phase or window, time scale, site and frame, and the
  sampling. Use the one scene clock. A study epoch is not a mission schedule.
- **Failure behaviour**: for safety or resilience give the trigger, detection
  deadline, response and safe state.

Do not baseline a statement that cannot be measured, and do not choose a loose
tolerance so that the first run passes. Record a missing bound as an open item with
an owner, a reason and a resolution date.

### Ask the user when the requirement is underspecified

Ask only what blocks a verifiable statement, and show your proposed wording. Never
invent numbers, tolerances, references, conditions or priorities.

1. What exact subject is constrained, in which condition or scenario?
2. What quantity or finite outcome proves success: unit, limit, sampling, window?
3. What stimulus, initial state, environment or reference applies?
4. Test, analysis, inspection or demonstration, and what evidence is kept?
5. Which goal does it trace to, and what is its priority in a conflict?

"Make it look good" becomes a question about the approved reference, camera, light,
exposure and allowed deviation. A verifiable result, with placeholder numbers that
the user must replace:

```text
Under the approved camera, sun direction, and exposure, the terrain surface
shall keep the mean luminance of each of three approved reference patches within
±5% over a 10-second stationary capture. Verification: image analysis of 300
frames plus visual inspection against the approved albedo reference.
```

## Organize the source

SysML files are ordinary Twin files in standard syntax. Do not add LunCo
annotations.

```toml
[sysml]
root = "requirements/system.sysml"   # optional entry point
paths = ["requirements"]             # narrows the indexed set

[verification]
[[verification.cases]]
name = "Project::VerifyVisual"
scene = "tests/visual.usda"
script = "scenarios/tests/visual.rhai"
verdict_channel = "VISUAL_REQUIREMENTS"
```

- Paths are Twin-relative and must name indexed files.
- Use qualified names as keys. An ambiguous short name is an error, never a first
  match.
- Refer to sources as `twin://<source-identity>/...` or `lunco://...`. Do not walk
  the filesystem or read `.sysml` files in a script.
- Use an enum for a closed set of choices, and typed part usages or references for
  named members. Never store either as a delimited `String`.
- Model bulk material and surface finish as separate typed facts with units,
  conditions and evidence. A `UsdShade` preset is not a source of engineering
  properties. No shared material catalogue exists; report a missing one as a gap.

## Validate

```bash
"$LUNCOSIM_BIN" --validate requirements/system.sysml   # parse and resolve only
```

For the mounted Twin, wait until `AnalyzeSysml` reports `ready`, then admit
`ValidateSysml` once and poll its id:

```rhai
let operation = query("ValidateSysml", #{path: "twin://" + twin_source_identity()});
// On a later interaction, poll this exact ID until ready or failed.
let result = query("ValidateSysml", #{operation_id: operation.operation_id});
```

- Read `result.report` only when `result.state == "ready"`. A failed poll has
  `result.diagnostic`; do not retry it.
- Use `report.errors` and the structured `report.findings` (`rule`, `severity`,
  `subject`, `message`). Do not parse warning text.
- `lint.sysml` reports a requirement without typed source evidence, without an owned
  or inherited `require` predicate (`assume` does not count), and `String` values
  that encode identities. These findings are work to do.
- `ValidateSysml` checks the source, not the `[verification]` registry. Read that
  with `ReadActiveTwinContract`.

## Write the observer

```rhai
let source = sysml_requirements::source();
let result = sysml_requirements::evaluate(source, [
    #{ id: "VIS-001", component: "camera",
       requirement: "Project::CameraExists",
       verification: "Project::VerifyVisual",
       kind: "exists", path: "/Twin/VisualCamera",
       expected_type: "Camera", visible: true },
    #{ id: "VIS-002", component: "vehicle.wheel.front_left",
       requirement: "Project::WheelRadius",
       verification: "Project::VerifyVisual",
       kind: "attribute", path: "/Twin/Vehicle/WheelFrontLeft",
       attr: "radius", expected_attr: "Project::Vehicle::visualWheelRadiusM",
       tolerance: 0.001 }
]);
report_structured_verdict(result, "VISUAL REQUIREMENTS", "VISUAL_REQUIREMENTS");
```

Every check needs `id`, `requirement`, `verification` and `kind`. The evaluator
first proves that the verification covers the requirement, then observes USD.

| Kind | Observes | Fields |
|---|---|---|
| `coverage` | Traceability only | none |
| `assert` | A predicate you computed from sources | `ok`, optional `actual`, `expected`, `error` |
| `exists`, `not_exists` | A prim | `path`, `expected_type`, `visible` |
| `children` | Required child prims | `paths`, `visible` |
| `attribute` | Scalar near a SysML literal | `path`, `attr`, `expected_attr`, `tolerance` |
| `attribute_component` | One vector component | as above, plus `index`, optional `expected_index` |
| `extent_component`, `bounds_component` | Geometry extent or composed bound | `path`, `index`, `expected_attr`, `tolerance` |
| `attribute_equals` | Exact text or Boolean | `path`, `attr`, `expected` |
| `relationship` | Authored target | `path`, `relationship`, `target` |

- Take every limit from SysML with `expected_attr`. Never copy a threshold into
  Rhai, TOML, a label or Rust.
- `tolerance` is numeric policy for an equality comparison. An engineering
  acceptance bound belongs in the SysML constraint.
- For a formal SysML constraint use `sysml_requirements::constraint_check`; see
  [Values, units and constraints](references/values-units-and-constraints.md#constraints).
- Load several literals at once with
  `sysml_requirements::source_with_attributes([...])` and read them with
  `sysml_requirements::number(source, name)`. That report has no requirement
  identities; use `source_with_selection()` when the evidence needs them.
- A component observer gets its case from
  `sysml_requirements::component_binding(source, "vehicle.wheel")`; check
  `binding.ok`.
- Read sources when you build the check, never in a high-rate hook.

The verdict is `pass`, `fail`, `inconclusive` or `error`. A missing observation or an
empty check set is inconclusive; never turn it into a pass. `check_count` counts
observations, `requirement_count` counts requirements, and `requirement_summary` has
both per requirement.

Publish one terminal verdict, after all observations finish. For diagnostics that
accompany a system gate use `sysml_requirement_checks::preflight_report`, which
publishes nothing; `finish_preflight` is for a standalone diagnostic gate. An early
diagnostic pass would stop the runner before the system checks. Put raw metrics on a
channel without the reserved `_EVIDENCE` and `_EVIDENCE_RESULT` suffixes.

## Select and run a verification case

```bash
"$LUNCOSIM_BIN" test --scene tests/visual.usda \
  --verification Project::VerifyVisual --max-ticks 120
```

Before the simulation starts, the runner checks that the Twin encloses the scene, the
registry is valid, exactly one case has that name, and its scene matches. It then
uses the declared verdict channel unless you override it. The selector does not
evaluate requirements: the observer must emit the evidence.

Add a failing case only when rejection is itself a contract, such as a stale source.

## Run every verification case of a Twin

```bash
"$LUNCOSIM_BIN" test-twin --twin /work/rover-twin [--case TEXT]... [--jobs N] \
    [--case-timeout SECS] [--logs DIR] [--max-ticks N] [--readiness-timeout SECS]
```

It runs the `ValidateTwin` preflight, then each case in its own headless process, and
prints `PASS`, `FAIL`, `NO-VERDICT` or `TIMEOUT` with the time and the log path.
`--case` keeps the cases whose name contains the text.

Exit code: 0 when the preflight and every case passed; 1 otherwise; 2 for bad
arguments, a Twin without cases, or a `--case` that selects none. The header names the
engine version, which is also the version of the LunCo Modelica library.

## Diagnose

| Observation | Check |
|---|---|
| `ValidateSysml` is unknown | Is the binary current and built with `sysml`? |
| `source()` fails | Active Twin, indexed SysML source, parser diagnostics, registry errors, a verification name that does not resolve |
| No requirements | `[sysml].paths`, file extension, diagnostics. Do not write a second list in Rhai |
| The registry fails | Twin-relative scene and script paths in `twin.toml` |
| A short name collides | Use the qualified name |
| A case passes without evidence | Did the observer emit structured evidence, with a nonempty check set? |
| Results are stale | The source changed; save and run again |
