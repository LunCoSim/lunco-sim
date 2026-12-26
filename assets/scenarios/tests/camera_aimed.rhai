// Aimed cameras: `lunco:cameraPose = "aimed"` keeps a moving prim in the
// picture while no script writes a camera pose.
//
// The target drifts without gravity. After it has travelled TRAVEL_M each
// camera is measured from its simulated pose:
//   Tracker        stands at its authored place and faces the target
//   Framed         holds the target at the authored framing
//   Chase          keeps its offset from the target along the scene's axes
//   Rigid          keeps its offset along the anchor's axes, up is the anchor's
//   TargetUp       up is the target's own +Y
//   Vertical       up is away from the centre of the body
//   VerticalChase  keeps its offset in the body's local vertical frame
// Negative case: Lost names a target path without a prim. It is placed, and
// its rotation stays as authored.
const TEST_KIND = "headless";
const ROOT = "/CameraAimed";
const TITLE = "CAMERA AIMED";
const CHANNEL = "CAMERA_AIMED";

// Distance the target covers before the cameras are measured, metres.
const TRAVEL_M = 18.0;
const WATCHDOG_TICKS = 3000;
// A camera is solved from the pose its frame draws; a script reads the pose of
// the last completed step. These bounds cover the target's travel in between.
const AIM_TOLERANCE_DEG = 2.0;
const PLACE_TOLERANCE_M = 0.5;
// Places that depend on prims at rest only.
const STILL_TOLERANCE_M = 0.001;
// Sine of the roll allowed between the picture's horizon and its up.
const LEVEL_TOLERANCE = 0.035;
// Framing error allowed, in fractions of half the picture.
const FRAMING_TOLERANCE = 0.05;

fn cameras() { ["Tracker", "Framed", "Chase", "Rigid", "TargetUp", "Vertical", "VerticalChase", "Lost"] }
fn prims() { ["Target", "Planet", "Mount"] }

fn simulation_dependencies(me, ctx) {
    let ids = [];
    for name in cameras() + prims() { ids.push(find_path(ROOT + "/" + name)); }
    #{ modelica_entities: [], entity_reads: ids, entity_writes: [],
       query_reads: ["QueryUsdPrim"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.ids = #{};
    for name in cameras() + prims() { this.ids[name] = find_path(ROOT + "/" + name); }
    this.target_start = world_pos3(this.ids["Target"]);
    this.tracker_first = ();
}

// Authored attributes of one fixture camera.
fn authored(name) {
    query("QueryUsdPrim", #{
        path: ROOT + "/" + name,
        attrs: ["xformOp:translate", "focalLength", "verticalAperture",
                "lunco:cameraAim:framing", "lunco:cameraAim:offset"],
    }).attrs
}

// Where `point` sits in the picture of a camera at `eye` with `rotation`:
// `x` in units of the distance ahead, `y` in fractions of half the picture's
// height, +y up.
fn picture_place(eye, rotation, point, half_height) {
    let local = qrot(quat_inverse(rotation), vsub(point, eye));
    #{ x: local.x / -local.z, y: local.y / -local.z / half_height }
}

// Degrees between a camera's heading and the direction from `eye` to `point`.
fn aim_error_deg(forward, eye, point) {
    angle_deg(forward, vnorm(vsub(point, eye)))
}

