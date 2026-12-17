// A plan view a Twin program starts with its scene takes effect, as one
// windowed editor scene test.
//
// A Twin's programs start while the window is still provisioning the scene's
// avatar camera. Like twin_navigation, this program sends SetPivotCamera and
// SetPivotCameraLimits from on_start. The window holds both until its avatar
// can be posed, then runs them in order: each must end `applied`, and the
// avatar must be in the pivot view with the requested pitch and distance.
const TEST_KIND = "editor";

const PITCH_DEG = -35.0;
const DISTANCE_M = 45.0;
const TIMEOUT_TICKS = 900;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.done = false;
    let view = cmd("SetPivotCamera", #{ pivot: [0.0, 0.0, 0.0], pitch_deg: PITCH_DEG, distance_m: DISTANCE_M });
    let limits = cmd("SetPivotCameraLimits", #{ min_distance_m: 3.0, max_distance_m: 400.0,
        min_pitch_deg: -89.0, max_pitch_deg: -5.0 });
    if view.id == () || limits.id == () { throw "the pivot commands were not admitted: " + view + " " + limits; }
    this.ids = [view.id, limits.id];
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "PIVOT CAMERA AT SCENE START", "PIVOT_CAMERA_AT_SCENE_START");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS {
        this.finish("timed out waiting for the pivot view after the commands were answered");
        return;
    }
    if this.checks.len() == 0 {
        let results = this.ids.map(|id| command_result(id));
        if results.some(|r| r.status == "pending") { return; }
        this.checks.push(t_true(results[0].status == "applied",
            "SetPivotCamera sent at scene start is applied: " + results[0]));
        this.checks.push(t_true(results[1].status == "applied",
            "SetPivotCameraLimits sent at scene start is applied: " + results[1]));
    }
    // The window presents its rig to this World after its next frame.
    let view = pivot_camera();
    if view == () { return; }
    this.checks.push(t_true((view.goal.pitch_deg - PITCH_DEG).abs() < 1e-6,
        "the pivot view keeps the requested pitch: " + view.goal));
    this.checks.push(t_true((view.goal.distance - DISTANCE_M).abs() < 1e-6,
        "the pivot view keeps the requested distance: " + view.goal));
    this.finish("");
}
