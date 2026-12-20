---
name: assembly-quality
description: >
  Build or review a componentized LunCoSim USD assembly with a realistic,
  dimensionally checkable presentation. Use when a rover, lander, payload, or
  articulated part looks disconnected, is in the wrong frame, or needs an
  Editor-first visual and requirements review.
---

# Assembly quality gate

This is the generic guardrail for assembly work. It complements
[`edit-usd-assembly`](../edit-usd-assembly/SKILL.md) and
[`build-vehicle`](../build-vehicle/SKILL.md); it does not create a second USD
authoring path.

For a mission or operations-facing assembly, use the
[mission and engineering quality gates](../interactive-component-authoring/references/mission-engineering-quality.md)
as the system-level companion: ConOps, interface control, model-fidelity
limits, fault cases, progressive verification/validation, deterministic replay,
and configuration baselines are part of assembly readiness, not post-hoc
documentation.

## Non-negotiable boundaries

- Never hand-edit `.usd`/`.usda` text, paste a generated USDA replacement, or
  mutate ECS entities to make a preview look right. USD is authored through the
  document owner and its journal; ECS is only the projection.
- Use **Editor Perspective** for component and assembly edits. Build/View are
  for composing or operating the mounted Twin. Activate the editor with the
  typed `ActivatePerspective { id: "editor" }` command and keep the focused
  preview visible while iterating.
- Use exact `DocumentId`, `UsdPreviewId`, `UsdPreviewViewId`, edit target, USD
  paths, and generation returned by discovery. Never infer an id or target from
  a display name, a screenshot, or a stale file.
- Keep identity/topology/facts in USD, mission policy and requirements in
  Twin-owned Rhai/SysML, equations in Modelica, and generic substrate in Rust.
  A missing generic capability is a small typed-tool feature request, not a
  vehicle-specific Rust implementation.

## Plan a believable assembly before adding detail

1. Define the contract in SI metres (Y-up, right-handed, -Z-forward): root
   datum, envelope, mass/collision owner, attachment frames, interfaces,
   supported variants, and the evidence that will prove it.
2. Reuse the nearest existing component or assembly. One reusable or
   articulated component gets one explicit root and a separate Twin asset;
   the assembly owns references, instances, sockets, joints, placement and
   cross-component wiring.
3. Use named mount sockets/plugs and frame relationships. Place a part with
   `assembly_builder::place_or_attach_plan`, `align_frames_plan`, or the
   mount realignment planner. Do not copy guessed translations between parts.
4. Prefer standard USD schemas and primitive geometry for silhouette,
   mounting envelopes, collision and visible identity. Add detail only when it
   changes a contract, interface, physical envelope or recognizable shape.
5. Keep independent visual and physical roles explicit. A visual proxy may be
   visual-only, but never hide a missing body, joint, collider or reference.

## The live edit loop

Use this sequence for every component and then for the composed assembly:

```text
discover document + preview + generation
  -> inspect exact composed paths and target ownership
  -> pure Rhai *_plan (typed USD ops only)
  -> review/apply with assembly_edit::batch or proposal flow
  -> wait for projection_ready and matching projected_generation
  -> QueryUsdPrim / InspectUsdDocument / lint readback
  -> Editor screenshot and image inspection
  -> component test, then assembly integration test
  -> explicit save through the Editor document owner
```

Use `RegisterToolLibrary` to hot-reload a Rhai tool in the running process;
verify a real namespaced call, not just `ListToolLibraries`. Restart only when
the Rust binary changed. Every plan must be dry, generation-aware and
idempotent or reject a completed contract; applying a plan must never silently
flatten a referenced source.

## Make the result visually checkable

- Open one preview for the assembly and use separate preview views or
  `FrameUsdPreviewSelection` to inspect the body, landing gear, ramps, wheels,
  panels and engine/nozzle clusters independently. Do not judge placement from
  an overview in which one vehicle is clipped or occluded.
- Wait for `InspectUsdViewport.projection_ready == true` before framing or
  selecting. Correlate every screenshot with the exact document/view and
  projected generation; use `view_image` to inspect the saved PNG.
- Check silhouette first (body polygon, wheel count/orientation, legs,
  ramps, panels, engine skirt), then interfaces (no gaps, overlaps or floating
  mounts), then materials/colour and camera composition. A screenshot is
  evidence, not the model or a substitute for typed readback.
- For view-only presentation changes use `SetUsdPreviewProjection`, `Frame`,
  `Pan`, `Zoom`, and camera presets. These never author USD transforms.

## Requirements and dimensions

Store reusable facts and requirements in SysML files owned by the Twin; keep
requirements separated by owning subsystem when ownership differs. Use the
dedicated [`sysml-requirements`](../sysml-requirements/SKILL.md) runbook for
source-set configuration, qualified names, validation and verification
selection. Write generic Rhai tests with `sysml_requirements::evaluate` and
checks such as `exists`, `children`, `attribute`, `attribute_component`,
`extent_component`, `bounds_component`, and `relationship`.
Tests must fail closed on missing, stale or unavailable evidence and should
cover both structure and presentation (for example the declared wheel stations,
named mount sockets, ramp frame relationships, symmetry and metric units).

Use `QueryUsdPrim`/`InspectUsdDocument` for authoritative dimensions and
`authoring_measurements::requirement_report` for repeatable reports. Convert
standard primitive size plus local scale into full extents; do not trust
`extent`, a screenshot, or a hand-measured display box. Record the source,
units, path and generation for every dimensional result.

