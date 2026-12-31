// The boom of SonicBoom, against numbers worked out by hand. Negative cases: a stage slower than sound and one that
// climbs away faster than sound bring no boom.
const ROOT = "/SonicBoomTest/";

fn simulation_dependencies(me, ctx) {
    let models = [];
    for stage in ["Fast", "Slow", "Climbing"] { models.push(find_path(ROOT + stage)); }
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) { this.checks = []; this.early = false; this.arrived_s = -1.0; this.above = 0.0; this.below = 0.0; this.too_early = 0.0; this.roar = 0.0; }

fn within(stage, port, least, most, what) {
    let value = get(find_path(ROOT + stage), port);
    this.checks.push(t_true(value != () && value >= least && value <= most, what + ": " + value + ", expected " + least + " to " + most));
}

fn on_tick(me, ctx) {
    if this.checks.len() > 0 { return; }
    let now = clock_snapshot().world_sim_s;
    let fast = find_path(ROOT + "Fast");
    let pressure = get(fast, "pressure_pa");
    if pressure > this.above { this.above = pressure; }
    if pressure < this.below { this.below = pressure; }
    if this.arrived_s < 0.0 && get(fast, "heard") > 0.5 { this.arrived_s = now - get(fast, "since_s"); }
    // The noise model looks four times a second, so it may lead or lag the boom by that much.
    let noise = get(fast, "noise_pa");
    if now < 7.4 && noise > this.too_early { this.too_early = noise; }
    if noise > this.roar { this.roar = noise; }
    if now < 16.0 { return; }
    // It closes in at the speed of sound, 336 m/s, when it falls at 358 m/s: 0.9 s after the start, 2160 m up and
    // 2300 m from the camera. The sound needs 6.8 s more.
    this.checks.push(t_true(this.arrived_s > 7.5 && this.arrived_s < 7.9, "the boom arrives: " + this.arrived_s + " s, expected 7.5 to 7.9"));
    // Carlson: 2*sqrt(78000*101300)*(1.08^2 - 1)^0.125*(71/6000)^0.75*0.1375 = 702 Pa.
    this.within("Fast", "peak_pa", 680.0, 725.0, "its first shock, Pa");
    this.within("Fast", "duration_s", 0.245, 0.27, "first shock to last, s");
    this.checks.push(t_true(this.above > 450.0 && this.below < -450.0, "the pressure jumps up and falls as far below: " + this.above + " and " + this.below + " Pa"));
    this.within("Fast", "pressure_pa", 0.0, 0.0, "quiet afterwards");
    this.checks.push(t_true(this.too_early < 0.001, "no engine is heard before the boom: " + this.too_early + " Pa"));
    this.checks.push(t_true(this.roar > 20.0, "the engines are heard after it: " + this.roar + " Pa"));
    this.within("Slow", "peak_pa", 0.0, 0.0, "slower than sound: no boom");
    this.within("Climbing", "peak_pa", 0.0, 0.0, "climbing away: no boom");
    this.within("Climbing", "closing_mach", -1.3, -1.1, "it does fly faster than sound");
    report_verdict(this.checks, "SONIC BOOM", "SONIC_BOOM");
}
