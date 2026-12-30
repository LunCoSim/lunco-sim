# Rhai tool contract

Read this when you implement or review a planner, a report or an observer.

## Planner

Use the helpers that return operations: `assembly_edit::rigid_body_plan`, `assembly_edit::revolute_joint_plan`,
`assembly_builder::frame_plan`, `assembly_builder::referenced_instance_targeted_plan`. Do not invent a private `UsdOp`
form.

```rhai
fn panel_plan(edit_target, parent_path, name, position, scale) {
    let ops = [];
    // Append only typed operations returned by generic helpers.
    #{ ok: true, ops: ops, facts: #{ name: name, position: position, scale: scale } }
}
```

Refuse bad parameters before you return a plan. If one needed operation cannot be expressed, return a structured error,
not a part of the plan.

The caller applies it to the document it inspected:

```rhai
let planned = component_builder::panel_plan("@root@", "/Lander", "SolarArray", [0.0, 2.0, 0.0], [1.0, 1.0, 1.0]);
if planned.ok {
    assembly_edit::batch(doc_id, "add solar array", planned.ops, parent_generation);
}
```

Running the same plan twice gives the same result, or the second run is refused because the part exists.

## Report or lint

```rhai
#{
    ok: errors.len() == 0,
    errors: errors,
    warnings: warnings,
    facts: facts,
    provenance: ["https://…"]
}
```

Keep these states apart:

- absent: the prim, attribute or port is not there;
- malformed: wrong type, value, frame or topology;
- pending: the runtime participant has not published yet;
- valid: measured and satisfied;
- assumption: a design choice of the Twin, not a public fact.

A lint never calls a repair plan. A model that repairs itself cannot be audited.

## Observer

Sample the live model in a bounded `on_tick` and end with `report_verdict`. Use the assertions of
`prelude/auto_tests.rhai` (`t_present`, `t_range`, `t_rel`, `t_bounded`, `t_moved`). Print enough rows to show that it
measured the intended prims. An observer never edits USD, clears contacts, clamps a pose or hides a missing port.

## Edit transaction

1. `ListOpenDocuments`, `ResolveUsdTarget`, `InspectUsdDocument`: record document id, edit target and generation.
2. Call the planner with them.
3. Review the operations: duplicate paths, schemas, missing parents, visibility, reference scope.
4. Apply one `assembly_edit::batch` or one proposal.
5. Wait until the same generation is projected. Read the prims back and look at a screenshot.
6. Save with `save_document` or `save_as_document`.

A separate component is its own file under the Twin's `components/`. The assembly owns placement, mounts, joints to the
host, variants and connections between components. The component owns its geometry, mass, collision envelope and internal
requirements.

## Report a missing capability

```text
Capability: the exact generic operation that is missing
Evidence: command or query, its answer, and the owning source you read
Impact: what cannot be authored
Owner: the generic Rust USD, document, physics or projection layer
Rejected workaround: the fake or unsafe way you did not use
```

Known limit: no typed operation creates a variant set or a variant block. Reference lists (`SetReferenceArcs`), `kind`
(`SetPrimKind`) and the default prim (`SetDefaultPrim`) can be authored. `RemovePrim` works on the target layer; hide an
inherited prim with `SetActive`. Do not imitate a missing operation with hidden duplicate parts or raw USDA text.
