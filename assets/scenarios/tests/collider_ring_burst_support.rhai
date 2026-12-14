// At a 64x transport one host update admits many fixed cycles, and this body
// crosses several collider-ring tiles within that demand. Terrain residency
// must gate every cycle, so the body keeps resident support at each tick
// instead of dropping into a tile that was not live when the service began.
const TEST_KIND = "headless";

// Fixture facts: the flat DEM is a constant -1918 m raster with a 1000 m
// footprint, and the body is a 1 m cube resting on it.
const GROUND_Y = -1918.0;
const HALF_SIZE = 0.5;
const SUPPORT_TOLERANCE_M = 0.03;
const DOMAIN_EDGE_X = 440.0;
const MIN_TRAVERSE_M = 600.0;
const MAX_TICKS = 3000;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path("/ColliderRingBurstSupport/SupportBody")],
       entity_writes: [], query_reads: ["QueryPhysicsState"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.body = find_path("/ColliderRingBurstSupport/SupportBody");
    this.started = sim_tick();
    this.done = false;
    this.start_x = ();
    this.last_x = 0.0;
    this.lowest_y = ();
    this.lowest_x = 0.0;
    cmd("SetTimeTransport", #{ playing: true, rate: 64.0 });
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let state = query("QueryPhysicsState", #{ id: this.body });
    let position = state.colliders[0].physics_position_m;
    if this.start_x == () { this.start_x = position[0]; }
    this.last_x = position[0];
    if this.lowest_y == () || position[1] < this.lowest_y {
        this.lowest_y = position[1];
        this.lowest_x = position[0];
    }
    if position[0] < DOMAIN_EDGE_X && sim_tick() - this.started < MAX_TICKS { return; }
    this.done = true;
    cmd("SetTimeTransport", #{ playing: true, rate: 1.0 });
    let rest_y = GROUND_Y + HALF_SIZE;
    emit("COLLIDER_RING_BURST_SUPPORT_EVIDENCE", #{ start_x: this.start_x,
        end_x: this.last_x, lowest_y: this.lowest_y, lowest_x: this.lowest_x,
        rest_y: rest_y });
    report_verdict([
        t_true(this.last_x - this.start_x >= MIN_TRAVERSE_M,
            "the body crossed the resident collider ring tile by tile"),
        t_true(this.lowest_y >= rest_y - SUPPORT_TOLERANCE_M,
            "the body kept resident terrain support at every tick of each burst")
    ], "COLLIDER RING BURST SUPPORT", "COLLIDER_RING_BURST_SUPPORT");
}
