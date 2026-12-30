---
name: rust-rhai-modelica-boundary
description: Decide whether a LunCoSim feature belongs in USD, Modelica, Rhai, or Rust before implementing it, while reusing existing facts, APIs, and policy hooks.
---

# Rust, Rhai, Modelica, and USD boundary

Use this skill before adding behavior, a parser, a setting, a test, or a new
Rust dependency. The outcome is one authoritative owner and the smallest
rebuild/test surface that can express the contract.

## Read first

- [`AGENTS.md`](../../AGENTS.md) for the project contract and test boundary.
- [`00-overview.md`](../../docs/architecture/00-overview.md) and
  [`20-domain-modelica.md`](../../docs/architecture/20-domain-modelica.md) for
  the current architecture.
- [`capability-discovery`](../capability-discovery/SKILL.md) before calling a
  mechanism absent.
- [`luncosim-architecture`](../luncosim-architecture/SKILL.md) for cross-domain
  ownership and standard-USD review.

Defer to [`use-asset-library`](../use-asset-library/SKILL.md) for authored
asset placement, [`author-rhai-tool`](../author-rhai-tool/SKILL.md) for a new
Rhai tool, and [`validate-assets`](../validate-assets/SKILL.md) for authored
scene/scenario tests.

## Decision table

| Layer | Put here | Keep out |
| --- | --- | --- |
| USD | Identity, topology, hierarchy, relationships, authored transforms, variants, and standard facts such as `UsdGeom`, `UsdPhysics`, `UsdShade`, and `UsdLux`. | Runtime policy, continuous equations, and guessed topology. |
| Modelica | Every model of the simulated system: continuous equations, sampled step-by-step models (`when sample(...)`), discrete equipment logic, demo approximations, energy and domain math, and reusable physical networks. Reuse the Modelica/Rumoca surface before porting equations. | USD traversal, UI behavior, mission sequencing, and app policy. |
| Rust | Generic engine mechanisms, lifecycle and ownership seams, parsers/schema/composition/serialization, strict validation, and genuinely hot-path calculations such as pose or collision math. Expose typed facts, commands, and queries. | Model, Twin, tutorial, library-name, or product-specific policy that authored layers can express. |
| Rhai | Choosing parameters and inputs, sequencing steps, high-level orchestration, use-case glue, tunable policy, tutorial behavior, lints, verdicts, display formatting and unit presentation, and selection among generic Rust capabilities. | Any model of the simulated system (state carried between steps or quantities with physical units), safety-critical admission, and hidden engine state. |

### Models of the simulated system are Modelica

This is the canonical statement of the rule; other skills and `AGENTS.md`
link here.

A calculation that represents the simulated system belongs in Modelica from
the first prototype when it carries state from one step to the next or works
with quantities that have physical units. That includes continuous equations,
sampled models that update once a step, day or hour (`when sample(...)`),
discrete equipment logic, and quick demo approximations. A daily water,
energy or stock balance is a model even though it has no derivative.

Rhai chooses parameters and scalar inputs, sequences steps and scenarios,
formats values and units for display, and gives verdicts. It does not
recompute the model. Data selection and parsing (choosing which record or
reading to feed in) stay in Rhai.

Discrete equipment logic follows the same rule when its result belongs to the
model: what a machine, vehicle or crew member does next in a plant that is
swept and compared in batch runs. Write it with `LunCo.Process.StateMachine`
and keep live goals from users, AI planners and missions in Rhai, as scalar
inputs to that model. See
[`author-modelica-system`](../author-modelica-system/SKILL.md).

Worked example: `LunCo.Process.Examples.DailyBucket`
(`assets/models/LunCo/Process/Examples/DailyBucket.mo`) is a store filled and
emptied once a day. `storage`, `taken` and `drained` are discrete values in
`mm`, updated in one `when sample(step_time, step_time)` from `pre(storage)`.
Rhai writes `rain`, `irrigation` and `demand` (`mm/d`), advances the days and
formats `storage`; it does not repeat the balance.

**Review question for every task acceptance: which layer owns this model?**
If the answer is Rhai or Rust and the code keeps state between steps or
handles physical units, move it to Modelica before accepting the task.

Math means domain equations in Modelica; Rust still owns numerical operations
that are part of a real-time engine invariant or a generic projection.

