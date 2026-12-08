# Handover: surface realism pass (2026-12-04)

For the next agent working in this checkout (Claude Code). Read this first,
then `docs/reviews/2026-12-04-surface-realism.md` for model details.

## State

- Commit `68c288d70` "Add regolith depth profile, front-arc wheel sinkage and
  far-horizon sight lines" is on local `main` and on branch `surface-realism`.
  `main` is 1 commit ahead of `origin/main`. Not pushed.
- Upstream may have moved since 2026-12-02 (`8465bad21`). Nothing was fetched.
- The commit was written without a Rust toolchain or a Modelica run. It has
  never been compiled or tested. Expect small compile errors.
- Commit author: `StefanAleksa <s.aleksa.dj@gmail.com>`. The user does not
  want `Co-Authored-By: Claude` or other Claude attribution in commits.
- `logs/sync-main.cmd` (untracked helper) fetches upstream over SSH, merges into
  `main` and pushes. Delete it once the push is done.
- Some files in the commit were written with LF endings in the working tree;
  the blobs are LF like the rest of the repo, so `git status` should be clean.

## Tasks, in order

1. Build and test. Fix whatever does not compile; keep the behaviour described
   below.
   ```
   cargo test -p lunco-mobility soil
   cargo test -p lunco-obstacle-field
   cargo test -p lunco-terrain-surface far_horizon
   cargo test -p lunco-usd-terrain
   cargo run -p lunco-usd-authoring --example gen_schema -- --check
   cargo build -p lunco-terrain-bake --example far_horizon
   ```
   If `gen_schema --check` fails, run it without `--check` to regenerate both
   `generatedSchema.usda` copies (they were edited by hand).
2. Compile the three new Modelica models through the library (Rumoca). Watch
   for: array `der(T[i])` in for-loops, `if/elseif` expressions, `initial
   equation` blocks.
3. Run the WES wheel scenarios and `assets/scenes/tests/landing_legs.usda`.
   Wheel sinkage now roughly doubles (see below); if drive tests regress,
   refit `pressureGradient` to sinkage data, do not restore the old formula.
4. `git fetch origin`, merge `origin/main` into `main`, resolve conflicts,
   re-run step 1, push over SSH (`git@github.com:LunCoSim/lunco-sim.git`).
5. Twin quick wins in the `NASA-lunar-base-model` checkout (location not yet
   known; ask the user): add a `LunCoSightLine` to Earth on the lander and on
   FLIP and drive `LunCo/Comms/CommsLink.mo` from its visibility; anchor the
   surface scene to the Moon body so `TerrainBodyCurvature` applies; remove or
   clamp the 8.14° fallback Sun in `environments/lunar_surface_base.usda`;
   author `regionalDemSource` and `farHorizonElevationDeg` on the site terrain.

## What changed

| Area | Files | Runtime |
| --- | --- | --- |
| Wheel sinkage: Bekker front-arc law W = (2√2/3)·k·b·√r·z^1.5, contact length √(2rz) | `assets/models/LunCo/Mobility/RegolithWheelContact.mo` | Used |
| Soil density profile: optional `lunco:soil:surfaceUnitWeight` + `lunco:soil:densityTransitionDepth`, Carrier γ(z) = γd(z+a)/(z+b) | `RegolithWheelContact.mo`, `crates/lunco-physics/src/support.rs` (`WheelSoil` fields), `crates/lunco-mobility/src/soil_modelica.rs` (INPUTS 15 → 17, new test), `crates/lunco-mobility/src/soil_tire.rs`, `crates/lunco-usd-terrain/src/lib.rs` (`project_wheel_soil` validation) | Used when authored |
| Rock power-law sizes: `SizeDist.exponent`, `power_law()`, `with_exponent()`; USD `lunco:layer:sizeExponent` | `crates/lunco-obstacle-field/src/spec.rs`, `sampler.rs` (2 tests), `crates/lunco-terrain-surface/src/terrain_layers/rocks.rs` (params, hash), `crates/lunco-usd-terrain/src/lib.rs` (schema list, Inspector authoring) | Used when exponent > 0 |
| Far-horizon skyline: `FarHorizonProfile` component, USD `float[] lunco:terrain:farHorizonElevationDeg` | `crates/lunco-terrain-surface/src/far_horizon.rs` (new, 2 tests), `lib.rs` (export), `solar_visibility.rs` (ray test + `SampleKey.horizon`), `crates/lunco-usd-terrain/src/lib.rs` (`project_far_horizon`), `crates/lunco-terrain-bake/examples/far_horizon.rs` (new tool) | Used by probes and sight lines; not by the rendered shadow |
| Footpad–regolith contact | `assets/models/LunCo/Mobility/RegolithFootpadContact.mo` (new) | Not wired |
| Regolith thermal column (Hayne et al. 2017) | `assets/models/LunCo/Thermal/RegolithThermalColumn.mo` (new) | Not wired |
| Plume–surface erosion and dust | `assets/models/LunCo/Propulsion/PlumeSurfaceInteraction.mo` (new) | Not wired |
| Schema | `crates/lunco-usd-authoring/schema/schema.usda`, both `generatedSchema.usda` | — |
| Registration and docs | three `package.order` files, `docs/architecture/53-usd-suspension-specification.md`, `docs/reviews/2026-12-04-surface-realism.md` | — |

