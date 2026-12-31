// A body far above the ground needs no collision tiles, so flight never waits
// for them. The tiles come back before the falling body can touch the surface.
const TEST_KIND = "headless";
const BODY = "/ColliderRingOutOfReach/SupportBody";

// Fixture facts: the DEM is a constant -1918 m raster and the body a 1 m cube.
const REST_Y = -1917.5;
const LIFT_M = 200.0;
// The clearance below which a slow body always has tiles.
const CLOSE_M = 50.0;
const REST_TOLERANCE_M = 0.05;
const SUPPORT_TOLERANCE_M = 0.1;
const SETTLE_TICKS = 60;
const FLIGHT_TICKS = 30;
const MAX_TICKS = 3000;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(BODY)], entity_writes: [find_path(BODY)],
       query_reads: ["QueryPhysicsState", "TerrainContacts"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.body = find_path(BODY);
    this.checks = [];
    this.phase = "settle";
    this.started = sim_tick();
    this.lowest_y = 1.0e9;
    this.close_without_tiles = 0;
    this.close_ticks = 0;
}

fn body_y(body) {
    query("QueryPhysicsState", #{ id: body }).colliders[0].physics_position_m[1]
}

fn enter(phase) {
    this.phase = phase;
    this.started = sim_tick();
}

fn finish() {
    this.phase = "done";
    cmd("SetTimeTransport", #{ playing: true, rate: 1.0 });
    report_verdict(this.checks, "COLLIDER RING OUT OF REACH", "COLLIDER_RING_OUT_OF_REACH");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let elapsed = sim_tick() - this.started;
    let y = body_y(this.body);
    let tiles = query("TerrainContacts", #{}).tiles;
    if this.phase == "settle" {
        if elapsed < SETTLE_TICKS { return; }
        this.checks.push(t_true((y - REST_Y).abs() < REST_TOLERANCE_M && !tiles.is_empty(),
            "the resting body has collision tiles: height " + y + ", tiles " + tiles.len()));
        let moved = cmd("MoveEntity", #{ entity_id: this.body,
            translation: [0.0, REST_Y + LIFT_M, 0.0] });
        this.checks.push(t_true(moved.ok, "the body is lifted: " + moved));
        this.enter("flight");
    } else if this.phase == "flight" {
        if elapsed < FLIGHT_TICKS { return; }
        this.checks.push(t_true(y - REST_Y > LIFT_M * 0.9 && tiles.is_empty(),
            "a body out of reach of the ground needs no tiles: clearance " + (y - REST_Y)
            + ", tiles " + tiles.len()));
        cmd("SetTimeTransport", #{ playing: true, rate: 16.0 });
        this.enter("fall");
    } else if this.phase == "fall" {
        if y < this.lowest_y { this.lowest_y = y; }
        if y - REST_Y < CLOSE_M {
            this.close_ticks += 1;
            if tiles.is_empty() || tiles.some(|tile| !tile.ready) { this.close_without_tiles += 1; }
        }
        let landed = this.close_ticks > 0 && (y - REST_Y).abs() < REST_TOLERANCE_M;
        if landed { this.enter("landed"); }
        if elapsed > MAX_TICKS {
            this.checks.push(t_true(false, "the body came to rest: height " + y));
            this.finish();
        }
    } else if this.phase == "landed" {
        if y < this.lowest_y { this.lowest_y = y; }
        if elapsed < SETTLE_TICKS { return; }
        this.checks.push(t_true(this.close_ticks > 0 && this.close_without_tiles == 0,
            "every tick near the ground had live tiles: " + this.close_without_tiles
            + " of " + this.close_ticks + " without"));
        this.checks.push(t_true(this.lowest_y >= REST_Y - SUPPORT_TOLERANCE_M
            && (y - REST_Y).abs() < REST_TOLERANCE_M,
            "the ground caught the falling body: lowest " + this.lowest_y + ", final " + y));
        this.finish();
    }
}
