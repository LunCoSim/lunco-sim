// Terrain shadows and solar power while the sky runs 100,000 times faster than
// the machines on the ground, in accelerated_sun_shadows.usda.
//
// The window draws the terrain shadow image for the Sun of each frame. The
// simulation decides the light on a panel from the terrain itself, never from
// that image, so it is checked against the public terrain ray query.
const TEST_KIND = "editor";
const ROOT = "/AcceleratedSunShadows";
const PANEL = ROOT + "/Power/Panel";
const RATE = 100000.0;
// Two lunar days, so the Sun rises and sets more than once.
const DAYS = 60.0;
// A frame moves the Sun by about a degree. The Sun of a whole second, about
// fourteen degrees, must never appear as one step.
const MAX_STEP_DEG = 5.0;
// Window frames without a new drawing while the Sun stands still.
const STILL_FRAMES = 40;
const MIN_STEPS = 100;
const MAX_FRAMES = 20000;
// The Sun's radius, and the quarter of a degree that one tick turns it.
// Within this distance of the skyline the panel may be partly lit.
const MARGIN_DEG = 0.6;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [find_path(ROOT + "/Power")], entity_reads: [find_path(PANEL), find_path(PANEL + "/Environment")],
       entity_writes: [find_path(ROOT + "/Power")],
       query_reads: ["TerrainHeight", "TerrainRaycast", "TerrainLodStatus"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "place"; this.done = false; this.frames = 0;
    this.steps = 0; this.largest = 0.0; this.lag = 0; this.images = 0; this.unbound = 0;
    this.lit = 0; this.dark = 0; this.wrong = 0; this.missing = 0; this.first_wrong = "";
    this.last = (); this.still = 0; this.sunsets = 0; this.was_lit = false;
}

