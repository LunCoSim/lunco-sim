---
name: rust-rhai-modelica-boundary
description: >
  Decide whether one piece of behaviour belongs in USD, Modelica, Rhai or Rust before
  you write it. Use for "should this be Rhai or Modelica", "do I need Rust for this",
  a new parser, setting, policy hook, numeric helper or dependency, a balance or
  controller prototyped in a script, or a Rust test that loads assets. For a feature
  that crosses several domains, scene lifetime or async work, use
  luncosim-architecture; to check if a capability already exists, capability-discovery.
---

# Rust, Rhai, Modelica and USD boundary

The result is one owner, and the smallest rebuild and test that can express the contract.
Before you call a mechanism absent, use
[`capability-discovery`](../capability-discovery/SKILL.md).

## Decide

| Layer | Put here | Keep out |
|---|---|---|
| USD | Identity, topology, hierarchy, relationships, transforms, variants, standard facts | Policy, equations, guessed topology |
| Modelica | Every model of the simulated system: continuous, sampled, discrete equipment logic, demo approximations | USD traversal, UI, mission sequence |
| Rhai | Parameters and inputs, sequence, policy, tutorials, lints, verdicts, display formatting | State-carrying models, safety admission, hidden engine state |
| Rust | Generic mechanisms, lifecycle, parsing, composition, validation, hot-path math | Anything about one model, Twin, tutorial or product |

### Models of the simulated system are Modelica

This is the canonical statement of the rule; other skills and `AGENTS.md` link here.

A calculation that represents the simulated system belongs in Modelica from the first
prototype when it carries state from one step to the next, or works with quantities that
have physical units. That includes models that update once a step, day or hour
(`when sample(...)`), discrete equipment logic and quick demos. A daily water, energy or
stock balance is a model even though it has no derivative.

Rhai chooses parameters and scalar inputs, sequences steps, selects and parses data, formats
values for display and gives verdicts. It does not recompute the model.

What a machine, vehicle or crew member does next is also Modelica when the plant is swept and
compared in batch runs. Write it with `LunCo.Process.StateMachine`; live goals from users,
planners and missions stay in Rhai as scalar inputs. See
[`author-modelica-system`](../author-modelica-system/SKILL.md).

Example: `assets/models/LunCo/Process/Examples/DailyBucket.mo` updates `storage`, `taken` and
`drained` (`mm`) once a day from `pre(storage)`. Rhai writes `rain`, `irrigation` and `demand`
(`mm/d`), advances the days and formats `storage`.

**Review question for every task: which layer owns this model?** If Rhai or Rust keeps state
between steps or handles physical units, move it to Modelica before you accept the task.

Rust still owns numeric operations that are an engine invariant or a generic projection.

## Workflow

1. **Search** source, skills, registrations, dependencies and public commands, queries and
   events. Extend the existing owner; do not add a second parser, registry or fallback.
2. **Separate facts from decisions.** Prefer `cmd`, `query`, `emit`, `on_event`, hooks and
   existing asset tools to a new API.
3. **Use a policy hook** when a decision changes independently of the engine: a small typed
   fact map in, a closed result out. Rust validates and applies it. A missing or malformed
   result is a visible diagnostic and a hold, never the first entity, an invented value or old
   behaviour. See [`author-hook-policy`](../author-hook-policy/SKILL.md). Example:
   `lunco-camera-core::DEFAULT_PRESENTATION_HOOK`.
4. **Keep dependencies small.** A new Rust edge must give a reusable engine contract, not one
   helper. Do not pull Bevy, rendering, physics or a script host into a contract crate.
5. **Place the test at the observable owner.** A Rust test that loads a repository asset or
   holds a long USDA string belongs in a USD and Rhai scene test.
6. **Review the diff** for duplicate owners, hardcoded model or library names, `std::fs` asset
   reads, unused dependencies, `#[allow(dead_code)]`, aliases and silent fallbacks.

## Numbers and types in Rhai

- Use Rhai's standard math (`PI`, `acos`, `sqrt`, `pow(x, y)`). `**` and `**=` are deprecated.
- Values stay `f64`. The renderer narrows to `f32`, and Avian keeps some state in `f32`. Local
  joint and contact precision and long-term drift are not yet qualified; do not claim more.
- Work on native `DVec3`, `DQuat` and transforms. Do not rebuild vectors as arrays in a loop.
- Check types with `f64_from`, `f64_only`, `array_is`, `map_is`, `string_is`, `vec3_is_native`
  and `vec3_is_valid`, not by comparing type names as text.
- Tolerances come from the active Twin's settings, one `f64` per dimension, read once per report
  or solve. A missing or integer-valued tolerance is a configuration error. A solver setting never
  replaces a SysML tolerance.
- Reuse `assets/scripting/tools/mechanical_relations.rhai` for CAD-like checks.
- For a language bridge such as SysML, Rust resolves names, types and spans; project checks and
  limits stay in Rhai. Never add a Rust Boolean such as `is_valid_for_<project>`.

## Physical seams to reuse

- **Joint motors**: `joint_drive(id)` and `set_joint_drive(id, stiffness, damping, max_effort)`.
  The `angular` flag separates sliders (SI) from hinges (radians). Rhai decides when to suppress
  effort around a latch. Do not copy the drive law. Gate: `native_force_drives`.
- **Physical ports**: `lunco_port_core::Port::with_contract` with `ScalarPortContract`;
  `SimConnection::resolved_transform` admits units and frames. Each inertia has one state owner.
  External joint effort needs the native motor disabled. See
  [physical coupling](../../docs/architecture/22-domain-cosim.md#physical-coupling-contracts).
- **Impact limits**: wire `contact_approach_speed` (m/s, positive when closing) into Modelica and
  let the model's event trigger the pause from Rhai. Do not derive impact speed from the velocity
  after the collision. React to the retained event, because the output can clear first. Test a
  nominal contact and an overload.
- **Modelica text and metadata**: Rumoca owns expression rendering, string escaping and checked
  metadata. See the
  [ownership review](../../docs/architecture/29-rumoca-runtime-contracts.md#ownership-review).
- **Hooks**: `lunco-hooks` is the registry, `lunco-hooks-rhai` the adapter. Policy files load from
  `assets/scripting/policy/`.
- **Assets**: `lunco-assets-core` and `lunco-storage` resolve and read. USD, Rhai and Modelica
  adapters add only their own naming rules.
- **Native async preparation**: `lunco_core_runtime::AsyncWorkAdmission`; a stale result is rejected
  at its owner. It does not serve wasm. See
  [architecture 62](../../docs/architecture/62-deterministic-runtime-and-async-boundaries.md).

## Handoff

Report the owner and why, the capability reused, files, dependency impact, checks, and any
deliberate diagnostic or hold.
