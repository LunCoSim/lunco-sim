// @timing presentation
// A coarse view cannot admit descent into an unresolved authored dig.
import "lunco://scripting/tests/lib/terrain_camera.rhai" as terrain_camera;
const TEST_SCENE = "scenes/tests/camera_capacity_terrain.usda";
const AVATAR = "/CameraCapacityTerrain/Avatar";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["RuntimeDiagnostics"], required_inputs: [] }
}

fn moved(position, from) { terrain_camera::distance(position, from) > this.pose_tolerance }

fn rate_cover(tile_budget, what) {
    let quality = cmd("SetTerrainRenderingQuality", #{ tile_budget: tile_budget });
    this.checks.push(t_true(!cmd_refused(quality), what));
}

fn on_start(me, ctx) {
    this.avatar = find_path(AVATAR);
    this.checks = [];
    this.phase = "settle";
    this.last = ();
    this.timed = ();
    this.started = clock_snapshot().wall_elapsed_s;
}

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "CAMERA TERRAIN CAPACITY", "CAMERA_TERRAIN_CAPACITY");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.phase != this.timed { this.timed = this.phase; this.started = clock_snapshot().wall_elapsed_s; }
    if clock_snapshot().wall_elapsed_s - this.started > 90.0 {
        this.checks.push(t_true(false, "every phase ends within 90 s; stopped in phase " + this.phase + ": " + this.last));
        this.finish();
        return;
    }
    let status = this.window_query("terrain", "TerrainLodStatus", #{});
    if status == () { return; }
    let cover = terrain_camera::main_cover(status, status.viewport_camera, ());
    this.last = #{ stream: status.stream, ready: cover?.ready, wanted: cover?.wanted, resident: cover?.resident,
        waits: cover?.presentation_reason };
    if this.phase == "settle" {
        if !terrain_camera::settled(status, cover) { return; }
        this.budget = status.config.tile_budget;
        this.pose_tolerance = get(this.avatar, "CameraCollisionEnvelope.sweep_tolerance_m");
        this.checks.push(t_true(abs(cover.clearance_m - 35.0) < 0.01,
            "the ground includes the authored five-metre dig: " + cover.clearance_m + " m"));
        this.rate_cover(1, "a budget of one tile is admitted");
        this.phase = "coarse";
        return;
    }
    if cover == () { throw "the main view lost its terrain cover"; }
    let position = cover.position_local_m;
    if this.phase == "coarse" {
        if status.config.tile_budget != 1 || !cover.selection_current
            || status.stream.pending != 0 || cover.wanted != 1 || cover.drawn != 1 { return; }
        this.checks.push(t_true(cover.depth == 0 && cover.budget_refused > 0,
            "the limited cover keeps its coarse root and says what it refused"));
        terrain_camera::hold(this.avatar, "yaw_left", true);
        this.phase = "refuse";
        return;
    }
    if this.phase == "refuse" {
        if status.stream.preparation_refused == 0 || (this.refused_at != () && this.moved(position, this.refused_at)) {
            this.refused_at = position;
            this.samples = 0;
            return;
        }
        if this.refused_at == () { this.refused_at = position; this.samples = 0; }
        this.samples += 1;
        // The input is still held: only the refusal keeps the camera in place.
        if this.samples < 20 { return; }
        this.checks += [
            t_true(cover.clearance_m > 1.0,
                "the camera does not descend into ground it cannot resolve: " + cover.clearance_m + " m"),
            t_true(status.stream.pending == status.stream.selection_pending,
                "the refused request does not start its work again")];
        this.rate_cover(this.budget, "the budget is restored");
        this.phase = "descend";
        return;
    }
    if this.phase == "descend" {
        if cover.clearance_m > terrain_camera::resting_clearance(cover) + terrain_camera::clearance_tolerance(this.avatar)
            || !terrain_camera::settled(status, cover) { return; }
        terrain_camera::hold(this.avatar, "yaw_left", false);
        this.checks += [
            t_true(this.refused_at[1] - position[1] > 1.0,
                "with the budget back the camera descends into the dig: " + (this.refused_at[1] - position[1]) + " m"),
            t_true(status.stream.preparation_refused == 0, "the refusal is gone")];
        this.rest = position;
        this.samples = 0;
        this.phase = "rest";
        return;
    }
    if this.phase == "rest" {
        if this.moved(position, this.rest) || !terrain_camera::settled(status, cover) {
            this.rest = position;
            this.samples = 0;
            return;
        }
        this.samples += 1;
        if this.samples < 5 { return; }
        this.rate_cover(1, "a coarser cover is asked for while the camera rests in the dig");
        this.phase = "hold cover";
        return;
    }
    if this.phase == "hold cover" {
        if status.config.tile_budget != 1 || !cover.presentation_pending
            || status.stream.presentation_pending == 0 || status.stream.pending == 0 { return; }
        this.checks.push(t_true(!this.moved(position, this.rest) && cover.drawn > 1 && !cover.ready,
            "a coarser cover that would bury the camera is not drawn, and the camera stays"));
        this.rate_cover(this.budget, "the budget is restored again");
        this.phase = "recover";
        return;
    }
    if !terrain_camera::settled(status, cover) || status.stream.presentation_pending != 0 { return; }
    let problems = query("RuntimeDiagnostics", #{});
    this.checks += [
        t_true(!this.moved(position, this.rest) && terrain_camera::above_ground(cover, terrain_camera::clearance_tolerance(this.avatar)),
            "the fine cover returns with the camera still above it: " + cover.clearance_m + " m"),
        t_true(problems.errors == 0 && problems.warnings == 0, "no problem is left in the list: " + problems)];
    this.finish();
}

fn on_stop(me, ctx) {
    if this.avatar != () { cmd("SimulateIntent", #{ intent: "yaw_left", held: false, target: this.avatar }); }
    if this.budget != () { cmd("SetTerrainRenderingQuality", #{ tile_budget: this.budget }); }
}
