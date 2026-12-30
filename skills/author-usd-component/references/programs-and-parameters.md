# Programs and parameters

Read this when a component runs a program, exposes ports, or needs Inspector
sliders or live overrides.

## One binding for every language

```usda
def Xform "Balloon" (prepend apiSchemas = ["LunCoProgramAPI"]) {
    uniform token info:implementationSource = "sourceAsset"
    uniform asset info:sourceAsset = @lunco://models/Balloon.mo@
    uniform bool lunco:program:realtimeSafe = true

    float inputs:force_y.connect = </Balloon.outputs:netForce>
    float inputs:height.connect  = </Balloon.outputs:position_y>
}
```

- `info:implementationSource` selects exactly one arm: `info:id` (a registered
  driver), `info:sourceAsset` (a file: `.mo`, `.rhai`, `.py`) or
  `info:sourceCode` (live, journaled source). Filling another arm is an error.
- `sourceAsset` must have type `asset`, never `string`; otherwise the resolver
  and packaging do not see it.
- `info:sourceAsset:subIdentifier` selects a model in a `.mo` with several.
- **The role is derived.** A program with `inputs:` or `outputs:` is a node in
  the port graph; one without them runs only for effects. Parameters are ports:
  `double inputs:kv = 1.2`.
- **A Modelica output is not a USD port by itself.** Declare each value used
  outside as a typed `outputs:<name>` on the program prim.
- `lunco:program:realtimeSafe` defaults to `false`. Such a program is refused a
  force or torque port on a client-predicted body: correct wiring that does
  nothing.
- Apply the API to the prim itself when the program is intrinsic; apply it to a
  child `Scope` when deleting that prim should delete the behavior.
- Each owner admits **one** Rhai supervisor. Compose reactions through its
  imports; Modelica programs are separate participants. Two candidates raise
  `usd-program-activation-failed`.
- Wiring is USD `connectionPaths`. `SimConnection` is a derived cache; do not
  author it.

A wheel that misses a required `LunCoWheelAPI`, `PhysxVehicleTireAPI` or
`PhysicsMaterialAPI` attribute is refused. Compose
`components/mobility/wheel.usda`; see
[`build-vehicle`](../../build-vehicle/SKILL.md).

## Inspector sliders

```usda
double radius = 7.345 (
    customData = {
        double min = 3.0
        double max = 12.0
        string unit = "m"
        string type = "double"
    }
)
```

- The keys are `min`, `max`, `unit` and `type`. Documentation goes in the
  attribute's `doc` metadata.
- `min` and `max` are both required, with `max > min`; otherwise the parameter
  is skipped silently.
- `type` drives write-back and defaults to `"float"`. Set it for a `double`.
- Only numeric scalars work. Limits describe the control; they do not replace
  validation.

The Inspector keeps a local draft; Apply commits one undo unit and Cancel writes
nothing. From Rhai use `assembly_builder::parameter_plan` with
`assembly_edit::batch` or a proposal.

## Live Modelica parameters

Author instance constants as `inputs:*` overrides and leave the source model
alone. Compiler contracts are in
[doc 29](../../../docs/architecture/29-rumoca-runtime-contracts.md) and
[doc 20](../../../docs/architecture/20-domain-modelica.md#coupled-initial-admission).
Rules that affect authoring:

- An override must name a real scalar parameter or runtime input. Expression-bound
  and inherited parameters work. An unknown name is a terminal error; a matching
  output name is no proof.
- Boolean values are exactly 0 or 1. Integer values must be exact.
- A changed structural value or a changed set of overridden names needs a new
  compiled variant; other changes are applied during preparation.
- A connected input wins over an authored value.
- Constants, inputs and parameters do not become outputs. A native port of the
  same name keeps its owner.
- Bounds that await initialization are unresolved; do not read them as limits.
- USD ports are scalars. Do not author bracketed `inputs:*` names or infer array
  wiring from the compiler's array support. An omitted array element needs a
  static default; a start value is not one.

Prove overrides in a production scene: observe the model output, cover one
expression-bound and one inherited parameter, and require an unknown name to
fail before the participant starts. An Inspector draft is no proof.
