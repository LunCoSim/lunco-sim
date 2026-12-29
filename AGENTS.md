# LunCoSim agent guide

Compact operating contract. Read `skills/START-HERE.md` for cross-host skill
routing, `skills/README.md` plus its machine-readable `skills/manifest.toml`,
then `docs/crates-index.md`,
`docs/principles.md`, the architecture index, and the relevant open review first.
If a nested `AGENTS.md` applies, follow the most specific guide and reconcile
it with this one.

Skills are portable Markdown runbooks, not runtime plugins. When a request is
unfamiliar, select one primary skill through `skills/START-HERE.md`; load
supporting skills only when the primary runbook defers to them. A host may
auto-discover the frontmatter, but agents must also support the explicit path
`skills/<name>/SKILL.md`. Do not declare a capability absent until the
capability-discovery procedure has checked skills, docs, source, registrations,
dependencies, and the live API where relevant.

The canonical skill source is root `skills/`. The MCP package copies that
validated source into its npm payload during `prepack` and exposes it through
`list_skills`, `read_skill`, and `lunco://skills`; an installed MCP server does
not launch the simulator. Run `python3 scripts/validate_skills.py` and the MCP
package checks after changing skill metadata or packaging.

## Architecture

- Rust edition policy: every repository-owned Rust package uses edition 2024.

- Prefer supported upstream APIs and application-owned integration mechanisms.
  Ask the user explicitly before forking or modifying a third-party dependency
  or publishing its changes. Maintain authorized dependency changes in an
  official fork of the upstream repository under the GitHub `LunCoSim`
  organization. Pin the published commit in the dependency manifest and
  lockfile. Do not store vendored dependency code, modified copies, or
  dependency patch files in `lunco-sim`.

- **Discover capabilities before declaring them absent.** A missing symbol,
  unfamiliar UI, failed first command, stale report, or one empty search is not
  proof that LunCoSim cannot do something. Before saying “not possible”, “not
  supported”, or “not implemented”, read the relevant skills and docs, search
  the current checkout with alternate vocabulary, identify the owning crate or
  standard USD schema, trace registrations and callers, and check maintained
  dependencies and the live API/runtime when applicable. Use
  `skills/capability-discovery/SKILL.md`; report whether the result is found,
  implemented-but-unwired, present on another branch/version, not found in the
  searched scope, or externally blocked. Reserve “impossible” for a demonstrated
  contract, dependency, platform, or permission limit.
- **SysML capability boundary.** SysML v2 support is present behind the
  `sysml` feature: standard `.sysml`/`.kerml` parsing and resolution, Twin
  source-set discovery, typed `AnalyzeSysml` facts, `ValidateSysml` source
  diagnostics, `ReadActiveTwinContract`, and the Twin `[verification]` registry
  plus `luncosim test --verification`. Keep changeable rules in separate Rhai
  policies: `lint.sysml` for structural quality,
  `sysml_requirements.rhai` for requirement/provenance verification, and
  `sysml_modelica_constraints.rhai` for geometry-constraint selection and
  Modelica assembly. Rust supplies generic mechanisms, not those decisions.
  Full KerML constraint execution, a full SysML editor, and automatic
  SysML-to-USD projection are outside the implemented subset. Read
  [`skills/sysml-requirements/SKILL.md`](skills/sysml-requirements/SKILL.md)
  before declaring a SysML capability absent.
- Read the owning source before accepting a bug claim. Check OpenUSD, Modelica,
  Avian, Bevy, or a maintained crate before adding a schema, resolver, field, or
  duplicate mechanism. When renaming/removing an API, crate, type, or binary,
  search all docs and callers and update/remove old references in the same change.
- Apply DRY as a required discovery step: before adding a feature, helper, API,
  parser, setting, or library dependency, search the repository and maintained
  dependencies for an existing capability and its authoritative owner. Reuse
  that mechanism or extend it minimally; add a new mechanism only when no
  suitable owner exists, and record the reason in the change review.
