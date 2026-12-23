// Production GPU cache lifecycle gate in sunrise_shadow_cache.usda.
// Assertions use production cache/upload and fixed-physics clock facts.
const TEST_KIND = "editor";
const SUN = "/World/Sun";
// The cache and its uploads live in the window World. Waits are counted in
// answered status reads, one per window frame: simulated time runs far ahead.
const SETTLE_FRAMES = 15;
const HOLD_FRAMES = 30;
const MAX_FRAMES = 1800;
fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(SUN)], entity_writes: [],
       query_reads: ["TerrainLodStatus"], required_inputs: [] }
}
fn on_start(me, ctx) {
    this.phase = 0; this.frames = 0; this.done = false; this.failures = [];
    this.before = clock_snapshot();
    cmd("SetEnvironmentLight", #{sun_pitch: -0.25, sun_yaw: 0.5});
}
fn on_tick(me, ctx) {
    if this.done { return; }
    let status = this.window_query("terrain", "TerrainLodStatus", #{});
    if status == () { return; }
    this.frames += 1;
    if this.frames > MAX_FRAMES {
        this.done = true;
        report_verdict([t_true(false, "Sunrise cache phase timed out: " + this.phase + " " + status)],
            "SUNRISE SHADOW CACHE", "SUNRISE_SHADOW_CACHE");
        return;
    }
    if status.shadow_caches == () || status.shadow_caches.len() != 1 { return; }
    let cache = status.shadow_caches[0];
    let batches = if cache.uploads == () { 0 } else { cache.uploads.batches.to_int() };
    let now = clock_snapshot();
    let direction = qrot(world_rotation_quat(find_path(SUN)), vec3(0.0, 0.0, 1.0));
    let sampled = vec3(cache.sampled_sun_local[0], cache.sampled_sun_local[1], cache.sampled_sun_local[2]);
    let current = vlen(direction - sampled) < 0.001 && !cache.pending;
    if this.phase == 0 {
        // Upload counters are published by the render world after the bake is
        // installed; hold the baseline until the current cache has settled.
        if !current { this.settled_at = (); return; }
        if this.settled_at == () || batches != this.settled_batches {
            this.settled_at = this.frames;
            this.settled_batches = batches;
            return;
        }
        if this.frames - this.settled_at < SETTLE_FRAMES { return; }
        this.before = now;
        this.image = cache.image;
        this.batches = batches;
        this.started = this.frames;
        cmd("SetEnvironmentLight", #{sun_pitch: 0.1});
        this.phase = 1;
    } else if this.phase == 1 {
        if this.frames - this.started < HOLD_FRAMES { return; }
        this.failures.push(t_true(direction.y < 0.0 && cache.bound == 1.0 && cache.image == this.image,
            "night detached the committed cache binding"));
        this.failures.push(t_true(batches == this.batches,
            "night scheduled unnecessary visibility uploads"));
        // Exercise a positive elevation very close to the geometric horizon.
        cmd("SetEnvironmentLight", #{sun_pitch: -0.00001});
        this.phase = 2;
    } else if this.phase == 2 {
        if !current || batches <= this.batches { return; }
        this.failures.push(t_true(direction.y > 0.0 && cache.bound == 1.0 && cache.image == this.image,
            "sunrise replaced or detached the cache binding"));
        this.failures.push(t_true(cache.uploads.texture_allocations.to_int() == 1,
            "a visibility replacement allocated another GPU texture"));
        this.batches = batches;
        cmd("SetEnvironmentLight", #{sun_pitch: -0.3});
        this.phase = 3;
    } else if this.phase == 3 {
        if !current || batches <= this.batches { return; }
        this.failures.push(t_true(cache.image == this.image && cache.uploads.texture_allocations.to_int() == 1,
            "a second Sun direction changed the resident GPU texture"));
        this.failures.push(t_true(cache.uploads.bytes.to_int() > 0,
            "cache updates never reached the production upload boundary"));
        this.started = this.frames;
        this.batches = batches;
        cmd("SetEnvironmentLight", #{sun_pitch: 0.00001});
        this.phase = 4;
    } else if this.phase == 4 {
        if this.frames - this.started < HOLD_FRAMES { return; }
        this.failures.push(t_true(direction.y < 0.0 && cache.bound == 1.0 && cache.image == this.image,
            "reverse horizon crossing detached the cache"));
        cmd("SetEnvironmentLight", #{sun_pitch: -0.00001});
        this.phase = 5;
    } else if this.phase == 5 {
        // The light command applies on a later frame; judge the risen Sun.
        if direction.y <= 0.0 || !current || batches <= this.batches { return; }
        this.done = true;
        this.failures.push(t_true(direction.y > 0.0 && cache.bound == 1.0 && cache.image == this.image
            && cache.uploads.texture_allocations.to_int() == 1,
            "return from night changed texture ownership"));
        this.failures.push(t_true(now.sim_tick > this.before.sim_tick
            && abs((now.physics_elapsed_s - this.before.physics_elapsed_s)
                - (now.sim_tick - this.before.sim_tick) * now.fixed_dt_s) < 0.000000001,
            "shadow preparation interrupted fixed physics cadence"));
        report_verdict(this.failures, "SUNRISE SHADOW CACHE", "SUNRISE_SHADOW_CACHE");
    }
}
