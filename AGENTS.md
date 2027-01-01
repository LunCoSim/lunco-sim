# LunCoSim agent guide

The operating contract for every change. A nested `AGENTS.md` adds rules for its
folder; follow the most specific one.

**Start here.** Pick one primary runbook from the routing table in
[`skills/README.md`](skills/README.md) and load others only when it defers to
them. Find the owning crate in [`docs/crates-index.md`](docs/crates-index.md) and
the design in [`docs/architecture/README.md`](docs/architecture/README.md). Check
[`docs/reviews/`](docs/reviews/README.md) for a known open problem before you
diagnose one.

## 1. Before you write code

- **Search before you say no.** "Not supported" needs evidence: search skills, docs,
  source, registrations, dependencies and the live API with more than one
  vocabulary ([`capability-discovery`](skills/capability-discovery/SKILL.md)).
  Report found, unwired, on another branch, not found in the searched scope, or
  externally blocked. "Impossible" needs a proven limit.
- **Reuse before you add.** Look in this repository, then `Cargo.lock`, then
  crates.io. Extend the existing owner. Hand-write a parser, format, protocol or
  algorithm only when no maintained option fits, and name in the review what you
  checked and why it was rejected. Prefer pure Rust that is already in the tree.
- **Read the owning source** before you accept a bug claim or a stale report.
- **Ask the user first** before you:
  - add a dependency that needs a system C library on users' machines;
  - fork or change a third-party dependency, or publish such a change. Authorized
    changes live in a fork under the GitHub `LunCoSim` organization, pinned by
    commit in the manifest and lockfile. `LunCoSim/bevy` is already authorized:
    commit on its `luncosim` branch and move every Bevy pin to that one commit.
    Rumoca and Rhai stay on upstream. Never store vendored code or dependency
    patches here.

## 2. Which layer owns it

| Layer | Owns | Never put here |
|---|---|---|
| USD | Scene facts: parts, transforms, materials, physics, ports, connections | Behavior; a composed stage is inert |
| Modelica | Every model of the simulated system: anything with state between steps or physical units, also in demos | Scene traversal, policy |
| Rhai | Policy, parameters, scenario glue, tutorials, display formatting, test verdicts | State-carrying models; `on_tick`, except for test verdicts |
| Behavior trees | Sequencing | |
| SysML/KerML | Requirements and verification cases ([supported subset](skills/sysml-requirements/SKILL.md)) | Executable scene topology |
| Rust | Generic engine mechanisms, kinematics, dynamics, hot paths | Product, tutorial or Twin-specific behavior |

