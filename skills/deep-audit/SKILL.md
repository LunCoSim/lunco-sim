---
name: deep-audit
description: >
  Audit the whole LunCoSim workspace or a large subsystem with parallel read-only
  reviewers, then turn the findings into an ordered migration plan and execute it. Use
  for "audit the codebase", "find legacy code, shims and duplicates", a periodic health
  check of USD compliance, determinism, performance, resilience and UX, or before a large
  refactor. For one diff or pull request use an ordinary code review; for splitting an
  already known list of fixes, subagent-batches; for one slow scene,
  performance-profiling.
---

# Deep audit

Three phases: parallel review, one report with a plan, batched execution.

## Phase A: read-only review

1. Start one reviewer per domain, in parallel. Each prompt says: "Do NOT run cargo, builds or tests; do
   not edit files." Each returns at most 30 findings as
   `file:line | severity | dimension | defect | evidence` and a five-line verdict.
2. Give each reviewer the open review files and tell them to report only new or still open defects, and to
   mark each known issue fixed or open after reading the source.
3. Verify a finding in the source before it enters the report.

| Dimension | Look for |
|---|---|
| USD compliance | A `lunco:` attribute where USD has an owner; an authored attribute missing from `schema.usda`; standard names with other semantics; composition arcs and `defaultPrim` |
| Modelica and co-simulation | Initialization, events, `connect` semantics; declared coupling against real behaviour; solver claims in comments |
| Performance | Unconditional systems and writes that dirty change detection; full rebuilds; allocations per frame; heavy work on the main thread; a cache cap below the resident set, which looks healthy in an idle scene |
| Duplication | Hand-written code that a dependency already has; two numeric cores for one concept; dead dependencies; a fix applied to one of two parallel paths, so search for the twin |
| Legacy | Double APIs, aliases, "temporary" bridges, surfaces without an implementation, comments about code that was never built |
| Determinism and frames | Hash or entity order that reaches physics; platform math in simulation state (`scripts/check_portable_math.sh`); poses that do not use `lunco_spatial::coords::{GridPos, RenderPos}`; `f32` narrowing of grid values; joint lifecycle; readiness gates |
| Resilience | In-flight flags that an early return never clears; panics on malformed input; one bad asset that stalls a scene; endless retries; failures that only reach the log |
| UX | Inspector values that are not from the schema; disabled controls without a reason; literal colours; missing frame, joint, inertia, force or telemetry views |
| Mission capability | Power, thermal, comms, orbit and timeline fidelity against tools such as STK, GMAT and Basilisk, with the cheapest credible way to close each gap |

## Phase B: report and plan

Write one file, `docs/reviews/YYYY-MM-DD-<name>.md`. Give each finding a stable id (U1, P1, X1), because fix
tasks refer to it.

End with ordered phases. Each phase deletes the old form in the same phase as the new one. Order: correctness
before performance; change detection before profiling, because idle churn hides measurements; schema before
inspector; shared types before wide sweeps.

Delete the report when its findings have landed; git keeps it. Move a finding that will stay open to its own
`docs/reviews/open-<name>.md`.

## Phase C: execute

Follow [`subagent-batches`](../subagent-batches/SKILL.md): separate file lots, and only the coordinator builds
and tests.

- **Attribute each failing test before you fix it**: this change, drifted asset or test, or an intentional
  negative case.
- **Shared types first.** Land the core types yourself, then start the consumer lots. Compile errors between
  lots are resolved by the one check at the end.
- **Apply every cross-lot handoff yourself.** Do not lose one.
- Add defects found during execution to the report.
- A defect in a dependency goes to its owner under the dependency rules in `AGENTS.md`; do not work around it.

## Done

Checks cover every touched owner, failures are explained, old forms are deleted, and the report is current. A
second Phase A does not find the fixed defects again.