Use Rhai's standard scalar math where it already provides the operation
(`PI`, `acos`, `sqrt`, `pow(x, y)`, trigonometry, and finite checks); the
operators `**` and `**=` are deprecated. Keep the runtime's
native engineering convention at `f64`; an explicit renderer/presentation
lowering is the normal `f32` boundary. Avian 0.8 also uses internal f32 state;
the user accepted that explicit native boundary for the 2026-10-21 migration.
TODO: qualify and address local joint/contact precision and accumulated drift.
For native dimensional motors, use `joint_drive(id)` and
`set_joint_drive(id, stiffness, damping, max_effort)`. The snapshot's `angular`
flag distinguishes slider SI units from hinge SI/radian units; USD degree
conversion belongs to the USD reader. The setter retains joint identity,
frames and targets, validates the native scalar boundary, and wakes changed
dynamic endpoints. Rhai owns sequencing, including when to suppress or restore
motor effort around a mechanical latch. Retain the observed native law rather
than duplicating its coefficients. The production `native_force_drives` scene
checks linear/angular controls and rejection without mutation.
Put shared hot vector operations
in the Rust Rhai bridge over the existing native `DVec3`/`DQuat`/transform
values: finite/validity predicates, dot/cross, clamped cosine, angle, component
access, and explicit f64 conversion. Do not rebuild vectors as arrays inside a
per-tick or per-relation loop.

At the dynamic Rhai boundary, use typed overloads and explicit Rust predicates
such as `f64_from`, `f64_only`, `array_is`, `map_is`, `string_is`,
`vec3_is_native`, and `vec3_is_valid`. String comparisons remain appropriate
for actual semantic identifiers, qualified names, paths, and enum literals;
they are not a runtime type protocol. Opaque SysML handles/AST nodes may still
need their registered domain type identity until a typed predicate exists.

For reusable CAD/mechanical checks, prefer the authored
`assets/scripting/tools/mechanical_relations.rhai` policy. It accepts resolved
native values and caller-supplied tolerances, returns residual/evidence maps,
and can be extended without a Rust rebuild. Rust should provide only the
generic numerical mechanism; SysML supplies normative intent and Rhai selects
the policy.

Numerical settings use the existing active-Twin generic settings surface.
Keep separate f64 fields for scalar, length, angle, time, and solver policy;
resolve them once at a report/solve boundary, not inside a hot loop. A missing
or integer-valued engineering tolerance is a configuration error. Never add a
Rust global epsilon or let runtime solver policy silently override a normative
SysML tolerance.

For a typed language bridge such as SysML, keep parsing, name/type resolution,
source spans, and lossless native-value conversion in Rust. Expose those
resolved types to Rhai and keep changeable project parameter checks, selectors,
limits, and verdict policy in Rhai. Do not add Rust convenience booleans such
as `is_valid_for_griffin` or project-specific dimension/range checks when the
same rule can consume the typed source value in an authored policy. A generic
API may still accept table/name selectors solely to bound transport volume;
that is distinct from encoding domain acceptance policy in the Rust source
adapter.

Use a policy hook when the decision is expected to change independently of the
engine: pass a small typed fact map in, require a closed result out, and keep
the Rust owner responsible for validation, safety limits, lifecycle, and
realization. A missing, faulting, or malformed hook result is a visible
diagnostic and an explicit no-op/hold as appropriate; it is never converted to
the first entity, a fabricated value, or an older behavior.

## Workflow

1. Discover before designing: search the current source, skills, registrations,
   maintained dependencies, and public query/command/event surfaces with
   `rg`. Identify the existing owner, reader, and test. Extend that surface
   when it is authoritative; do not add a second parser, registry, resolver,
   or fallback.
2. Separate facts from decisions. Put authored identity in USD, equations in
   Modelica, and changeable policy in Rhai. Keep Rust as the generic mechanism
   that validates facts and executes the decision. Prefer existing
   `lunco-hooks`/`lunco-hooks-rhai`, scripting `cmd`/`query`/`emit`/`on_event`,
   and existing asset tools before adding an API.
3. Minimize dependency fan-out. A new Rust edge must provide a reusable engine
   contract, not one convenience function. Split core/UI or API adapters at
   the actual dependency boundary; do not pull Bevy, rendering, physics, or a
   scripting host into a small contract crate. Native immutable preparation
   uses `lunco_core_runtime::AsyncWorkAdmission`; domain owners keep their
   typed result and deterministic commit boundary instead of adding a local
   priority scheduler. Superseded work may be withdrawn while queued. A running
   job is not preempted; reject its stale result at the owner and release only
   the exact progress operation it owns. Rhai scenario cache misses prepare
   root-source ASTs through shared admission before the fixed runner admits
   simulation. Coalesce
   identical source, asset, and runtime-revision misses into one immutable AST
   result. Buffer all currently pending results and commit them in stable actor
   order; keep exact progress holds through dependency planning, initialization,
   and the first `on_start`. Cache hits skip worker dispatch but use the same
   activation boundary. If activation runs from paused `Update`, dependency
   planning, initialization, and `on_start` retain `Simulation` context at the
   current tick; discrete event hooks retain `Lifecycle` context. Imported
   modules remain on the synchronous resolver until their complete source/tool
   graph can be captured immutably. Native admission does
   not serve wasm; use an explicit Web Worker path instead of compiling on the
   page or on its simulation thread.