- **Do not reinvent the wheel (strict).** First check whether an existing
  mechanism can cover the feature with a small extension or composition. Add a
  new feature or refactor only when it is necessary and the outcome is
  materially better. Before hand-writing a parser, encoder, file format,
  protocol, data structure, numeric or geometric algorithm, or other general
  routine, search for an existing solution in this order: the repository's own
  crates, crates already in `Cargo.lock`, then maintained crates on crates.io.
  Use the existing solution when it fits, and prefer a pure-Rust crate that is
  already in the tree. A dependency that needs a system C library on users'
  machines (GDAL, PROJ, for example) needs explicit approval, because it changes
  every packaged build. Hand-written code is allowed only when no maintained
  option fits. The change review then names the options checked and why each
  was rejected.
- Use the current authoritative contract. Invalid state must fail visibly at its
  owner.
- Never hide invalid or missing state behind a fabricated zero, empty value,
  guessed identity, retry loop, compatibility branch, or silent fallback. A
  user-command rejection should be a terminal command result plus a concise
  warning; malformed authored topology should be reported by the owning lint
  rule. If continuing could corrupt the simulation, the owner must emit a
  structured error and hold/stop the affected operation (or fault the app
  through the runtime-fault mechanism). It must not panic or crash the process
  on user-authored data. Tests must cover the diagnostic and the non-crashing
  boundary.
- Keep one owner and one reader path. Review every change for DRY violations,
  unnecessary hardcoding, writes without readers, misplaced policy, and APIs that
  preserve an obsolete contract. Policy and tutorial-specific assertions belong
  in Rhai when the architecture permits; Rust owns shared engine mechanisms,
  kinematics, dynamics, and hot paths.
- **No hidden precision narrowing.** Canonical simulation state, requirements,
  authored parameters, and persisted values stay in their native `f64`/USD
  `double` representation. Do not silently convert them to `f32`/USD `float`
  during a simulation or storage pass. Narrowing is allowed only at an explicit
  rendering/GPU boundary, or where a USD schema mandates a lower-precision field
  (for example `extent` or a color), and that boundary must name the conversion
  and validate its range. Geometry dimensions such as `UsdGeomCylinder.radius`
  and `.height` use the schema's `double` fields.
- **The simulation has the same bits on every computer.** Code that computes
  simulation state calls `libm::sin`, `libm::pow`, `libm::exp` and the like,
  never the methods of `f64`/`f32`, whose last digit depends on the machine's C
  library, and never a kernel chosen by the processor's vector width.
  `scripts/check_portable_math.sh` enforces it; add a crate there when it starts
  to compute simulation state.
- Keep the Rust core lean. Rust exposes the generic, low-level capabilities that
  authored behavior needs; most product behavior, policy, scenario glue, and
  tutorial flow belongs in Rhai. Add Rust behavior only when it is an
  authoritative engine mechanism that cannot be expressed by composing the
  existing Rhai-facing API.
- Internal application data must cross crate, ECS, scripting, hook, and domain
  boundaries through typed Rust contracts, reflection, or the shared
  `HookValue`/equivalent value ABI. Do not use `serde_json::Value` to pass data
  inside the application. JSON is permitted only at an explicit external wire,
  persistence, or reflection-adapter boundary owned by the transport/API layer;
  the boundary must convert once and must not leak JSON into internal bridges.
  Do not expose generic Rhai `to_json`/`from_json` helpers for internal values;
  authored commands, queries, tools, hooks, and reports must stay typed. New
  APIs should make the typed path unavoidable. Any exception must name the
  external boundary and its owning adapter in the design review.
- Treat hook candidacy as a required design review. Before adding or retaining
  Rust code for a changeable lifecycle decision, routing/selection rule,
  presentation choice, permission, scenario rule, or Twin-specific behavior,
  ask whether the owner should expose a small typed hook and let Rhai provide
  the policy. A hook may expose substantial behavior through rich owner facts
  and a typed decision or action plan (`Map`, `Array`, or nested
  `Array<Map>`); the owner must validate and consume that result through its
  generic mechanism. Keep continuous math, kinematics, dynamics, hot loops,
  invariants, and generic action application in Rust or Modelica. Every hook
  review records its owner, inputs, output, installation scope, lifecycle,
  failure/required semantics, and a production Rhai test. Do not create a
  parallel hardcoded policy API or hide an unconsumed hook result.
- Generic Rust crates and tests must not enumerate, load, or assert on tutorial
  assets or lesson names. Tutorial behavior and tutorial-specific acceptance
  belong in authored USD/Rhai scene tests; only the application-owned menu and
  the shared asset layer may expose the tutorial catalog/source to consumers.
