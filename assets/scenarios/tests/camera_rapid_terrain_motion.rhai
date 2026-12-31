// @timing presentation
// A burst of abrupt view changes never puts the camera below the ground, and the
// terrain settles for the last view.
import "lunco://scripting/tests/lib/terrain_camera.rhai" as terrain_camera;
const TEST_SCENE = "scenes/tests/camera_flat_terrain.usda";
const AVATAR = "/CameraFlatTerrain/Avatar";
const TARGET = "/CameraFlatTerrain/SupportBody";
const VIEWS = 32;
const START_S = 60.0;
const SETTLE_S = 15.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.avatar = find_path(AVATAR);
    this.checks = [];
    this.phase = "settle";
    this.started = clock_snapshot().wall_elapsed_s;
}

fn aim(distance, height, yaw) {
    let result = cmd("SetCameraFollow", #{ distance_m: distance, height_m: height, yaw_rad: yaw, pitch_rad: -0.05 });
    if cmd_refused(result) { throw "the camera pose was rejected: " + result; }
}

fn next_view() {
    let slot = this.view % 4;
    this.aim([80.0, 150.0, 100.0, 130.0][slot], [32.0, 72.0, 48.0, 64.0][slot],
        [0.0, PI(), PI() / 2.0, -PI() / 2.0][slot] + (this.view / 4).to_float() * 0.13);
    this.view += 1;
}

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "CAMERA RAPID TERRAIN MOTION", "CAMERA_RAPID_TERRAIN_MOTION");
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
        this.tolerance = terrain_camera::clearance_tolerance(this.avatar);
        this.position = cover.position_local_m;
        this.clear = true;
        this.lowest = cover.clearance_m;
        this.farthest = 0.0;
        this.view = 0;
        let followed = follow(find_path(TARGET));
        if cmd_refused(followed) { throw "FollowTarget was refused: " + followed; }
        this.next_view();
        this.phase = "burst";
        return;
    }
    this.clear = this.clear && terrain_camera::above_ground(cover, this.tolerance);
    if cover != () {
        this.lowest = min(this.lowest, cover.clearance_m);
        this.farthest = max(this.farthest, terrain_camera::distance(cover.position_local_m, this.position));
        this.position = cover.position_local_m;
    }
    // One view for each answer of the window, which is faster than it settles.
    if this.phase == "burst" {
        if this.view < VIEWS { this.next_view(); return; }
        this.aim(120.0, 55.0, 2.35);
        this.phase = "last";
        this.started = clock_snapshot().wall_elapsed_s;
        return;
    }
    let settled = terrain_camera::settled(status, cover) && elapsed > 1.0
        && status.stream.focus_resident >= status.stream.focus_wanted;
    if !settled && elapsed < SETTLE_S { return; }
    this.checks += [
        t_true(this.farthest > 5.0, "the burst moves the camera between distinct views: " + this.farthest + " m"),
        t_true(this.clear, "the camera stays above the ground through the burst: " + this.lowest + " m"),
        t_true(settled, "the terrain settles for the last view within " + SETTLE_S + " s"),
        t_true(cover != () && cover.depth < cover.effective_max_depth,
            "the distant camera is drawn with a coarser terrain")];
    this.finish();
}
