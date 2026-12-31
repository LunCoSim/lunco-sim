// @timing presentation
// A terrain quality that no mesh can have is refused and changes nothing.
const TEST_SCENE = "scenes/tests/camera_flat_terrain.usda";
const TIMEOUT_S = 60.0;

fn requests() {
    [#{ tile_resolution: 4 }, #{ cinematic_resolution: 4 }, #{ tile_resolution: 65, max_depth: 0 }]
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.index = 0;
    this.before = ();
    this.sent = false;
    this.checks = [];
    this.started = clock_snapshot().wall_elapsed_s;
}

fn finish() {
    this.index = -1;
    report_verdict(this.checks, "CAMERA TERRAIN QUALITY REJECTION", "CAMERA_TERRAIN_QUALITY_REJECTION");
}

fn on_tick(me, ctx) {
    if this.index < 0 { return; }
    if clock_snapshot().wall_elapsed_s - this.started > TIMEOUT_S {
        this.checks.push(t_true(false, "the window answers within " + TIMEOUT_S + " s"));
        this.finish();
        return;
    }
    if this.before != () && !this.sent {
        let result = this.window_command("quality", "SetTerrainRenderingQuality", requests()[this.index]);
        if result == () { return; }
        this.checks.push(t_true(cmd_refused(result), "the quality is refused: " + requests()[this.index]));
        this.sent = true;
    }
    let status = this.window_query("terrain", "TerrainLodStatus", #{});
    if status == () { return; }
    let config = status.config;
    if this.before == () { this.before = config; return; }
    this.checks.push(t_true(config.tile_resolution == this.before.tile_resolution
        && config.cinematic_resolution == this.before.cinematic_resolution
        && config.max_depth == this.before.max_depth, "the quality in use stays"));
    this.sent = false;
    this.index += 1;
    if this.index == requests().len() { this.finish(); }
}