// How many of the panel's nine sample points the ground hides from the Sun,
// for a ray this far above or below its centre.
fn hidden_points(sun, offset_deg) {
    let flat = sqrt(sun.x * sun.x + sun.z * sun.z);
    let angle = atan(sun.y, flat) + offset_deg * PI() / 180.0;
    let level = cos(angle) / flat;
    let direction = [sun.x * level, sin(angle), sun.z * level];
    let hidden = 0;
    for x in [-2.0, 0.0, 2.0] {
        for z in [-1.0, 0.0, 1.0] {
            let origin = [this.point[0] + x, this.point[1] + 0.0145, this.point[2] + z];
            if query("TerrainRaycast", #{origin: origin, dir: direction, max: 4000.0}).hit == true { hidden += 1; }
        }
    }
    hidden
}

fn check_panel() {
    let probe = find_path(PANEL + "/Environment");
    let visibility = get(probe, "sun_visibility");
    let x = get(probe, "sun_direction_x");
    let y = get(probe, "sun_direction_y");
    let z = get(probe, "sun_direction_z");
    if visibility == () || x == () || y == () || z == () { this.missing += 1; return; }
    let sun = qrot(world_rotation_quat(find_path(PANEL)), vec3(x, y, z));
    if this.hidden_points(sun, MARGIN_DEG) == 9 {
        this.dark += 1;
        if this.was_lit { this.sunsets += 1; this.was_lit = false; }
        if visibility != 0.0 { this.wrong += 1; this.first_wrong = "lit behind the ground " + visibility; }
    } else if this.hidden_points(sun, -MARGIN_DEG) == 0 {
        this.lit += 1; this.was_lit = true;
        if visibility != 1.0 { this.wrong += 1; this.first_wrong = "dark in the open " + visibility; }
    }
}

fn finish(extra) {
    this.done = true;
    print("[accelerated-shadows] steps=" + this.steps + " largest_deg=" + this.largest + " lag=" + this.lag
        + " lit=" + this.lit + " dark=" + this.dark + " sunsets=" + this.sunsets + " wrong=" + this.wrong);
    report_verdict(extra, "ACCELERATED SUN SHADOWS", "ACCELERATED_SUN_SHADOWS");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    // The window draws in real time, so the ground keeps to 1x. The editor
    // runner asks for 64x at some point after the scene starts playing.
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{playing: true, rate: 1.0}); return; }
    if this.phase == "place" {
        let ground = query("TerrainHeight", #{x: 0.0, z: 60.0});
        if ground == () || ground.found != true { return; }
        this.point = [0.0, ground.height + 1.5, 60.0];
        cmd("MoveEntity", #{entity_id: find_path(ROOT + "/Power"), translation: this.point});
        this.phase = "settle";
        return;
    }
    if this.phase == "fast" { this.check_panel(); }
    let status = this.window_query("terrain", "TerrainLodStatus", #{});
    if status == () { return; }
    this.frames += 1;
    if this.frames > MAX_FRAMES {
        this.finish([t_true(false, "timed out in " + this.phase + " " + status)]);
        return;
    }
    if status.shadow_caches == () || status.shadow_caches.len() != 1 { return; }
    let cache = status.shadow_caches[0];
    let sun = vec3(cache.sampled_sun_local[0], cache.sampled_sun_local[1], cache.sampled_sun_local[2]);
    let requested = cache.requested.to_int();
    let drawn = cache.drawn.to_int();
    if this.phase == "settle" {
        // At the normal rate the Sun turns by less than the redraw threshold.
        if drawn == 0 || drawn != requested || cache.bound != 1.0 { this.still = 0; return; }
        if this.still == 0 { this.settled = requested; }
        this.still += 1;
        if this.still < STILL_FRAMES { return; }
        this.unneeded = requested - this.settled;
        this.image = cache.image;
        this.before = clock_snapshot();
        let answer = cmd("SetCelestialClock", #{scale: RATE});
        if answer.ok != true { this.finish([t_true(false, "the sky refused the rate")]); return; }
        this.phase = "fast";
        return;
    }
    if cache.image != this.image { this.images += 1; }
    if cache.bound != 1.0 { this.unbound += 1; }
    if requested - drawn > this.lag { this.lag = requested - drawn; }
    // Nothing is drawn while the Sun is down; measure steps in daylight.
    if this.last != () && requested > this.last.requested && sun.y > 0.05 && this.last.sun.y > 0.05 {
        let step = 2.0 * asin(min(1.0, 0.5 * vlen(sun - this.last.sun))) * 180.0 / PI();
        step /= requested - this.last.requested;
        this.steps += 1;
        if step > this.largest { this.largest = step; }
    }
    this.last = #{sun: sun, requested: requested};
    let now = clock_snapshot();
    if now.celestial_epoch_jd - this.before.celestial_epoch_jd < DAYS || this.steps < MIN_STEPS { return; }
    this.finish([
        t_true(this.unneeded == 0, "a Sun that stands still caused " + this.unneeded + " drawings"),
        t_true(this.largest < MAX_STEP_DEG, "shadows jumped by " + this.largest + " degrees"),
        t_true(this.lag <= 1, "the drawing fell " + this.lag + " Suns behind"),
        t_true(this.images == 0 && this.unbound == 0, "the terrain changed or lost its shadow image"),
        t_true(this.lit > 200 && this.dark > 200 && this.sunsets >= 2,
            "too few samples: " + this.lit + " lit, " + this.dark + " dark, " + this.sunsets + " sunsets"),
        t_true(this.missing == 0, "the panel lost its light reading " + this.missing + " times"),
        t_true(this.wrong == 0, "the panel disagreed with the ground " + this.wrong + " times: " + this.first_wrong),
        t_true(abs((now.physics_elapsed_s - this.before.physics_elapsed_s)
            - (now.sim_tick - this.before.sim_tick) * now.fixed_dt_s) < 0.000000001
            && now.sim_tick > this.before.sim_tick, "physics lost or repeated steps"),
    ]);
}