## Review a rover visual change

Four wheel contacts can coexist with a missing tire in the image. Require a
visible wheel at **each** station and a separate drive verdict. Use the
[First Drive scene](../../assets/tutorials/sandbox/first_drive.usda) for this
example. Check the [scene defaults](../../docs/reviews/2026-12-15-first-drive-defaults.md)
and [rover topology](../../docs/reviews/2026-12-15-rover-topology.md) against
the selected variant before using their dimensions.

### Freeze the baseline before editing

Give each run an ID. Record the executable version and commit, checkout,
asset root, dependency hashes, scene, prim and variants. Compare the stock
and revised rover on **identical terrain and scenery**. If the scenery also
changes, capture a separate stock rover on that scenery as the control.

| Protect | Record for each variant |
|---|---|
| Geometry | From composed USD, record the chassis envelope, track, wheelbase, tire radius and width, axle frames, suspension travel and collider shapes, dimensions, poses and enabled state. |
| Mechanics | Record the drivetrain, wheel paths and indices, drive and brake connections and control profile. Compare settled mass (kg), centre of mass (m) and principal inertia (kg m²) at the same tick. The chassis mass alone excludes mounted parts. |
| Equipment | Compare local poses and bounds of the array, supports, dish and radio. Flag an added device or moved functional mount for engineering review, even if motion matches. |
| Lesson | Preserve control release, guidance, both signs, the waypoint sensor, arrival and braking to a stop. |

For example, the [skid rover](../../assets/vessels/rovers/skid_rover.usda)
with First Drive's solar array uses the raycast drivetrain. The station
offsets give 2.00 m track and 2.45 m wheelbase. The chassis collision box
is 2.00 × 0.30 × 3.50 m (X, Y, Z). The wheel cylinders have 0.40 m radius
and 0.30 m width. Check `Comms`, `WifiRadio` and `SolarPanel` relative to
`/FirstDrive/Rover` before treating new trim as cosmetic.

### Prove each wheel is visible

Use [render-quality](../render-quality/SKILL.md) with a private configuration.
Wait for the camera, materials and terrain to settle. Match renderer, preset,
physical viewport, camera pose and FOV, exposure, Sun, epoch, rover pose and
tick. Check the active camera with `SceneCameraAudit` after positioning it.
Keep the original `CaptureScreenshot` PNGs. In the overview check the route
and silhouette. From low views on both sides trace the axle to the hub,
tread and ground. From above and the side check mast feet, antenna sweep,
panel clearance and any intersections. Record the poses inspected. A rest
pose alone leaves full travel unverified.

Exercise a negative control in a clean, paused First Drive session with the
right rear tire unobstructed. For example, aim `/FirstDrive/Avatar` from
`[4.25, 1.31, 3.8]` at `[0, 1.02, 0]` using `SetCameraLookAt`. Save a
baseline frame. Run this through `RunRhai` and check command acceptance.

```rhai
let wheel = find_path("/FirstDrive/Rover/Suspension_RR/Wheel_RR");
if wheel < 0 { throw "Missing right rear wheel station"; }
print(cmd("SetSceneView", #{batches: [#{target: wheel, writes: [
    #{property: "visibility", value: #{Bool: #{value: false}}}
]}]}));
```

After presentation updates, capture the same frame and **reject** the
exposed carrier. In both states require `QueryPhysicsState` on
`/FirstDrive/Rover` to report the same four distinct `wheel_usd_prim_path`
values in `wheel_contacts`, with valid support and unchanged loads. Clear
the override by repeating the command with `value: "Clear"` on the write.
Confirm the tire returns. An unchanged image across the hide, a blank frame
or an occluded station makes this check inconclusive. Keep USD untouched.

### Compare the drive and the live renderer separately

Run the production [rover_inspection](../../assets/scenarios/tests/rover_inspection.rhai)
and [tutorial_first_drive](../../assets/scenarios/tests/tutorial_first_drive.rhai)
scene tests for each asset root. Require exit zero and both authored PASS
verdicts. The former screens shared mount geometry. The latter drives the
lesson through release and arrival. To compare motion, observe that same
drive with identical controls and timing. Align by simulation tick and
wheel path. Compare position, velocity, mass, inertia, contact validity,
`normal_force_n`, solar power, battery charge and completion tick. Preserve
invalid contact flags. Reject gaps and report the first difference and
maximum error per channel against tolerances fixed before the run.

For [live graphics](../performance-profiling/SKILL.md), hold the same view,
workload and physics rate. Warm each view, alternate variants and collect
repeated windows of equal duration without screenshots, recording or
profiling. Report frames divided by elapsed wall time, median and p95 of
the pooled frame intervals, per-run spread and achieved simulation ticks/s.
Record hardware, competing workloads and the acceptance limits. Leave
unmeasured claims open. If a delivered file or dependency changes, give it
a new run ID and repeat affected checks or mark them **unverified**.

## Before handoff

Run the Twin's `--validate` and production `luncosim test` checks, inspect the
focused Editor screenshots, and save only after the visual and typed gates
agree. Capture the exact report and screenshot paths, run `git diff --check`,
and stage only the authored Twin/tool/docs changes. Preserve unrelated dirty
worktree files. If a standard USD operation is missing, document the smallest
generic typed operation needed and keep the workaround in Rhai until it is
implemented.
