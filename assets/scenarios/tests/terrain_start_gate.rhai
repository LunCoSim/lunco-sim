// The simulation clock starts only once the scene's terrain can carry a body.
//
// `terrain_start_gate.usda` holds a body 2 m above a DEM terrain. On its first
// tick the body must still be at its authored height with nothing left to
// prepare, and it must then come to rest on the terrain. The scene restarts
// once and must meet the same contract from the reload.
//
// The negative case: `terrain_start_gate_failure.usda` declares the terrain
// fault and opens `terrain_start_gate_missing_dem.usda`, whose DEM source does
// not exist. The run must end on that fault instead of waiting for terrain.
const TEST_KIND = "headless";

const TITLE = "TERRAIN START GATE";
const CHANNEL = "TERRAIN_START_GATE";
const BODY = "/TerrainStartGate/SupportBody";
const START_Y_M = -1915.5;
const REST_Y_M = -1917.5;
const SETTLE_S = 6.0;

fn simulation_dependencies(me, ctx) {
    let body = find_path("/TerrainStartGate/SupportBody");
    #{ modelica_entities: [], entity_reads: if body >= 0 { [body] } else { [] }, entity_writes: [],
       query_reads: ["GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.first_y = ();
    this.held = ();
    this.elapsed = 0.0;
    // SimTick runs on across a restart, so only the first load starts near zero.
    this.reloaded = sim_tick() > 60;
    if find_path("/TerrainStartGateFailure") >= 0 {
        this.done = true;
        expect_runtime_fault("terrain-build-failed");
        let opened = cmd("OpenTwinScene", #{ relative_path: "terrain_start_gate_missing_dem.usda" });
        if opened == () || opened.ok != true {
            report_verdict(["the scene without its DEM was not opened: " + opened], TITLE, CHANNEL);
        }
        return;
    }
    this.body = find_path(BODY);
    if this.body < 0 {
        this.done = true;
        report_verdict(["the test body did not compose"], TITLE, CHANNEL);
    }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let y = world_pos3(this.body).y;
    if this.first_y == () {
        this.first_y = y;
        this.held = query("GetReadiness").preparation;
    }
    this.elapsed += dt();
    if this.elapsed < SETTLE_S { return; }
    this.done = true;
    let load = if this.reloaded { "after a restart" } else { "on the first load" };
    print("[terrain-start-gate] " + load + ": first_y=" + this.first_y + " rest_y=" + y);
    let checks = [
        t_true(abs(this.first_y - START_Y_M) < 0.01,
            "the body starts at its authored height " + load + ": " + this.first_y),
        t_true(this.held.len() == 0,
            "nothing is still preparing at the first tick " + load + ": " + this.held),
        t_true(abs(y - REST_Y_M) < 0.05, "the body rests on the terrain " + load + ": " + y),
    ];
    if this.reloaded || checks.some(|check| check != "") {
        report_verdict(checks, TITLE, CHANNEL);
        return;
    }
    let restart = cmd("RestartScene", #{ reset_document: false });
    if restart.ok != true {
        report_verdict(["the scene restart was refused: " + restart], TITLE, CHANNEL);
    }
}
