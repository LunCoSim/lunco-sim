// The follow camera stays outside a vehicle that overlaps an obstacle, as one
// windowed editor scene test.
//
// GateVehicle stands under a low Beam that cuts into its roof, between the
// vehicle and the point the camera aims at. The vehicle stays visible past the
// Beam, so the arm keeps its whole length.
//
// Rover has a different obstacle on each side. A tall Wall cuts into its -X side
// and would hide it: the camera must stay on the Rover's side of the Wall. A
// Block stands clear of it on the +X side: the control, which must still bring
// the camera closer. Its +Z side, where FollowTarget opens, is free.
//
// follow_camera_default_near runs the same steps with a camera that authors no
// clipping range; an avatar camera then sees from 0.1 m. follow_camera_large_near
// authors 1 m, which needs a clear sphere of 1.2 m, wider than the gap to the
// Wall, so that view cannot show the Rover (`fits_at_wall = 0`). The camera must
// still settle outside both and go on to the next view.
//
// A step ends when the camera holds still, so a camera that jumps between two
// distances times out.
const TEST_KIND = "editor";

const GATE_VEHICLE = "/FollowCameraVehicleOverlap/GateVehicle";
const ROVER = "/FollowCameraVehicleOverlap/Rover";
const ARM_M = 15.0;
const HEIGHT_M = 2.0;
const PITCH_RAD = -0.25;
const TOLERANCE_M = 0.5;
// Half the diagonal of the 2 m cubes that stand for the vehicles.
const VEHICLE_RADIUS_M = 1.732;
// The Wall's near face and the Block's near face, from the Rover's centre.
const WALL_FACE_M = 0.9;
const BLOCK_FACE_M = 6.0;
const WINDOW_FRAMES = 3600;
// Window answers over which the camera must hold still to count as settled.
const STILL_FRAMES = 40;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(GATE_VEHICLE), find_path(ROVER)], entity_writes: [],
       query_reads: ["ReadExposures", "GetReadiness", "RuntimeDiagnostics"], required_inputs: [] }
}

// Camera sides in order. The Rover is first seen from its open side, so the
// camera swings to the Wall and to the Block on the Rover's side of each.
fn steps() {
    [
        #{ name: "under the gate", target: GATE_VEHICLE, yaw_rad: 0.0, expect: "whole" },
        #{ name: "open side", target: ROVER, yaw_rad: 0.0, expect: "whole" },
        #{ name: "against the wall", target: ROVER, yaw_rad: -1.5707963, expect: "near side" },
        #{ name: "open side again", target: ROVER, yaw_rad: 0.0, expect: "whole" },
        #{ name: "block between", target: ROVER, yaw_rad: 1.5707963, expect: "shorter" },
    ]
}

fn on_start(me, ctx) {
    this.checks = [];
    this.step = 0;
    this.phase = "follow";
    this.last = ();
    this.done = false;
    this.fits_at_wall = param(me, "fits_at_wall", 1.0) > 0.5;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "FOLLOW CAMERA VEHICLE OVERLAP", "FOLLOW_CAMERA_VEHICLE_OVERLAP");
}

fn separation(a, b) {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn restart_settling() {
    this.still = 0;
    this.last = ();
    this.closest = 1.0e9;
}

fn aim() {
    this.phase = "aim";
    this.restart_settling();
    let sent = cmd("SetCameraFollow", #{ distance_m: ARM_M, height_m: HEIGHT_M,
        yaw_rad: steps()[this.step].yaw_rad, pitch_rad: PITCH_RAD });
    if cmd_refused(sent) { this.finish("SetCameraFollow refused: " + sent); }
}

fn check_step(step, eye, center, screen) {
    let arm = separation(eye, [center[0], center[1] + HEIGHT_M, center[2]]);
    print("[follow-overlap] " + step.name + " eye=" + eye + " arm=" + arm + " closest=" + this.closest);
    if step.expect == "whole" {
        this.checks.push(t_true((arm - ARM_M).abs() < TOLERANCE_M,
            step.name + ": the arm keeps its length, " + arm + " m"));
    } else if step.expect == "near side" {
        let side = center[0] - eye[0];
        this.checks.push(t_true(side < WALL_FACE_M,
            step.name + ": the camera stays on the vehicle's side of the wall, " + side + " m"));
        // A camera that never left the open side would pass the check above.
        let turned = eye[2] - center[2];
        this.checks.push(t_true(turned < ARM_M / 3.0,
            step.name + ": the camera leaves the open side, " + turned + " m"));
    } else {
        this.checks.push(t_true(arm < BLOCK_FACE_M + 1.0 && arm > BLOCK_FACE_M - 2.0,
            step.name + ": the camera moves in front of the block, " + arm + " m"));
    }
    this.checks.push(t_true(this.closest > VEHICLE_RADIUS_M,
        step.name + ": the camera stays outside the vehicle throughout, " + this.closest + " m"));
    let faults = query("RuntimeDiagnostics").findings.filter(|f| f.producer == "camera-follow" && f.severity == "error");
    this.checks.push(t_true(faults.is_empty(), step.name + ": the follow camera reports no fault, " + faults));
    if step.expect == "near side" && !this.fits_at_wall { return; }
    this.checks.push(t_true(screen != (), step.name + ": the vehicle stays in view"));
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(WINDOW_FRAMES) {
        this.finish("timed out at step " + this.step + " (" + this.phase + "), eye " + this.last);
        return;
    }
    // One look at the camera per window answer.
    if this.window_beats == this.beat { return; }
    this.beat = this.window_beats;
    let step = steps()[this.step];
    let target = find_path(step.target);
    let ray = viewport_ray([1.0, 1.0]);
    if ray == () || target < 0 || query("GetReadiness").ready != true { return; }
    // Each read renews the request, which the window answers with the frame it draws.
    let screen = viewport_position(target);
    if this.phase == "follow" {
        let sent = follow(target);
        if cmd_refused(sent) { this.finish("FollowTarget refused: " + sent); return; }
        this.phase = "opening";
        this.restart_settling();
        return;
    }
    let eye = ray.origin;
    let center = world_pos(target);
    let distance = separation(eye, center);
    if distance < this.closest { this.closest = distance; }
    let moved = if this.last == () { 1.0 } else { separation(eye, this.last) };
    this.last = eye;
    this.still = if moved < 0.001 { this.still + 1 } else { 0 };
    if this.still < STILL_FRAMES { return; }
    if this.phase == "opening" { this.aim(); return; }
    this.check_step(step, eye, center, screen);
    if this.step + 1 == steps().len() { this.finish(""); return; }
    this.step += 1;
    if steps()[this.step].target == step.target { this.aim(); } else { this.phase = "follow"; }
}