- Every new mechanism must identify its authoritative owner, real consumer, and
  production-level test.
- **Live interaction is not USD authoring.** Current motion, door/switch
  state, actuator inputs, collision participation, and presentation visibility
  belong to runtime owners. Use declared ports, `TransformEntity` with
  `Interactive` intent for discrete poses, `SetColliderEnabled` for admitted
  colliders, and `SetSceneView` for presentation. Do not update a USD layer or
  advance document generation to implement live behavior. Genuine authored
  edits reconcile only their affected consumers; a whole-stage reset remains
  reserved for genuinely stage-wide or graph-dependent changes until the
  owning graph can safely reconcile its local dependency closure. Never
  bypass a physics topology guard to make an edit appear faster. Render
  preparation must not show the debug material while its actual binding is
  pending. See `docs/architecture/50-usd-driven-visuals.md`.
- USD owns scene facts and standard fields (`doc`, `metersPerUnit`, `UsdShade`,
  `UsdPhysics`). Use composed USD reads for runtime behavior and authored-layer
  reads for authoring/document questions. A composed stage is inert: it does not
  launch Modelica, Rhai, behavior trees, physics, or rendering. Tutorials read a
  supplied stage and never open layers themselves.
- **Author USD through LunCoSim's document tools.** Never create, edit, or
  rewrite authored `.usd`, `.usda`, or `.usdc` files with shell scripts, direct
  text edits, or patch tools. Open the exact source with `OpenFile`, inspect its
  document and edit target, apply the needed schema-aware command or typed
  `ApplyUsdOp(s)`, then `SaveDocument` and read the result back. If the live API
  cannot express the needed authored change, add the smallest typed capability
  at the owning USD layer before making that change. This includes temporary
  preview scenes; use a document operation or an existing fixture instead of
  hand-writing USDA.
- Prefer existing USD schemas and properties whenever they express the authored
  fact (`UsdGeom`, `UsdShade`, `UsdPhysics`, `UsdLux`, `Usd.CollectionAPI`,
  `kind`, variants, and `inputs:`/`outputs:`). Introduce a `lunco:` property or
  API only when USD has no suitable owner, first checking the registered schema
  source and maintained readers for an existing LunCo contract. Never add an
  unregistered `lunco:` field; update `crates/lunco-usd-authoring/schema/schema.usda` and
  regenerate only when a genuinely missing project semantic is required. Keep
  editor/Rhai tools schema-aware by querying and validating the standard owner
  instead of mirroring facts into custom metadata.
- Asset identity, traversal, and storage belong to `lunco-assets`; USD runtime
  crates do not read asset bytes with `std::fs`. `lunco-usd-compose` owns USD
  dependency interpretation and assembly (sublayers, references, payloads,
  variants), consumed directly by the USD runtime packages.
