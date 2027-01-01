# Test ownership and language boundary

> Status: Active · Audience: contributors choosing and maintaining test ownership

Rhai tests accept authored policy and observable behavior through the production binary. Rust tests cover mechanisms. The question is
who owns the decision and whether a public surface shows it, not how large the test is. To write a test, use the
[`author-rhai-tests`](../../skills/author-rhai-tests/SKILL.md) skill.

| Claim | Test |
|---|---|
| USD composition, asset edges, wheel and collision contracts | authored USD + Rhai scene |
| Assembly construction and rejection | Rhai tools in a scene, with negative plans |
| Mission, route, policy, tolerances, tutorial steps | scene + `assets/scenarios/tests/*.rhai` |
| WESL parameters of a shipped shader | `ValidateAsset` in `shader_asset_contracts` |
| Requirements and limits | a Rhai verifier that reads SysML; see [24](24-domain-sysml.md#sysml-v2-requirement-and-verification-contract) |
| Parser, AST, schema, serialization | Rust, inline source |
| Numeric primitive without a public observation | Rust |
| Dispatch, script lifecycle, authority, teardown, cache | generic Rust seam tests without product content |

## When to move a Rust test to Rhai

Move it when all are true: it asserts authored policy or an outcome; USD, commands, queries or events reach it; the fixture has a
negative or anti-trivial control; the scenario gives one terminal verdict; and the Rust test is not the only check of the mechanism.

Keep it in Rust when a scene would make the failure ambiguous or would need a test-only command. Then document the boundary and do not
weaken the claim.

- A Rust test that opens a named asset is an asset test, whatever reader it uses. Move it beside the asset.
- A Rust test that runs Rhai text with a fake world or a spy command is not a production test.
- When you delete a test, name its replacement scene and keep a negative control.

## Discovery

`luncosim test --list` examines the `.usda` and `.usdc` files under `assets/scenes/tests/` and includes a scene whose composed `LunCoProgramAPI` is
bound to a Rhai source below a `tests/` folder. Other layers are support assets. Composition and missing-source errors fail discovery.
Constants at the top of the script select how it runs:

| Constant | Values |
|---|---|
| `TEST_KIND` | omitted: deterministic headless. `graphics`: GPU pixel capture. `render-contract`: GPU without a pixel take. `editor`: a real window |
| `TEST_SCENE` | a shipped scene that `scripts/run_editor_scene_tests.sh` opens unchanged and drives as a user |
| `TEST_NOT_RUN` | why no gate can run the scenario, for example because it needs two sessions |
| `TEST_REQUIRES` | `python` or `ray_query`. The test is skipped, and reported so, where it is missing |

Put each windowed fixture in its own folder: an editor run mounts that folder as its Twin.

`run_scene_tests.sh` without a filter ends with an error when a test scene or a test scenario is neither run nor named by another file.
Give it a scene, name the scene it needs with `TEST_SCENE`, or remove it. It prints each `TEST_NOT_RUN` reason. A scene has one test:
to test an existing scene in another way, reference it from a new scene and override the `info:sourceAsset` of its test program.

## Tiers

1. **Scene gate.**

   ```bash
   ./scripts/run_scene_tests.sh --no-build --exact joint   # one scene
   ./scripts/run_scene_tests.sh --no-build route           # every scene whose name contains "route"
   ./scripts/run_scene_tests.sh --headless --shard 2/4     # the second quarter of the headless scenes
   ```

   Without `--no-build` it builds first. Up to four processes run at once (`-j`), each with `--threads 1 --jitter 0`; graphics scenes
   run one at a time. `--stress` adds a diagnostic pass with a wide pool and jitter. Every process has its own settings in memory and
   writes no saved state. A scene whose USD document is already dirty fails before it starts.

   Preparation has a wall-clock limit (`--readiness-timeout`, 420 s by default), because compile time differs between machines.
   `SCENE_TIMEOUT` (900 s) stops a hung run. `--max-ticks` limits admitted steps over all scene replacements.

2. **Live session.** Edit and run again without a restart:

   ```bash
   target/debug/luncosim --api 4101 --scene scenes/tests/sensor.usda
   ./scripts/api/run_rhai_test.sh 4101 assets/scripting/tests/test_usd_query.rhai /SandboxScene/Box
   ```

3. **Rust mechanisms.**

   ```bash
   ./scripts/run_rust_tests.sh -p lunco-modelica-core --module ast_mut_topology -- --nocapture
   ./scripts/run_rust_tests.sh -p lunco-usd-sim --filter usd_connection_mechanics::rewire_derives_at_load_and_clears
   ```

   `--check` only compiles, `--no-run` links, and `--lib` selects inline tests.

The scripts run in Bash on Linux and macOS and in Git Bash on Windows. `LUNCOSIM_PYTHON` overrides the interpreter, and pixel tests need
ImageMagick.

## Useful observations

- `QueryPhysicsState { id }` reports body mode, velocities, computed mass, `inertia_tensor_kgm2`, readiness, collider presence and
  `collider_local_bounds`. Compare `computed_mass_finite` and `computed_inertia_finite` first.
  A script that reads it every tick names what it needs, `fields: ["wheel_contacts"]`: the whole answer takes a quarter of a millisecond.
  For the load or spring travel of a wheel, read its ports `wheel_load` and `suspension_compression` instead.
- `assets/scripting/tools/physics_acceptance.rhai` holds the shared contact, pose, drive and motion checks. The fixture gives paths and
  thresholds.
- A flat `Plane` is not a streamed DEM. `TerrainLodStatus` on it would be falsely green. No deterministic DEM fixture covers terrain
  streaming yet.
- Readiness does not prove that the requested scene opened. Check that its root prim is present.
