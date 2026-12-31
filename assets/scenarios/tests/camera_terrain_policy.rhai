// @timing presentation
// `avatar.allow_through_soil` lets the camera pass below the ground, and the
// ground is drawn there too. Without it the camera is held above the ground.
// The setting is saved in the Twin, so this test has a Twin of its own and
// removes the setting at the end.
import "lunco://scripting/tests/lib/terrain_camera.rhai" as terrain_camera;
const TEST_SCENE = "scenes/tests/editor/camera_terrain_policy/camera_terrain_policy.usda";
const AVATAR = "/CameraFlatTerrain/Avatar";
const SETTING = "avatar.allow_through_soil";
const RADIUS = "CameraCollisionEnvelope.radius_m";
const PHASE_S = 60.0;
const TRAVEL_S = 2.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.avatar = find_path(AVATAR);
    this.checks = [];
    this.changed = false;
    this.begin("settle");
}

fn begin(phase) {
    this.phase = phase;
    this.started = clock_snapshot().wall_elapsed_s;
}

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "CAMERA TERRAIN POLICY", "CAMERA_TERRAIN_POLICY");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let elapsed = clock_snapshot().wall_elapsed_s - this.started;
    if elapsed > PHASE_S {
        this.checks.push(t_true(false, "phase " + this.phase + " ends within " + PHASE_S + " s"));
        this.finish();
        return;
    }
    let enforced = get(this.avatar, RADIUS) != ();
    if this.phase == "allow" {
        if enforced { return; }
        this.checks.push(t_true(get_twin_setting(SETTING) == true,
            "the setting removes the camera's collision envelope"));
        terrain_camera::hold(this.avatar, "yaw_left", true);
        this.begin("down");
        return;
    }
    if this.phase == "down" || this.phase == "up" {
        if elapsed < TRAVEL_S { return; }
        terrain_camera::hold(this.avatar, if this.phase == "down" { "yaw_left" } else { "yaw_right" }, false);
        this.begin(if this.phase == "down" { "below" } else { "above" });
        return;
    }
    if this.phase == "forbid" {
        if !enforced { return; }
        this.checks.push(t_true(get_twin_setting(SETTING) == (),
            "without the setting the collision envelope is back"));
        terrain_camera::hold(this.avatar, "yaw_right", true);
        this.begin("up");
        return;
    }
    // The other phases wait for the ground that is drawn around the camera.
    let status = this.window_query("terrain", "TerrainLodStatus", #{});
    if status == () { return; }
    let cover = terrain_camera::main_cover(status, status.viewport_camera, ());
    if !terrain_camera::settled(status, cover) { return; }
    if this.phase == "settle" {
        if !enforced { return; }
        this.checks.push(t_true(get_twin_setting(SETTING) == () && cover.clearance_m > 0.0,
            "the camera starts above the ground with its collision envelope"));
        this.changed = set_twin_setting(SETTING, true);
        this.checks.push(t_true(this.changed, "the Twin accepts the setting"));
        this.begin("allow");
    } else if this.phase == "below" {
        this.checks.push(t_true(cover.clearance_m < -5.0 && status.stream.presentation_pending == 0,
            "the camera passes below the ground and the ground is drawn: " + cover.clearance_m + " m"));
        let reset = cmd("ResetTwinSetting", #{ key: SETTING });
        this.checks.push(t_true(!cmd_refused(reset), "the setting is removed: " + reset));
        this.begin("forbid");
    } else if this.phase == "above" {
        this.checks.push(t_true(cover.clearance_m > 10.0 && status.stream.presentation_pending == 0,
            "the camera returns above the ground: " + cover.clearance_m + " m"));
        this.finish();
    }
}

fn on_stop(me, ctx) {
    if this.avatar == () { return; }
    for intent in ["yaw_left", "yaw_right"] {
        cmd("SimulateIntent", #{ intent: intent, held: false, target: this.avatar });
    }
    if this.changed == true { cmd("ResetTwinSetting", #{ key: SETTING }); }
}