// Checks that the picture's horizon is level about `up` and the picture upright.
fn level_checks(name, rotation, up) {
    [
        t_max(vdot(qrot(rotation, vec3(1.0, 0.0, 0.0)), up), LEVEL_TOLERANCE,
            name + ": the horizon is tilted about its up"),
        t_true(vdot(qrot(rotation, vec3(0.0, 1.0, 0.0)), up) > 0.0,
            name + ": the picture is upside down"),
    ]
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let ids = this.ids;

    let missing = [];
    for name in cameras() + prims() {
        if world_pos3(ids[name]) == () { missing.push(name); }
    }
    if !missing.is_empty() {
        if sim_tick() < WATCHDOG_TICKS { return; }
        this.done = true;
        report_verdict([`no simulated pose for ${missing}`], TITLE, CHANNEL);
        return;
    }

    if this.target_start == () { this.target_start = world_pos3(ids["Target"]); }
    let target = world_pos3(ids["Target"]);
    // The first heading that faces the target, not the authored rotation a
    // camera has before its first solve.
    if this.tracker_first == () {
        let heading = world_forward3(ids["Tracker"]);
        if aim_error_deg(heading, world_pos3(ids["Tracker"]), target) <= AIM_TOLERANCE_DEG {
            this.tracker_first = heading;
        }
    }
    let travelled = vlen(vsub(target, this.target_start));
    if travelled < TRAVEL_M && sim_tick() < WATCHDOG_TICKS { return; }
    this.done = true;

    let scene_up = vec3(0.0, 1.0, 0.0);
    let eye = #{};
    let rot = #{};
    let fwd = #{};
    for name in cameras() {
        eye[name] = world_pos3(ids[name]);
        rot[name] = world_rotation_quat(ids[name]);
        fwd[name] = world_forward3(ids[name]);
    }
    let checks = [
        t_range(travelled, TRAVEL_M, 1.0e9, "the target did not travel before the watchdog"),
    ];

    // Tracker: stands still, turns with the target, level in the scene.
    let tracker = authored("Tracker");
    checks.push(t_max(vlen(vsub(eye["Tracker"], vec3_from(tracker["xformOp:translate"]))),
        STILL_TOLERANCE_M, "Tracker left its authored place"));
    checks.push(t_max(aim_error_deg(fwd["Tracker"], eye["Tracker"], target),
        AIM_TOLERANCE_DEG, "Tracker does not face its target"));
    checks.push(t_range(angle_deg(this.tracker_first, fwd["Tracker"]), 10.0, 180.0,
        "Tracker did not turn with its moving target"));
    checks += level_checks("Tracker", rot["Tracker"], scene_up);

    // Framed: the target sits at the authored framing.
    let framed = authored("Framed");
    let framing = framed["lunco:cameraAim:framing"];
    let half_height = framed["verticalAperture"] / (2.0 * framed["focalLength"]);
    let place = picture_place(eye["Framed"], rot["Framed"], target, half_height);
    checks.push(t_true(framing[1].abs() > 4.0 * FRAMING_TOLERANCE,
        "the fixture's framing is too small to measure"));
    checks.push(t_max(place.y - framing[1], FRAMING_TOLERANCE,
        "Framed: the target is not at the authored height in the picture"));
    // The fixture frames on the vertical centre line: a sideways framing is a
    // fraction of the picture's width, which the window decides.
    checks.push(t_true(framing[0] == 0.0,
        "the fixture frames sideways, which this test does not measure"));
    checks.push(t_max(place.x, FRAMING_TOLERANCE,
        "Framed: the target left the picture's vertical centre line"));
    checks += level_checks("Framed", rot["Framed"], scene_up);

    // Chase: the offset is along the scene's axes, whatever the target's attitude.
    let chase_offset = vec3_from(authored("Chase")["lunco:cameraAim:offset"]);
    checks.push(t_max(vlen(vsub(vsub(eye["Chase"], target), chase_offset)),
        PLACE_TOLERANCE_M, "Chase lost its offset from the target"));
    checks.push(t_max(aim_error_deg(fwd["Chase"], eye["Chase"], target),
        AIM_TOLERANCE_DEG, "Chase does not face its target"));
    checks += level_checks("Chase", rot["Chase"], scene_up);

    // Rigid: the offset and the up are the anchor's own.
    let mount = world_pos3(ids["Mount"]);
    let mount_rot = world_rotation_quat(ids["Mount"]);
    let mount_up = qrot(mount_rot, scene_up);
    let rigid_offset = vec3_from(authored("Rigid")["lunco:cameraAim:offset"]);
    checks.push(t_range(angle_deg(mount_up, scene_up), 20.0, 160.0,
        "the fixture's anchor is not turned against the scene"));
    checks.push(t_max(vlen(vsub(eye["Rigid"], vadd(mount, qrot(mount_rot, rigid_offset)))),
        STILL_TOLERANCE_M, "Rigid is not at its offset along the anchor's axes"));
    checks.push(t_max(aim_error_deg(fwd["Rigid"], eye["Rigid"], target),
        AIM_TOLERANCE_DEG, "Rigid does not face its target"));
    checks += level_checks("Rigid", rot["Rigid"], mount_up);

    // TargetUp: up is the target's own +Y.
    let target_up = qrot(world_rotation_quat(ids["Target"]), scene_up);
    checks.push(t_range(angle_deg(target_up, scene_up), 20.0, 160.0,
        "the fixture's target is not turned against the scene"));
    checks.push(t_max(aim_error_deg(fwd["TargetUp"], eye["TargetUp"], target),
        AIM_TOLERANCE_DEG, "TargetUp does not face its target"));
    checks += level_checks("TargetUp", rot["TargetUp"], target_up);

    // Vertical: up is away from the centre of the body.
    let planet = world_pos3(ids["Planet"]);
    let vertical_up = vnorm(vsub(eye["Vertical"], planet));
    checks.push(t_range(angle_deg(vertical_up, scene_up), 20.0, 160.0,
        "the fixture's body is not beside the scene"));
    checks.push(t_max(aim_error_deg(fwd["Vertical"], eye["Vertical"], target),
        AIM_TOLERANCE_DEG, "Vertical does not face its target"));
    checks += level_checks("Vertical", rot["Vertical"], vertical_up);

    // VerticalChase: the offset is east (+X), away from the body (+Y) and
    // south (+Z) of the target; north is toward the body's own +Y.
    let up = vnorm(vsub(target, planet));
    let pole = qrot(world_rotation_quat(ids["Planet"]), scene_up);
    let north = vnorm(vsub(pole, vscale(up, vdot(pole, up))));
    let east = vcross(north, up);
    let offset = vec3_from(authored("VerticalChase")["lunco:cameraAim:offset"]);
    let expected = vadd(target, vadd(vscale(east, offset.x),
        vsub(vscale(up, offset.y), vscale(north, offset.z))));
    checks.push(t_max(vlen(vsub(eye["VerticalChase"], expected)),
        PLACE_TOLERANCE_M, "VerticalChase is not at its offset in the local vertical frame"));
    checks.push(t_max(aim_error_deg(fwd["VerticalChase"], eye["VerticalChase"], target),
        AIM_TOLERANCE_DEG, "VerticalChase does not face its target"));
    checks += level_checks("VerticalChase", rot["VerticalChase"],
        vnorm(vsub(eye["VerticalChase"], planet)));

    // Lost: no prim at the target path. The camera is placed and not turned.
    let lost = authored("Lost");
    checks.push(t_true(find_path(ROOT + "/Nowhere") < 0,
        "the fixture's missing target exists"));
    checks.push(t_max(vlen(vsub(eye["Lost"], vec3_from(lost["xformOp:translate"]))),
        STILL_TOLERANCE_M, "Lost is not at its authored place"));
    checks.push(t_max(angle_deg(fwd["Lost"], vec3(0.0, 0.0, -1.0)), 0.01,
        "Lost turned away from its authored rotation without a target"));
    checks.push(t_range(aim_error_deg(fwd["Lost"], eye["Lost"], target), 10.0, 180.0,
        "the fixture's authored rotation of Lost already faces the target"));

    print(`${TITLE} tick=${sim_tick()} travelled=${r2(travelled)} tracker_turned_deg=${r2(angle_deg(this.tracker_first, fwd["Tracker"]))}`);
    for name in ["Tracker", "Chase", "Rigid", "TargetUp", "Vertical", "VerticalChase", "Lost"] {
        print(`${TITLE} ${name} aim_error_deg=${r4(aim_error_deg(fwd[name], eye[name], target))}`);
    }
    print(`${TITLE} Framed x=${r4(place.x)} y=${r4(place.y)}`);
    print(`${TITLE} Chase place_error_m=${r4(vlen(vsub(vsub(eye["Chase"], target), chase_offset)))}`);
    print(`${TITLE} VerticalChase place_error_m=${r4(vlen(vsub(eye["VerticalChase"], expected)))}`);
    report_verdict(checks, TITLE, CHANNEL);
}
