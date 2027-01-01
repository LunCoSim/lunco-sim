// Bang and boom as they come out of RocketNoise, which knows of neither: both are the change of what arrives.
const ROOT = "/RocketWavesTest/";
const STAGES = ["Fast", "Silent", "Slow", "Climbing", "Moved", "Beside"];

fn simulation_dependencies(me, ctx) {
    let models = [];
    for stage in STAGES { models.push(find_path(ROOT + stage)); }
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = []; this.high = #{}; this.low = #{}; this.at = #{}; this.after = #{}; this.early = 0.0; this.start = 0.0; this.roar = 0.0; this.lit = []; this.count = 0.0; this.sum = 0.0; this.squares = 0.0;
    for stage in STAGES { this.high[stage] = 0.0; this.low[stage] = 0.0; this.at[stage] = 0.0; this.after[stage] = 0.0; }
}

fn within(value, least, most, what) { this.checks.push(t_true(value >= least && value <= most, what + ": " + value + ", expected " + least + " to " + most)); }

fn on_tick(me, ctx) {
    if this.checks.len() > 0 { return; }
    let now = clock_snapshot().world_sim_s;
    for stage in STAGES {
        let wave = get(find_path(ROOT + stage), "wave_pa");
        if wave == () { continue; }
        if wave > this.high[stage] { this.high[stage] = wave; this.at[stage] = now; }
        if wave < this.low[stage] { this.low[stage] = wave; }
        if now > 10.0 && wave.abs() > this.after[stage] { this.after[stage] = wave.abs(); }
    }
    let beside = get(find_path(ROOT + "Beside"), "wave_pa");
    if now < 5.0 && beside.abs() > this.start { this.start = beside.abs(); }
    let noise = get(find_path(ROOT + "Fast"), "noise_pa");
    if now < 7.4 && noise > this.early { this.early = noise; }
    if noise > this.roar { this.roar = noise; }
    // The engines light in three groups, and then their thrust is never quite even.
    let share = get(find_path(ROOT + "Slow"), "thrust_share");
    if now > 3.0 && now < 4.0 { this.lit.push(share); }
    if now > 5.0 && now < 14.0 { this.count += 1.0; this.sum += share; this.squares += share * share; }
    if now < 15.0 { return; }
    // It closes in at the speed of sound, 336 m/s, when it falls at 358 m/s: 0.9 s after the start, 2160 m up and 2300 m
    // from the camera. The sound needs 6.8 s more, and the vehicle's length spreads it by 0.1 s to either side.
    this.within(this.at["Silent"], 7.5, 7.95, "the boom arrives after, s");
    this.within(this.high["Silent"], 250.0, 1200.0, "its first shock without engines, Pa");
    this.checks.push(t_true(this.low["Silent"] < -0.3*this.high["Silent"], "the pressure falls below that of the air after it: " + this.low["Silent"] + " Pa"));
    this.within(this.after["Silent"], 0.0, 40.0, "quiet afterwards, Pa");
    this.checks.push(t_true(this.early < 0.001, "no engine is heard before the boom: " + this.early + " Pa"));
    this.checks.push(t_true(this.roar > 20.0, "the engines are heard after it: " + this.roar + " Pa"));
    // Three groups of engines light at 3 s, 0.2 s apart, some 1600 m from the camera: 7*2.6e7/3/3236/0.04 kg/s2 for each group's rise.
    this.within(this.high["Slow"], 20.0, 90.0, "slower than sound: no boom, only the bang of the engines, Pa");
    this.within(this.at["Slow"], 7.0, 9.5, "it arrives after, s");
    this.within(this.high["Climbing"], 5.0, 60.0, "climbing away: only the bang of the engines, Pa");
    let middle = 0; for share in this.lit { if share > 0.28 && share < 0.38 { middle += 1; } }
    this.checks.push(t_true(middle >= 3, "one group burns alone for a moment: " + middle + " steps"));
    let mean = this.sum / this.count;
    this.within(mean, 0.99, 1.01, "mean thrust against the steady one");
    // 3 % for one engine, over the root of 13 engines.
    this.within(sqrt(this.squares / this.count - mean * mean), 0.006, 0.011, "its unevenness, root mean square");
    // Its camera is put in its place after the start: only the bang may be heard, not the way that the camera made.
    this.within(this.high["Moved"], 20.0, 90.0, "a camera that is moved hears the bang alone, Pa");
    this.within(this.at["Moved"], 7.0, 9.5, "after, s");
    // It falls with the stage, 800 m beside it: the scene's start must not be heard, nor the ticks in which places come.
    this.within(this.start, 0.0, 6.0, "a camera that falls with the stage hears nothing before the engines, Pa");
    this.within(this.high["Beside"], 40.0, 180.0, "and then their bang, Pa");
    report_verdict(this.checks, "ROCKET WAVES", "ROCKET_WAVES");
}
