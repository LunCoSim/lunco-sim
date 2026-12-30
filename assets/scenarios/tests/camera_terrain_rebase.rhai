// @timing presentation
// Near-ground movement crosses a grid cell border in both directions, and goes
// far enough each way for the render origin to recenter on the camera.
// The window owns the camera's terrain cover and the drawn frame, so both are
// requested from it.
import "lunco://scripting/tests/lib/terrain_camera.rhai" as terrain_camera;
const TEST_KIND = "editor";
const AVATAR = "/CameraRebaseTerrain/Avatar";
const START_S = 60.0;
// More than twice the origin's reach, so a leg recenters it wherever it starts.
const TRAVEL_M = 150.0;
const TRAVEL_S = 30.0;
// RENDER_ORIGIN_REACH_M, and what the camera travels before a slow frame ends.
const ORIGIN_REACH_M = 64.0;
const ORIGIN_SLACK_M = 16.0;
const SETTLE_S = 15.0;
const MAXIMUM_DRIFT_M = 0.02;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.avatar = find_path(AVATAR);
    this.reads = ();
    this.phase = "settle";
    this.checks = [];
    this.started = clock_snapshot().wall_elapsed_s;
}

// The camera's cover and its drawn position, or `()` while an answer is pending.
fn observe() {
    if this.reads == () {
        this.reads = #{
            status: request_query("TerrainLodStatus", #{}),
            drawn: request_query("ReadPresentationComponent",
                #{ paths: [AVATAR], component: "GlobalTransform", drawn: false })
        };
        return ();
    }
    let status = query_answer(this.reads.status);
    let drawn = query_answer(this.reads.drawn);
    if status.status == "pending" || drawn.status == "pending" { return (); }
    this.reads = ();
    if status.ok != true { throw "the window did not answer TerrainLodStatus: " + status; }
    status = status.data;
    let view = terrain_camera::main_cover(status, status.viewport_camera, ());
    let affine = if drawn.ok == true { drawn.data[AVATAR] } else { () };
    if view == () || affine == () { return (); }
    #{ status: status, view: view, drawn_x: affine[9] }
}

fn hold(intent, held) {
    let result = cmd("SimulateIntent", #{ intent: intent, held: held, target: this.avatar });
    if result == () || result.ok != true { throw intent + " was rejected: " + result; }
}

fn begin(phase) {
    this.phase = phase;
    this.jumped = false;
    this.leg_start = this.previous.view.position_local_m[0];
    this.started = clock_snapshot().wall_elapsed_s;
}

// Whether the leg is over: the camera has gone the distance, or the time is up.
fn leg_over(now, sign, elapsed) {
    (now.view.position_local_m[0] - this.leg_start) * sign >= TRAVEL_M || elapsed > TRAVEL_S
}

fn end_leg(now, direction) {
    let travelled = (now.view.position_local_m[0] - this.leg_start) * direction.sign;
    this.checks += [
        t_true(travelled >= TRAVEL_M,
            "near-ground camera crosses the " + direction.name + " cell border: " + travelled + " m"),
        t_true(this.jumped, "the render origin recenters during " + direction.name + " travel")];
}

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "CAMERA TERRAIN REBASE", "CAMERA_TERRAIN_REBASE");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let elapsed = clock_snapshot().wall_elapsed_s - this.started;
    if this.phase == "settle" && elapsed > START_S {
        this.checks.push(t_true(false, "the camera cover settles within " + START_S + " s"));
        this.finish();
        return;
    }
    let now = this.observe();
    if now == () { return; }
    let view = now.view;
    let settled = view.ready && now.status.stream.pending == 0;
    if this.phase == "settle" {
        if !settled { return; }
        // The camera may rest on its envelope, and never inside it.
        this.floor = view.collision_radius_m + view.collision_skin_m;
        this.tolerance = max(0.005, 4.0 * get(this.avatar, "CameraCollisionEnvelope.sweep_tolerance_m"));
        this.checks.push(t_true(abs(view.clearance_m - this.floor) <= this.tolerance,
            "rebase starts at camera-scale clearance: " + view.clearance_m));
        this.start = view.position_local_m;
        this.minimum = view.clearance_m;
        this.drift = 0.0;
        this.farthest = abs(now.drawn_x);
        this.previous = now;
        this.begin("positive");
        this.hold("right", true);
        return;
    }
    let step = view.position_local_m[0] - this.previous.view.position_local_m[0];
    this.jumped = this.jumped || abs((now.drawn_x - this.previous.drawn_x) - step) > ORIGIN_REACH_M / 2.0;
    this.farthest = max(this.farthest, abs(now.drawn_x));
    this.previous = now;
    this.minimum = min(this.minimum, view.clearance_m);
    this.drift = max(this.drift, abs(view.position_local_m[1] - this.start[1]));
    if this.phase == "positive" {
        if !this.leg_over(now, 1.0, elapsed) { return; }
        this.hold("right", false);
        this.end_leg(now, #{ name: "positive", sign: 1.0 });
        this.begin("negative");
        this.hold("left", true);
        return;
    }
    if this.phase == "negative" {
        if !this.leg_over(now, -1.0, elapsed) { return; }
        this.hold("left", false);
        this.end_leg(now, #{ name: "negative", sign: -1.0 });
        this.begin("rest");
        return;
    }
    if !settled && elapsed <= SETTLE_S { return; }
    this.checks += [
        t_true(this.minimum >= this.floor - this.tolerance,
            "both rebases preserve source clearance: " + this.minimum),
        t_true(this.drift <= MAXIMUM_DRIFT_M,
            "both rebases preserve the lateral altitude bound: " + this.drift),
        t_true(this.farthest <= ORIGIN_REACH_M + ORIGIN_SLACK_M,
            "the camera is always drawn near the render origin: " + this.farthest + " m"),
        t_true(settled, "the latest camera cover settles after both rebases")];
    this.finish();
}

fn on_stop(me, ctx) {
    if this.avatar == () { return; }
    for intent in ["right", "left"] {
        cmd("SimulateIntent", #{ intent: intent, held: false, target: this.avatar });
    }
}
