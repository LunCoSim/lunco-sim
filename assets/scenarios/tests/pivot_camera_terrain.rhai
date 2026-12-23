// The plan view stays above the ground, as one windowed editor scene test.
//
// The pivot sits on the floor of a deep crater and the goal is a shallow view
// from beyond the rim, so the goal eye is under the ground: the negative case,
// which shows that nothing but the camera keeps the view above the surface.
// The view then turns, zooms, pans and tilts across the crater wall. In every
// window frame the shown camera must clear the ground under it. A steep view
// that needs no help must be shown exactly as asked.
const TEST_KIND = "editor";

const CLEARANCE_M = 2.0;
const TOLERANCE_M = 0.01;
const MAX_STEP_FRAMES = 900;
const FLIGHT_S = 2.0;
// Goals flown through in order, around the crater floor at the origin.
fn steps() {
    [
        #{ name: "start", yaw_deg: 0.0, pitch_deg: -5.0, distance_m: 60.0, dx: 0.0, buried: true },
        #{ name: "turn", yaw_deg: 120.0, pitch_deg: -5.0, distance_m: 60.0, dx: 0.0, buried: true },
        #{ name: "zoom", yaw_deg: 120.0, pitch_deg: -5.0, distance_m: 35.0, dx: 0.0, buried: true },
        #{ name: "pan", yaw_deg: 120.0, pitch_deg: -5.0, distance_m: 35.0, dx: 12.0, buried: true },
        #{ name: "tilt", yaw_deg: 120.0, pitch_deg: -60.0, distance_m: 60.0, dx: 12.0, buried: false },
    ]
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ReadExposures", "TerrainHeight"], required_inputs: [] }
}

fn eye(view) {
    let yaw = view.yaw_deg.to_radians();
    let pitch = view.pitch_deg.to_radians();
    let flat = view.distance * pitch.cos();
    [view.pivot[0] + flat * yaw.sin(), view.pivot[1] - view.distance * pitch.sin(),
     view.pivot[2] + flat * yaw.cos()]
}

fn clearance(view) {
    let e = eye(view);
    let ground = terrain_height(e[0], e[2]);
    if ground == () { () } else { e[1] - ground }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.step = -1;
    this.frames = 0;
    this.lowest = 1.0e9;
    this.done = false;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "PIVOT CAMERA TERRAIN", "PIVOT_CAMERA_TERRAIN");
}

fn fly(index) {
    let step = steps()[index];
    this.step = index;
    this.frames = 0;
    this.lowest = 1.0e9;
    let sent = cmd("SetPivotCamera", #{ pivot: [step.dx, terrain_height(step.dx, 0.0), 0.0],
        yaw_deg: step.yaw_deg, pitch_deg: step.pitch_deg, distance_m: step.distance_m,
        duration_s: if index == 0 { 0.0 } else { FLIGHT_S } });
    if cmd_refused(sent) { this.finish("SetPivotCamera refused at " + step.name + ": " + sent); }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let frame = this.window_query("frame", "ReadExposures", #{ surface: "engine-health" });
    if frame == () { return; }
    if frame.ok == false { this.finish("ReadExposures failed: " + frame.to_string()); return; }
    this.frames += 1;
    if this.frames > MAX_STEP_FRAMES { this.finish("timed out at step " + this.step); return; }
    if this.step < 0 {
        if terrain_height(0.0, 0.0) == () { return; }
        let limits = cmd("SetPivotCameraLimits", #{ min_distance_m: 3.0, max_distance_m: 200.0,
            min_pitch_deg: -89.0, max_pitch_deg: -5.0, ground_clearance_m: CLEARANCE_M });
        if cmd_refused(limits) { this.finish("SetPivotCameraLimits refused: " + limits); return; }
        this.fly(0);
        return;
    }
    let step = steps()[this.step];
    let view = pivot_camera();
    if view == () { return; }
    // The limits and the first view reach the window in order; measure from there.
    let arrived = (view.goal.pitch_deg - step.pitch_deg).abs() < 1.0e-6
        && (view.goal.distance - step.distance_m).abs() < 1.0e-6
        && (view.goal.yaw_deg - step.yaw_deg).abs() < 1.0e-6
        && (view.goal.pivot[0] - step.dx).abs() < 1.0e-6;
    if !arrived { return; }
    let shown = clearance(view);
    if shown == () { this.finish("no terrain under the shown camera at " + step.name); return; }
    this.lowest = min(this.lowest, shown);
    if view.flying || this.frames < 90 { return; }
    let goal = clearance(view.goal);
    print("[pivot-terrain] " + step.name + " goal clearance=" + goal + " lowest shown=" + this.lowest);
    this.checks.push(t_true(this.lowest >= CLEARANCE_M - TOLERANCE_M,
        step.name + ": the shown camera clears the ground, lowest " + this.lowest + " m"));
    if step.buried {
        this.checks.push(t_true(goal < 0.0, step.name + ": the goal alone is under the ground, " + goal + " m"));
        // A slope beside the camera counts too, so a steep wall adds height.
        this.checks.push(t_true(shown < 2.0 * CLEARANCE_M,
            step.name + ": the camera is raised only as far as needed, " + shown + " m"));
    } else {
        this.checks.push(t_true((view.pitch_deg - step.pitch_deg).abs() < 1.0e-3
            && (view.distance - step.distance_m).abs() < 1.0e-3,
            step.name + ": a clear view is shown as asked: " + view));
    }
    // The camera that draws the scene is where the rig says it is.
    let ray = viewport_ray([10.0, 10.0]);
    let drawn = if ray == () { () } else { ray.origin[1] - terrain_height(ray.origin[0], ray.origin[2]) };
    this.checks.push(t_true(drawn != () && (drawn - shown).abs() < 0.5,
        step.name + ": the drawn camera has the same clearance, " + drawn + " against " + shown + " m"));
    if this.step + 1 == steps().len() { this.finish(""); return; }
    this.fly(this.step + 1);
}
