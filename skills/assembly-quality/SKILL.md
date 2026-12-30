---
name: assembly-quality
description: >
  Accept or review a LunCoSim USD assembly by measurement and picture: right
  dimensions and frames, no gaps, floating or missing parts, believable
  silhouette, and proof that a visual change left physics alone. Use for "does
  this rover look right", "the wheel is missing in the image", "is this ready to
  hand off", or comparing a restyled vehicle with the stock one. Not for making
  the edit (edit-usd-assembly), planning the build
  (interactive-component-authoring), or terrain, light and shadow defects
  (render-quality).
---

# Assembly acceptance gate

This skill owns the acceptance of a component or assembly. Fix what it finds
with [`edit-usd-assembly`](../edit-usd-assembly/SKILL.md). For a mission system,
also apply the
[mission and engineering quality gates](../interactive-component-authoring/references/mission-engineering-quality.md).

## Gate

Every item needs evidence from the same document, view and generation.

1. **Contract.** Root datum, envelope, mass and collision owner, attachment
   frames, interfaces, variants. Y-up, right-handed, −Z forward, SI metres.
2. **Dimensions.** Read them with `QueryUsdPrim` or `InspectUsdDocument` and
   report with `authoring_measurements::requirement_report`. For a scaled
   primitive, full size is primitive size times local scale. Do not trust
   `extent`, a screenshot or a hand-measured box. Record source, unit, path and
   generation.
3. **Structure.** Parts, sockets and joints come from authored relationships. Run
   the [audits](../edit-usd-assembly/references/evidence-and-checks.md#audits-assembly_audit).
   Visual and physical roles are explicit: a visual-only part never hides a
   missing body, joint, collider or reference.
4. **Requirements.** Generic Rhai tests use `sysml_requirements::evaluate` with
   `exists`, `children`, `attribute`, `attribute_component`, `extent_component`,
   `bounds_component` and `relationship`. Cover structure and presentation:
   stations, sockets, frames, symmetry, units. Missing or stale evidence fails.
   See [`sysml-requirements`](../sysml-requirements/SKILL.md).
5. **Picture.** See below.
6. **Runtime.** `--validate`, then the production scene test of the component and
   of the assembly.

## Look at it

- Frame each group on its own (body, gear, ramps, wheels, panels, engines) with
  separate views or `FrameUsdPreviewSelection`. Do not judge placement from an
  overview where a part is clipped or hidden.
- Wait for `projection_ready`, and note document, view and generation for each
  picture.
- Check the silhouette first (body, wheel count and orientation, legs, panels),
  then interfaces (gaps, overlaps, floating mounts), then materials and camera.
- A screenshot supports typed readback; it never replaces it.

## Review a visual change of a vehicle

Four wheel contacts can exist while a tire is missing in the picture. Require a
visible wheel at **each** station and a separate drive verdict. The example is
the [First Drive scene](../../assets/tutorials/sandbox/first_drive.usda).

### Freeze the baseline before editing

Give each run an ID. Record binary version and commit, checkout, asset root,
dependency hashes, scene, prim and variants. Compare stock and revised vehicle on
**identical** terrain and scenery; if the scenery also changes, capture the stock
vehicle on the new scenery as a control.

| Protect | Record for each variant, from composed USD |
|---|---|
| Geometry | Chassis envelope, track, wheelbase, tire radius and width, axle frames, suspension travel, collider shapes, poses and enablement |
| Mechanics | Drivetrain, wheel paths and indices, drive and brake connections, control profile. Settled mass, centre and principal inertia at the same tick; chassis mass alone leaves out mounted parts |
| Equipment | Local poses and bounds of array, supports, dish and radio. An added device or moved mount needs engineering review, even when motion matches |
| Lesson | Control release, guidance, both turn signs, waypoint sensor, arrival, braking to a stop |

### Prove each wheel is visible

Use [`render-quality`](../render-quality/SKILL.md) settings in a private
configuration. Wait until camera, materials and terrain settle. Match renderer,
preset, viewport, camera pose and FOV, exposure, Sun, epoch, rover pose and tick;
check the active camera with `SceneCameraAudit`. Keep the original PNGs.

- Overview: route and silhouette.
- Low views on both sides: axle → hub → tread → ground.
- From above and the side: mast feet, antenna sweep, panel clearance,
  intersections.

A rest pose leaves full travel unverified; say so.

**Negative control.** In a paused First Drive session, aim `/FirstDrive/Avatar`
from `[4.25, 1.31, 3.8]` at `[0, 1.02, 0]` with `SetCameraLookAt`, save a frame,
then hide the right rear wheel through `RunRhai`:

```rhai
let wheel = find_path("/FirstDrive/Rover/Suspension_RR/Wheel_RR");
if wheel < 0 { throw "Missing right rear wheel station"; }
print(cmd("SetSceneView", #{batches: [#{target: wheel, writes: [
    #{property: "visibility", value: #{Bool: #{value: false}}}
]}]}));
```

Capture the same frame; the review must **reject** it. In both states
`QueryPhysicsState` on `/FirstDrive/Rover` must report the same four
`wheel_usd_prim_path` values with valid support and unchanged loads. Repeat the
command with `value: "Clear"` and confirm that the tire returns. An unchanged,
blank or hidden view makes the check inconclusive. This edits no USD.

### Compare drive and renderer separately

**Drive.** Run [`rover_inspection`](../../assets/scenarios/tests/rover_inspection.rhai)
(shared mount geometry) and
[`tutorial_first_drive`](../../assets/scenarios/tests/tutorial_first_drive.rhai)
(the whole lesson) for each asset root. Require exit zero and both PASS verdicts.
For motion, repeat the same drive and align by tick and wheel path. Compare
position, velocity, mass, inertia, contact validity, `normal_force_n`, solar
power, battery charge and completion tick. Keep invalid-contact flags, reject
gaps, and report first difference and maximum error per channel against
tolerances fixed **before** the run.

**Frame rate.** Follow [`performance-profiling`](../performance-profiling/SKILL.md).
Hold view, workload and physics rate; warm up each view; alternate variants;
repeat windows of equal length without screenshots, recording or profiling. Report
frames per wall second, median and p95 frame interval, spread between runs, and
achieved ticks per second, with hardware and competing work.

If a delivered file or dependency changes, use a new run ID and repeat the
affected checks, or mark them **unverified**.

## Hand off

Report each gate with its report and picture path, what was not measured, and any
missing generic operation. Leave unrelated changes in the worktree alone.
