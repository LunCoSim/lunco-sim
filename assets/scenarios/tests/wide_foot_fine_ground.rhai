// A 3 m foot on ground sampled every 0.06 m touches thousands of triangles.
// Its contact points are reduced, it rests at the height of the ground, and one
// warning names it. A small foot beside it stays within the limit and is not named.
const TEST_KIND = "headless";

// Fixture facts: the flat DEM is a constant -1918 m raster, and both feet start 5 cm above it.
const ROOT = "/WideFootFineGround";
const GROUND_Y = -1918.0;
const WIDE_HALF_HEIGHT = 0.15;
const SMALL_HALF_HEIGHT = 0.1;
const REST_TOLERANCE_M = 0.001;
// lunco-physics contact_reduction::MAX_REDUCED_POINTS, for each collider pair.
const MAX_POINTS_PER_PAIR = 47;
const SETTLE_TICKS = 180;
const END_TICKS = 300;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [],
       entity_reads: [find_path(ROOT + "/SupportBody"), find_path(ROOT + "/SmallFoot")],
       entity_writes: [], query_reads: ["QueryPhysicsState", "PhysicsPerformance"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.wide = find_path(ROOT + "/SupportBody");
    this.small = find_path(ROOT + "/SmallFoot");
    this.started = sim_tick();
    this.done = false;
    this.wide_warnings = [];
    this.small_warnings = 0;
    this.most_manifolds_over = -1000000;
    this.wide_touched = false;
    this.settling_step_ms = 0.0;
    this.settling_ticks = 0;
    this.low = 1.0e9;
    this.high = -1.0e9;
    subscribe("physics.contact-triangles");
}

fn on_event(me, evt, ctx) {
    if evt.name != "physics.contact-triangles" { return; }
    if evt.source == this.wide { this.wide_warnings.push(evt.value); }
    if evt.source == this.small { this.small_warnings += 1; }
}

fn height(gid) {
    query("QueryPhysicsState", #{ id: gid }).colliders[0].physics_position_m[1]
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let contact = contact_debug(this.wide);
    if contact.touching_pair_count > 0 {
        this.wide_touched = true;
        let over = contact.manifold_count - MAX_POINTS_PER_PAIR*contact.touching_pair_count;
        this.most_manifolds_over = max(this.most_manifolds_over, over);
        let performance = query("PhysicsPerformance", #{});
        if performance.sleeping_bodies == 0 {
            this.settling_step_ms += performance.step_time_ms;
            this.settling_ticks += 1;
        }
    }
    let ticks = sim_tick() - this.started;
    if ticks < SETTLE_TICKS { return; }
    let wide_y = height(this.wide);
    this.low = min(this.low, wide_y);
    this.high = max(this.high, wide_y);
    if ticks < END_TICKS { return; }
    this.done = true;

    let small_y = height(this.small);
    let small_contact = contact_debug(this.small);
    let wide_off = (wide_y - (GROUND_Y + WIDE_HALF_HEIGHT)).abs();
    let small_off = (small_y - (GROUND_Y + SMALL_HALF_HEIGHT)).abs();
    emit("WIDE_FOOT_FINE_GROUND_EVIDENCE", #{ wide_off_m: wide_off, small_off_m: small_off,
        motion_at_rest_m: this.high - this.low, wide_manifolds: contact.manifold_count,
        wide_pairs: contact.touching_pair_count, small_manifolds: small_contact.manifold_count,
        settling_ticks: this.settling_ticks,
        settling_step_ms: this.settling_step_ms / max(this.settling_ticks, 1) });
    let named = this.wide_warnings.len() == 1
        && this.wide_warnings[0].contains(ROOT + "/SupportBody touches ");
    report_verdict([
        t_true(this.wide_touched && contact.touching_pair_count > 0, "the wide foot stands on the ground"),
        t_true(this.most_manifolds_over <= 0,
            "the wide foot never has more contacts than the reduction keeps, over by " + this.most_manifolds_over),
        t_true(contact.manifold_count >= 3, "the wide foot keeps a support polygon"),
        t_true(wide_off <= REST_TOLERANCE_M, "the wide foot rests at the ground height, off by " + wide_off + " m"),
        t_true(this.high - this.low <= REST_TOLERANCE_M,
            "the wide foot stays at rest, moved " + (this.high - this.low) + " m"),
        t_true(named, "one warning names the wide foot, received " + this.wide_warnings.len()),
        t_true(small_contact.touching_pair_count > 0 && small_off <= REST_TOLERANCE_M,
            "the small foot rests at the ground height, off by " + small_off + " m"),
        t_true(this.small_warnings == 0, "a foot within the limit gives no warning")
    ], "WIDE FOOT FINE GROUND", "WIDE_FOOT_FINE_GROUND");
}
