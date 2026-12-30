---
name: interactive-component-authoring
description: >
  Plan and run the part-by-part build of a realistic model: split it into
  components, record sources and SysML requirements before geometry, then build
  and gate one component at a time. Use for "build this lander/rover/habitat
  from these drawings", "split this assembly into parts", "where does this
  dimension come from", or a mission, ConOps, material or fidelity plan for a
  Twin. Not for how to operate the Editor (edit-usd-assembly), USD syntax for a
  part (author-usd-component), or the final look-and-measure review
  (assembly-quality).
---

# Build a model one component at a time

This skill owns the split into components, the source and requirement gate, and
the build order. Editor operation belongs to
[`edit-usd-assembly`](../edit-usd-assembly/SKILL.md); acceptance to
[`assembly-quality`](../assembly-quality/SKILL.md).

Read [mission and engineering quality gates](references/mission-engineering-quality.md)
when the model stands for a mission, flight or surface system, or operations
product, or when a part's behavior depends on its material.

## Phases

1. **Find the owner of each fact.** USD: identity, topology, geometry, references,
   transforms. Modelica: equations and parameters. Rhai: scenario policy and
   reports. SysML: requirements. Rust: only a generic operation that is really
   missing. No Twin name in core Rust.
2. **Reuse.** Search the [shared parts](../use-asset-library/SKILL.md#shared-parts)
   before you draw one.
3. **Split** into components ([below](#split-by-ownership)).
4. **Record sources and requirements** ([below](#sources-before-geometry)).
5. **Build** one component per cycle ([below](#cycle-for-each-component)).
6. **Verify upward:** component gate, assembly gate, whole-system suite. Fix a
   failure in its component and repeat that cycle. Save only when the visual and
   typed gates agree.

## Split by ownership

Give a part its own file under the Twin's `components/` tree when it is reused,
articulated, or owns a mount, mechanism, runtime contract or useful test. Keep a
one-off visual detail in its parent; do not split for ceremony.

- **The component owns** local geometry, materials, collision envelope, mass,
  named frames, parameters and its internal mechanism. It opens and tests without
  the assembly.
- **The assembly owns** the datum, references, placement, instance overrides,
  symmetry, host-facing joints, sockets and cross-component links.

For parts that connect across domains, also read
[Usable USD system models](../compose-multidomain-twin/references/inspectable-usd-systems.md),
so that the split does not lose a connection.

Order: (1) body datum and envelope; (2) one repeated or articulated part and its
interfaces; (3) the other instances as references, patterns or mirrors; (4)
joints, sockets, collision and mass; (5) presentation; (6) composed assembly and
runtime behavior.

Model to the contract, not to manufacturing detail. Add detail only when it
changes a requirement, an interface, a physics envelope or the visible identity.

## Sources before geometry

Write this next to the Twin source for each component:

1. Each source (URL, paper, drawing, image) with access date and the exact fact
   taken from it. Label everything else as a study assumption.
2. The subcomponents and the boundary between them.
3. Local frame, mount datum, handedness, envelope and all dimensions, in SI.
4. Prim types, schemas, collision, mass and inertia owner, materials,
   articulation and limits.
5. One SysML requirement per observable fact with `source`, `rationale`, `units`
   and `verification`.
6. The Rhai checks that prove it from composed USD, including missing source,
   wrong type, wrong unit, boundary and wrong reference.

Files per component: `requirements/<component>_requirements.sysml` and
`scenarios/tests/<component>_requirements.rhai`. The SysML file is the only place
for the numbers; the test loads it with `sysml_requirements::source()` and repeats
none. The assembly has its own pair for placement, symmetry, clearance, joints and
wiring. See [`sysml-requirements`](../sysml-requirements/SKILL.md).

**An unresolved source or datum stops that component.** Record it as a failing
requirement or a named study assumption. Never invent a dimension. A reference
from someone else's CAD is evidence, not an undocumented authority to import.

## Cycle for each component

Keep one windowed Editor session for the whole model.

```text
exact document, preview, target and generation
  -> contract and datum in SI metres
  -> one pure Rhai plan of typed operations
  -> review and commit this component
  -> projection ready at the matching generation
  -> query prims, bounds, relationships
  -> look at a screenshot
  -> run the component's Rhai requirement gate
  -> show the checkpoint, take feedback
```

- One cycle is one component, with only the operations it needs (for example a
  wheel with its strut and mount). Never put bus, tanks, legs, engines and panels
  in one unseen batch.
- If it is wrong, change that component or its mount contract and repeat. Do not
  stack speculative edits.
- Run its test in the same live process. Do not start a second simulator for it.
- A part that moves: run its scene once with `--check-overlaps`
  ([how](../author-rhai-tests/SKILL.md)). Allow a pair only with a reason behind
  `#`.
- **A green component does not prove its placement.** The assembly gate does.
- Reload a Twin Rhai tool with `RegisterToolLibrary` and prove it with a real
  call. Restart only when the binary changed.

Record per component: source file, target and generation, changed paths and
operation count, queried dimensions and relationships, screenshot path, gate
report, next decision. Report component gates and the assembly gate separately,
with every known blocker.

## Practices worth copying from CAD

| Practice | Here |
|---|---|
| Unapplied object scale makes dimensions ambiguous (Blender) | Normalize the transform, then measure the composed result. Never hide a scale error in a child translation |
| One body, one local frame, datum geometry, ordered features (FreeCAD) | One root, one frame, explicit mount datums, small named operations |
| A component has its own origin and identity and is referenced (Fusion) | Separate files joined by typed references and named sockets |
| Mate to one or two common references; no loops (SOLIDWORKS) | Attach to explicit datums, no duplicate constraints, verify each subassembly first |
| Named selections survive geometry edits (COMSOL) | Checks query stable paths, frames and sockets, not leaf names or pixels |

Other document types (Modelica, SysML, Rhai) use the same inspect → plan → apply →
checkpoint contract through `authoring_session`; see
[one editing contract](../../docs/scripting-guide.md#one-editing-contract-across-formats).