- Modelica owns every model of the simulated system: anything that carries
  state between steps or has physical units, including sampled step-by-step
  and demo models. Behavior trees own sequencing; Rhai owns parameters,
  scenario glue, policy, display formatting and verdicts; Rust owns engine
  mechanisms. Ask at every task acceptance which layer owns each model; the
  rule is stated in
  [`rust-rhai-modelica-boundary`](skills/rust-rhai-modelica-boundary/SKILL.md#models-of-the-simulated-system-are-modelica).
  Production Rhai must not use `on_tick` except for test verdicts. Prefer
  events to polling.
- Assembly tools follow the same ownership rule: Rhai chooses component/socket/
  joint identities and builds explicit plans from composed USD queries; Rust
  validates generic USD topology and commits the plan through the existing
  compound journal boundary. Relationships come from explicit authored
  metadata, and no Rust-side default may hide missing metadata.
- A movable mounted part needs both a rigid body and a joint; hierarchy is not
  attachment. The `nested-body-no-joint` lint guards this.
- After adding, removing, or changing a dependency or its features in any
  manifest, run `scripts/unify_features.sh` (needs `cargo install cargo-hakari
  --locked`) and commit the regenerated `crates/workspace-hack` and
  `Cargo.lock`; `scripts/unify_features.sh --check` reports a stale list. The
  generated crate gives every member the same outside-crate features on Linux,
  so `cargo test -p <crate>` reuses the application build. Never edit its
  managed section by hand. A new opt-in feature that must stay off in a normal
  build is excluded in `.config/hakari.toml`. Build a shipped binary with
  `crates/workspace-hack/shipping_cargo.sh build --release ...`, which switches
  the list off; `scripts/build_native.sh --release` does so itself.
- Edit schema sources and regenerate with `cargo run -p lunco-usd-authoring --example gen_schema -j 4 --`; update
  `docs/crates-index.md` for crate changes. Persist user preferences through
  `lunco-settings`/`lunco-storage`, not new per-feature files. Do not use JSON
  for internal change detection. Hardcoded tunable values belong in the owning
  settings/resource/component; UI tokens come from `lunco-theme`.
- Twin-scoped timelines, tool libraries, tutorial state, status, and handles
  must be wound down on `TwinClosed` before another Twin can use those names.
  Never keep name-only global state that can run or display a previous Twin.
- Initialize scene-derived resources through `AppSceneExt::init_scene_resource`
  and implement `SceneResource` at their owner, so initialization also installs
  teardown. Tag scene-owned entities outside the scene hierarchy with
  `SceneOwned`. Use `run_scene_teardown_with_entities` to retire a scene hierarchy
  inside the shared boundary, or `run_scene_teardown` for state-only teardown;
  preserve application state only through an explicit lifetime contract.
  Ordinary egui data is for application preferences and saved configuration,
  never for scene-derived data. See
  `docs/architecture/61-scene-lifecycle-and-teardown.md` for ordering and scope.
  Change-gated producers must wake once when their scene cache resets, including
  surviving paused sources; do not require a new simulation tick to republish.
  Stateful panels keep scene-derived rows, drafts and selections in registered
  scene resources, so hidden panels also release them. Async presentation work
  validates its exact source lease as well as its revision before publication;
  a matching revision alone does not authorize work from a retired scene.
- Tutorial controls use the controller-owned `input_bindings` settings through
  Rhai `input_binding(...)`/`input_hint(...)`; progression uses semantic commands
  or authoritative state, never raw physical key names.
- Tutorial scene payloads choose fixed lighting or celestial sources in USD.
  The startup-installed `scene.time.select` Rhai policy runs once after the
  scene load and projection transaction settles. It uses a valid non-zero root
  `LunCoEpochAPI`/`lunco:time:epochJd` when authored, and current computer UTC
  converted to TDB otherwise. Physics, celestial placement, USD animation
  sampling, and DEM construction wait for that result. Missing/invalid authored
  time warns and is reported by `epoch-api-missing-time`; author a root epoch
  for repeatable celestial scenes.

## Change review and documentation

- After every architectural change, update the canonical documentation and every
  affected skill in the same change. Keep owner, API, lifecycle, and verification
  guidance current; remove obsolete instructions instead of documenting both
  generations.
- Before committing or handing off, verify the solution addresses the root cause,
  fits its authoritative architectural owner, and is robust for its real
  consumer. Review the complete diff for workarounds, legacy implementations,
  shims, fallbacks, compatibility branches, duplicated logic, stale comments,
  stale docs, and descriptions of retired or failed approaches. Keep historical
  context only when it serves a concrete maintenance need; state the current
  contract directly. Update all APIs and call sites together. If a required
  capability is missing, implement it at its authoritative owner or report the
  blocker explicitly.
- Comments must describe the code as it stands. Do not describe discarded
  approaches, previous solutions, or missing capabilities.
- A replacement is a clean cutover: delete the retired implementation, API,
  caller, fallback, shim, and documentation/test coverage for the old contract
  in the same change. Never add a compatibility alias or a test that preserves
  obsolete behavior, and do not carry the retired path forward in migration or
  history documentation as an alternate implementation.
- API replacement is complete only when every caller, public export, example,
  fixture, test, comment, runbook, and history entry uses the new contract.
  Remove compatibility shims, aliases, fallbacks, old-behavior tests, and
  migration/history descriptions of the retired behavior; never preserve both
  generations behind a conditional or fallback path.
- Worktree integration must preserve the newest target-branch changes: inspect
  both heads, resolve conflicts by combining current contracts, and regenerate
  derived API documentation from the merged runtime schema. Never resolve a
  conflict by wholesale selection of one branch when that drops a newer API or
  implementation. After the merge, repeat the legacy/shim/fallback/history
  review against the integrated tree.

## Coding guide

- Fix the root cause. Do not add a shim, alias, compatibility branch, silent
  fallback, or alternate path to hide missing or invalid behavior. A default is
  allowed only when it is the documented semantic default of an omitted input.
- When changing an interface, update every caller and its tests to the new
  contract, then remove tests for the retired contract; tests must validate only
  the authoritative behavior that should remain.
- Keep Rust lightweight and policy out of the core. Expose the smallest useful
  generic interfaces to Rhai and implement most behavior there. Do not duplicate
  an API, parser, setting, or assertion; update the authoritative interface and
  all callers together.

## Style guide

- Write short, precise responses: lead with the result, cite exact evidence, and
  state blockers without filler or speculation.
- Keep one canonical explanation per topic. Comments and runbooks explain
  design intent and verification, not retired behavior or duplicated mechanics.

## Tests and runtime

- **Run one build, the last one.** Cargo must never run two builds at once or
  back to back in one job: no concurrent builds across worktrees, no chained
  baseline-plus-branch builds, no build beside a running `cargo test`. Before
  building, confirm no other `cargo`/`rustc` process is running. Batch the
  edits, then build once, when the binary is actually needed. A comparison
  baseline is a separate, deliberate build, started only after the previous
  one finishes, and only when cheaper evidence (reading the owning code,
  existing logs) cannot classify the result.
- **Stop builds and tests that no longer serve the change.** As soon as you
  find a bug that needs a code edit, stop this task's running `cargo` builds,
  `cargo test` runs, scene-test batches, and API sessions that use the binary
  about to change. Do not let them finish against superseded code, and do not
  start new ones until the edit is complete. Stop only processes you started,
  through their task handle or the API `Exit` command, and confirm that their
  processes and ports are gone.
- **Disk-space recovery preserves source and shared caches.** Before cleanup,
  inspect free space and this checkout's `target/` size. Never delete crates,
  `Cargo.lock`, sibling worktrees, the Cargo registry, or the shared compiler
  cache. Stop only this task's live app through its API before replacing or
  removing its executable. Prefer `cargo clean -p <affected-package>` to remove
  stale package outputs while retaining unrelated incremental artifacts. If
  that cannot free enough space, `cargo clean` may remove this checkout's old
  `target/` build outputs and executables; it leaves source crates and shared
  caches intact but discards local incremental outputs. Rebuild in the normal
  `target/` directory with `-j 4` and Cargo's configured compiler wrapper; do
  not lower profile settings or use a temporary build directory as the default
  space workaround.
- Test scenes live under `assets/scenes/tests/`, scenarios under
  `assets/scenarios/tests/`. A green gate needs a negative fixture and a real
  verdict. Behavioral, policy, integration, acceptance, and regression tests
  must be authored in Rhai and exercised through the production scene-test
  binary, including negative cases, whenever the public command/query/event
  surface can observe the contract. Rust tests are only for low-level mechanisms
  that Rhai cannot observe directly, such as pure lowering/math, serialization,
  parsing, schema/composition, and generic interpreter, lifecycle, or resource
  seams. Do not duplicate an observable runtime assertion in Rust merely because
  the implementation is Rust; tutorial behavior tests belong in authored Rhai so
  tutorial edits do not require a core rebuild.
- Do not add Python scripts or Python-driven tests unless Python is the only
  option. Prefer an authored Rhai scene test: headless, `graphics`, or
  `editor` (`TEST_KIND`), driving the public command/query surface,
  including Twin file edits through `SaveSourceText` and document commands.
  Python is admissible only for a contract no Rhai test can observe, such as a
  process exit code, a launch/packaging boundary, or a multi-process session,
  and the review must name why Rhai cannot reach it.
- Do not embed repository or Twin asset paths in Rust tests. That is a strong
  signal that the test is exercising an asset/runtime contract and belongs in an
  authored USD + Rhai production scene gate (or through `ValidateAsset`/the live
  API). Rust tests may use inline source strings or pure parser/schema fixtures
  when the mechanism itself is the subject, but they must not become a second
  asset test runner or pin scene paths outside the authored test fixture. Routing
  the same asset path through `lunco-assets-core` or `lunco-storage` fixes the
  access boundary, not the test's ownership; the test still belongs beside the
  asset. Use those crates in Rust only when testing their generic identity,
  resolution, or storage mechanism with inline/temp fixtures.
- Build and invoke only the production binary resolved through `LUNCOSIM_BIN`
  for scene tests and visual validation. In a source checkout this is usually
  `target/debug/luncosim`; an installed GitHub build may be on `PATH` or at an
  absolute path. Do not use an old `sandbox` executable or hide a rebuild behind
  `cargo run`. `--validate` proves preflight only, not runtime behavior. Capture
  real exit codes and inspect authored verdicts.
- Targeted checks are the default for a focused change: format only touched Rust
  files with the repository toolchain (or the directly affected package when a
  package-level check is required), and run the narrowest relevant
  `cargo check`/`cargo test` target. Do not run `cargo fmt --all`, a workspace
  format, or a full suite unless the change spans the workspace or that broader
  scope is explicitly requested.
- Do not run Rust formatters during the edit, debug, or test loop. Run the
  repository formatter once, only after implementation and validation are
  complete and immediately before the final diff review and commit.
- Establish a behavior baseline before physics/vehicle changes and rerun it.
  Use focused tests first, then production luncosim. Use `-j 4`, the repository
  `target/`, and Cargo's configured compiler wrapper; never use managed
  temporary build directories or custom temporary files, and avoid overlapping
  Cargo builds. Minimize
  unnecessary test runs: reuse a valid result when the tested code and inputs
  have not changed, do not duplicate equivalent unit/scene coverage, and run
  the full expensive suite only after a meaningful integration change. Repeat a
  test only when its inputs changed, the previous run was invalidated (for
  example by a clean rebuild), or nondeterminism needs confirmation.
- Documentation, `AGENTS.md`, comment-only, and other minor non-behavioral edits
  do not invalidate a passing test result. Reuse the existing evidence and do
  not restart or repeat tests unless the tested code or inputs changed.
- Choose the smallest targeted check or test that covers the changed owner;
  crate-wide and workspace-wide suites are slow and should be reserved for
  changes that cross those broader boundaries.
- Minimize validation deliberately. For each focused change, use one smallest
  sufficient command: prefer `cargo check` for compile/API-only edits and one
  named test or authored scenario for a behavior change. Do not run multiple
  filtered tests that rebuild the same package, repeat a passing command after
  unchanged inputs, or run a production build merely to replace a focused
  compile check. Reuse one built test binary when several assertions are
  needed, and run one bounded integration pass before commit that covers only
  the changed owners plus required production/runtime evidence.
- Tests must assert only the current authoritative contract. Never add or keep
  a test for retired, obsolete, compatibility, or old behavior; replace the
  assertion with the new contract or remove it. Add a regression test only
  when it proves a real current failure and is the smallest sufficient coverage
  for the changed owner.
- For CPU performance profiling, use the adjacent `../tracy` checkout: build
  the production binary with its opt-in `tracy` feature, start
  `../tracy/capture/build/tracy-capture` before the app, and inspect the
  resulting capture in Tracy. Keep a separate clean run for FPS acceptance;
  profiler overhead is diagnostic, not the product-performance number.
- Full scene reload is supported; partial object/reference reload remains TODO.

## Session lifecycle

- Every controllable launch uses an explicit free API port, for example
  `"$LUNCOSIM_BIN" --api 4101` after setting `LUNCOSIM_BIN` to the installed
  command or source-checkout binary. Networking is opt-in:
  `cargo build -p lunco-luncosim --features networking`; local builds and scene
  tests must not start a multiplayer host.
- Every agent doing debugging, processing, scene inspection, or other runtime
  work must launch and use its own LunCoSim session with API access enabled on
  an explicit, free API port. Do this even when another user or agent session
  is active; sessions may run concurrently on distinct ports. Never send
  commands to, stop, restart, or reuse another session's port. For FPS
  profiling, use this task's production binary and scene in the owned session;
  record concurrent workloads that may affect the result instead of stopping
  someone else's app.
  Launch from the same repository checkout and working directory being used
  for the task. Verify the process working directory, binary path, PID, and
  port match your checkout before controlling or replacing your own session
  (`ProductionSession` in `scripts/api/runtime.py` does this on Linux, macOS
  and Windows); never use `pkill`.
- Windowed LunCoSim sessions open as regular windows on the user's desktop.
  Use headless mode when the task does not require a window. See the
  [desktop UI runbook](skills/debug-ui-interactions/SKILL.md#display-handling).
- Reuse your session for asset, shader, and Rhai reloads through its API. Before
  replacing your own session, send API `Exit`, verify its process and port are
  gone, then launch the replacement. Use `/api/commands` for reloads, telemetry,
  screenshots, and tests; use `ReloadShader` or `RunScenario` for live edits.

## UI, performance, and persistence

- Per-frame work is only for continuous rendering, physics, animation, and input.
  Otherwise use observers, asset events, change detection, revisions, or hashes.
  Heavy parsing, baking, mesh generation, and I/O must not block the UI thread.
- Deterministic execution is a hard runtime requirement: for the same admitted
  scene revision and ordered authoritative inputs, simulation ticks apply the
  same state transitions in the same order. UI responsiveness and physics
  cadence are also hard requirements; neither may wait on I/O, parsing, LOD,
  baking, persistence, or worker completion. Run separable preparation and
  non-authoritative work asynchronously with bounded admission, then validate
  and commit results at the owning deterministic boundary. Never let worker
  completion order choose authoritative state, skip physics ticks to hide
  overload, or trade determinism for responsiveness.
- Preserve runtime owner scope and clock when scheduling scripts: Core,
  Application, and Twin work are distinct, as are their Simulation,
  Interaction, Command/REPL, UI, and Presentation cadences. A nested hook
  inherits its caller's typed execution context; async dispatch does not change
  its scope, clock, logical sequence, or commit boundary. Keep live-World script
  evaluation serial until it uses an immutable input snapshot and typed,
  deterministically ordered actions. See
  [`docs/architecture/62-deterministic-runtime-and-async-boundaries.md`](docs/architecture/62-deterministic-runtime-and-async-boundaries.md).
- UI dispatches typed commands and does not mutate domain state directly. UI
  colors, spacing, and rounding come from `lunco-theme`.
- Runtime persistence loads are off by default and saves are independent; corrupt
  optional state must not prevent authored scene loading.

## Packaged desktop builds

- For installed-package testing, use exactly one dated installer from
  `https://github.com/LunCoSim/lunco-sim/releases`:
  `LunCoSim-Windows-x86_64.msi`,
  `LunCoSim-macOS-Apple-Silicon.pkg`, `LunCoSim-macOS-Intel.pkg`, or
  `LunCoSim-Linux-x86_64.AppImage`. Do not use source archives, Actions
  artifacts, raw archives, or debug binaries for packaged acceptance.
- `https://github.com/LunCoSim/lunco-sim-updates` is the machine-only Velopack
  feed, not the human installer source. Windows uses an MSI with a selected
  installation directory (`current\` is the live payload). macOS installs `LunCoSim.app` where Installer
  selects, normally `/Applications` or `~/Applications`. Linux AppImage has no
  system install: keep it writable and relaunch it from its placed path. On
  launch it registers a per-user application-menu entry and icon for desktop
  integration.
- The shared user asset cache is `lunco` in the platform user cache directory
  (`~/.cache/lunco/` on Linux, `~/Library/Caches/lunco/` on macOS,
  `%LOCALAPPDATA%\lunco\` on Windows), separate from the app. User
  configuration (settings, recents) is `lunco` in the platform config
  directory (`~/.config/lunco/` on Linux, `~/Library/Application Support/lunco/`
  on macOS, `%APPDATA%\lunco\` on Windows); `LUNCOSIM_CONFIG` overrides it. A real updater test launches the installed app/shortcut or the same
  writable AppImage;
  source builds and ordinary archives correctly report `NotInstalled`.

## Handoff

- Search with `rg` and exclude `target/`. Run `git diff --check`, focused format/
  checks, and relevant runtime tests. Fix warnings introduced by the change.
  Report exact tests, runtime/API checks, session/port state, and remaining
  blockers; never claim unobserved results.
- A session ends with its finished work on `main`. Once a change is verified,
  fetch `origin/main`, integrate it under the worktree integration rule, push
  `main`, and delete the merged branch. A fix that exists only on a topic
  branch or in a worktree is not delivered. When a change cannot land (failed
  verification, an open blocker, or an explicit request to keep it separate),
  the handoff names the branch, its head commit, and the reason.