4. Place tests at the observable owner. Keep Rust tests for pure lowering,
   math, parsing, schema/composition, serialization, and generic lifecycle or
   interpreter seams. Put behavior, policy, asset, long-USD, and model-backed
   tests in authored USD + Rhai production scene gates. A Rust test that loads
   a repository/Twin asset or embeds a long USDA string is a strong relocation
   signal.
5. Verify the smallest sufficient target, then review the diff for duplicate
   owners, hardcoded model/library names, `std::fs` asset access, unused
   dependencies, `#[allow(dead_code)]`, shims, aliases, and silent fallbacks.

## Existing seams to reuse

- Rumoca owns Modelica expression rendering, decoded parser string tokens,
  string escaping, checked initialization, and visible solver values. Reuse
  those APIs directly. Live scalar metadata comes from the checked DAE variables
  admitted with the worker's stepper. Retained trajectories consume Rumoca's
  checked output metadata and carry it through the experiment artifact. Keep
  rejected inputs and observation failures terminal at worker admission; only
  complete finite observations may reach runtime values and streams. Keep
  source-splice authoring and co-simulation admission
  at their LunCoSim owners. See the
  [Rumoca ownership review](../../docs/architecture/29-rumoca-runtime-contracts.md#ownership-review)
  for the retained upstream extension boundaries.

- Physical scalar endpoints use `lunco_port_core::Port::with_contract` and
  `ScalarPortContract`; aliases share the endpoint's engineering metadata.
  Use fixed `EngineUnit` definitions only for engine-owned SI endpoints.
  `SimConnection::resolved_transform` owns unit and declared-frame admission.
  Keep motor/gearbox/loss/thermal equations in Modelica, motion and contacts in
  Avian, and one state owner for each inertia. External joint effort requires
  its native motor to be disabled. Use `JointTorqueActuator::new` and
  `JointCoordinateSign`; the runtime and lint share the physical-contract reader.
  Compose `GearRatio.eta` and `DCMotor.resistance_scale` with Modelica speed and
  thermal signals for variable losses. See
  [the physical coupling contract](../../docs/architecture/22-domain-cosim.md#physical-coupling-contracts).

- `lunco-hooks` is the backend-neutral typed hook registry, one
  `HookRegistry` resource per App; `lunco-hooks-rhai` is the one Rhai adapter.
- `lunco-scripting-rhai-world` already registers authored policy files from
  `assets/scripting/policy/` and exposes the reusable world/policy surface;
  `lunco-scripting-rhai-runtime` composes it with application commands and
  persistence.
- `lunco-camera-core::DEFAULT_PRESENTATION_HOOK` is the camera example:
  Rust derives USD/ECS facts and realizes the closed decision, while the
  Rhai policy chooses `avatar`, the first authored camera, `generated`, or
  `none` for the initial presentation.
- `lunco-assets-core` and `lunco-storage` own asset resolution and storage;
  runtime/domain crates must not open asset bytes with raw filesystem paths.

## Handoff

Report: owner and why, existing capability reused, files changed, dependency
impact, focused checks, and any deliberate diagnostic/hold behavior.

Asset resolution follows the same ownership rule: USD supplies contributing-layer
anchors, Rhai supplies importing-source identity and suffix rules, and Modelica
supplies package/declaration facts. These adapters return typed locations to the
shared asset owner. They must not own filesystem/cache searches, URI percent
decoding, byte readers or UI load-state caches. Modelica resource consumers use
`SourceRootRegistry`'s immutable context and the common asynchronous asset/image
loaders; keep source-set operation and document/Twin retirement checks intact.

For impact validity envelopes, wire the native `contact_approach_speed` output
(m/s, positive closing) into Modelica. Keep energy and absorption assumptions in
the model, then use its authored event to invoke the existing coupled-object
pause from Rhai. Do not poll contact debug snapshots or infer impact speed from
post-collision body velocity. Qualify both a nominal contact and an overload,
including the paused physical pose and continuous-model clock. React to the
retained event fact and source identity; a transient output can clear before its
event reaches the consumer.
