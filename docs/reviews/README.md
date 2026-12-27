# Reviews & standing issues

Two kinds of file live here, and the difference is the lifecycle.

| Pattern | What it is | Lifecycle |
|---|---|---|
| `open-<name>.md` | A known defect or accepted limitation that is **not fixed**, kept deliberately visible | Stays until the issue is closed, then deleted |
| `YYYY-MM-DD-<name>.md` | An audit report from a review pass ([`skills/deep-audit`](../../skills/deep-audit/SKILL.md)) | **Deleted once its findings land** — git remembers it |

A closed report left in place reads as an open problem list, and the next
reviewer wastes a pass re-confirming it. Anything worth keeping from a report is
either a finding that is still open — which becomes an `open-*.md` — or a design
lesson, which belongs in the architecture doc for that subsystem.

[Twin navigation](twin-navigation-review.md) records context, Twin browser, search,
ownership, lifecycle, and production acceptance.

## Standing issues

- [Live USD interaction coverage](open-live-usd-interactions.md) records the Twin inventory, production checks and sources with outstanding namespace diagnostics.

- [`open-daytime-sky.md`](open-daytime-sky.md) — the computed sky of a body with
  air: the decision, its limits and open choices.
- [`open-model-authoring-ux-gaps.md`](open-model-authoring-ux-gaps.md) —
  current generic UX and runtime-evidence backlog derived from vehicle modeling
  and live simulation; it does not propose vehicle-specific core APIs.
- [`open-simulation-environment-and-signal-mirroring.md`](open-simulation-environment-and-signal-mirroring.md) —
  simulation-owned illumination with occlusion by every collider (craters, a
  rover behind another object), future thermal radiation, and on-demand
  per-body kinematics recording.
- [`open-200fps-performance-handover.md`](open-200fps-performance-handover.md) —
  the Apollo High-quality frame loop is below the stable 200 FPS target; the
  handover records the Tracy evidence and owner-first optimization plan.
- [`open-400fps-performance-handover.md`](open-400fps-performance-handover.md) —
  the current 150-FPS and sub-0.5 ms physics targets, separate app/Twin
  readiness milestones, change-driven globe LOD implementation, and measured
  startup/render blockers.
- [`open-builder-perspective-render-stalls.md`](open-builder-perspective-render-stalls.md) —
  Tracy diagnosis of the event-driven render-initialisation bursts seen when
  opening the Builder perspective; telemetry is not the dominant cause.
- [`open-rbac-not-enforced.md`](open-rbac-not-enforced.md) — **the project does
  not enforce access control.** Trusted LAN only; never expose a host to an
  untrusted network.
- [`open-2026-07-27-sandbox-windows-nightly.md`](open-2026-07-27-sandbox-windows-nightly.md) —
  defects found in the `sandbox-windows-x86_64` nightly during a tester session.
- [`open-griffin-sysml-ir-migration.md`](open-griffin-sysml-ir-migration.md) —
  Griffin's migration from flat SysML attributes and Rhai reconstruction to
  standard typed topology, bindings, constraints, and provenance over the
  neutral SysML IR.
- [`open-deterministic-simulation-contract.md`](open-deterministic-simulation-contract.md) —
  cross-domain tick determinism, async preparation/admission, physics profile,
  and replay evidence still required after stable execution ordering landed.
- [`open-determinism-sources.md`](open-determinism-sources.md) —
  every place where two runs or two machines can differ, with its owner and the
  wanted contract, and the tests that are missing.
- [`open-manipulator-joint-accuracy.md`](open-manipulator-joint-accuracy.md) —
  soft joint servos on articulated arms, the MuJoCo reference benchmark and the
  plan to close the gap.
- [`open-path-traced-surfaces.md`](open-path-traced-surfaces.md) —
  the path tracer draws WESL surfaces that are given as functions; textures and the
  globe are not possible yet.
- [`open-path-traced-media.md`](open-path-traced-media.md) —
  flames, smoke and dust are invisible to the path tracer's rays, and they
  light nothing; the design traces them in three more steps.
