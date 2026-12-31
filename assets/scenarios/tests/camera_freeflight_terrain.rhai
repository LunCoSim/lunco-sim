// @timing presentation
// A free camera descends to its own clearance above the ground, far from the
// colliders under the physical body, travels sideways at that height without
// drift, and can move up again.
import "lunco://scripting/tests/lib/terrain_camera.rhai" as terrain_camera;
const TEST_SCENE = "scenes/tests/camera_flat_terrain.usda";
const AVATAR = "/CameraFlatTerrain/Avatar";
const HALF_EXTENT_M = 500.0;
const SUPPORT_DISTANCE_M = 100.0;
const MAXIMUM_DRIFT_M = 0.02;
const START_S = 60.0;
const DESCENT_S = 20.0;
const TRAVEL_S = 1.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["TerrainContacts"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.avatar = find_path(AVATAR);
    this.checks = [];
    this.phase = "settle";
    this.started = clock_snapshot().wall_elapsed_s;
}

fn begin(phase) {
    this.phase = phase;
    this.started = clock_snapshot().wall_elapsed_s;
}

// Physical support tiles of the ground: whether there are any, and whether one
// lies below the camera.
fn support_tiles(cover) {
    let found = #{ any: false, below: false };
    let p = cover.position_local_m;
    for tile in query("TerrainContacts", #{}).tiles {
        found.any = found.any || tile.ready;
        let side = 2.0 * HALF_EXTENT_M / pow(2.0, tile.depth.to_float());
        let x0 = -HALF_EXTENT_M + tile.x.to_float() * side;
        let z0 = -HALF_EXTENT_M + tile.z.to_float() * side;
        found.below = found.below || (p[0] >= x0 && p[0] <= x0 + side && p[2] >= z0 && p[2] <= z0 + side);
    }
    found
}

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "CAMERA FREEFLIGHT TERRAIN", "CAMERA_FREEFLIGHT_TERRAIN");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let elapsed = clock_snapshot().wall_elapsed_s - this.started;
    if this.phase == "settle" && elapsed > START_S {
        this.checks.push(t_true(false, "the camera cover settles within " + START_S + " s"));
        this.finish();
        return;
    }
    let status = this.window_query("terrain", "TerrainLodStatus", #{});
    if status == () { return; }
    let cover = terrain_camera::main_cover(status, status.viewport_camera, ());
    if this.phase == "settle" {
        if !terrain_camera::settled(status, cover) { return; }
        let support = support_tiles(cover);
        if !support.any && elapsed < START_S / 2.0 { return; }
        let p = cover.position_local_m;
        this.floor = terrain_camera::resting_clearance(cover);
        this.tolerance = terrain_camera::clearance_tolerance(this.avatar);
        this.start = cover.clearance_m;
        this.minimum = this.start;
        this.checks += [
            t_true(p[0] * p[0] + p[2] * p[2] >= SUPPORT_DISTANCE_M * SUPPORT_DISTANCE_M,
                "the camera starts far from the physical body"),
            t_true(support.any && !support.below,
                "the ground has colliders under the body only, not under the camera"),
            t_true(this.start > 10.0, "the camera starts above the ground: " + this.start + " m")];
        terrain_camera::hold(this.avatar, "yaw_left", true);
        this.begin("descend");
        return;
    }
    if cover == () { throw "the main view lost its terrain cover"; }
    let clearance = cover.clearance_m;
    this.minimum = min(this.minimum, clearance);
    if this.phase == "descend" {
        if clearance > this.floor + this.tolerance && elapsed < DESCENT_S { return; }
        // Keep pushing down for a while, so a camera that sinks is caught.
        if this.landed == () { this.landed = elapsed; }
        if elapsed < this.landed + 1.0 { return; }
        terrain_camera::hold(this.avatar, "yaw_left", false);
        this.checks += [
            t_true(clearance <= this.floor + this.tolerance,
                "the descent reaches the camera's own clearance: " + clearance + " of " + this.floor + " m"),
            t_true(this.minimum >= this.floor - this.tolerance,
                "the descent stays above the ground: " + this.minimum + " m")];
        this.from = cover.position_local_m;
        this.drift = 0.0;
        this.minimum = clearance;
        terrain_camera::hold(this.avatar, "right", true);
        this.begin("travel");
        return;
    }
    if this.phase == "travel" {
        let p = cover.position_local_m;
        this.drift = max(this.drift, abs(p[1] - this.from[1]));
        if elapsed < TRAVEL_S { return; }
        terrain_camera::hold(this.avatar, "right", false);
        this.checks += [
            t_true(terrain_camera::distance(p, this.from) > 0.5, "the camera travels sideways near the ground"),
            t_true(this.minimum >= this.floor - this.tolerance,
                "sideways travel stays above the ground: " + this.minimum + " m"),
            t_true(this.drift <= MAXIMUM_DRIFT_M, "sideways travel keeps its height: " + this.drift + " m"),
            t_true(clearance <= this.floor + this.tolerance,
                "sideways travel keeps the camera's own clearance: " + clearance + " m")];
        this.low = clearance;
        terrain_camera::hold(this.avatar, "yaw_right", true);
        this.begin("climb");
        return;
    }
    if clearance - this.low <= 5.0 && elapsed < DESCENT_S { return; }
    terrain_camera::hold(this.avatar, "yaw_right", false);
    this.checks.push(t_true(clearance - this.low > 5.0, "the camera can move up from the ground: " + clearance + " m"));
    this.finish();
}

fn on_stop(me, ctx) {
    if this.avatar == () { return; }
    for intent in ["yaw_left", "right", "yaw_right"] {
        cmd("SimulateIntent", #{ intent: intent, held: false, target: this.avatar });
    }
}