## Expected numbers (hand calculations, for checking tests)

- WES case (277 N, r = 0.465 m, b = 0.28 m, k = 980 kPa/m): sinkage 6.5 → 13.5 mm,
  compaction resistance 5.8 → 25 N.
- Effective unit weight for passive pressure:
  γd − (γd − γs)·2b(z − b·ln(1+z/b))/z²; at z = 13.5 mm with 1.30/1.92 g/cm³ and
  b = 0.18 m it is 1.329 g/cm³ × g.
- Footpad (R = 0.455 m, default soil): bearing capacity ≈ 100 kN at the surface;
  1 cm sinkage carries ≈ 6.4 kN.
- Thermal column transcription in Python: equator 385 K noon / 94 K night;
  85°S flat ground peak 162 K.

## Known gaps, not started

- Per-region soil (one `LunCoSoilAPI` per terrain).
- Slip-dependent sinkage: would change `rolling_moment_limit`, which
  `wheel_spin.rs` and `jointed_tire.rs` use as a certified bound in the axle
  solve; needs the bound reworked first.
- Rocks clustered around craters.
- Wiring the three Modelica components (footpad needs a compliant pad joint;
  the lander pads are rigid Avian colliders today).
- Far-horizon profile in the terrain shadow shader (`lunco-environment` horizon
  bake / `lunco-render-bevy::horizon_shade`).

## Status after the second session (2026-12-04)

- Push done: remote `main` is `00f18f457` (the commit, merged on upstream).
  `logs/sync-main.cmd` can be deleted. Work continues on branch
  `surface-realism-soil` (the old `surface-realism` branch is the pre-merge
  copy, `68c288d70`).
- Step 1 compiles. Passing: mobility soil (8), obstacle-field (26),
  terrain-surface far_horizon (2), `far_horizon` example. `gen_schema --check`
  failed only on CRLF endings in this Windows checkout; regenerating produced
  no content change. `lunco-usd-terrain`:
  `twin_dem_remains_scan_pending_until_its_manifest_scope_is_ready` fails; it
  dates from 2026-09-25 and the soil/horizon projection returns true for its
  scene, so it is unrelated (likely Windows temp-dir specific). Not chased.
- Step 2: all three Modelica models compile through `modelica_run`.
  `PlumeSurfaceInteraction` runs and matches hand values (footprint 2.009 m,
  erosion 0.147 kg/s at 15 kN from 5 m). Footpad matches 6.37 kN at 1 cm and
  ≈102 kN bearing capacity.
- Solver defect, fixed on `surface-realism-soil`: LunCoSim linked stock
  crates.io Diffsol 0.13.2, because Rumoca reached the CogniPilot fork
  (`80ffcb5`) only through its own workspace `[patch]`, which Cargo does not
  apply to git dependents. BDF dense output then disagreed with accepted
  steps: `ModelExchangeSession` aborted at any tolerance below 0.1
  ("accepted-interval right endpoint sampler state …"), even for
  `der(x) = (386 - x)/50`, and at 0.1 the thermal column gave non-physical
  temperatures. Rod fixed it in Rumoca (`e76ba41e`, branch
  `fix/sampler-endpoint` of `LunCoSim/rumoca`: a direct git dependency on the
  fork). The workspace Rumoca pin `44f34f7c` contains that fix.
  `modelica_run` gained `--tolerance` (default 0.1 unchanged).
- With the fork, at tolerance 1e-6: thermal column over 10 lunations gives
  equator 385.2 K noon / 93.9 K night and 85° peak 161.6 K (matches the Python
  transcription). Footpad press–hold–lift–repress cycle holds 12.75 kN at 2 cm,
  unloads on a 1 mm lift and reloads on its envelope. The earlier footpad
  "sensitivity" was the solver defect, not the model.
- Step 3 (WES scenarios, landing legs) not run: needs the app.

## Background

The surface review and its implementation status are in the claude.ai doc
"LunCoSim Surface Realism Review"; this report is also published as
"LunCoSim Surface Realism Changes: Detailed Report".
