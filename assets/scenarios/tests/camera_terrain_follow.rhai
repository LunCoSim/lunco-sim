// @timing presentation
// A long follow boom stays above the ground far beyond the colliders around the
// followed body, from every side. The boom is aimed below the ground, so only
// the camera's own clearance holds it up.
import "lunco://scripting/tests/lib/terrain_camera.rhai" as terrain_camera;
const TEST_SCENE = "scenes/tests/camera_flat_terrain.usda";
const AVATAR = "/CameraFlatTerrain/Avatar";
const TARGET = "/CameraFlatTerrain/SupportBody";
const START_S = 60.0;
const SIDE_S = 2.0;
const PREPARATION_S = 15.0;

fn yaws_rad() { [0.0, 0.8, 1.6, 2.4, 3.2, 4.0, 4.8, 5.6] }

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.avatar = find_path(AVATAR);
    this.checks = [];
    this.index = -1;
    this.done = false;
    this.started = clock_snapshot().wall_elapsed_s;
}

fn aim() {
    this.index += 1;
    this.clear = true;
    this.started = clock_snapshot().wall_elapsed_s;
    let result = cmd("SetCameraFollow", #{ distance_m: 100.0, height_m: 8.0,
        yaw_rad: yaws_rad()[this.index], pitch_rad: 0.18 });
    if cmd_refused(result) { throw "the follow direction was rejected: " + result; }
}

fn finish() {
    this.done = true;
    report_verdict(this.checks, "CAMERA TERRAIN FOLLOW", "CAMERA_TERRAIN_FOLLOW");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let elapsed = clock_snapshot().wall_elapsed_s - this.started;
    if this.index < 0 && elapsed > START_S {
        this.checks.push(t_true(false, "the camera cover settles within " + START_S + " s"));
        this.finish();
        return;
    }
    let status = this.window_query("terrain", "TerrainLodStatus", #{});
    if status == () { return; }
    let cover = terrain_camera::main_cover(status, status.viewport_camera, ());
    if this.index < 0 {
        if !terrain_camera::settled(status, cover) { return; }
        this.tolerance = terrain_camera::clearance_tolerance(this.avatar);
        this.position = cover.position_local_m;
        let followed = follow(find_path(TARGET));
        if cmd_refused(followed) { throw "FollowTarget was refused: " + followed; }
        this.aim();
        return;
    }
    this.clear = this.clear && terrain_camera::above_ground(cover, this.tolerance);
    if elapsed < SIDE_S || cover == () { return; }
    let moved = terrain_camera::distance(cover.position_local_m, this.position);
    if moved <= 1.0 && status.stream.pending > 0 && elapsed < PREPARATION_S { return; }
    let p = cover.position_local_m;
    this.checks += [
        t_true(moved > 1.0, "the boom swings to yaw " + yaws_rad()[this.index] + ": " + moved + " m"),
        t_true(this.clear, "the camera stays above the ground at yaw " + yaws_rad()[this.index]
            + ": " + cover.clearance_m + " m"),
        t_true(sqrt(p[0] * p[0] + p[2] * p[2]) > 40.0, "the camera is far from the followed body: " + p)];
    this.position = p;
    if this.index + 1 == yaws_rad().len() { this.finish(); } else { this.aim(); }
}
