# Values, units and constraints

Read this when an observer or tool reads model values with units or vectors, joins
types, evaluates a formal constraint, or lowers one to Modelica.

## Values

- Read through `SysmlModel.value` (`sysml_model(path)`, or
  `sysml_requirements::model()` for the active Twin). It is read-only and pinned to
  one revision, so use one model for all reads of a builder or verifier.
- Constant initializers fold feature references, signs, `+ - * /` and integer
  powers, also inside tuples and vectors and across packages. Cycles, missing
  references, division by zero, non-finite results and unsupported initializers give
  a named error, not a value. Integers beyond the exact f64 range are unsupported in
  arithmetic.
- A `Position` literal becomes one native `DVec3`; `Position[n]` stays an array.
  Never rebuild a missing shape from `AnalyzeSysml` records or strings in Rhai. Fix
  the shared typed projection.
- `sysml_value(path, name)` and `sysml_value_from_report(report, name)` return a
  tagged result with `ok`. A failure also adds a scene warning to
  `RuntimeDiagnostics`; a later success clears the warning for that source.
  `sysml_attribute` returns the attribute with its metadata.

## Identity

Compare types with the resolver's `SysmlTypeRef.element`, not with a name.
`qualified_name` is for reports. Handles belong to one revision and fingerprint;
reject values that come from another snapshot. Evidence and coverage joins use all
three parts: revision, fingerprint and element index. Index them once per table, and
do not pass whole tables into a helper for each requirement.

`evaluate` resolves short names once and rewrites them to canonical names. Use
`requirement_name(report, id)` and `verification_name(report, id)` when you need the
canonical name earlier.

## Units

- `unit_symbol` is source spelling only. The unit is `measurement_reference`, whose
  `engineering_unit` gives the native value and whose `unit_definition` gives the SI
  dimension and scale.
- An observation carries a native `Quantity` made with a resolved `EngineeringUnit`.
  `{ value, unit: "m" }` is rejected. Never read `number_value` and drop the unit.
- Prefixes, linear conversions, products, quotients and integer powers resolve.
  `MeasurementScale`, affine or nonlinear mappings and malformed definitions do not;
  such a value stays unavailable. Do not guess a scale from the spelling.
- `scale_is_exact` and `conversion_is_exact` describe the conversion only, not
  measurement uncertainty.
- Before you lower a vector to `Vec3` or Modelica, check quantity kind, cardinality,
  each unit and its dimension. The Modelica position adapter needs an exact SI scale
  and currently covers `LengthValue[3]`.
- `engineering_units.rhai` is for explicit unit input outside SysML.

## Constraints

`sysml_requirements::constraint_check` binds one check to a supported source
constraint; pass it to `evaluate`, or to `evaluate_document(source, doc_id, checks)`
for USD queries in one Editor document.

- Binding keys must equal the constraint's parameter names. An unknown key is an
  error; an omitted observation is unavailable.
- A referenced study attribute is a dependency even with a literal initializer. Add
  it with `model.source_literal_observation(model.attribute(name))`. Do not supply a
  second threshold.
- Keep the four verdicts. Do not reduce them to a Boolean.
- API and MCP callers use `sysml_constraint_ir`, `sysml_modelica_constraint` and
  `sysml_evaluate_constraint`, which need no native handle.

The IR supports typed scalars, conditionals and fixed primitive multiplicities. It
does not support feature chains, reusable constraint calls or default arguments,
collection, index or aggregate expressions, full quantity conversion, redefinition
and subsetting, null propagation across providers, requirement membership execution,
applicability, or state and behaviour. Extend the generic IR and then write the
standard construct.

`numerics.comparison.length_abs_m` and `numerics.solver.residual_abs` are solver
settings, resolved once per operation. They never replace a SysML tolerance.

## Geometry

`assets/scripting/tools/mechanical_relations.rhai` holds generic relations: distance,
coincidence, plane distance, clearance, parallel, perpendicular, collinear, coplanar,
mirror and symmetry. It returns residuals and knows no product names. Add a Rust
primitive only for a shared, hot operation that Rhai math cannot express.

`sysml_modelica_constraints.rhai` selects geometry constraints and assembles Modelica.
Its `CoincidentPointTranslation` path runs one bounded solve and returns a USD
placement plan. The plan is dry: someone must review and commit it in the Editor.