Full rule: [`rust-rhai-modelica-boundary`](skills/rust-rhai-modelica-boundary/SKILL.md#models-of-the-simulated-system-are-modelica).
State which layer owns each model when you hand off a task.

- **Rust stays small.** Add it only for a generic mechanism that the Rhai-facing
  API cannot compose. For a changeable decision (lifecycle, selection,
  presentation, permission), offer a typed hook and put the policy in Rhai
  ([`author-hook-policy`](skills/author-hook-policy/SKILL.md)).
- **One owner, one reader path.** Every new mechanism names its owner, its real
  consumer and its production-level test. No duplicate API, parser, setting or
  policy, and no write without a reader.
- **Typed data inside the application.** Use Rust types, reflection or `HookValue`
  across crates, ECS, scripts and hooks. `serde_json::Value` belongs only to an
  external wire or persistence adapter, which converts once. Do not expose
  `to_json`/`from_json` to Rhai.
- **Prefer events to polling.** Per-frame work is only for rendering, physics,
  animation and input.

## 3. Rules that must not break

- **Fail visibly.** Never hide missing or invalid state behind a zero, an empty
  value, a guess, a retry loop or a silent fallback. A rejected command returns a
  result and a short warning. Malformed authored data gets a lint finding. If
  continuing could corrupt the simulation, report a structured error and hold the
  operation. Never panic on user-authored data. Test the diagnostic too.
- **Same bits on every computer.** The same scene and ordered inputs give the same
  state. Simulation code calls `libm::sin`, `libm::pow` and so on, never the
  `f64`/`f32` methods, and never a kernel chosen by processor width.
  `scripts/check_portable_math.sh` enforces it; add a crate there when it starts
  to compute simulation state. In Rhai write `pow(x, y)`, not `**`.
- **Keep `f64`.** Simulation state, requirements, parameters and saved values stay
  `f64`/USD `double`. Narrow only at a named, range-checked rendering boundary or
  where a USD schema requires it (`extent`, colors).
- **Nothing blocks a tick or the UI.** I/O, parsing, baking and mesh work run
  asynchronously with bounded admission and commit at the owner's deterministic
  boundary. Completion order never decides state, and physics ticks are never
  skipped. Hooks inherit the caller's scope and clock; script evaluation on the
  live World stays serial
  ([doc 62](docs/architecture/62-deterministic-runtime-and-async-boundaries.md)).
- **Scene and Twin state is torn down.** Initialize scene-derived resources with
  `AppSceneExt::init_scene_resource`, tag entities outside the hierarchy with
  `SceneOwned`, and clear Twin-scoped names and handles on `TwinClosed`. Async
  results check their source lease and revision before they publish
  ([doc 61](docs/architecture/61-scene-lifecycle-and-teardown.md)).
- **Clean cutover.** A replacement deletes the old code, callers, tests, docs and
  comments in the same change. No shim, alias, compatibility branch or test of the
  old behavior. Fix the root cause.
- **Look an entity up in an index; never search for it.** `GlobalEntityId` and
  `UsdPrimPath` keep `lunco_core::GlobalEntityIndex` and `UsdPrimIndex` through
  their own component hooks, in every World, and nothing else can write to them.
  Take the entity from the index, then read the rest with `query.get(entity)`;
  walk one stage with `UsdPrimIndex::stage_prims`. Do not keep a private id or
  path map, iterate an identity query to find a match, or call
  `World::iter_entities`. A new identity component gets its index the same way.
  `scripts/check_entity_indexes.sh` enforces it.

## 4. USD and assets

- **Never edit `.usd`, `.usda` or `.usdc` with a text editor, script or patch**,
  including temporary scenes. `OpenFile`, check the edit target, apply
  `ApplyUsdOp`/`ApplyUsdOps`, `SaveDocument`, then read the result back. If an
  edit cannot be expressed, add the smallest typed operation at the USD layer.
  A Twin may generate whole layers from parameters when the generator is their only
  source. It saves them through `ReplaceSource` and `SaveDocument`, or without a
  simulation through `write_text` of `luncosim run`, which checks each layer. The
  Twin's `AGENTS.md` names those files.
- **Live interaction is not authoring.** Use ports, `TransformEntity` with
  `Interactive` intent, `SetColliderEnabled` and `SetSceneView`. Do not touch a
  layer or advance the document for motion, switches or visibility.
- **Standard schemas first.** Add a `lunco:` property only when USD has no owner
  for the fact. Then edit `crates/lunco-usd-authoring/schema/schema.usda` and run
  `cargo run -p lunco-usd-authoring --example gen_schema`. Never use an
  unregistered `lunco:` field.
- **Hierarchy is not attachment.** A movable mounted part needs a rigid body and a
  joint (`nested-body-no-joint` lint).
- Runtime behavior reads the composed stage; authoring questions read the layer.
- Asset identity and storage belong to `lunco-assets`; USD composition belongs to
  `lunco-usd-compose`. USD runtime crates do not read assets with `std::fs`.
- A reproducible celestial scene authors `lunco:time:epochJd` on its root;
  otherwise it starts at the computer's current time.

## 5. UI and settings

- UI dispatches typed commands and never mutates domain state. Colors, spacing and
  rounding come from `lunco-theme`.
- Persist preferences through `lunco-settings`/`lunco-storage`, not new files. A
  tunable value belongs to its owner's setting, resource or component.
- Tutorials name controls with `input_binding(...)`/`input_hint(...)` and advance
  on commands or authoritative state, never on physical keys.

## 6. Build

- All packages use Rust edition 2024. Use the repository `target/` and the default
  number of jobs.
- **Build once, at the end.** Batch the edits, then build when you need the binary.
  Run at most one Cargo job per checkout and three across all worktrees; count the
  running ones first. A comparison baseline is a separate build, made only when
  code and logs cannot answer the question.
- **Stop what no longer matters.** When you find a bug that needs an edit, stop
  your own builds, tests and sessions that use the old binary. Stop only what you
  started.
- After a dependency or feature change, run `scripts/unify_features.sh` and commit
  `crates/workspace-hack` and `Cargo.lock`. Build shipped binaries with
  `crates/workspace-hack/shipping_cargo.sh build --release ...`.
- GitHub builds take hours. Never start a build or release workflow unasked.
- **Low disk space:** check free space and this checkout's `target/`, then run
  `cargo clean -p <package>`, or `cargo clean` if that is not enough. First check
  that no other session runs a binary from it. Never delete sources, lockfiles,
  other worktrees, the Cargo registry or the compiler cache.

## 7. Test

- **Use the smallest check that covers the change**: `cargo check` for API-only
  edits, one named test or scene for behavior. Reuse a passing result while its
  code and inputs are unchanged; documentation edits do not invalidate one. Run a
  full suite only for a workspace-wide change or on request.
- **Behavior is tested in Rhai**: scenes in `assets/scenes/tests/`, scenarios in
  `assets/scenarios/tests/`, run by the production binary, with a negative case
  and a real verdict ([`author-rhai-tests`](skills/author-rhai-tests/SKILL.md)).
- **Rust tests cover only what Rhai cannot observe**: math, parsing, serialization,
  schema and lifecycle seams. They use inline or temporary fixtures, never
  repository, Twin or tutorial paths. Run them with `scripts/run_rust_tests.sh`.
- **Python is the last resort**, for process exit codes, packaging or
  multi-process sessions. The review says why Rhai cannot do it.
- Tests assert only the current contract. Record a baseline before a physics or
  vehicle change and rerun it afterwards.
- `--validate` proves that files parse and lint, not that they work. Capture real
  exit codes and read the verdicts.
- Format only the touched Rust files, once, just before the final diff review.

## 8. Run the application

- Use the production binary: `LUNCOSIM_BIN`, normally `target/debug/luncosim` from
  this checkout. Do not launch it with `cargo run`.
- **Own your session.** Launch from your checkout with an explicit free port
  (`"$LUNCOSIM_BIN" --api 4101`). Never command, stop or reuse another session.
  Check the PID, binary path, working directory and port before you control one.
- Stop it with the API command `Exit`, never `pkill`, and confirm that the process
  and port are gone. Reload assets, shaders and scripts through the API.
- Use headless mode when no window is needed; windows open on the user's desktop.
- Networking is opt-in (`--features networking`). Local tests never start a
  multiplayer host.
- Profile with Tracy; measure FPS in a separate clean run
  ([`performance-profiling`](skills/performance-profiling/SKILL.md)).
- Test an installed package only with an official installer
  ([`packaged-builds`](skills/packaged-builds/SKILL.md)).

## 9. Documentation

- Update the canonical doc and the affected skills in the same change: one topic,
  one home, links instead of copies
  ([`update-documents`](skills/update-documents/SKILL.md)).
- Docs and comments describe the code as it is. No history, discarded approaches
  or retired behavior; Git keeps those. Delete a review when its findings land.
- Update `docs/crates-index.md` when crates change. Run
  `python3 scripts/validate_skills.py` when skills change.

## 10. Finish

1. Review the whole diff: root cause fixed, right owner, no duplicates, shims,
   stale comments or stale docs. Run `git diff --check` and fix new warnings.
2. Finished work lands on `main`. Fetch `origin/main` and merge both sides'
   current contracts; never resolve a conflict by taking one side whole.
   Regenerate derived files, push, then delete the merged branch.
3. If it cannot land, name the branch, its head commit and the reason.
4. Report briefly, result first: checks run and their outcome, session and port
   state, what was not verified, and blockers. Never claim an unobserved result.
