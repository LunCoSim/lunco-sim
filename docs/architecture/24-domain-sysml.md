# 24 — SysML Domain

> Status: Active · Audience: contributors extending SysML v2 structure, requirements and verification

SysML v2 holds the logical structure of a system, its requirements and what must be
verified. LunCoSim reads a bounded subset, resolves names and units, and gives typed
facts to Rhai. The [`sysml-requirements` skill](../../skills/sysml-requirements/SKILL.md)
is the procedure for authors; this document owns the boundaries.

| Concern | Owner |
|---|---|
| Requirement intent, limits, units, traceability | SysML source |
| Identity, topology, geometry, physics | USD |
| Equations and state | Modelica |
| Which facts matter, observations, verdicts | Rhai |
| Parsing, name and unit resolution, typed values | Rust |

Dimensional limits, component counts and material choices are editable policy. Changing
a parameter or an acceptance check never needs a Rust build.

## Source files

Files are plain `.sysml` or `.kerml` in OMG textual syntax, without LunCoSim
annotations, so that other tools can read them. `twin.toml` configures the source set
and the tests ([two-file strategy](13-twin-and-workflow.md#the-two-file-strategy)).
SysML is optional: a Twin without sources has an empty, ready analysis.

```sysml
package ExampleRequirements {
    private import ScalarValues::Real;
    part def ExampleRover;

    requirement def REQ001_MassBudget {
        doc /* REQ-001: the flight rover mass shall not exceed 450 kg. */
        attribute maxMass : Real = 450.0;
    }

    requirement req001 : REQ001_MassBudget {
        subject rover : ExampleRover;
    }

    verification def Verify_REQ001 {
        subject rover : ExampleRover;
        verify req001;
    }
}
```

The qualified name is the stable key. Put a human identifier such as `REQ-001` in the
documentation text.

## Packages

| Crate | Owns |
|---|---|
| `lunco-sysml-ast` | Parser (`sysmlv2-semantics`) and embedded standard library behind one typed projection |
| `lunco-sysml` | Source-backed document, analysis of a Twin's source set |
| `lunco-sysml-ir` | Neutral typed form of constraints and its evaluator. No USD, Modelica or product names |
| `lunco-sysml-modelica` | Lowers valid constraints to Modelica, checked by Rumoca |
| `lunco-sysml-ui` | Requirements table, Requirement Details, model tree. Editor perspective |
| `lunco-engineering-values` | Units and quantities. Parses no unit names |

The `sysml` feature is on by default; `--no-default-features` removes it.

## Documents and analysis

- `ApplySysmlOps { doc_id, ops, parent_generation }` edits source as one atomic,
  undoable batch. `InspectSysmlDocument` reports `pending`, `ready` or `failed`. A
  pending result is not a clean result.
- Parsing runs in the background. A result is accepted only for the generation and
  origin it was made from.
- Saving a file of the mounted Twin invalidates its analysis at once. Unsaved edits do
  not change it.
- The `twin.lifecycle` policy chooses the sources; `LoadTwinSysmlSource` admits only
  indexed files of the active Twin.
- `source_revision` identifies the analysed set. Reject facts from two revisions.
  `SysmlAnalysis::content_closure()` gives content hashes for replay; the revision
  itself is only a cache key.

`ValidateSysml` checks source quality with the `lint.sysml` policy. It evaluates neither
the test registry nor a requirement. `AnalyzeSysml` returns selected facts in pages.
`ReadActiveTwinContract` returns the Twin's components and cases. See
[queries and snapshots](../../skills/sysml-requirements/references/queries-and-snapshots.md).

## Values and units

Values keep their type, unit, precision (`f64`) and shape through to Rhai. A unit is the
resolved SysML definition, never its spelling. Addition and comparison require
compatible dimensions and convert. Vectors become native `DVec3` and `DQuat`; a list of
positions stays a list. `f32` appears only at rendering. A value that cannot be resolved
is an error, never a guess. Details:
[values, units and constraints](../../skills/sysml-requirements/references/values-units-and-constraints.md).

## SysML v2 requirement and verification contract

A requirement is accepted only when an authored verification case covers it and a test
of the Twin observed the composed scene. Parsing or linting is not acceptance.

A baselined requirement states one subject and one behaviour, with conditions, measure,
units, limit or tolerance, time window and method, so that another person can decide
pass or fail. "Look good" or "be stable" stays an open expectation until the stakeholder
gives a measurable criterion
([quality gate](../../skills/sysml-requirements/SKILL.md#requirement-quality-gate),
[NASA guidance](https://www.nasa.gov/reference/appendix-c-how-to-write-a-good-requirement/)).

```toml
[verification]
[[verification.cases]]
name = "Project::VerifyVisual"
scene = "tests/visual.usda"
script = "scenarios/tests/visual.rhai"
verdict_channel = "VISUAL_REQUIREMENTS"

[[components]]                       # optional: one owner per component
name = "rover.wheels"
requirements = "requirements/rover_wheels.sysml"
verification = "RoverWheelRequirements::Verify"
usd_path = "/World/Rover/Wheels"
```

- Each component has its own requirement source and its own case, so it cannot pass with
  the test of another. Shared, missing or unsafe entries are errors.
- `luncosim test --scene … --verification <qualified name>` checks this mapping before
  the simulation starts, and `luncosim test-twin` runs every case.
- The observer takes limits from SysML, reads USD and live state through public queries,
  and calls `report_structured_verdict`. The verdict is `pass`, `fail`, `inconclusive`
  or `error`. Missing evidence is inconclusive.
- Emit one terminal verdict. The runner stops at the first recognized one, so an early
  diagnostic pass hides later checks.
- Evidence lists each check with requirement, component, USD path, values,
  `source_files` and `source_revision`.
- Do not repeat an observable check in a Rust test.

A requirement shows `VERIFIED` only with a clean model, a formal `require` criterion,
all `verify` links mapped to tests, and current passing evidence from each. Old evidence
is `STALE`; missing proof is `INCOMPLETE`. The panel is described in
[panel and status](../../skills/sysml-requirements/references/panel-and-status.md).

## Policies

| Rhai policy | Decides |
|---|---|
| `lint.sysml` | Documentation, subjects, evidence links, `require` criteria, identities stored as text |
| `sysml_requirements.rhai` | Provenance, coverage, checks and evidence |
| `sysml_modelica_constraints.rhai` | Which geometry constraints to solve, and their Modelica source ([geometry](parametric-geometry-and-constraints.md)) |
| `mechanical_relations.rhai` | Generic distances, angles, alignment, symmetry. Returns residuals |
| `numerical_settings.rhai` | Solver tolerances of the active Twin (`numerics.*`). They never replace a requirement's tolerance |

## Constraint subset

The evaluator runs typed scalar expressions, conditionals, one-based indexing, common
numeric, trigonometric and size functions, and Boolean aggregates.
`sysml_standard_functions()`, `sysml_standard_constants()` and
`sysml_constraint_operators()` list what this build supports, and whether Modelica
lowering supports it too. Anything else gives a diagnostic with a source location.

Not supported: feature chains, user-defined function bodies and default arguments,
operator overloads, multi-dimensional collections, sequence transforms, Rational and
Complex arithmetic, affine or nonlinear measurement scales, redefinition and
subsetting, and behaviour over time. Trigonometric functions take plain radians.

Also not built: a full SysML or diagram editor, and automatic creation of USD from
SysML.
